use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use symphony_core::domain::{CapabilityManifest, NodeCapability};
use symphony_core::{Result, SymphonyError};

use crate::worktree::run_git_sync;

/// Compact summary of a tracked source file inside a registered workspace, used by the
/// Researcher agent and `TaskPacket` Context Packer (`PLAN.md` §6.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileSummary {
    pub path: String,
    pub size_bytes: u64,
    pub line_count: usize,
    pub interface_hints: Vec<String>,
    pub excerpt: String,
}

/// Snapshot of a workspace repository's structure and key interfaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    pub root_path: String,
    pub total_tracked_files: usize,
    pub files: Vec<WorkspaceFileSummary>,
    pub suggested_test_command: Option<String>,
}

/// Full (or bounded) file content fetched from a workspace or goal worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileContent {
    pub path: String,
    pub content: String,
    pub truncated: bool,
}

/// Structured file edit operation restricted strictly inside an isolated goal worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FileChangeSpec {
    Write {
        path: String,
        content: String,
    },
    SearchReplace {
        path: String,
        search: String,
        replace: String,
    },
    Delete {
        path: String,
    },
}

/// Summary of applying Coder-generated file edits or unified diffs inside an isolated worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyChangesResult {
    pub modified_files: Vec<String>,
    pub applied_ops_count: usize,
}

/// Resolves a relative file path strictly inside `confined_root`, rejecting absolute paths,
/// `..` traversal, `.git` / `.symphony` internal directories, and symlink escapes.
pub fn resolve_confined_relative_path(confined_root: &Path, relative_path: &str) -> Result<PathBuf> {
    let trimmed = relative_path.trim().trim_start_matches("./");
    if trimmed.is_empty() {
        return Err(SymphonyError::Validation(
            "relative file path cannot be empty".into(),
        ));
    }

    let rel = Path::new(trimmed);
    if rel.is_absolute() {
        return Err(SymphonyError::Validation(format!(
            "absolute path '{trimmed}' is forbidden inside confined worktree"
        )));
    }

    let canon_root = confined_root.canonicalize()?;
    let mut normalized = canon_root.clone();

    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s == ".git" || s == ".symphony" {
                    return Err(SymphonyError::Validation(format!(
                        "modifying reserved metadata directory '{s}' is forbidden"
                    )));
                }
                normalized.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SymphonyError::Validation(format!(
                    "path '{trimmed}' attempts to escape confined worktree"
                )));
            }
        }
    }

    // Walk up to the deepest existing ancestor and verify its canonical path stays under `canon_root`
    // so symlinked subdirectories cannot escape the worktree!
    let mut probe = normalized.as_path();
    while !probe.exists() {
        if let Some(parent) = probe.parent() {
            probe = parent;
        } else {
            break;
        }
    }
    let canon_probe = probe.canonicalize()?;
    if !canon_probe.starts_with(&canon_root) {
        return Err(SymphonyError::Validation(format!(
            "path '{trimmed}' escapes confined worktree via symlink"
        )));
    }

    Ok(normalized)
}

pub(crate) fn should_skip_repo_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    rel.starts_with(".symphony/")
        || rel.starts_with(".git/")
        || rel.contains("/node_modules/")
        || rel.starts_with("node_modules/")
        || rel.starts_with("target/")
        || rel.contains("/target/")
        || rel.starts_with("dist/")
        || rel.contains("__pycache__/")
        || rel.starts_with("__pycache__/")
        || rel.starts_with(".pytest_cache/")
        || rel.contains("/.pytest_cache/")
        || rel.ends_with(".DS_Store")
        || lower.ends_with(".pyc")
        || lower.ends_with(".pyo")
        || lower.ends_with(".lock")
        || lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".ico")
        || lower.ends_with(".woff2")
        || lower.ends_with(".gguf")
        || lower.ends_with(".wasm")
}

/// Extracts concise top-level symbol/interface lines (Rust, TS/JS, Python, Go) for `TaskPacket` summaries.
pub fn extract_interface_hints(content: &str, max_hints: usize) -> Vec<String> {
    let mut hints = Vec::new();
    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
            continue;
        }
        let is_sig = trimmed.starts_with("pub fn ")
            || trimmed.starts_with("pub async fn ")
            || trimmed.starts_with("pub struct ")
            || trimmed.starts_with("pub enum ")
            || trimmed.starts_with("pub trait ")
            || trimmed.starts_with("fn ")
            || trimmed.starts_with("export function ")
            || trimmed.starts_with("export async function ")
            || trimmed.starts_with("export interface ")
            || trimmed.starts_with("export type ")
            || trimmed.starts_with("export class ")
            || trimmed.starts_with("def ")
            || trimmed.starts_with("async def ")
            || trimmed.starts_with("class ")
            || trimmed.starts_with("func ");

        if is_sig {
            let clean = trimmed
                .trim_end_matches('{')
                .trim_end_matches(':')
                .trim()
                .chars()
                .take(120)
                .collect::<String>();
            hints.push(clean);
            if hints.len() >= max_hints {
                break;
            }
        }
    }
    hints
}

