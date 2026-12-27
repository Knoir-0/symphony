use std::path::Path;
use std::time::{Duration, Instant};

use grep_regex::RegexMatcherBuilder;
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkMatch};
use ignore::overrides::OverrideBuilder;
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use symphony_core::domain::{CapabilityManifest, NodeCapability};
use symphony_core::{Result, SymphonyError};

use crate::authorize_workspace_access;
use crate::git::run_git_sync;
use crate::ingest::{
    cap_grep_line, compact_command_stream, truncate_head_tail, MAX_GREP_LINE_CHARS,
};
use crate::runner::run_sandboxed_verification;
use crate::saf::{
    is_saf_tree_uri, saf_workspace_provider, MAX_SAF_READ_BYTES, MAX_SAF_WRITE_BYTES,
};
use crate::tools::{
    apply_file_changes, resolve_confined_relative_path, should_skip_repo_path, FileChangeSpec,
};

pub const MAX_TOOL_OUTPUT_CHARS: usize = 32_000;
const MAX_WEB_FETCH_BYTES: usize = 256 * 1024;

/// Unified output returned by executing any built-in agent tool on a `code_exec` host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExecutionOutput {
    pub tool_name: String,
    pub success: bool,
    pub output: String,
    pub duration_ms: u64,
    #[serde(default)]
    pub modified_files: Vec<String>,
}

impl ToolExecutionOutput {
    pub fn ok(tool_name: impl Into<String>, output: impl Into<String>, duration_ms: u64) -> Self {
        Self {
            tool_name: tool_name.into(),
            success: true,
            output: truncate_chars(&output.into(), MAX_TOOL_OUTPUT_CHARS),
            duration_ms,
            modified_files: Vec::new(),
        }
    }

    pub fn ok_with_files(
        tool_name: impl Into<String>,
        output: impl Into<String>,
        duration_ms: u64,
        modified_files: Vec<String>,
    ) -> Self {
        Self {
            tool_name: tool_name.into(),
            success: true,
            output: truncate_chars(&output.into(), MAX_TOOL_OUTPUT_CHARS),
            duration_ms,
            modified_files,
        }
    }

