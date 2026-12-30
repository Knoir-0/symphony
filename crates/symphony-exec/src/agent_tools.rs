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
use crate::checkpoints::{
    create_scratch_snapshot, diff_against_internal_ref, revert_file_from_internal_ref,
    RevertFileOutcome,
};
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

/// Optional isolated internal checkpoint store context passed into [`execute_exec_tool_with_checkpoint_store`]
/// so `file` actions `diff`, `snapshot`, and `revert` operate on Symphony's hidden internal store
/// without touching any external `.git` repository.
#[derive(Debug, Clone)]
pub struct ExecCheckpointContext {
    pub store_git_dir: std::path::PathBuf,
    pub scope: String,
}

/// Dispatches a named built-in agent tool (`files`, `file`, `run_shell`, `web`, plus
/// legacy and shell-verb aliases) strictly confined to `worktree_root` on an authorized
/// `code_exec` host.
pub async fn execute_exec_tool(
    host_manifest: &CapabilityManifest,
    workspace_root: &Path,
    worktree_root: &Path,
    tool_name: &str,
    arguments: &Value,
) -> Result<ToolExecutionOutput> {
    execute_exec_tool_with_checkpoint_store(
        host_manifest,
        workspace_root,
        worktree_root,
        tool_name,
        arguments,
        None,
    )
    .await
}