/// Builds a compact, token-efficient snapshot of tracked source files in `repo_or_worktree_root`.
pub fn snapshot_workspace_files(
    host_manifest: &CapabilityManifest,
    repo_or_worktree_root: &Path,
    max_files: usize,
    max_excerpt_bytes: usize,
) -> Result<WorkspaceSnapshot> {
    if !host_manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "node {} does not have opt-in code_exec authorization",
            host_manifest.node_id
        )));
    }

    let canon_root = repo_or_worktree_root.canonicalize()?;
    let tracked = run_git_sync(
        &canon_root,
        &["ls-files", "--cached", "--others", "--exclude-standard"],
    )?;

    let all_candidates: Vec<&str> = tracked
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !should_skip_repo_path(s))
        .collect();
    let total_tracked_files = all_candidates.len();

    let mut files = Vec::new();
    for rel in all_candidates.into_iter().take(max_files.max(1)) {
        let Ok(full_path) = resolve_confined_relative_path(&canon_root, rel) else {
            continue;
        };
        let Ok(meta) = std::fs::metadata(&full_path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > 512 * 1024 {
            continue;
        }
        let Ok(bytes) = std::fs::read(&full_path) else {
            continue;
        };
        // Skip binary blobs containing NUL bytes.
        if bytes.iter().take(2048).any(|&b| b == 0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let line_count = text.lines().count();
        let interface_hints = extract_interface_hints(&text, 10);
        let excerpt: String = text.chars().take(max_excerpt_bytes.max(128)).collect();

        files.push(WorkspaceFileSummary {
            path: rel.to_string(),
            size_bytes: meta.len(),
            line_count,
            interface_hints,
            excerpt,
        });
    }

    let suggested_test_command = crate::runner::detect_default_test_command(&canon_root);
    Ok(WorkspaceSnapshot {
        root_path: canon_root.display().to_string(),
        total_tracked_files,
        files,
        suggested_test_command,
    })
}

/// Reads full or bounded contents of specific relative files inside `confined_root`.
pub fn read_confined_files(
    host_manifest: &CapabilityManifest,
    confined_root: &Path,
    paths: &[String],
    max_bytes_per_file: usize,
) -> Result<Vec<WorkspaceFileContent>> {
    if !host_manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "node {} does not have opt-in code_exec authorization",
            host_manifest.node_id
        )));
    }

    let canon_root = confined_root.canonicalize()?;
    let mut out = Vec::new();
    let cap = max_bytes_per_file.max(512);

    for rel in paths {
        let full = resolve_confined_relative_path(&canon_root, rel)?;
        if !full.is_file() {
            continue;
        }
        let raw = std::fs::read(&full)?;
        let truncated = raw.len() > cap;
        let slice = if truncated { &raw[..cap] } else { &raw[..] };
        out.push(WorkspaceFileContent {
            path: rel.clone(),
            content: String::from_utf8_lossy(slice).to_string(),
            truncated,
        });
    }
    Ok(out)
}

/// Applies explicit `FileChangeSpec` operations strictly inside an isolated goal worktree.
pub fn apply_file_changes(
    host_manifest: &CapabilityManifest,
    worktree_root: &Path,
    changes: &[FileChangeSpec],
) -> Result<ApplyChangesResult> {
    if !host_manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "node {} does not have opt-in code_exec authorization",
            host_manifest.node_id
        )));
    }

    let canon_wt = worktree_root.canonicalize()?;
    let mut modified_files = Vec::new();
    let mut applied_ops_count = 0usize;

    for change in changes {
        match change {
            FileChangeSpec::Write { path, content } => {
                let target = resolve_confined_relative_path(&canon_wt, path)?;
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&target, content)?;
                if !modified_files.contains(path) {
                    modified_files.push(path.clone());
                }
                applied_ops_count += 1;
            }
            FileChangeSpec::SearchReplace {
                path,
                search,
                replace,
            } => {
                let target = resolve_confined_relative_path(&canon_wt, path)?;
                let existing = std::fs::read_to_string(&target).map_err(|e| {
                    SymphonyError::Exec(format!("cannot read '{path}' for search_replace: {e}"))
                })?;
                if !existing.contains(search.as_str()) {
                    return Err(SymphonyError::Validation(format!(
                        "search block not found in '{path}'"
                    )));
                }
                let updated = existing.replacen(search.as_str(), replace.as_str(), 1);
                std::fs::write(&target, updated)?;
                if !modified_files.contains(path) {
                    modified_files.push(path.clone());
                }
                applied_ops_count += 1;
            }
            FileChangeSpec::Delete { path } => {
                let target = resolve_confined_relative_path(&canon_wt, path)?;
                if target.is_file() {
                    std::fs::remove_file(&target)?;
                    if !modified_files.contains(path) {
                        modified_files.push(path.clone());
                    }
                    applied_ops_count += 1;
                }
            }
        }
    }

    Ok(ApplyChangesResult {
        modified_files,
        applied_ops_count,
    })
}