    pub fn err(tool_name: impl Into<String>, message: impl Into<String>, duration_ms: u64) -> Self {
        Self {
            tool_name: tool_name.into(),
            success: false,
            output: truncate_chars(&message.into(), MAX_TOOL_OUTPUT_CHARS),
            duration_ms,
            modified_files: Vec::new(),
        }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("\n...[truncated]...");
    out
}

/// Dispatches a named built-in agent tool (`files`, `file`, `run_shell`, `git`, `web`, plus
/// legacy aliases `list_dir`, `find_files`, `grep_search`, `grep`, `read_file`, `write_file`,
/// `edit_file`, `delete_file`, `move_file`, `git_read`, `web_search`, `fetch_url`) strictly
/// confined to `worktree_root` on an authorized `code_exec` host.
pub async fn execute_exec_tool(
    host_manifest: &CapabilityManifest,
    workspace_root: &Path,
    worktree_root: &Path,
    tool_name: &str,
    arguments: &Value,
) -> Result<ToolExecutionOutput> {
    let started = Instant::now();

    // Normalize legacy split tool names (`list_dir`, `find_files`, `grep_search`, `grep`,
    // `read_file`, `edit_file`, `write_file`, `delete_file`, `move_file`, `git_read`,
    // `web_search`, `fetch_url`) and `file`/`files` singular-plural mixups into canonical
    // `files` / `file` / `git` / `web` calls.
    let (canon_name_owned, canon_args_owned): (String, Value) = match tool_name {
        "list_dir" => with_default_action("files", "list", arguments),
        "find_files" => with_default_action("files", "find", arguments),
        "grep_search" | "grep" => with_default_action("files", "grep", arguments),
        "read_file" => with_default_action("file", "read", arguments),
        "write_file" => with_default_action("file", "write", arguments),
        "edit_file" => with_default_action("file", "edit", arguments),
        "delete_file" => with_default_action("file", "delete", arguments),
        "move_file" => with_default_action("file", "move", arguments),
        "git_read" => ("git".to_string(), arguments.clone()),
        "web_search" => with_default_action("web", "search", arguments),
        "fetch_url" => with_default_action("web", "fetch", arguments),
        "web" => match arguments.get("action").and_then(Value::as_str) {
            Some(_) => ("web".to_string(), arguments.clone()),
            None => {
                let inferred = if opt_str(arguments, "url").is_some() {
                    "fetch"
                } else {
                    "search"
                };
                with_default_action("web", inferred, arguments)
            }
        },
        "file" => match arguments.get("action").and_then(Value::as_str) {
            Some("list" | "find" | "grep") => ("files".to_string(), arguments.clone()),
            _ => ("file".to_string(), arguments.clone()),
        },
        "files" => match arguments.get("action").and_then(Value::as_str) {
            Some("read" | "write" | "edit" | "delete" | "move") => {
                ("file".to_string(), arguments.clone())
            }
            Some(_) => ("files".to_string(), arguments.clone()),
            None => {
                let inferred = if opt_str(arguments, "query").is_some() {
                    "grep"
                } else if opt_str(arguments, "pattern").is_some() {
                    "find"
                } else {
                    "list"
                };
                with_default_action("files", inferred, arguments)
            }
        },
        other => (other.to_string(), arguments.clone()),
    };
    let canon_name = canon_name_owned.as_str();
    let canon_args = &canon_args_owned;

    // Web tools do not touch the filesystem and can run without worktree confinement,
    // though they still require an authorized host when invoked via `symphony-exec`.
    if canon_name == "web" {
        let action = req_str(canon_args, "action")?;
        return match action {
            "search" => {
                let query = req_str(canon_args, "query")?;
                let max_results = opt_usize(canon_args, "max_results")
                    .unwrap_or(5)
                    .clamp(1, 10);
                match tool_web_search(query, max_results).await {
                    Ok(out) => Ok(ToolExecutionOutput::ok(
                        tool_name,
                        out,
                        started.elapsed().as_millis() as u64,
                    )),
                    Err(e) => Ok(ToolExecutionOutput::err(
                        tool_name,
                        e.to_string(),
                        started.elapsed().as_millis() as u64,
                    )),
                }
            }
            "fetch" => {
                let url = req_str(canon_args, "url")?;
                let max_chars = opt_usize(canon_args, "max_chars")
                    .unwrap_or(12_000)
                    .clamp(500, MAX_TOOL_OUTPUT_CHARS);
                match tool_fetch_url(url, max_chars).await {
                    Ok(out) => Ok(ToolExecutionOutput::ok(
                        tool_name,
                        out,
                        started.elapsed().as_millis() as u64,
                    )),
                    Err(e) => Ok(ToolExecutionOutput::err(
                        tool_name,
                        e.to_string(),
                        started.elapsed().as_millis() as u64,
                    )),
                }
            }
            other => Ok(ToolExecutionOutput::err(
                tool_name,
                format!("unsupported web action '{other}'; use search or fetch"),
                started.elapsed().as_millis() as u64,
            )),
        };
    }

    // Android Storage Access Framework (`content://`) workspaces dispatch through the registered
    // OS-scoped SAF provider instead of `std::fs` and do not require desktop `code_exec`.
    if let Some(tree_uri) = workspace_root.to_str().filter(|p| is_saf_tree_uri(p)) {
        return execute_saf_tool(tree_uri, tool_name, canon_name, canon_args, started).await;
    }

    if !host_manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "node {} does not have opt-in code_exec authorization",
            host_manifest.node_id
        )));
    }

    let canon_wt = authorize_workspace_access(host_manifest, workspace_root, worktree_root)?;

    let res: Result<(String, Vec<String>)> = match canon_name {
        "files" => {
            let action = req_str(canon_args, "action")?;
            match action {
                "list" => {
                    let rel = opt_str(canon_args, "path").unwrap_or(".");
                    let max_depth = opt_usize(canon_args, "max_depth").unwrap_or(2).clamp(1, 5);
                    tool_list_dir(&canon_wt, rel, max_depth).map(|s| (s, vec![]))
                }
                "find" => {
                    let pattern = opt_str(canon_args, "pattern").unwrap_or("");
                    let max_results = opt_usize(canon_args, "max_results")
                        .unwrap_or(80)
                        .clamp(1, 300);
                    tool_find_files(&canon_wt, pattern, max_results).map(|s| (s, vec![]))
                }
                "grep" => {
                    let query = req_str(canon_args, "query")?;
                    let path_filter = opt_str(canon_args, "path");
                    let file_glob = opt_str(canon_args, "file_glob");
                    let context_lines = opt_usize(canon_args, "context_lines")
                        .unwrap_or(0)
                        .clamp(0, 5);
                    let case_sensitive = canon_args
                        .get("case_sensitive")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let max_matches = opt_usize(canon_args, "max_matches")
                        .unwrap_or(50)
                        .clamp(1, 200);
                    tool_grep_search(
                        &canon_wt,
                        query,
                        path_filter,
                        file_glob,
                        context_lines,
                        case_sensitive,
                        max_matches,
                    )
                    .await
                    .map(|s| (s, vec![]))
                }
                other => Err(SymphonyError::Validation(format!(
                    "unsupported files action '{other}'; use list, find, or grep"
                ))),
            }
        }
        "file" => {
            let action = req_str(canon_args, "action")?;
            match action {
                "read" => {
                    let path = req_str(canon_args, "path")?;
                    let start_line = opt_usize(canon_args, "start_line");
                    let end_line = opt_usize(canon_args, "end_line");
                    tool_read_file_range(&canon_wt, path, start_line, end_line).map(|s| (s, vec![]))
                }
                "edit" => tool_edit_file(host_manifest, &canon_wt, canon_args),
                "write" => {
                    let path = req_str(canon_args, "path")?;
                    let content = canon_args
                        .get("content")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            SymphonyError::Validation(
                                "missing required string parameter 'content'".into(),
                            )
                        })?;
                    let applied = apply_file_changes(
                        host_manifest,
                        &canon_wt,
                        &[FileChangeSpec::Write {
                            path: path.to_string(),
                            content: content.to_string(),
                        }],
                    )?;
                    Ok((
                        format!("Wrote {} bytes to `{}`.", content.len(), path),
                        applied.modified_files,
                    ))
                }
                "delete" => {
                    let path = req_str(canon_args, "path")?;
                    let applied = apply_file_changes(
                        host_manifest,
                        &canon_wt,
                        &[FileChangeSpec::Delete {
                            path: path.to_string(),
                        }],
                    )?;
                    Ok((format!("Deleted `{path}`."), applied.modified_files))
                }
                "move" => {
                    let from_path = req_str(canon_args, "path")?;
                    let to_path = req_str(canon_args, "dest_path")?;
                    let src_abs = resolve_confined_relative_path(&canon_wt, from_path)?;
                    let dst_abs = resolve_confined_relative_path(&canon_wt, to_path)?;
                    if !src_abs.exists() {
                        return Err(SymphonyError::NotFound(format!(
                            "source file `{from_path}` does not exist"
                        )));
                    }
                    if let Some(parent) = dst_abs.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::rename(&src_abs, &dst_abs)?;
                    Ok((
                        format!("Moved `{from_path}` to `{to_path}`."),
                        vec![from_path.to_string(), to_path.to_string()],
                    ))
                }
                other => Err(SymphonyError::Validation(format!(
                    "unsupported file action '{other}'; use read, write, edit, delete, or move"
                ))),
            }
        }
        "run_shell" => {
            let command = req_str(canon_args, "command")?;
            let timeout_secs = opt_usize(canon_args, "timeout_secs")
                .unwrap_or(60)
                .clamp(5, 300) as u64;
            let report = run_sandboxed_verification(
                host_manifest,
                workspace_root,
                &canon_wt,
                Some(command),
                Duration::from_secs(timeout_secs),
            )
            .await?;
            let formatted = format_verification_report(&report, false);
            return Ok(ToolExecutionOutput {
                tool_name: tool_name.to_string(),
                success: report.passed,
                output: truncate_head_tail(&formatted, MAX_TOOL_OUTPUT_CHARS, 20),
                duration_ms: report.duration_ms,
                modified_files: vec![],
            });
        }
        "git" => {
            if let Err(e) = ensure_git_workspace_root(&canon_wt) {
                return Ok(ToolExecutionOutput::err(
                    tool_name,
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ));
            }
            let action = req_str(canon_args, "action")?;
            match action {
                "status" => {
                    let out = run_git_sync(&canon_wt, &["status", "--short", "--branch"])?;
                    Ok((
                        if out.trim().is_empty() {
                            "Working tree clean.".to_string()
                        } else {
                            out
                        },
                        vec![],
                    ))
                }
                "diff" => {
                    let staged = canon_args
                        .get("staged")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let path = opt_str(canon_args, "path");
                    let base_ref = opt_str(canon_args, "base_ref");
                    let mut args: Vec<&str> = vec!["diff", "--no-color"];
                    if staged {
                        args.push("--cached");
                    }
                    if let Some(r) = base_ref {
                        if r.starts_with('-') {
                            return Ok(ToolExecutionOutput::err(
                                tool_name,
                                "base_ref cannot start with '-'",
                                started.elapsed().as_millis() as u64,
                            ));
                        }
                        args.push(r);
                    }
                    if let Some(p) = path {
                        let _ = resolve_confined_relative_path(&canon_wt, p)?;
                        args.push("--");
                        args.push(p);
                    }
                    let out = run_git_sync(&canon_wt, &args)?;
                    Ok((
                        if out.trim().is_empty() {
                            "(no diff)".to_string()
                        } else {
                            out
                        },
                        vec![],
                    ))
                }
                "show" => {
                    let rev = req_str(canon_args, "rev")?;
                    if rev.starts_with('-') {
                        return Ok(ToolExecutionOutput::err(
                            tool_name,
                            "rev cannot start with '-'",
                            started.elapsed().as_millis() as u64,
                        ));
                    }
                    let stat_only = canon_args
                        .get("stat_only")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let args: Vec<&str> = if stat_only {
                        vec!["show", "--no-color", "--stat", rev]
                    } else {
                        vec!["show", "--no-color", "--stat", "--patch", rev]
                    };
                    let out = run_git_sync(&canon_wt, &args)?;
                    Ok((out, vec![]))
                }
                "log" => {
                    let limit = opt_usize(canon_args, "limit").unwrap_or(15).clamp(1, 50);
                    let limit_arg = format!("-n{limit}");
                    let path = opt_str(canon_args, "path");
                    let mut args: Vec<&str> = vec![
                        "log",
                        &limit_arg,
                        "--pretty=format:%h %ad %an | %s",
                        "--date=short",
                    ];
                    if let Some(p) = path {
                        let _ = resolve_confined_relative_path(&canon_wt, p)?;
                        args.push("--");
                        args.push(p);
                    }
                    let out = run_git_sync(&canon_wt, &args)?;
                    Ok((out, vec![]))
                }
                "blame" => {
                    let path = req_str(canon_args, "path")?;
                    let _ = resolve_confined_relative_path(&canon_wt, path)?;
                    let start = opt_usize(canon_args, "start_line").unwrap_or(1).max(1);
                    let end = opt_usize(canon_args, "end_line")
                        .unwrap_or(start + 60)
                        .max(start);
                    let range = format!("{start},{end}");
                    let out =
                        run_git_sync(&canon_wt, &["blame", "-L", &range, "--date=short", path])?;
                    Ok((out, vec![]))
                }
                other => Err(SymphonyError::Validation(format!(
                    "unsupported git action '{other}'; use status, diff, show, log, or blame"
                ))),
            }
        }
        other => {
            return Ok(ToolExecutionOutput::err(
                other,
                format!("unknown built-in exec tool '{other}'"),
                started.elapsed().as_millis() as u64,
            ));
        }
    };

    let elapsed = started.elapsed().as_millis() as u64;
    match res {
        Ok((output, modified_files)) => Ok(ToolExecutionOutput::ok_with_files(
            tool_name,
            output,
            elapsed,
            modified_files,
        )),
        Err(e) => Ok(ToolExecutionOutput::err(tool_name, e.to_string(), elapsed)),
    }
}