/// Same as [`execute_exec_tool`], with optional access to Symphony's isolated internal checkpoint
/// store for `file` actions `diff`, `snapshot`, and `revert`.
pub async fn execute_exec_tool_with_checkpoint_store(
    host_manifest: &CapabilityManifest,
    workspace_root: &Path,
    worktree_root: &Path,
    tool_name: &str,
    arguments: &Value,
    checkpoint_ctx: Option<&ExecCheckpointContext>,
) -> Result<ToolExecutionOutput> {
    let started = Instant::now();

    // Normalize legacy split tool names (`list_dir`, `find_files`, `grep_search`, `grep`,
    // `read_file`, `edit_file`, `write_file`, `delete_file`, `move_file`, `copy_file`,
    // `web_search`, `fetch_url`), shell-verb aliases (`ls`, `cat`, `mv`, `cp`, `rm`, `restore`),
    // and `file`/`files` singular-plural mixups into canonical `files` / `file` / `web` calls.
    let (canon_name_owned, canon_args_owned): (String, Value) = match tool_name {
        "list_dir" | "ls" => with_default_action("files", "list", arguments),
        "find_files" => with_default_action("files", "find", arguments),
        "grep_search" | "grep" => with_default_action("files", "grep", arguments),
        "read_file" | "cat" => with_default_action("file", "read", arguments),
        "write_file" => with_default_action("file", "write", arguments),
        "edit_file" => with_default_action("file", "edit", arguments),
        "delete_file" | "rm" => with_default_action("file", "delete", arguments),
        "move_file" | "mv" => with_default_action("file", "move", arguments),
        "copy_file" | "cp" => with_default_action("file", "copy", arguments),
        "revert_file" | "restore_file" => with_default_action("file", "revert", arguments),
        "web_search" => with_default_action("web", "search", arguments),
        "fetch_url" => with_default_action("web", "fetch", arguments),
        "stackoverflow" | "stackoverflow_search" => {
            let mut obj = arguments.as_object().cloned().unwrap_or_default();
            obj.insert("action".to_string(), Value::String("search".to_string()));
            obj.insert(
                "source".to_string(),
                Value::String("stackoverflow".to_string()),
            );
            ("web".to_string(), Value::Object(obj))
        }
        "github_search" | "github_issues" | "github_repos" => {
            let src = if tool_name == "github_repos" {
                "github_repos"
            } else {
                "github_issues"
            };
            let mut obj = arguments.as_object().cloned().unwrap_or_default();
            obj.insert("action".to_string(), Value::String("search".to_string()));
            obj.insert("source".to_string(), Value::String(src.to_string()));
            ("web".to_string(), Value::Object(obj))
        }
        "mdn" | "mdn_search" => {
            let mut obj = arguments.as_object().cloned().unwrap_or_default();
            obj.insert("action".to_string(), Value::String("search".to_string()));
            obj.insert("source".to_string(), Value::String("mdn".to_string()));
            ("web".to_string(), Value::Object(obj))
        }
        "packages" | "crates" | "crates_io" | "cargo" | "npm" | "pypi" => {
            let mut obj = arguments.as_object().cloned().unwrap_or_default();
            obj.insert("action".to_string(), Value::String("search".to_string()));
            obj.insert("source".to_string(), Value::String("packages".to_string()));
            if tool_name != "packages" {
                let eco = match tool_name {
                    "npm" => "npm",
                    "pypi" => "pypi",
                    _ => "cargo",
                };
                obj.entry("ecosystem".to_string())
                    .or_insert_with(|| Value::String(eco.to_string()));
            }
            ("web".to_string(), Value::Object(obj))
        }
        "web" => match arguments.get("action").and_then(Value::as_str) {
            Some("stackoverflow") => {
                let mut obj = arguments.as_object().cloned().unwrap_or_default();
                obj.insert("action".to_string(), Value::String("search".to_string()));
                obj.insert(
                    "source".to_string(),
                    Value::String("stackoverflow".to_string()),
                );
                ("web".to_string(), Value::Object(obj))
            }
            Some("github" | "github_issues") => {
                let mut obj = arguments.as_object().cloned().unwrap_or_default();
                obj.insert("action".to_string(), Value::String("search".to_string()));
                obj.insert(
                    "source".to_string(),
                    Value::String("github_issues".to_string()),
                );
                ("web".to_string(), Value::Object(obj))
            }
            Some("github_repos") => {
                let mut obj = arguments.as_object().cloned().unwrap_or_default();
                obj.insert("action".to_string(), Value::String("search".to_string()));
                obj.insert(
                    "source".to_string(),
                    Value::String("github_repos".to_string()),
                );
                ("web".to_string(), Value::Object(obj))
            }
            Some("mdn") => {
                let mut obj = arguments.as_object().cloned().unwrap_or_default();
                obj.insert("action".to_string(), Value::String("search".to_string()));
                obj.insert("source".to_string(), Value::String("mdn".to_string()));
                ("web".to_string(), Value::Object(obj))
            }
            Some(act @ ("packages" | "crates" | "crates_io" | "cargo" | "npm" | "pypi")) => {
                let mut obj = arguments.as_object().cloned().unwrap_or_default();
                obj.insert("action".to_string(), Value::String("search".to_string()));
                obj.insert("source".to_string(), Value::String("packages".to_string()));
                if act != "packages" {
                    let eco = match act {
                        "npm" => "npm",
                        "pypi" => "pypi",
                        _ => "cargo",
                    };
                    obj.entry("ecosystem".to_string())
                        .or_insert_with(|| Value::String(eco.to_string()));
                }
                ("web".to_string(), Value::Object(obj))
            }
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
            Some("ls") => with_forced_action("files", "list", arguments),
            Some("cat") => with_forced_action("file", "read", arguments),
            Some("mv") => with_forced_action("file", "move", arguments),
            Some("cp") => with_forced_action("file", "copy", arguments),
            Some("rm") => with_forced_action("file", "delete", arguments),
            Some("restore") => with_forced_action("file", "revert", arguments),
            _ => ("file".to_string(), arguments.clone()),
        },
        "files" => match arguments.get("action").and_then(Value::as_str) {
            Some("ls") => with_forced_action("files", "list", arguments),
            Some("cat") => with_forced_action("file", "read", arguments),
            Some("mv") => with_forced_action("file", "move", arguments),
            Some("cp") => with_forced_action("file", "copy", arguments),
            Some("rm") => with_forced_action("file", "delete", arguments),
            Some("restore") => with_forced_action("file", "revert", arguments),
            Some(
                "read" | "write" | "edit" | "delete" | "move" | "copy" | "diff" | "snapshot"
                | "revert",
            ) => ("file".to_string(), arguments.clone()),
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
                let source = opt_str(canon_args, "source").unwrap_or("web");
                let tags = opt_str(canon_args, "tags");
                let repo = opt_str(canon_args, "repo");
                let ecosystem = opt_str(canon_args, "ecosystem");
                let res = match source {
                    "web" => tool_web_search(query, max_results).await,
                    "stackoverflow" => tool_stackoverflow_search(query, max_results, tags).await,
                    "github" | "github_issues" => {
                        tool_github_issues_search(query, max_results, repo).await
                    }
                    "github_repos" => tool_github_repos_search(query, max_results).await,
                    "mdn" => tool_mdn_search(query, max_results).await,
                    "packages" => {
                        tool_packages_search(query, max_results, ecosystem.unwrap_or("cargo")).await
                    }
                    "crates" | "crates_io" | "cargo" => {
                        tool_packages_search(query, max_results, "cargo").await
                    }
                    "npm" => tool_packages_search(query, max_results, "npm").await,
                    "pypi" => tool_packages_search(query, max_results, "pypi").await,
                    other => Err(SymphonyError::Validation(format!(
                        "unsupported web search source '{other}'; use web, stackoverflow, github_issues, github_repos, mdn, or packages"
                    ))),
                };
                match res {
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
                "copy" => {
                    let from_path = req_str(canon_args, "path")?;
                    let to_path = req_str(canon_args, "dest_path")?;
                    let src_abs = resolve_confined_relative_path(&canon_wt, from_path)?;
                    let dst_abs = resolve_confined_relative_path(&canon_wt, to_path)?;
                    if !src_abs.exists() {
                        return Err(SymphonyError::NotFound(format!(
                            "source file `{from_path}` does not exist"
                        )));
                    }
                    if !src_abs.is_file() {
                        return Err(SymphonyError::Validation(format!(
                            "cannot copy `{from_path}`: source is not a regular file"
                        )));
                    }
                    if src_abs == dst_abs {
                        return Err(SymphonyError::Validation(format!(
                            "source and destination refer to the same file `{from_path}`"
                        )));
                    }
                    if let Some(parent) = dst_abs.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    let bytes = std::fs::copy(&src_abs, &dst_abs)?;
                    Ok((
                        format!("Copied `{from_path}` to `{to_path}` ({bytes} bytes)."),
                        vec![to_path.to_string()],
                    ))
                }
                "diff" => {
                    let ctx = checkpoint_ctx.ok_or_else(|| {
                        SymphonyError::Validation(
                            "file diff is unavailable because internal checkpoint storage is not configured for this workspace".into(),
                        )
                    })?;
                    let store_dir = ctx.store_git_dir.clone();
                    let scope = ctx.scope.clone();
                    let wt = canon_wt.clone();
                    let path = opt_str(canon_args, "path").map(str::to_string);
                    let snapshot = opt_str(canon_args, "snapshot")
                        .or_else(|| opt_str(canon_args, "name"))
                        .map(str::to_string);
                    let diff_text = tokio::task::spawn_blocking(move || {
                        diff_against_internal_ref(
                            &store_dir,
                            &wt,
                            &scope,
                            snapshot.as_deref(),
                            path.as_deref(),
                        )
                    })
                    .await
                    .map_err(|e| SymphonyError::Exec(format!("file diff join error: {e}")))??;
                    Ok((diff_text, vec![]))
                }
                "snapshot" => {
                    let ctx = checkpoint_ctx.ok_or_else(|| {
                        SymphonyError::Validation(
                            "file snapshot is unavailable because internal checkpoint storage is not configured for this workspace".into(),
                        )
                    })?;
                    let store_dir = ctx.store_git_dir.clone();
                    let scope = ctx.scope.clone();
                    let wt = canon_wt.clone();
                    let name = opt_str(canon_args, "name")
                        .or_else(|| opt_str(canon_args, "snapshot"))
                        .map(str::to_string);
                    let info = tokio::task::spawn_blocking(move || {
                        create_scratch_snapshot(&store_dir, &wt, &scope, name.as_deref())
                    })
                    .await
                    .map_err(|e| SymphonyError::Exec(format!("file snapshot join error: {e}")))??;
                    Ok((
                        format!(
                            "Saved hidden snapshot '{}' (use file action='revert' or 'diff' with snapshot='{}').",
                            info.name, info.name
                        ),
                        vec![],
                    ))
                }
                "revert" => {
                    let ctx = checkpoint_ctx.ok_or_else(|| {
                        SymphonyError::Validation(
                            "file revert is unavailable because internal checkpoint storage is not configured for this workspace".into(),
                        )
                    })?;
                    let path = req_str(canon_args, "path")?.to_string();
                    let store_dir = ctx.store_git_dir.clone();
                    let scope = ctx.scope.clone();
                    let wt = canon_wt.clone();
                    let snapshot = opt_str(canon_args, "snapshot")
                        .or_else(|| opt_str(canon_args, "name"))
                        .map(str::to_string);
                    let outcome = tokio::task::spawn_blocking(move || {
                        revert_file_from_internal_ref(
                            &store_dir,
                            &wt,
                            &scope,
                            snapshot.as_deref(),
                            &path,
                        )
                    })
                    .await
                    .map_err(|e| SymphonyError::Exec(format!("file revert join error: {e}")))??;
                    match outcome {
                        RevertFileOutcome::Restored {
                            path,
                            bytes,
                            from_label,
                        } => Ok((
                            format!("Reverted `{path}` to {from_label} ({bytes} bytes)."),
                            vec![path],
                        )),
                        RevertFileOutcome::RemovedCreatedFile { path, from_label } => Ok((
                            format!(
                                "Reverted `{path}` to {from_label} (removed newly created file)."
                            ),
                            vec![path],
                        )),
                        RevertFileOutcome::Unchanged { path, from_label } => Ok((
                            format!("`{path}` already matches {from_label}."),
                            vec![],
                        )),
                    }
                }
                other => Err(SymphonyError::Validation(format!(
                    "unsupported file action '{other}'; use read, write, edit, delete, move, copy, diff, snapshot, or revert"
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

fn with_forced_action(canonical: &str, action: &str, arguments: &Value) -> (String, Value) {
    let mut obj = arguments.as_object().cloned().unwrap_or_default();
    obj.insert("action".to_string(), Value::String(action.to_string()));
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

fn collect_workspace_files(canon_wt: &Path) -> Result<Vec<String>> {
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
                "copy" => {
                    let src = req_str(canon_args, "path")?.to_string();
                    let dest = req_str(canon_args, "dest_path")?.to_string();
                    if src == dest {
                        return Err(SymphonyError::Validation(format!(
                            "source and destination refer to the same file `{src}`"
                        )));
                    }
                    let uri_read = uri.clone();
                    let src_read = src.clone();
                    let provider_read = provider.clone();
                    let bytes = tokio::task::spawn_blocking(move || {
                        provider_read.read_file_bytes(&uri_read, &src_read, MAX_SAF_READ_BYTES)
                    })
                    .await
                    .map_err(|e| {
                        SymphonyError::Validation(format!("SAF copy read join failed: {e}"))
                    })??;
                    if bytes.len() > MAX_SAF_WRITE_BYTES {
                        Err(SymphonyError::Validation(format!(
                            "file copy exceeds Android SAF limit of {MAX_SAF_WRITE_BYTES} bytes"
                        )))
                    } else {
                        let byte_len = bytes.len();
                        let dest_write = dest.clone();
                        tokio::task::spawn_blocking(move || {
                            provider.write_file_bytes(&uri, &dest_write, &bytes)
                        })
                        .await
                        .map_err(|e| {
                            SymphonyError::Validation(format!("SAF copy write join failed: {e}"))
                        })??;
                        Ok((
                            format!("Copied `{src}` to `{dest}` ({byte_len} bytes)."),
                            vec![dest],
                        ))
                    }
                }
                "diff" | "snapshot" | "revert" => Err(SymphonyError::Validation(format!(
                    "file action '{action}' requires desktop internal checkpoint storage and is unavailable for Android scoped folder workspaces"
                ))),
                other => Err(SymphonyError::Validation(format!(
                    "unsupported file action '{other}'; use read, write, edit, delete, move, or copy"
                ))),
            }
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
            .parents(false)
            .git_global(false)
            .git_exclude(false)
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
    let cfg = symphony_core::WebSearchConfig::load_effective();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("SymphonyAgent/0.1")
        .build()
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    // 1. Prefer user-configured self-hosted SearXNG JSON API if set.
    if let Some(base) = cfg.searxng_url.as_deref() {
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
    if let Some(api_key) = cfg.brave_api_key.as_deref() {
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
            "web_search returned HTTP {} (tip: configure SearXNG or Brave API key in Settings -> Web Search)",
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
            "No web search results extracted for '{query}' (DuckDuckGo may have rate-limited this request; configure SearXNG or Brave API key in Settings -> Web Search, or try source='stackoverflow' / source='github_issues')."
        ))
    } else {
        Ok(results.join("\n\n"))
    }
}

async fn tool_stackoverflow_search(
    query: &str,
    max_results: usize,
    tags: Option<&str>,
) -> Result<String> {
    let cfg = symphony_core::WebSearchConfig::load_effective();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("SymphonyAgent/0.1")
        .build()
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    let mut params: Vec<(&str, String)> = vec![
        ("order", "desc".into()),
        ("sort", "relevance".into()),
        ("site", "stackoverflow".into()),
        ("pagesize", max_results.to_string()),
        ("q", query.to_string()),
    ];
    if let Some(t) = tags.map(str::trim).filter(|s| !s.is_empty()) {
        params.push(("tagged", t.to_string()));
    }
    if let Some(key) = cfg.stackexchange_key.as_deref() {
        params.push(("key", key.to_string()));
    }

    let resp = client
        .get("https://api.stackexchange.com/2.3/search/advanced")
        .query(&params)
        .send()
        .await
        .map_err(|e| SymphonyError::Network(format!("Stack Overflow search failed: {e}")))?;

    if !resp.status().is_success() {
        return Err(SymphonyError::Network(format!(
            "Stack Overflow API returned HTTP {} (tip: set an optional Stack Exchange key in Settings -> Web Search for 10,000 req/day)",
            resp.status()
        )));
    }

    let v: Value = resp
        .json()
        .await
        .map_err(|e| SymphonyError::Network(format!("Stack Overflow JSON parse failed: {e}")))?;
    Ok(format_stackoverflow_search_results(query, &v, max_results))
}

fn format_stackoverflow_search_results(query: &str, v: &Value, max_results: usize) -> String {
    let Some(items) = v.get("items").and_then(Value::as_array) else {
        return format!("No Stack Overflow results for '{query}'.");
    };
    let mut out = Vec::new();
    for item in items.iter().take(max_results) {
        let title = decode_html_entities(item.get("title").and_then(Value::as_str).unwrap_or(""));
        let link = item.get("link").and_then(Value::as_str).unwrap_or("");
        let score = item.get("score").and_then(Value::as_i64).unwrap_or(0);
        let answers = item
            .get("answer_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let accepted = item.get("accepted_answer_id").is_some();
        let tags = item
            .get("tags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        if !title.is_empty() {
            let status = if accepted { "accepted" } else { "unaccepted" };
            out.push(format!(
                "{}. {}\n   URL: {}\n   Score: {} | Answers: {} ({}) | Tags: {}",
                out.len() + 1,
                title,
                link,
                score,
                answers,
                status,
                tags
            ));
        }
    }
    if out.is_empty() {
        format!("No Stack Overflow results for '{query}'.")
    } else {
        out.join("\n\n")
    }
}

fn github_api_request(
    client: &reqwest::Client,
    url: &str,
    token: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut req = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(tok) = token.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("Authorization", format!("Bearer {tok}"));
    }
    req
}

async fn tool_github_issues_search(
    query: &str,
    max_results: usize,
    repo: Option<&str>,
) -> Result<String> {
    let cfg = symphony_core::WebSearchConfig::load_effective();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("SymphonyAgent/0.1")
        .build()
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    let effective_query = match repo.map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) if !query.contains("repo:") => format!("repo:{r} {query}"),
        _ => query.to_string(),
    };

    let resp = github_api_request(
        &client,
        "https://api.github.com/search/issues",
        cfg.github_token.as_deref(),
    )
    .query(&[
        ("q", effective_query.as_str()),
        ("per_page", &max_results.to_string()),
    ])
    .send()
    .await
    .map_err(|e| SymphonyError::Network(format!("GitHub issues search failed: {e}")))?;

    if !resp.status().is_success() {
        return Err(SymphonyError::Network(format!(
            "GitHub API returned HTTP {} (tip: add an optional GitHub token in Settings -> Web Search for higher rate limits)",
            resp.status()
        )));
    }
    let v: Value = resp
        .json()
        .await
        .map_err(|e| SymphonyError::Network(format!("GitHub JSON parse failed: {e}")))?;
    Ok(format_github_issues_results(
        &effective_query,
        &v,
        max_results,
    ))
}

fn format_github_issues_results(query: &str, v: &Value, max_results: usize) -> String {
    let Some(items) = v.get("items").and_then(Value::as_array) else {
        return format!("No GitHub issue results for '{query}'.");
    };
    let mut out = Vec::new();
    for item in items.iter().take(max_results) {
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let url = item.get("html_url").and_then(Value::as_str).unwrap_or("");
        let state = item.get("state").and_then(Value::as_str).unwrap_or("");
        let comments = item.get("comments").and_then(Value::as_u64).unwrap_or(0);
        let kind = if item.get("pull_request").is_some() {
            "PR"
        } else {
            "Issue"
        };
        let repo = item
            .get("repository_url")
            .and_then(Value::as_str)
            .and_then(|u| u.strip_prefix("https://api.github.com/repos/"))
            .unwrap_or("");
        let snippet = item
            .get("body")
            .and_then(Value::as_str)
            .map(|b| {
                let compact = b.split_whitespace().collect::<Vec<_>>().join(" ");
                truncate_chars(&compact, 220)
            })
            .unwrap_or_default();
        if !title.is_empty() {
            let repo_prefix = if repo.is_empty() {
                String::new()
            } else {
                format!("[{repo}] ")
            };
            let mut entry = format!(
                "{}. {}{}\n   URL: {}\n   {} | State: {} | Comments: {}",
                out.len() + 1,
                repo_prefix,
                title,
                url,
                kind,
                state,
                comments
            );
            if !snippet.is_empty() {
                entry.push_str(&format!("\n   {snippet}"));
            }
            out.push(entry);
        }
    }
    if out.is_empty() {
        format!("No GitHub issue results for '{query}'.")
    } else {
        out.join("\n\n")
    }
}

async fn tool_github_repos_search(query: &str, max_results: usize) -> Result<String> {
    let cfg = symphony_core::WebSearchConfig::load_effective();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("SymphonyAgent/0.1")
        .build()
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    let resp = github_api_request(
        &client,
        "https://api.github.com/search/repositories",
        cfg.github_token.as_deref(),
    )
    .query(&[("q", query), ("per_page", &max_results.to_string())])
    .send()
    .await
    .map_err(|e| SymphonyError::Network(format!("GitHub repos search failed: {e}")))?;

    if !resp.status().is_success() {
        return Err(SymphonyError::Network(format!(
            "GitHub API returned HTTP {} (tip: add an optional GitHub token in Settings -> Web Search for higher rate limits)",
            resp.status()
        )));
    }
    let v: Value = resp
        .json()
        .await
        .map_err(|e| SymphonyError::Network(format!("GitHub JSON parse failed: {e}")))?;
    Ok(format_github_repos_results(query, &v, max_results))
}

fn format_github_repos_results(query: &str, v: &Value, max_results: usize) -> String {
    let Some(items) = v.get("items").and_then(Value::as_array) else {
        return format!("No GitHub repository results for '{query}'.");
    };
    let mut out = Vec::new();
    for item in items.iter().take(max_results) {
        let name = item.get("full_name").and_then(Value::as_str).unwrap_or("");
        let url = item.get("html_url").and_then(Value::as_str).unwrap_or("");
        let desc = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        let stars = item
            .get("stargazers_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let lang = item
            .get("language")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        if !name.is_empty() {
            let mut entry = format!(
                "{}. {}\n   URL: {}\n   Stars: {} | Language: {}",
                out.len() + 1,
                name,
                url,
                stars,
                lang
            );
            if !desc.is_empty() {
                entry.push_str(&format!("\n   {}", truncate_chars(desc, 220)));
            }
            out.push(entry);
        }
    }
    if out.is_empty() {
        format!("No GitHub repository results for '{query}'.")
    } else {
        out.join("\n\n")
    }
}

async fn tool_mdn_search(query: &str, max_results: usize) -> Result<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("SymphonyAgent/0.1")
        .build()
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    let resp = client
        .get("https://developer.mozilla.org/api/v1/search")
        .query(&[("q", query), ("size", &max_results.to_string())])
        .send()
        .await
        .map_err(|e| SymphonyError::Network(format!("MDN search failed: {e}")))?;

    if !resp.status().is_success() {
        return Err(SymphonyError::Network(format!(
            "MDN API returned HTTP {}",
            resp.status()
        )));
    }
    let v: Value = resp
        .json()
        .await
        .map_err(|e| SymphonyError::Network(format!("MDN JSON parse failed: {e}")))?;
    Ok(format_mdn_search_results(query, &v, max_results))
}

fn format_mdn_search_results(query: &str, v: &Value, max_results: usize) -> String {
    let Some(docs) = v.get("documents").and_then(Value::as_array) else {
        return format!("No MDN results for '{query}'.");
    };
    let mut out = Vec::new();
    for doc in docs.iter().take(max_results) {
        let title = doc.get("title").and_then(Value::as_str).unwrap_or("");
        let mdn_url = doc.get("mdn_url").and_then(Value::as_str).unwrap_or("");
        let summary = doc
            .get("summary")
            .and_then(Value::as_str)
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        if !title.is_empty() {
            let full_url = if mdn_url.starts_with("http://") || mdn_url.starts_with("https://") {
                mdn_url.to_string()
            } else {
                format!("https://developer.mozilla.org{mdn_url}")
            };
            let mut entry = format!("{}. {}\n   URL: {}", out.len() + 1, title, full_url);
            if !summary.is_empty() {
                entry.push_str(&format!("\n   {}", truncate_chars(&summary, 240)));
            }
            out.push(entry);
        }
    }
    if out.is_empty() {
        format!("No MDN results for '{query}'.")
    } else {
        out.join("\n\n")
    }
}

async fn tool_packages_search(query: &str, max_results: usize, ecosystem: &str) -> Result<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("SymphonyAgent/0.1 (https://github.com/symphony)")
        .build()
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    match ecosystem {
        "cargo" | "crates" | "crates_io" => {
            let resp = client
                .get("https://crates.io/api/v1/crates")
                .query(&[("q", query), ("per_page", &max_results.to_string())])
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("crates.io search failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(SymphonyError::Network(format!(
                    "crates.io API returned HTTP {}",
                    resp.status()
                )));
            }
            let v: Value = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(format!("crates.io JSON parse failed: {e}")))?;
            Ok(format_crates_search_results(query, &v, max_results))
        }
        "npm" => {
            let resp = client
                .get("https://registry.npmjs.org/-/v1/search")
                .query(&[("text", query), ("size", &max_results.to_string())])
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("npm search failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(SymphonyError::Network(format!(
                    "npm registry API returned HTTP {}",
                    resp.status()
                )));
            }
            let v: Value = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(format!("npm JSON parse failed: {e}")))?;
            Ok(format_npm_search_results(query, &v, max_results))
        }
        "pypi" => {
            let pkg = query.trim();
            if pkg.is_empty()
                || !pkg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            {
                return Err(SymphonyError::Validation(
                    "PyPI lookup expects an exact package name (e.g. 'requests', 'fastapi'). Use source='web' for keyword search.".into(),
                ));
            }
            let resp = client
                .get(format!("https://pypi.org/pypi/{pkg}/json"))
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("PyPI lookup failed: {e}")))?;
            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                return Ok(format!(
                    "PyPI package '{pkg}' not found (PyPI lookup requires an exact package name)."
                ));
            }
            if !resp.status().is_success() {
                return Err(SymphonyError::Network(format!(
                    "PyPI API returned HTTP {}",
                    resp.status()
                )));
            }
            let v: Value = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(format!("PyPI JSON parse failed: {e}")))?;
            Ok(format_pypi_package_result(&v))
        }
        other => Err(SymphonyError::Validation(format!(
            "unsupported package ecosystem '{other}'; use cargo, npm, or pypi"
        ))),
    }
}