/// Applies a unified git diff strictly inside `worktree_root` via `git apply` after validating
/// every `+++`/`---` header stays confined inside `worktree_root`.
pub fn apply_unified_diff_patch(
    host_manifest: &CapabilityManifest,
    worktree_root: &Path,
    unified_diff: &str,
) -> Result<ApplyChangesResult> {
    if !host_manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "node {} does not have opt-in code_exec authorization",
            host_manifest.node_id
        )));
    }

    let canon_wt = worktree_root.canonicalize()?;
    let mut touched = Vec::new();
    for line in unified_diff.lines() {
        if let Some(rest) = line.strip_prefix("+++ ").or_else(|| line.strip_prefix("--- ")) {
            let path_tok = rest.split_whitespace().next().unwrap_or("");
            if path_tok == "/dev/null" || path_tok.is_empty() {
                continue;
            }
            let stripped = path_tok
                .strip_prefix("b/")
                .or_else(|| path_tok.strip_prefix("a/"))
                .unwrap_or(path_tok);
            let _ = resolve_confined_relative_path(&canon_wt, stripped)?;
            if !touched.contains(&stripped.to_string()) {
                touched.push(stripped.to_string());
            }
        }
    }

    if touched.is_empty() {
        return Err(SymphonyError::Validation(
            "unified diff contains no valid file headers".into(),
        ));
    }

    let mut patch_text = unified_diff.to_string();
    if !patch_text.ends_with('\n') {
        patch_text.push('\n');
    }

    let mut child = Command::new("git")
        .current_dir(&canon_wt)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["apply", "--whitespace=nowarn", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| SymphonyError::Exec(format!("failed spawning git apply: {e}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(patch_text.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(SymphonyError::Exec(format!(
            "git apply rejected patch: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }

    Ok(ApplyChangesResult {
        applied_ops_count: touched.len(),
        modified_files: touched,
    })
}

/// Parses structured file changes or unified diffs emitted by a Symphony Coder worker (`3B`–`70B` GGUF).
///
/// Supported formats (in priority order):
/// 1. `<file path="relative/path.ext">...content...</file>` tags (most reliable for 3B–14B models!)
/// 2. JSON `{ "changes": [ ... ] }` or `[ { "op": "write", "path": "...", "content": "..." } ]`
/// 3. Fenced blocks with `path:` header (` ```rust path=src/lib.rs ` or `// FILE: src/lib.rs`)
pub fn parse_coder_file_changes(raw_output: &str) -> Vec<FileChangeSpec> {
    let mut specs = Vec::new();

    // 1. Parse `<file path="...">...</file>` blocks
    let mut cursor = raw_output;
    while let Some(start_idx) = cursor.find("<file ") {
        let after_tag = &cursor[start_idx + 6..];
        let Some(gt_idx) = after_tag.find('>') else {
            break;
        };
        let attr_str = &after_tag[..gt_idx];
        let body_start = &after_tag[gt_idx + 1..];
        let Some(end_idx) = body_start.find("</file>") else {
            break;
        };

        if let Some(path) = extract_xml_attr(attr_str, "path") {
            let mut body = &body_start[..end_idx];
            if let Some(stripped) = body.strip_prefix('\n') {
                body = stripped;
            } else if let Some(stripped) = body.strip_prefix("\r\n") {
                body = stripped;
            }
            // Strip accidental markdown code fences wrapped inside `<file>```...```</file>`
            let cleaned = strip_outer_code_fence(body);
            specs.push(FileChangeSpec::Write {
                path,
                content: cleaned,
            });
        }
        cursor = &body_start[end_idx + 7..];
    }

    if !specs.is_empty() {
        return specs;
    }

    // 2. Parse JSON `FileChangeSpec` list or `{ "files": [{"path": "...", "content": "..."}] }`
    if let Some(json_str) = extract_json_payload(raw_output) {
        if let Ok(direct) = serde_json::from_str::<Vec<FileChangeSpec>>(json_str) {
            if !direct.is_empty() {
                return direct;
            }
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) {
            if let Some(arr) = val
                .get("changes")
                .or_else(|| val.get("files"))
                .and_then(|v| v.as_array())
            {
                for item in arr {
                    if let Ok(spec) = serde_json::from_value::<FileChangeSpec>(item.clone()) {
                        specs.push(spec);
                    } else if let (Some(p), Some(c)) = (
                        item.get("path").and_then(|v| v.as_str()),
                        item.get("content").and_then(|v| v.as_str()),
                    ) {
                        specs.push(FileChangeSpec::Write {
                            path: p.to_string(),
                            content: c.to_string(),
                        });
                    }
                }
                if !specs.is_empty() {
                    return specs;
                }
            }
        }
    }

    // 3. Parse fenced blocks carrying `path=...` or `### FILE: ...` headers
    let lines: Vec<&str> = raw_output.lines().collect();
    let mut i = 0;
    let mut pending_file_header: Option<String> = None;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if let Some(h) = trimmed
            .strip_prefix("### FILE:")
            .or_else(|| trimmed.strip_prefix("// FILE:"))
            .or_else(|| trimmed.strip_prefix("# FILE:"))
        {
            let candidate = h.trim().trim_matches('`').to_string();
            if !candidate.is_empty() {
                pending_file_header = Some(candidate);
            }
        } else if let Some(fence_meta) = trimmed.strip_prefix("```") {
            let fence_path = fence_meta
                .split_whitespace()
                .find_map(|tok| {
                    tok.strip_prefix("path=")
                        .or_else(|| tok.strip_prefix("file="))
                })
                .map(|s| s.trim_matches('"').trim_matches('\'').to_string())
                .or_else(|| pending_file_header.take());

            let mut buf = String::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                buf.push_str(lines[i]);
                buf.push('\n');
                i += 1;
            }
            if let Some(path) = fence_path {
                if !path.is_empty() && !path.contains(' ') {
                    specs.push(FileChangeSpec::Write { path, content: buf });
                }
            }
        }
        i += 1;
    }

    specs
}