fn with_default_action(canonical: &str, action: &str, arguments: &Value) -> (String, Value) {
    let mut obj = arguments.as_object().cloned().unwrap_or_default();
    obj.entry("action".to_string())
        .or_insert_with(|| Value::String(action.to_string()));
    (canonical.to_string(), Value::Object(obj))
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            SymphonyError::Validation(format!("missing required string parameter '{key}'"))
        })
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn opt_usize(args: &Value, key: &str) -> Option<usize> {
    args.get(key).and_then(Value::as_u64).map(|v| v as usize)
}

fn format_verification_report(
    report: &crate::runner::VerificationReport,
    compact_verification_noise: bool,
) -> String {
    let mut out = format!("{}\n", report.summary);
    let stdout = compact_command_stream(&report.stdout, report.passed, compact_verification_noise);
    if !stdout.trim().is_empty() {
        out.push_str("\n--- stdout ---\n");
        out.push_str(stdout.trim());
        out.push('\n');
    }
    let stderr = compact_command_stream(&report.stderr, report.passed, compact_verification_noise);
    if !stderr.trim().is_empty() {
        out.push_str("\n--- stderr ---\n");
        out.push_str(stderr.trim());
        out.push('\n');
    }
    out
}

/// Detects a standard linter/typecheck command for the workspace.
pub fn detect_default_linter_command(repo_root: &Path) -> Option<String> {
    if repo_root.join("Cargo.toml").is_file() {
        return Some("cargo clippy --all-targets -- -D warnings".to_string());
    }
    if repo_root.join("package.json").is_file() {
        if let Ok(raw) = std::fs::read_to_string(repo_root.join("package.json")) {
            if raw.contains("\"lint\"") {
                return Some("npm run lint".to_string());
            }
            if raw.contains("\"typecheck\"") {
                return Some("npm run typecheck".to_string());
            }
        }
        if repo_root.join("tsconfig.json").is_file() {
            return Some("npx tsc --noEmit".to_string());
        }
    }
    if repo_root.join("pyproject.toml").is_file() || repo_root.join("ruff.toml").is_file() {
        return Some("ruff check .".to_string());
    }
    if repo_root.join("go.mod").is_file() {
        return Some("go vet ./...".to_string());
    }
    if repo_root.join("build.gradle.kts").is_file() || repo_root.join("build.gradle").is_file() {
        if repo_root.join("gradlew").is_file() {
            return Some("./gradlew check".to_string());
        }
        return Some("gradle check".to_string());
    }
    if repo_root.join("pom.xml").is_file() {
        if repo_root.join("mvnw").is_file() {
            return Some("./mvnw test-compile".to_string());
        }
        return Some("mvn test-compile".to_string());
    }
    if repo_root.join("Package.swift").is_file() {
        return Some("swift build".to_string());
    }
    if crate::runner::dir_has_file_extension(repo_root, ".sln")
        || crate::runner::dir_has_file_extension(repo_root, ".csproj")
    {
        return Some("dotnet build --nologo".to_string());
    }
    if repo_root.join("CMakeLists.txt").is_file() && repo_root.join("build").is_dir() {
        return Some("cmake --build build".to_string());
    }
    None
}

fn tool_list_dir(canon_wt: &Path, rel: &str, max_depth: usize) -> Result<String> {
    let target = if rel == "." || rel.is_empty() {
        canon_wt.to_path_buf()
    } else {
        resolve_confined_relative_path(canon_wt, rel)?
    };
    if !target.is_dir() {
        return Err(SymphonyError::NotFound(format!(
            "directory '{rel}' not found"
        )));
    }

    let mut lines = Vec::new();
    collect_dir_entries(canon_wt, &target, 0, max_depth, &mut lines, 200)?;
    if lines.is_empty() {
        Ok("(empty directory)".to_string())
    } else {
        Ok(lines.join("\n"))
    }
}