fn format_crates_search_results(query: &str, v: &Value, max_results: usize) -> String {
    let Some(crates) = v.get("crates").and_then(Value::as_array) else {
        return format!("No crates.io results for '{query}'.");
    };
    let mut out = Vec::new();
    for item in crates.iter().take(max_results) {
        let name = item.get("name").and_then(Value::as_str).unwrap_or("");
        let version = item
            .get("max_stable_version")
            .and_then(Value::as_str)
            .or_else(|| item.get("newest_version").and_then(Value::as_str))
            .unwrap_or("unknown");
        let downloads = item.get("downloads").and_then(Value::as_u64).unwrap_or(0);
        let desc = item
            .get("description")
            .and_then(Value::as_str)
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        let docs = item
            .get("documentation")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("https://docs.rs/{name}"));
        let repo = item.get("repository").and_then(Value::as_str).unwrap_or("");
        if !name.is_empty() {
            let mut entry = format!(
                "{}. {} v{} (downloads: {})\n   Docs: {}",
                out.len() + 1,
                name,
                version,
                downloads,
                docs
            );
            if !repo.is_empty() {
                entry.push_str(&format!(" | Repo: {repo}"));
            }
            if !desc.is_empty() {
                entry.push_str(&format!("\n   {}", truncate_chars(&desc, 220)));
            }
            out.push(entry);
        }
    }
    if out.is_empty() {
        format!("No crates.io results for '{query}'.")
    } else {
        out.join("\n\n")
    }
}