/// Extracts a unified diff block (`--- a/...` / `+++ b/...`) from raw LLM output if present.
pub fn extract_unified_diff_block(raw_output: &str) -> Option<String> {
    let lines: Vec<&str> = raw_output.lines().collect();
    let mut in_diff_fence = false;
    let mut fence_buf = String::new();

    for line in &lines {
        let trimmed = line.trim();
        if trimmed.starts_with("```diff") || trimmed.starts_with("```patch") {
            in_diff_fence = true;
            fence_buf.clear();
            continue;
        }
        if in_diff_fence {
            if trimmed.starts_with("```") {
                if fence_buf.contains("--- ") && fence_buf.contains("+++ ") {
                    return Some(fence_buf);
                }
                in_diff_fence = false;
            } else {
                fence_buf.push_str(line);
                fence_buf.push('\n');
            }
        }
    }

    if raw_output.contains("\n--- ") && raw_output.contains("\n+++ ") {
        let start = raw_output
            .find("diff --git ")
            .or_else(|| raw_output.find("--- "))?;
        return Some(raw_output[start..].to_string());
    }
    None
}

/// Applies Coder LLM output (preferring `<file path="...">` or JSON `FileChangeSpec`, falling back to unified diff).
pub fn apply_coder_llm_output(
    host_manifest: &CapabilityManifest,
    worktree_root: &Path,
    raw_output: &str,
) -> Result<ApplyChangesResult> {
    let parsed_changes = parse_coder_file_changes(raw_output);
    if !parsed_changes.is_empty() {
        return apply_file_changes(host_manifest, worktree_root, &parsed_changes);
    }
    if let Some(diff_text) = extract_unified_diff_block(raw_output) {
        return apply_unified_diff_patch(host_manifest, worktree_root, &diff_text);
    }
    Err(SymphonyError::Validation(
        "Coder output did not contain any valid <file path=\"...\"> blocks, JSON changes, or unified diff".into(),
    ))
}

fn extract_xml_attr(attrs: &str, key: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let pat = format!("{key}={quote}");
        if let Some(idx) = attrs.find(&pat) {
            let rest = &attrs[idx + pat.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].trim().to_string());
            }
        }
    }
    None
}

fn strip_outer_code_fence(body: &str) -> String {
    let trimmed = body.trim();
    if let Some(after_open) = trimmed.strip_prefix("```") {
        if let Some(nl) = after_open.find('\n') {
            let inner = &after_open[nl + 1..];
            if let Some(before_close) = inner.trim_end().strip_suffix("```") {
                let mut res = before_close.to_string();
                if !res.ends_with('\n') {
                    res.push('\n');
                }
                return res;
            }
        }
    }
    let mut out = body.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn extract_json_payload(raw: &str) -> Option<&str> {
    if let Some(idx) = raw.find("```json") {
        let after = &raw[idx + 7..];
        if let Some(end) = after.find("```") {
            return Some(after[..end].trim());
        }
    }
    let trimmed = raw.trim();
    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
    {
        return Some(trimmed);
    }
    None
}