fn collect_dir_entries(
    root: &Path,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<String>,
    limit: usize,
) -> Result<()> {
    if depth >= max_depth || out.len() >= limit {
        return Ok(());
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());

    let indent = "  ".repeat(depth);
    for entry in entries {
        if out.len() >= limit {
            out.push("...(limit reached)...".to_string());
            break;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel.is_empty() || should_skip_repo_path(&rel) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let meta = entry.metadata()?;
        if meta.is_dir() {
            out.push(format!("{indent}{name}/"));
            collect_dir_entries(root, &path, depth + 1, max_depth, out, limit)?;
        } else {
            out.push(format!("{indent}{name} ({} B)", meta.len()));
        }
    }
    Ok(())
}

fn is_git_workspace_root(canon_wt: &Path) -> bool {
    crate::find_workspace_git_root(canon_wt).is_some()
}

fn ensure_git_workspace_root(canon_wt: &Path) -> Result<()> {
    if is_git_workspace_root(canon_wt) {
        Ok(())
    } else {
        Err(SymphonyError::Validation(
            "this workspace is not a Git repository root; git tools are disabled to prevent accessing parent repositories".into(),
        ))
    }
}

fn collect_workspace_files(canon_wt: &Path) -> Result<Vec<String>> {
    if is_git_workspace_root(canon_wt) {
        if let Ok(tracked) = run_git_sync(
            canon_wt,
            &["ls-files", "--cached", "--others", "--exclude-standard"],
        ) {
            return Ok(tracked
                .lines()
                .map(str::trim)
                .filter(|p| !p.is_empty() && !should_skip_repo_path(p))
                .map(ToString::to_string)
                .collect());
        }
    }
    let mut files = Vec::new();
    collect_files_recursive(canon_wt, canon_wt, &mut files, 10_000)?;
    files.sort();
    Ok(files)
}

fn collect_files_recursive(
    root: &Path,
    dir: &Path,
    out: &mut Vec<String>,
    limit: usize,
) -> Result<()> {
    if out.len() >= limit {
        return Ok(());
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= limit {
            break;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() || should_skip_repo_path(&rel_str) {
            continue;
        }
        if file_type.is_dir() {
            collect_files_recursive(root, &path, out, limit)?;
        } else if file_type.is_file() {
            out.push(rel_str);
        }
    }
    Ok(())
}

fn tool_find_files(canon_wt: &Path, pattern: &str, max_results: usize) -> Result<String> {
    let files = collect_workspace_files(canon_wt)?;
    let pat_lower = pattern.to_ascii_lowercase();
    let matches: Vec<&str> = files
        .iter()
        .map(String::as_str)
        .filter(|p| {
            if pat_lower.is_empty() {
                true
            } else {
                simple_glob_match(&pat_lower, &p.to_ascii_lowercase())
                    || p.to_ascii_lowercase().contains(&pat_lower)
            }
        })
        .take(max_results)
        .collect();

    if matches.is_empty() {
        Ok(format!("No files matched pattern '{pattern}'."))
    } else {
        Ok(matches.join("\n"))
    }
}

fn simple_glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn format_numbered_text_file(
    path: &str,
    raw: &[u8],
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<String> {
    if raw.iter().take(2048).any(|&b| b == 0) {
        return Err(SymphonyError::Validation(format!(
            "file '{path}' appears to be binary"
        )));
    }
    let text = String::from_utf8_lossy(raw);
    let all_lines: Vec<&str> = text.lines().collect();
    let total = all_lines.len();
    let start = start_line.unwrap_or(1).max(1);
    let end = end_line
        .unwrap_or((start + 399).min(total.max(1)))
        .min(total)
        .max(start.saturating_sub(1));

    let mut out = format!("File: {path} (lines {start}-{end} of {total})\n");
    if start <= total {
        for (idx, line) in all_lines[(start - 1)..end].iter().enumerate() {
            out.push_str(&format!("{:>5} | {}\n", start + idx, line));
        }
    }
    Ok(out)
}

async fn execute_saf_tool(
    tree_uri: &str,
    tool_name: &str,
    canon_name: &str,
    canon_args: &Value,
    started: Instant,
) -> Result<ToolExecutionOutput> {
    let Some(provider) = saf_workspace_provider() else {
        return Ok(ToolExecutionOutput::err(
            tool_name,
            "Android scoped folder access is unavailable on this host.",
            started.elapsed().as_millis() as u64,
        ));
    };

    let uri = tree_uri.to_string();
    let res: Result<(String, Vec<String>)> = match canon_name {
        "files" => {
            let action = req_str(canon_args, "action")?;
            match action {
                "list" => {
                    let rel = opt_str(canon_args, "path").unwrap_or(".").to_string();
                    let max_depth = opt_usize(canon_args, "max_depth").unwrap_or(2).clamp(1, 5);
                    tokio::task::spawn_blocking(move || provider.list_dir(&uri, &rel, max_depth))
                        .await
                        .map_err(|e| {
                            SymphonyError::Validation(format!("SAF list_dir join failed: {e}"))
                        })?
                        .map(|s| (s, vec![]))
                }
                "find" => {
                    let pattern = opt_str(canon_args, "pattern").unwrap_or("").to_string();
                    let max_results = opt_usize(canon_args, "max_results")
                        .unwrap_or(80)
                        .clamp(1, 300);
                    tokio::task::spawn_blocking(move || {
                        provider.find_files(&uri, &pattern, max_results)
                    })
                    .await
                    .map_err(|e| {
                        SymphonyError::Validation(format!("SAF find_files join failed: {e}"))
                    })?
                    .map(|s| (s, vec![]))
                }
                "grep" => {
                    let query = req_str(canon_args, "query")?.to_string();
                    let path_filter = opt_str(canon_args, "path").map(str::to_string);
                    let file_glob = opt_str(canon_args, "file_glob").map(str::to_string);
                    let context_lines = opt_usize(canon_args, "context_lines")
                        .unwrap_or(0)
                        .clamp(0, 5);
                    let case_sensitive = canon_args
                        .get("case_sensitive")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let max_matches = opt_usize(canon_args, "max_matches")
                        .unwrap_or(50)
                        .clamp(1, 200);
                    tokio::task::spawn_blocking(move || {
                        provider.grep_search(
                            &uri,
                            &query,
                            path_filter.as_deref(),
                            file_glob.as_deref(),
                            context_lines,
                            case_sensitive,
                            max_matches,
                        )
                    })
                    .await
                    .map_err(|e| {
                        SymphonyError::Validation(format!("SAF grep_search join failed: {e}"))
                    })?
                    .map(|s| (s, vec![]))
                }
                other => Err(SymphonyError::Validation(format!(
                    "unsupported files action '{other}'; use list, find, or grep"
                ))),
            }
        }
        "file" => {
            let action = req_str(canon_args, "action")?;
            match action {
                "read" => {
                    let path = req_str(canon_args, "path")?.to_string();
                    let start_line = opt_usize(canon_args, "start_line");
                    let end_line = opt_usize(canon_args, "end_line");
                    let path_for_read = path.clone();
                    let raw = tokio::task::spawn_blocking(move || {
                        provider.read_file_bytes(&uri, &path_for_read, MAX_SAF_READ_BYTES)
                    })
                    .await
                    .map_err(|e| {
                        SymphonyError::Validation(format!("SAF read_file join failed: {e}"))
                    })??;
                    format_numbered_text_file(&path, &raw, start_line, end_line)
                        .map(|s| (s, vec![]))
                }
                "write" => {
                    let path = req_str(canon_args, "path")?.to_string();
                    let content = canon_args
                        .get("content")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            SymphonyError::Validation(
                                "missing required string parameter 'content'".into(),
                            )
                        })?;
                    let bytes = content.as_bytes().to_vec();
                    if bytes.len() > MAX_SAF_WRITE_BYTES {
                        Err(SymphonyError::Validation(format!(
                            "file write exceeds Android SAF limit of {MAX_SAF_WRITE_BYTES} bytes"
                        )))
                    } else {
                        let byte_len = bytes.len();
                        let path_for_write = path.clone();
                        tokio::task::spawn_blocking(move || {
                            provider.write_file_bytes(&uri, &path_for_write, &bytes)
                        })
                        .await
                        .map_err(|e| {
                            SymphonyError::Validation(format!("SAF write_file join failed: {e}"))
                        })??;
                        Ok((format!("Wrote {byte_len} bytes to `{path}`."), vec![path]))
                    }
                }
                "edit" => {
                    let path = req_str(canon_args, "path")?.to_string();
                    let mut edits: Vec<(String, String)> = Vec::new();
                    if let Some(arr) = canon_args.get("edits").and_then(Value::as_array) {
                        for item in arr {
                            let search = item
                                .get("target")
                                .or_else(|| item.get("search"))
                                .and_then(Value::as_str)
                                .ok_or_else(|| {
                                    SymphonyError::Validation(
                                        "each edit requires a 'target' string".into(),
                                    )
                                })?;
                            let replace = item
                                .get("replacement")
                                .or_else(|| item.get("replace"))
                                .and_then(Value::as_str)
                                .ok_or_else(|| {
                                    SymphonyError::Validation(
                                        "each edit requires a 'replacement' string".into(),
                                    )
                                })?;
                            edits.push((search.to_string(), replace.to_string()));
                        }
                    } else {
                        let search = canon_args
                            .get("target")
                            .or_else(|| canon_args.get("search"))
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                SymphonyError::Validation(
                                    "file (action='edit') requires 'target' (or 'edits' array)"
                                        .into(),
                                )
                            })?;
                        let replace = canon_args
                            .get("replacement")
                            .or_else(|| canon_args.get("replace"))
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                SymphonyError::Validation(
                                    "file (action='edit') requires 'replacement'".into(),
                                )
                            })?;
                        edits.push((search.to_string(), replace.to_string()));
                    }

                    if edits.is_empty() {
                        Err(SymphonyError::Validation(
                            "file (action='edit') requires at least one edit".into(),
                        ))
                    } else {
                        let uri_read = uri.clone();
                        let path_read = path.clone();
                        let provider_read = provider.clone();
                        let raw = tokio::task::spawn_blocking(move || {
                            provider_read.read_file_bytes(&uri_read, &path_read, MAX_SAF_READ_BYTES)
                        })
                        .await
                        .map_err(|e| {
                            SymphonyError::Validation(format!("SAF edit read join failed: {e}"))
                        })??;

                        let mut text = String::from_utf8(raw).map_err(|_| {
                            SymphonyError::Validation(format!(
                                "cannot edit non-UTF-8 binary file '{path}'"
                            ))
                        })?;
                        let edit_count = edits.len();
                        for (search, replace) in edits {
                            if search.is_empty() {
                                return Ok(ToolExecutionOutput::err(
                                    tool_name,
                                    "edit target cannot be empty",
                                    started.elapsed().as_millis() as u64,
                                ));
                            }
                            if !text.contains(&search) {
                                return Ok(ToolExecutionOutput::err(
                                    tool_name,
                                    format!("edit target not found in '{path}'"),
                                    started.elapsed().as_millis() as u64,
                                ));
                            }
                            text = text.replacen(&search, &replace, 1);
                        }

                        let updated = text.into_bytes();
                        if updated.len() > MAX_SAF_WRITE_BYTES {
                            Err(SymphonyError::Validation(format!(
                                "edited file exceeds Android SAF limit of {MAX_SAF_WRITE_BYTES} bytes"
                            )))
                        } else {
                            let path_write = path.clone();
                            tokio::task::spawn_blocking(move || {
                                provider.write_file_bytes(&uri, &path_write, &updated)
                            })
                            .await
                            .map_err(|e| {
                                SymphonyError::Validation(format!(
                                    "SAF edit write join failed: {e}"
                                ))
                            })??;
                            Ok((
                                format!("Applied {edit_count} surgical edit(s) to `{path}`."),
                                vec![path],
                            ))
                        }
                    }
                }
                "delete" => {
                    let path = req_str(canon_args, "path")?.to_string();
                    let path_for_del = path.clone();
                    tokio::task::spawn_blocking(move || provider.delete_file(&uri, &path_for_del))
                        .await
                        .map_err(|e| {
                            SymphonyError::Validation(format!("SAF delete_file join failed: {e}"))
                        })??;
                    Ok((format!("Deleted `{path}`."), vec![path]))
                }
                "move" => {
                    let src = req_str(canon_args, "path")?.to_string();
                    let dest = req_str(canon_args, "dest_path")?.to_string();
                    let src_for_move = src.clone();
                    let dest_for_move = dest.clone();
                    tokio::task::spawn_blocking(move || {
                        provider.move_file(&uri, &src_for_move, &dest_for_move)
                    })
                    .await
                    .map_err(|e| {
                        SymphonyError::Validation(format!("SAF move_file join failed: {e}"))
                    })??;
                    Ok((format!("Moved `{src}` to `{dest}`."), vec![src, dest]))
                }
                other => Err(SymphonyError::Validation(format!(
                    "unsupported file action '{other}'; use read, write, edit, delete, or move"
                ))),
            }
        }
        "git" => {
            return Ok(ToolExecutionOutput::err(
                tool_name,
                "Git tools are unavailable for Android scoped folder workspaces.",
                started.elapsed().as_millis() as u64,
            ));
        }
        "run_shell" => {
            return Ok(ToolExecutionOutput::err(
                tool_name,
                "Shell commands are unavailable for Android scoped folder workspaces.",
                started.elapsed().as_millis() as u64,
            ));
        }
        other => {
            return Ok(ToolExecutionOutput::err(
                tool_name,
                format!("Tool '{other}' is unavailable for Android scoped folder workspaces."),
                started.elapsed().as_millis() as u64,
            ));
        }
    };

    let elapsed = started.elapsed().as_millis() as u64;
    match res {
        Ok((output, modified_files)) => Ok(ToolExecutionOutput::ok_with_files(
            tool_name,
            output,
            elapsed,
            modified_files,
        )),
        Err(err) => Ok(ToolExecutionOutput::err(
            tool_name,
            err.to_string(),
            elapsed,
        )),
    }
}