fn format_npm_search_results(query: &str, v: &Value, max_results: usize) -> String {
    let Some(objects) = v.get("objects").and_then(Value::as_array) else {
        return format!("No npm results for '{query}'.");
    };
    let mut out = Vec::new();
    for obj in objects.iter().take(max_results) {
        let Some(pkg) = obj.get("package") else {
            continue;
        };
        let name = pkg.get("name").and_then(Value::as_str).unwrap_or("");
        let version = pkg
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let desc = pkg.get("description").and_then(Value::as_str).unwrap_or("");
        let npm_url = pkg
            .pointer("/links/npm")
            .and_then(Value::as_str)
            .unwrap_or("");
        let repo = pkg
            .pointer("/links/repository")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !name.is_empty() {
            let mut entry = format!(
                "{}. {} v{}\n   URL: {}",
                out.len() + 1,
                name,
                version,
                npm_url
            );
            if !repo.is_empty() {
                entry.push_str(&format!(" | Repo: {repo}"));
            }
            if !desc.is_empty() {
                entry.push_str(&format!("\n   {}", truncate_chars(desc, 220)));
            }
            out.push(entry);
        }
    }
    if out.is_empty() {
        format!("No npm results for '{query}'.")
    } else {
        out.join("\n\n")
    }
}

fn format_pypi_package_result(v: &Value) -> String {
    let Some(info) = v.get("info") else {
        return "No PyPI package metadata returned.".to_string();
    };
    let name = info
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let version = info
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let requires_python = info
        .get("requires_python")
        .and_then(Value::as_str)
        .unwrap_or("");
    let summary = info.get("summary").and_then(Value::as_str).unwrap_or("");
    let url = info
        .get("package_url")
        .and_then(Value::as_str)
        .unwrap_or("");
    let home = info
        .get("home_page")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            info.pointer("/project_urls/Repository")
                .and_then(Value::as_str)
        })
        .or_else(|| info.pointer("/project_urls/Source").and_then(Value::as_str))
        .unwrap_or("");

    let mut out = format!("{name} v{version}");
    if !requires_python.is_empty() {
        out.push_str(&format!(" (Python {requires_python})"));
    }
    if !url.is_empty() {
        out.push_str(&format!("\nURL: {url}"));
    }
    if !home.is_empty() {
        out.push_str(&format!(" | Source: {home}"));
    }
    if !summary.is_empty() {
        out.push_str(&format!("\n{}", truncate_chars(summary, 280)));
    }
    out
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum SmartFetchTarget {
    StackOverflowQuestion {
        id: u64,
    },
    GitHubIssue {
        owner: String,
        repo: String,
        number: u64,
    },
    GitHubBlob {
        owner: String,
        repo: String,
        git_ref: String,
        path: String,
    },
    GitHubRepoReadme {
        owner: String,
        repo: String,
    },
}

const GITHUB_RESERVED_OWNERS: &[&str] = &[
    "about",
    "collections",
    "contact",
    "enterprise",
    "events",
    "explore",
    "features",
    "issues",
    "login",
    "marketplace",
    "new",
    "notifications",
    "orgs",
    "pricing",
    "pulls",
    "search",
    "security",
    "settings",
    "signup",
    "sponsors",
    "topics",
    "trending",
];

fn detect_smart_fetch_target(url: &reqwest::Url) -> Option<SmartFetchTarget> {
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if (host == "stackoverflow.com" || host == "www.stackoverflow.com")
        && segments.len() >= 2
        && segments[0] == "questions"
    {
        let id = segments[1].parse::<u64>().ok()?;
        return Some(SmartFetchTarget::StackOverflowQuestion { id });
    }
    if host == "github.com" || host == "www.github.com" {
        if segments.len() >= 4 && (segments[2] == "issues" || segments[2] == "pull") {
            let number = segments[3].parse::<u64>().ok()?;
            return Some(SmartFetchTarget::GitHubIssue {
                owner: segments[0].to_string(),
                repo: segments[1].to_string(),
                number,
            });
        }
        if segments.len() >= 5 && segments[2] == "blob" {
            return Some(SmartFetchTarget::GitHubBlob {
                owner: segments[0].to_string(),
                repo: segments[1].to_string(),
                git_ref: segments[3].to_string(),
                path: segments[4..].join("/"),
            });
        }
        if segments.len() == 2
            && !GITHUB_RESERVED_OWNERS.contains(&segments[0].to_ascii_lowercase().as_str())
        {
            return Some(SmartFetchTarget::GitHubRepoReadme {
                owner: segments[0].to_string(),
                repo: segments[1].trim_end_matches(".git").to_string(),
            });
        }
    }
    None
}