fn tool_read_file_range(
    canon_wt: &Path,
    path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<String> {
    let full = resolve_confined_relative_path(canon_wt, path)?;
    if !full.is_file() {
        return Err(SymphonyError::NotFound(format!(
            "file '{path}' does not exist"
        )));
    }
    let raw = std::fs::read(&full)?;
    format_numbered_text_file(path, &raw, start_line, end_line)
}

struct GrepSink<'a> {
    rel_path: String,
    results: &'a mut Vec<String>,
    match_count: &'a mut usize,
    max_matches: usize,
    line_cap: usize,
}

impl Sink for GrepSink<'_> {
    type Error = std::io::Error;

    fn matched(
        &mut self,
        _searcher: &Searcher,
        mat: &SinkMatch<'_>,
    ) -> std::result::Result<bool, Self::Error> {
        let base_line = mat.line_number().unwrap_or(1);
        let raw = trim_line_ending(mat.bytes());
        let text = String::from_utf8_lossy(raw);
        for (offset, line) in text.split('\n').enumerate() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let formatted = format!("{}:{}:{}", self.rel_path, base_line + offset as u64, line);
            self.results
                .push(cap_grep_line(&formatted, MAX_GREP_LINE_CHARS));
            if self.results.len() >= self.line_cap {
                break;
            }
        }
        *self.match_count += 1;
        Ok(*self.match_count < self.max_matches && self.results.len() < self.line_cap)
    }

    fn context(
        &mut self,
        _searcher: &Searcher,
        ctx: &SinkContext<'_>,
    ) -> std::result::Result<bool, Self::Error> {
        if self.results.len() >= self.line_cap {
            return Ok(false);
        }
        let line_num = ctx.line_number().unwrap_or(1);
        let raw = trim_line_ending(ctx.bytes());
        let text = String::from_utf8_lossy(raw);
        let formatted = format!("{}-{}-{}", self.rel_path, line_num, text);
        self.results
            .push(cap_grep_line(&formatted, MAX_GREP_LINE_CHARS));
        Ok(self.results.len() < self.line_cap)
    }

    fn context_break(&mut self, _searcher: &Searcher) -> std::result::Result<bool, Self::Error> {
        if self.results.len() < self.line_cap {
            self.results.push("--".to_string());
        }
        Ok(self.results.len() < self.line_cap)
    }
}