async fn smart_fetch_stackoverflow_question(
    client: &reqwest::Client,
    id: u64,
    key: Option<&str>,
) -> Option<String> {
    let mut q_params: Vec<(&str, String)> = vec![
        ("site", "stackoverflow".into()),
        ("filter", "withbody".into()),
    ];
    if let Some(k) = key.map(str::trim).filter(|s| !s.is_empty()) {
        q_params.push(("key", k.to_string()));
    }
    let q_resp = client
        .get(format!("https://api.stackexchange.com/2.3/questions/{id}"))
        .query(&q_params)
        .send()
        .await
        .ok()?;
    if !q_resp.status().is_success() {
        return None;
    }
    let q_val: Value = q_resp.json().await.ok()?;
    let question = q_val.get("items")?.as_array()?.first()?;

    let mut a_params: Vec<(&str, String)> = vec![
        ("order", "desc".into()),
        ("sort", "votes".into()),
        ("site", "stackoverflow".into()),
        ("pagesize", "3".into()),
        ("filter", "withbody".into()),
    ];
    if let Some(k) = key.map(str::trim).filter(|s| !s.is_empty()) {
        a_params.push(("key", k.to_string()));
    }
    let a_val = match client
        .get(format!(
            "https://api.stackexchange.com/2.3/questions/{id}/answers"
        ))
        .query(&a_params)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => resp.json::<Value>().await.ok(),
        _ => None,
    };

    let title = decode_html_entities(question.get("title").and_then(Value::as_str).unwrap_or(""));
    let score = question.get("score").and_then(Value::as_i64).unwrap_or(0);
    let tags = question
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let q_body = strip_html_tags(question.get("body").and_then(Value::as_str).unwrap_or(""));

    let mut out = format!("# {title}\nScore: {score} | Tags: {tags}\n\n{q_body}");
    if let Some(answers) = a_val
        .as_ref()
        .and_then(|v| v.get("items"))
        .and_then(Value::as_array)
    {
        if !answers.is_empty() {
            out.push_str("\n\n---\n## Top Answers");
            for (idx, ans) in answers.iter().enumerate() {
                let a_score = ans.get("score").and_then(Value::as_i64).unwrap_or(0);
                let is_accepted = ans
                    .get("is_accepted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let badge = if is_accepted { " (Accepted)" } else { "" };
                let a_body = strip_html_tags(ans.get("body").and_then(Value::as_str).unwrap_or(""));
                out.push_str(&format!(
                    "\n\n### Answer {}{} — Score: {}\n{}",
                    idx + 1,
                    badge,
                    a_score,
                    a_body
                ));
            }
        }
    }
    Some(out)
}

async fn smart_fetch_github_issue(
    client: &reqwest::Client,
    owner: &str,
    repo: &str,
    number: u64,
    token: Option<&str>,
) -> Option<String> {
    let issue_url = format!("https://api.github.com/repos/{owner}/{repo}/issues/{number}");
    let resp = github_api_request(client, &issue_url, token)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let issue: Value = resp.json().await.ok()?;
    let title = issue.get("title").and_then(Value::as_str).unwrap_or("");
    let state = issue.get("state").and_then(Value::as_str).unwrap_or("");
    let author = issue
        .pointer("/user/login")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let labels = issue
        .get("labels")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|l| l.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let body = issue.get("body").and_then(Value::as_str).unwrap_or("");

    let mut out =
        format!("# [{owner}/{repo}#{number}] {title}\nState: {state} | Author: @{author}");
    if !labels.is_empty() {
        out.push_str(&format!(" | Labels: {labels}"));
    }
    if !body.trim().is_empty() {
        out.push_str(&format!("\n\n{}", body.trim()));
    }

    let comments_url = format!("{issue_url}/comments");
    if let Ok(c_resp) = github_api_request(client, &comments_url, token)
        .query(&[("per_page", "8")])
        .send()
        .await
    {
        if c_resp.status().is_success() {
            if let Ok(Value::Array(comments)) = c_resp.json::<Value>().await {
                if !comments.is_empty() {
                    out.push_str("\n\n---\n## Comments");
                    for c in comments {
                        let c_author = c
                            .pointer("/user/login")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown");
                        let c_body = c.get("body").and_then(Value::as_str).unwrap_or("").trim();
                        if !c_body.is_empty() {
                            out.push_str(&format!("\n\n### @{c_author}\n{c_body}"));
                        }
                    }
                }
            }
        }
    }
    Some(out)
}

async fn smart_fetch_github_blob(
    client: &reqwest::Client,
    owner: &str,
    repo: &str,
    git_ref: &str,
    path: &str,
    token: Option<&str>,
) -> Option<String> {
    let raw_url = format!("https://raw.githubusercontent.com/{owner}/{repo}/{git_ref}/{path}");
    let mut req = client.get(&raw_url);
    if let Some(tok) = token.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("Authorization", format!("Bearer {tok}"));
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    let capped = &bytes[..bytes.len().min(MAX_WEB_FETCH_BYTES)];
    let text = String::from_utf8_lossy(capped);
    Some(format!("# {owner}/{repo}/{path} ({git_ref})\n\n{text}"))
}