fn trim_line_ending(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

async fn tool_grep_search(
    canon_wt: &Path,
    query: &str,
    path_filter: Option<&str>,
    file_glob: Option<&str>,
    context_lines: usize,
    case_sensitive: bool,
    max_matches: usize,
) -> Result<String> {
    let search_root = match path_filter {
        Some(pf) => resolve_confined_relative_path(canon_wt, pf)?,
        None => canon_wt.to_path_buf(),
    };
    let canon_wt = canon_wt.to_path_buf();
    let query_owned = query.to_string();
    let file_glob_owned = file_glob.map(str::to_string);

    tokio::task::spawn_blocking(move || {
        tool_grep_search_sync(
            &canon_wt,
            &search_root,
            &query_owned,
            file_glob_owned.as_deref(),
            context_lines,
            case_sensitive,
            max_matches,
        )
    })
    .await
    .map_err(|e| SymphonyError::Validation(format!("grep search task failed: {e}")))?
}

fn tool_grep_search_sync(
    canon_wt: &Path,
    search_root: &Path,
    query: &str,
    file_glob: Option<&str>,
    context_lines: usize,
    case_sensitive: bool,
    max_matches: usize,
) -> Result<String> {
    if !search_root.exists() {
        return Ok(format!("No matches for '{query}'."));
    }

    // Prefer regex matching; fall back to literal fixed-string matching if the query isn't valid regex syntax.
    let matcher = RegexMatcherBuilder::new()
        .case_insensitive(!case_sensitive)
        .build(query)
        .or_else(|_| {
            RegexMatcherBuilder::new()
                .case_insensitive(!case_sensitive)
                .fixed_strings(true)
                .build(query)
        })
        .map_err(|e| SymphonyError::Validation(format!("invalid grep query '{query}': {e}")))?;

    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .line_number(true)
        .before_context(context_lines)
        .after_context(context_lines)
        .build();

    let line_cap = max_matches.saturating_mul(context_lines.saturating_mul(2).saturating_add(1));
    let mut results = Vec::new();
    let mut match_count = 0usize;

    if search_root.is_file() {
        let rel = search_root
            .strip_prefix(canon_wt)
            .unwrap_or(search_root)
            .to_string_lossy()
            .replace('\\', "/");
        if let Some(glob) = file_glob {
            let mut overrides = OverrideBuilder::new(canon_wt);
            overrides.add(glob).map_err(|e| {
                SymphonyError::Validation(format!("invalid file_glob '{glob}': {e}"))
            })?;
            let built = overrides.build().map_err(|e| {
                SymphonyError::Validation(format!("invalid file_glob '{glob}': {e}"))
            })?;
            if !built.matched(search_root, false).is_whitelist() {
                return Ok(format!("No matches for '{query}'."));
            }
        }
        let mut sink = GrepSink {
            rel_path: rel,
            results: &mut results,
            match_count: &mut match_count,
            max_matches,
            line_cap,
        };
        let _ = searcher.search_path(&matcher, search_root, &mut sink);
    } else {
        let mut builder = WalkBuilder::new(search_root);
        builder
            .standard_filters(true)
            .parents(is_git_workspace_root(canon_wt))
            .follow_links(false)
            .sort_by_file_path(|a, b| a.cmp(b));

        if let Some(glob) = file_glob {
            let mut overrides = OverrideBuilder::new(search_root);
            overrides.add(glob).map_err(|e| {
                SymphonyError::Validation(format!("invalid file_glob '{glob}': {e}"))
            })?;
            let built = overrides.build().map_err(|e| {
                SymphonyError::Validation(format!("invalid file_glob '{glob}': {e}"))
            })?;
            builder.overrides(built);
        }

        for entry in builder.build().flatten() {
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let path = entry.path();
            let Ok(rel_path) = path.strip_prefix(canon_wt) else {
                continue;
            };
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            if rel.is_empty() || should_skip_repo_path(&rel) {
                continue;
            }
            let mut sink = GrepSink {
                rel_path: rel,
                results: &mut results,
                match_count: &mut match_count,
                max_matches,
                line_cap,
            };
            let _ = searcher.search_path(&matcher, path, &mut sink);
            if match_count >= max_matches || results.len() >= line_cap {
                break;
            }
        }
    }

    if results.is_empty() {
        Ok(format!("No matches for '{query}'."))
    } else {
        Ok(results.join("\n"))
    }
}

fn tool_edit_file(
    host_manifest: &CapabilityManifest,
    canon_wt: &Path,
    arguments: &Value,
) -> Result<(String, Vec<String>)> {
    let path = req_str(arguments, "path")?;
    let mut specs = Vec::new();

    if let Some(edits) = arguments.get("edits").and_then(Value::as_array) {
        for item in edits {
            let search = item
                .get("target")
                .or_else(|| item.get("search"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    SymphonyError::Validation("each edit requires a 'target' string".into())
                })?;
            let replace = item
                .get("replacement")
                .or_else(|| item.get("replace"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    SymphonyError::Validation("each edit requires a 'replacement' string".into())
                })?;
            specs.push(FileChangeSpec::SearchReplace {
                path: path.to_string(),
                search: search.to_string(),
                replace: replace.to_string(),
            });
        }
    } else {
        let search = arguments
            .get("target")
            .or_else(|| arguments.get("search"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                SymphonyError::Validation(
                    "file (action='edit') requires 'target' (or 'edits' array)".into(),
                )
            })?;
        let replace = arguments
            .get("replacement")
            .or_else(|| arguments.get("replace"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                SymphonyError::Validation("file (action='edit') requires 'replacement'".into())
            })?;
        specs.push(FileChangeSpec::SearchReplace {
            path: path.to_string(),
            search: search.to_string(),
            replace: replace.to_string(),
        });
    }

    let applied = apply_file_changes(host_manifest, canon_wt, &specs)?;
    Ok((
        format!(
            "Applied {} surgical edit(s) to `{}`.",
            applied.applied_ops_count, path
        ),
        applied.modified_files,
    ))
}

async fn tool_web_search(query: &str, max_results: usize) -> Result<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("SymphonyAgent/0.1")
        .build()
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    // 1. Prefer user-configured self-hosted SearXNG JSON API if set.
    if let Ok(base) = std::env::var("SYMPHONY_SEARXNG_URL") {
        let base = base.trim().trim_end_matches('/');
        if !base.is_empty() {
            let resp = client
                .get(format!("{base}/search"))
                .query(&[("q", query), ("format", "json")])
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("SearXNG search failed: {e}")))?;
            if resp.status().is_success() {
                let v: Value = resp
                    .json()
                    .await
                    .map_err(|e| SymphonyError::Network(e.to_string()))?;
                if let Some(arr) = v.get("results").and_then(Value::as_array) {
                    let mut out = Vec::new();
                    for item in arr.iter().take(max_results) {
                        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
                        let url = item.get("url").and_then(Value::as_str).unwrap_or("");
                        let content = item.get("content").and_then(Value::as_str).unwrap_or("");
                        if !title.is_empty() {
                            out.push(format!(
                                "{}. {}\n   URL: {}\n   {}",
                                out.len() + 1,
                                title,
                                url,
                                content
                            ));
                        }
                    }
                    if !out.is_empty() {
                        return Ok(out.join("\n\n"));
                    }
                }
            }
        }
    }

    // 2. Next prefer Brave Search API if an API key is configured.
    if let Ok(api_key) = std::env::var("SYMPHONY_BRAVE_API_KEY") {
        let api_key = api_key.trim();
        if !api_key.is_empty() {
            let resp = client
                .get("https://api.search.brave.com/res/v1/web/search")
                .header("X-Subscription-Token", api_key)
                .header("Accept", "application/json")
                .query(&[("q", query), ("count", &max_results.to_string())])
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("Brave search failed: {e}")))?;
            if resp.status().is_success() {
                let v: Value = resp
                    .json()
                    .await
                    .map_err(|e| SymphonyError::Network(e.to_string()))?;
                if let Some(arr) = v.pointer("/web/results").and_then(Value::as_array) {
                    let mut out = Vec::new();
                    for item in arr.iter().take(max_results) {
                        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
                        let url = item.get("url").and_then(Value::as_str).unwrap_or("");
                        let desc = item
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !title.is_empty() {
                            out.push(format!(
                                "{}. {}\n   URL: {}\n   {}",
                                out.len() + 1,
                                title,
                                url,
                                desc
                            ));
                        }
                    }
                    if !out.is_empty() {
                        return Ok(out.join("\n\n"));
                    }
                }
            }
        }
    }

    // 3. Fallback: DuckDuckGo HTML endpoint.
    let resp = client
        .get("https://html.duckduckgo.com/html/")
        .query(&[("q", query)])
        .send()
        .await
        .map_err(|e| SymphonyError::Network(format!("web_search request failed: {e}")))?;

    if !resp.status().is_success() {
        return Err(SymphonyError::Network(format!(
            "web_search returned HTTP {} (tip: configure SYMPHONY_SEARXNG_URL or SYMPHONY_BRAVE_API_KEY for reliable search)",
            resp.status()
        )));
    }
    let html = resp
        .text()
        .await
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    let mut results = Vec::new();
    let mut cursor = html.as_str();
    while results.len() < max_results {
        let Some(pos) = cursor.find("class=\"result__a\"") else {
            break;
        };
        let slice = &cursor[pos..];
        let href = extract_attr(slice, "href").unwrap_or_default();
        let title = slice
            .find('>')
            .and_then(|s| {
                slice[s + 1..]
                    .find("</a>")
                    .map(|e| strip_html_tags(&slice[s + 1..s + 1 + e]))
            })
            .unwrap_or_default();
        let snippet = slice
            .find("class=\"result__snippet\"")
            .and_then(|s| {
                let sub = &slice[s..];
                sub.find('>').and_then(|gt| {
                    sub[gt + 1..]
                        .find("</a>")
                        .or_else(|| sub[gt + 1..].find("</div>"))
                        .map(|e| strip_html_tags(&sub[gt + 1..gt + 1 + e]))
                })
            })
            .unwrap_or_default();

        if !title.is_empty() {
            results.push(format!(
                "{}. {}\n   URL: {}\n   {}",
                results.len() + 1,
                title,
                href,
                snippet
            ));
        }
        cursor = &slice[17..];
    }

    if results.is_empty() {
        Ok(format!(
            "No web search results extracted for '{query}' (DuckDuckGo may have rate-limited this request; set SYMPHONY_SEARXNG_URL or SYMPHONY_BRAVE_API_KEY for reliable search)."
        ))
    } else {
        Ok(results.join("\n\n"))
    }
}

fn is_forbidden_ssrf_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                // CGNAT 100.64.0.0/10 (Tailscale / carrier-grade NAT)
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || ((v6.segments()[0] & 0xfe00) == 0xfc00) // Unique local fc00::/7
                || ((v6.segments()[0] & 0xffc0) == 0xfe80) // Link-local fe80::/10
                || v6.to_ipv4_mapped().is_some_and(|v4| is_forbidden_ssrf_ip(std::net::IpAddr::V4(v4)))
        }
    }
}

pub(crate) async fn validate_public_http_url(url: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|e| SymphonyError::Validation(format!("invalid URL '{url}': {e}")))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(SymphonyError::Validation(
            "fetch_url only accepts http:// or https:// URLs".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| SymphonyError::Validation("URL is missing a host".into()))?;
    let host_lower = host.to_ascii_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
    {
        return Err(SymphonyError::Validation(format!(
            "fetch_url blocked private/local host '{host}'"
        )));
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        if is_forbidden_ssrf_ip(ip) {
            return Err(SymphonyError::Validation(format!(
                "fetch_url blocked private/loopback IP '{ip}'"
            )));
        }
    } else {
        let port = parsed.port_or_known_default().unwrap_or(80);
        if let Ok(addrs) = tokio::net::lookup_host((host, port)).await {
            for addr in addrs {
                if is_forbidden_ssrf_ip(addr.ip()) {
                    return Err(SymphonyError::Validation(format!(
                        "fetch_url blocked host '{host}' resolving to private/loopback IP '{}'",
                        addr.ip()
                    )));
                }
            }
        }
    }
    Ok(parsed)
}

async fn tool_fetch_url(url: &str, max_chars: usize) -> Result<String> {
    let parsed = validate_public_http_url(url).await?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("SymphonyAgent/0.1")
        .build()
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    let resp = client
        .get(parsed)
        .send()
        .await
        .map_err(|e| SymphonyError::Network(format!("fetch_url failed: {e}")))?;

    if !resp.status().is_success() {
        return Err(SymphonyError::Network(format!(
            "fetch_url returned HTTP {}",
            resp.status()
        )));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| SymphonyError::Network(e.to_string()))?;
    let capped = &bytes[..bytes.len().min(MAX_WEB_FETCH_BYTES)];
    let raw = String::from_utf8_lossy(capped);
    let cleaned = strip_html_tags(&raw);
    Ok(truncate_chars(&cleaned, max_chars))
}