async fn smart_fetch_github_readme(
    client: &reqwest::Client,
    owner: &str,
    repo: &str,
    token: Option<&str>,
) -> Option<String> {
    let readme_url = format!("https://api.github.com/repos/{owner}/{repo}/readme");
    let mut req = client
        .get(&readme_url)
        .header("Accept", "application/vnd.github.raw+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(tok) = token.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("Authorization", format!("Bearer {tok}"));
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    let capped = &bytes[..bytes.len().min(MAX_WEB_FETCH_BYTES)];
    let text = String::from_utf8_lossy(capped);
    Some(format!("# {owner}/{repo} README\n\n{text}"))
}

async fn tool_fetch_url(url: &str, max_chars: usize) -> Result<String> {
    let parsed = validate_public_http_url(url).await?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("SymphonyAgent/0.1")
        .build()
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    // Smart API-backed fetch for Stack Overflow questions and GitHub issues/PRs/blobs/READMEs.
    if let Some(target) = detect_smart_fetch_target(&parsed) {
        let cfg = symphony_core::WebSearchConfig::load_effective();
        let structured = match target {
            SmartFetchTarget::StackOverflowQuestion { id } => {
                smart_fetch_stackoverflow_question(&client, id, cfg.stackexchange_key.as_deref())
                    .await
            }
            SmartFetchTarget::GitHubIssue {
                owner,
                repo,
                number,
            } => {
                smart_fetch_github_issue(
                    &client,
                    &owner,
                    &repo,
                    number,
                    cfg.github_token.as_deref(),
                )
                .await
            }
            SmartFetchTarget::GitHubBlob {
                owner,
                repo,
                git_ref,
                path,
            } => {
                smart_fetch_github_blob(
                    &client,
                    &owner,
                    &repo,
                    &git_ref,
                    &path,
                    cfg.github_token.as_deref(),
                )
                .await
            }
            SmartFetchTarget::GitHubRepoReadme { owner, repo } => {
                smart_fetch_github_readme(&client, &owner, &repo, cfg.github_token.as_deref()).await
            }
        };
        if let Some(text) = structured {
            return Ok(truncate_chars(&text, max_chars));
        }
    }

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

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

fn extract_attr(fragment: &str, attr: &str) -> Option<String> {
    let pat = format!("{attr}=\"");
    let start = fragment.find(&pat)? + pat.len();
    let end = fragment[start..].find('"')?;
    Some(fragment[start..start + end].to_string())
}

fn strip_html_noise_blocks(input: &str) -> String {
    const NOISE_TAGS: &[&str] = &["script", "style", "noscript", "svg", "nav"];
    let mut current = input.to_string();
    for tag in NOISE_TAGS {
        let open_prefix = format!("<{tag}");
        let close_tag = format!("</{tag}>");
        let mut search_from = 0usize;
        loop {
            let lower = current.to_ascii_lowercase();
            let Some(rel_start) = lower[search_from..].find(&open_prefix) else {
                break;
            };
            let start = search_from + rel_start;
            let after_name = start + open_prefix.len();
            let is_boundary = lower
                .as_bytes()
                .get(after_name)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/');
            if !is_boundary {
                search_from = after_name;
                continue;
            }
            let end = lower[after_name..]
                .find(&close_tag)
                .map(|rel| after_name + rel + close_tag.len())
                .unwrap_or(current.len());
            current.replace_range(start..end, " ");
            search_from = start + 1;
        }
    }
    current
}

fn strip_html_tags(input: &str) -> String {
    let cleaned_blocks = strip_html_noise_blocks(input);
    let mut out = String::with_capacity(cleaned_blocks.len());
    let mut in_tag = false;
    let mut last_was_space = false;
    for ch in cleaned_blocks.chars() {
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

        // External git tools are completely removed from built-in agent tools.
        let git_removed = execute_exec_tool(&m, &repo, &repo, "git", &json!({"action": "status"}))
            .await
            .unwrap();
        assert!(!git_removed.success && git_removed.output.contains("unknown built-in exec tool"));

        let git_read_removed =
            execute_exec_tool(&m, &repo, &repo, "git_read", &json!({"action": "diff"}))
                .await
                .unwrap();
        assert!(
            !git_read_removed.success
                && git_read_removed
                    .output
                    .contains("unknown built-in exec tool")
        );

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

        // Git tools are completely removed so they cannot inspect or mutate the parent repo
        let status = execute_exec_tool(
            &m,
            &subfolder,
            &subfolder,
            "git",
            &json!({"action": "status"}),
        )
        .await
        .unwrap();
        assert!(!status.success && status.output.contains("unknown built-in exec tool"));

        let diff = execute_exec_tool(
            &m,
            &subfolder,
            &subfolder,
            "git_read",
            &json!({"action": "diff"}),
        )
        .await
        .unwrap();
        assert!(!diff.success && diff.output.contains("unknown built-in exec tool"));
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

    #[test]
    fn detect_smart_fetch_target_recognizes_so_and_github_urls() {
        let so = reqwest::Url::parse(
            "https://stackoverflow.com/questions/123456/how-to-fix-borrow-checker",
        )
        .unwrap();
        assert_eq!(
            detect_smart_fetch_target(&so),
            Some(SmartFetchTarget::StackOverflowQuestion { id: 123456 })
        );

        let gh_issue = reqwest::Url::parse("https://github.com/tokio-rs/tokio/issues/42").unwrap();
        assert_eq!(
            detect_smart_fetch_target(&gh_issue),
            Some(SmartFetchTarget::GitHubIssue {
                owner: "tokio-rs".into(),
                repo: "tokio".into(),
                number: 42,
            })
        );

        let gh_pr = reqwest::Url::parse("https://github.com/rust-lang/rust/pull/999").unwrap();
        assert_eq!(
            detect_smart_fetch_target(&gh_pr),
            Some(SmartFetchTarget::GitHubIssue {
                owner: "rust-lang".into(),
                repo: "rust".into(),
                number: 999,
            })
        );

        let gh_blob =
            reqwest::Url::parse("https://github.com/tokio-rs/tokio/blob/master/tokio/src/lib.rs")
                .unwrap();
        assert_eq!(
            detect_smart_fetch_target(&gh_blob),
            Some(SmartFetchTarget::GitHubBlob {
                owner: "tokio-rs".into(),
                repo: "tokio".into(),
                git_ref: "master".into(),
                path: "tokio/src/lib.rs".into(),
            })
        );

        let gh_repo = reqwest::Url::parse("https://github.com/tokio-rs/tokio").unwrap();
        assert_eq!(
            detect_smart_fetch_target(&gh_repo),
            Some(SmartFetchTarget::GitHubRepoReadme {
                owner: "tokio-rs".into(),
                repo: "tokio".into(),
            })
        );

        let gh_reserved = reqwest::Url::parse("https://github.com/topics/rust").unwrap();
        assert_eq!(detect_smart_fetch_target(&gh_reserved), None);

        let other = reqwest::Url::parse("https://docs.rs/tokio/latest/tokio/").unwrap();
        assert_eq!(detect_smart_fetch_target(&other), None);
    }

    #[test]
    fn strip_html_tags_drops_script_style_and_nav_blocks() {
        let html = r#"<html><head><style>.a { color: red; }</style><script>alert("hi")</script></head><body><nav>Home Docs Pricing</nav><main><h1>Title</h1><p>Useful &amp; clean text</p></main></body></html>"#;
        let out = strip_html_tags(html);
        assert!(out.contains("Title"));
        assert!(out.contains("Useful & clean text"));
        assert!(!out.contains("color: red"));
        assert!(!out.contains("alert"));
        assert!(!out.contains("Pricing"));
    }

    #[test]
    fn format_mdn_and_package_registry_results() {
        let mdn = json!({
            "documents": [{
                "title": "AbortController",
                "mdn_url": "/en-US/docs/Web/API/AbortController",
                "summary": "The AbortController interface represents a controller object."
            }]
        });
        let mdn_out = format_mdn_search_results("AbortController", &mdn, 5);
        assert!(
            mdn_out.contains("https://developer.mozilla.org/en-US/docs/Web/API/AbortController")
        );
        assert!(mdn_out.contains("controller object"));

        let crates = json!({
            "crates": [{
                "name": "serde",
                "max_stable_version": "1.0.217",
                "downloads": 450000000,
                "description": "A generic serialization/deserialization framework",
                "documentation": "https://docs.rs/serde",
                "repository": "https://github.com/serde-rs/serde"
            }]
        });
        let crates_out = format_crates_search_results("serde", &crates, 5);
        assert!(crates_out.contains("serde v1.0.217"));
        assert!(crates_out.contains("https://docs.rs/serde"));

        let npm = json!({
            "objects": [{
                "package": {
                    "name": "zod",
                    "version": "3.24.1",
                    "description": "TypeScript-first schema validation",
                    "links": {
                        "npm": "https://www.npmjs.com/package/zod",
                        "repository": "https://github.com/colinhacks/zod"
                    }
                }
            }]
        });
        let npm_out = format_npm_search_results("zod", &npm, 5);
        assert!(npm_out.contains("zod v3.24.1"));
        assert!(npm_out.contains("https://www.npmjs.com/package/zod"));

        let pypi = json!({
            "info": {
                "name": "fastapi",
                "version": "0.115.6",
                "requires_python": ">=3.8",
                "summary": "FastAPI framework, high performance",
                "package_url": "https://pypi.org/project/fastapi/"
            }
        });
        let pypi_out = format_pypi_package_result(&pypi);
        assert!(pypi_out.contains("fastapi v0.115.6 (Python >=3.8)"));
        assert!(pypi_out.contains("https://pypi.org/project/fastapi/"));
    }

    #[test]
    fn format_stackoverflow_and_github_search_results() {
        let so_json = json!({
            "items": [{
                "title": "Fix &lt;lifetime&gt; error in Rust",
                "link": "https://stackoverflow.com/questions/42/fix-lifetime",
                "score": 87,
                "answer_count": 3,
                "accepted_answer_id": 99,
                "tags": ["rust", "lifetimes"]
            }]
        });
        let so_out = format_stackoverflow_search_results("lifetime", &so_json, 5);
        assert!(so_out.contains("Fix <lifetime> error in Rust"));
        assert!(so_out.contains("Score: 87 | Answers: 3 (accepted) | Tags: rust, lifetimes"));

        let gh_issues = json!({
            "items": [{
                "title": "Panic on shutdown",
                "html_url": "https://github.com/tokio-rs/tokio/issues/101",
                "state": "closed",
                "comments": 5,
                "repository_url": "https://api.github.com/repos/tokio-rs/tokio",
                "body": "When shutting down the runtime..."
            }]
        });
        let issues_out = format_github_issues_results("panic", &gh_issues, 5);
        assert!(issues_out.contains("[tokio-rs/tokio] Panic on shutdown"));
        assert!(issues_out.contains("Issue | State: closed | Comments: 5"));

        let gh_repos = json!({
            "items": [{
                "full_name": "tokio-rs/tokio",
                "html_url": "https://github.com/tokio-rs/tokio",
                "description": "A runtime for writing reliable async apps",
                "stargazers_count": 28000,
                "language": "Rust"
            }]
        });
        let repos_out = format_github_repos_results("tokio", &gh_repos, 5);
        assert!(repos_out.contains("tokio-rs/tokio"));
        assert!(repos_out.contains("Stars: 28000 | Language: Rust"));
    }

    #[tokio::test]
    async fn file_copy_diff_snapshot_revert_and_shell_verb_aliases() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(
            repo.join("src/main.rs"),
            "fn main() { println!(\"v1\"); }\n",
        )
        .unwrap();

        let store_dir = crate::checkpoint_store_dir(&data_dir, uuid::Uuid::now_v7());
        crate::sync_turn_baseline(&store_dir, &repo).unwrap();
        let ctx = ExecCheckpointContext {
            store_git_dir: store_dir,
            scope: "test-goal".into(),
        };
        let manifest = CapabilityManifest {
            node_id: symphony_core::domain::NodeId::new("node_file_ops").unwrap(),
            display_name: "Dev".into(),
            os: symphony_core::domain::OsFamily::Macos,
            arch: symphony_core::domain::CpuArch::Arm64,
            state: symphony_core::domain::NodeLifecycleState::IdleEligible,
            power: symphony_core::domain::PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: symphony_core::domain::ThermalStatus::Nominal,
                battery_temp_c: None,
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
            compute: symphony_core::domain::ComputeTelemetry {
                share_enabled: true,
                loaded_model: None,
                param_billions: 8,
                context_length: 8192,
                bench_tok_per_sec: 20.0,
                free_mem_mb: 8192,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: vec![NodeCapability::CodeExec],
        };

        // Copy via shell-verb alias `action: "cp"`
        let cp_out = execute_exec_tool_with_checkpoint_store(
            &manifest,
            &repo,
            &repo,
            "file",
            &serde_json::json!({"action": "cp", "path": "src/main.rs", "dest_path": "src/backup/main_copy.rs"}),
            Some(&ctx),
        )
        .await
        .unwrap();
        assert!(cp_out.success, "copy failed: {}", cp_out.output);
        assert_eq!(cp_out.modified_files, vec!["src/backup/main_copy.rs"]);
        assert_eq!(
            std::fs::read_to_string(repo.join("src/backup/main_copy.rs")).unwrap(),
            "fn main() { println!(\"v1\"); }\n"
        );

        // Edit src/main.rs, snapshot, edit again, diff, then restore via `restore` alias
        let _ = execute_exec_tool_with_checkpoint_store(
            &manifest,
            &repo,
            &repo,
            "file",
            &serde_json::json!({"action": "edit", "path": "src/main.rs", "target": "v1", "replacement": "v2"}),
            Some(&ctx),
        )
        .await
        .unwrap();
        let snap_out = execute_exec_tool_with_checkpoint_store(
            &manifest,
            &repo,
            &repo,
            "file",
            &serde_json::json!({"action": "snapshot", "name": "good"}),
            Some(&ctx),
        )
        .await
        .unwrap();
        assert!(snap_out.success, "snapshot failed: {}", snap_out.output);

        let _ = execute_exec_tool_with_checkpoint_store(
            &manifest,
            &repo,
            &repo,
            "file",
            &serde_json::json!({"action": "edit", "path": "src/main.rs", "target": "v2", "replacement": "broken"}),
            Some(&ctx),
        )
        .await
        .unwrap();

        let diff_out = execute_exec_tool_with_checkpoint_store(
            &manifest,
            &repo,
            &repo,
            "file",
            &serde_json::json!({"action": "diff", "path": "src/main.rs", "snapshot": "good"}),
            Some(&ctx),
        )
        .await
        .unwrap();
        assert!(diff_out.success, "diff failed: {}", diff_out.output);
        assert!(diff_out
            .output
            .contains("+fn main() { println!(\"broken\"); }"));

        let rev_out = execute_exec_tool_with_checkpoint_store(
            &manifest,
            &repo,
            &repo,
            "file",
            &serde_json::json!({"action": "restore", "path": "src/main.rs", "snapshot": "good"}),
            Some(&ctx),
        )
        .await
        .unwrap();
        assert!(rev_out.success, "revert failed: {}", rev_out.output);
        assert_eq!(rev_out.modified_files, vec!["src/main.rs"]);
        assert_eq!(
            std::fs::read_to_string(repo.join("src/main.rs")).unwrap(),
            "fn main() { println!(\"v2\"); }\n"
        );
    }
}