fn extract_attr(fragment: &str, attr: &str) -> Option<String> {
    let pat = format!("{attr}=\"");
    let start = fragment.find(&pat)? + pat.len();
    let end = fragment[start..].find('"')?;
    Some(fragment[start..start + end].to_string())
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    let mut last_was_space = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                if !last_was_space {
                    out.push(' ');
                    last_was_space = true;
                }
            }
            _ if !in_tag => {
                if ch.is_whitespace() {
                    if !last_was_space {
                        out.push(if ch == '\n' { '\n' } else { ' ' });
                        last_was_space = true;
                    }
                } else {
                    out.push(ch);
                    last_was_space = false;
                }
            }
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::process::Command as StdCommand;
    use symphony_core::domain::{
        ComputeTelemetry, CpuArch, NodeId, NodeLifecycleState, OsFamily, PowerTelemetry,
        ThermalStatus,
    };

    fn test_manifest() -> CapabilityManifest {
        CapabilityManifest {
            node_id: NodeId::new("node_tool_test").unwrap(),
            display_name: "Tool Test Host".into(),
            os: OsFamily::Macos,
            arch: CpuArch::Arm64,
            state: NodeLifecycleState::IdleEligible,
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: None,
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
            compute: ComputeTelemetry {
                share_enabled: true,
                loaded_model: None,
                param_billions: 32,
                context_length: 32_768,
                bench_tok_per_sec: 30.0,
                free_mem_mb: 24_000,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: vec![NodeCapability::Inference, NodeCapability::CodeExec],
        }
    }

    #[tokio::test]
    async fn built_in_exec_tools_search_read_edit_and_git() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(
            repo.join("src/lib.rs"),
            "pub fn greet(name: &str) -> String {\n    format!(\"Hello, {name}\")\n}\n",
        )
        .unwrap();

        let git = |args: &[&str]| {
            assert!(StdCommand::new("git")
                .current_dir(&repo)
                .args(args)
                .status()
                .unwrap()
                .success());
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Symphony"]);
        git(&["config", "user.email", "symphony@local"]);
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);

        let m = test_manifest();

        let listed = execute_exec_tool(&m, &repo, &repo, "list_dir", &json!({}))
            .await
            .unwrap();
        assert!(listed.success && listed.output.contains("src/"));

        let listed_canon = execute_exec_tool(&m, &repo, &repo, "files", &json!({"action": "list"}))
            .await
            .unwrap();
        assert!(listed_canon.success && listed_canon.output.contains("src/"));

        let found = execute_exec_tool(&m, &repo, &repo, "find_files", &json!({"pattern": "*.rs"}))
            .await
            .unwrap();
        assert!(found.success && found.output.contains("src/lib.rs"));

        let found_canon = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "files",
            &json!({"action": "find", "pattern": "*.rs"}),
        )
        .await
        .unwrap();
        assert!(found_canon.success && found_canon.output.contains("src/lib.rs"));

        // Verify file(action="write") preserves leading/trailing whitespace and supports empty files.
        let empty_write = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "file",
            &json!({"action": "write", "path": "src/.gitkeep", "content": ""}),
        )
        .await
        .unwrap();
        assert!(
            empty_write.success,
            "empty file write failed: {}",
            empty_write.output
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("src/.gitkeep")).unwrap(),
            ""
        );

        let ws_content = "  indented\nline2\n\n";
        let ws_write = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "file",
            &json!({"action": "write", "path": "src/ws.txt", "content": ws_content}),
        )
        .await
        .unwrap();
        assert!(
            ws_write.success,
            "whitespace write failed: {}",
            ws_write.output
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("src/ws.txt")).unwrap(),
            ws_content
        );

        let read = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "read_file",
            &json!({"path": "src/lib.rs", "start_line": 1, "end_line": 2}),
        )
        .await
        .unwrap();
        assert!(read.success && read.output.contains("1 | pub fn greet"));

        let grep = execute_exec_tool(&m, &repo, &repo, "grep_search", &json!({"query": "Hello"}))
            .await
            .unwrap();
        assert!(grep.success && grep.output.contains("src/lib.rs:2:"));

        let grep_canon = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "files",
            &json!({"action": "grep", "query": "Hello"}),
        )
        .await
        .unwrap();
        assert!(grep_canon.success && grep_canon.output.contains("src/lib.rs:2:"));

        let edited = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "edit_file",
            &json!({
                "path": "src/lib.rs",
                "target": "Hello, {name}",
                "replacement": "Welcome, {name}!"
            }),
        )
        .await
        .unwrap();
        assert!(edited.success);
        assert_eq!(edited.modified_files, vec!["src/lib.rs".to_string()]);

        let diff = execute_exec_tool(&m, &repo, &repo, "git_read", &json!({"action": "diff"}))
            .await
            .unwrap();
        assert!(diff.success && diff.output.contains("+    format!(\"Welcome, {name}!\")"));

        let show = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "git_read",
            &json!({"action": "show", "rev": "HEAD", "stat_only": true}),
        )
        .await
        .unwrap();
        assert!(show.success && show.output.contains("init"));

        let status = execute_exec_tool(&m, &repo, &repo, "git_read", &json!({"action": "status"}))
            .await
            .unwrap();
        assert!(status.success && status.output.contains("src/lib.rs"));

        let ssrf = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "fetch_url",
            &json!({"url": "http://127.0.0.1:7331/api/v1/health"}),
        )
        .await
        .unwrap();
        assert!(!ssrf.success && ssrf.output.contains("blocked"));

        let ssrf_canon = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "web",
            &json!({"action": "fetch", "url": "http://127.0.0.1:7331/api/v1/health"}),
        )
        .await
        .unwrap();
        assert!(!ssrf_canon.success && ssrf_canon.output.contains("blocked"));
    }

    #[tokio::test]
    async fn subfolder_inside_git_repo_cannot_access_parent_repo_via_git_or_search() {
        let dir = tempfile::tempdir().unwrap();
        let parent_repo = dir.path().join("parent-repo");
        let subfolder = parent_repo.join("playground");
        std::fs::create_dir_all(&subfolder).unwrap();
        std::fs::write(parent_repo.join("secret.txt"), "TOP_SECRET_PARENT\n").unwrap();
        std::fs::write(subfolder.join("game.js"), "console.log('PLAYGROUND_OK');\n").unwrap();

        let git = |args: &[&str]| {
            assert!(StdCommand::new("git")
                .args(args)
                .current_dir(&parent_repo)
                .status()
                .unwrap()
                .success());
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Symphony"]);
        git(&["config", "user.email", "symphony@local"]);
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);

        let m = test_manifest();

        // File search & grep must work inside the subfolder and never see parent files
        let found = execute_exec_tool(
            &m,
            &subfolder,
            &subfolder,
            "find_files",
            &json!({"pattern": ""}),
        )
        .await
        .unwrap();
        assert!(
            found.success,
            "find_files should succeed in subfolder: {}",
            found.output
        );
        assert!(found.output.contains("game.js"));
        assert!(!found.output.contains("secret.txt"));

        let grep = execute_exec_tool(
            &m,
            &subfolder,
            &subfolder,
            "grep_search",
            &json!({"query": "PLAYGROUND_OK"}),
        )
        .await
        .unwrap();
        assert!(grep.success && grep.output.contains("game.js"));

        let parent_grep = execute_exec_tool(
            &m,
            &subfolder,
            &subfolder,
            "grep_search",
            &json!({"query": "TOP_SECRET_PARENT"}),
        )
        .await
        .unwrap();
        assert!(!parent_grep.output.contains("secret.txt"));

        // Git tools must be rejected so they cannot inspect or mutate the parent repo
        let status = execute_exec_tool(
            &m,
            &subfolder,
            &subfolder,
            "git_read",
            &json!({"action": "status"}),
        )
        .await
        .unwrap();
        assert!(!status.success && status.output.contains("not a Git repository root"));

        let diff = execute_exec_tool(
            &m,
            &subfolder,
            &subfolder,
            "git_read",
            &json!({"action": "diff"}),
        )
        .await
        .unwrap();
        assert!(!diff.success && diff.output.contains("not a Git repository root"));
    }

    #[tokio::test]
    async fn edit_file_batch_is_atomic_reports_failing_index_and_supports_unique_ws_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("game.js");
        let original = "var ENEMY_TYPES = {\n  chaser:   { r: 13, speed: 66 },\n  dart:     { r: 9,  speed: 150 },\n};\nvar mode = 'ready';\n";
        std::fs::write(&file_path, original).unwrap();
        let m = test_manifest();

        // 1. Failing batch (edit #1 matches, edit #2 fails) must NOT leave edit #1 on disk,
        //    and must report edit index + closest actual lines from the file.
        let fail_out = execute_exec_tool(
            &m,
            dir.path(),
            dir.path(),
            "edit_file",
            &json!({
                "path": "game.js",
                "edits": [
                    { "target": "var mode = 'ready';", "replacement": "var mode = 'playing';" },
                    { "target": "  tank: { r: 20, speed: 42 },", "replacement": "  tank: { r: 22, speed: 45 }," }
                ]
            }),
        )
        .await
        .unwrap();
        assert!(!fail_out.success);
        assert!(
            fail_out.output.contains("edit #2 of 2 failed"),
            "expected failing edit index, got: {}",
            fail_out.output
        );
        assert!(
            fail_out.output.contains("Closest lines in file:"),
            "expected closest-line hint, got: {}",
            fail_out.output
        );
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            original,
            "failed multi-edit batch must leave file untouched on disk"
        );

        // 2. Unique whitespace-collapsed fallback matches alignment drift (`chaser: {` vs `chaser:   {`).
        let ws_out = execute_exec_tool(
            &m,
            dir.path(),
            dir.path(),
            "edit_file",
            &json!({
                "path": "game.js",
                "target": "  chaser: { r: 13, speed: 66 },\n  dart: { r: 9, speed: 150 },",
                "replacement": "  chaser:   { r: 14, speed: 70 },\n  dart:     { r: 9,  speed: 150 },"
            }),
        )
        .await
        .unwrap();
        assert!(
            ws_out.success,
            "expected whitespace-normalized match to succeed, got: {}",
            ws_out.output
        );
        let updated = std::fs::read_to_string(&file_path).unwrap();
        assert!(updated.contains("r: 14, speed: 70"));
        assert!(updated.contains("var mode = 'ready';"));
    }

    #[tokio::test]
    async fn embedded_ripgrep_supports_regex_context_globs_gitignore_binary_and_literal_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::create_dir_all(repo.join("docs")).unwrap();
        std::fs::write(repo.join(".gitignore"), "ignored.log\n").unwrap();
        std::fs::write(repo.join("ignored.log"), "NEEDLE_IN_IGNORED\n").unwrap();
        std::fs::write(
            repo.join("src/main.rs"),
            "fn alpha() {}\nfn beta_42() {\n    let x = foo(bar[0]);\n}\nfn gamma() {}\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("docs/notes.md"),
            "alpha docs\nBETA_42 uppercase\n",
        )
        .unwrap();
        std::fs::write(repo.join("src/blob.bin"), b"\x00\x01beta_42\x00binary").unwrap();

        assert!(StdCommand::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());

        let m = test_manifest();

        // 1. Regex search + binary skipping + .gitignore skipping
        let regex_res = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "files",
            &json!({"action": "grep", "query": "beta_\\d+"}),
        )
        .await
        .unwrap();
        assert!(regex_res.success);
        assert!(regex_res.output.contains("src/main.rs:2:fn beta_42()"));
        assert!(regex_res.output.contains("docs/notes.md:2:BETA_42"));
        assert!(!regex_res.output.contains("blob.bin"));

        let ignored_res = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "files",
            &json!({"action": "grep", "query": "NEEDLE_IN_IGNORED"}),
        )
        .await
        .unwrap();
        assert!(ignored_res.success);
        assert!(ignored_res.output.contains("No matches"));

        // 2. Case-sensitive search
        let case_res = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "files",
            &json!({"action": "grep", "query": "beta_42", "case_sensitive": true}),
        )
        .await
        .unwrap();
        assert!(case_res.success);
        assert!(case_res.output.contains("src/main.rs:2:"));
        assert!(!case_res.output.contains("docs/notes.md"));

        // 3. file_glob filter
        let glob_res = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "files",
            &json!({"action": "grep", "query": "alpha", "file_glob": "*.rs"}),
        )
        .await
        .unwrap();
        assert!(glob_res.success);
        assert!(glob_res.output.contains("src/main.rs:1:"));
        assert!(!glob_res.output.contains("docs/notes.md"));

        // 4. Single-file path filter + context_lines
        let ctx_res = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "files",
            &json!({
                "action": "grep",
                "query": "beta_42",
                "path": "src/main.rs",
                "context_lines": 1
            }),
        )
        .await
        .unwrap();
        assert!(ctx_res.success);
        assert!(ctx_res.output.contains("src/main.rs-1-fn alpha() {}"));
        assert!(ctx_res.output.contains("src/main.rs:2:fn beta_42() {"));
        assert!(ctx_res
            .output
            .contains("src/main.rs-3-    let x = foo(bar[0]);"));

        // 5. Invalid regex query gracefully falls back to literal match
        let literal_res = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "files",
            &json!({"action": "grep", "query": "foo(bar[0"}),
        )
        .await
        .unwrap();
        assert!(literal_res.success);
        assert!(literal_res.output.contains("src/main.rs:3:"));

        // 6. max_matches cap
        let capped_res = execute_exec_tool(
            &m,
            &repo,
            &repo,
            "files",
            &json!({"action": "grep", "query": "alpha", "max_matches": 1}),
        )
        .await
        .unwrap();
        assert!(capped_res.success);
        assert_eq!(capped_res.output.lines().count(), 1);
    }
}
