use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use symphony_core::domain::{CapabilityManifest, NodeCapability};
use symphony_core::{Result, SymphonyError};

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
pub fn resolve_confined_relative_path(
    confined_root: &Path,
    relative_path: &str,
) -> Result<PathBuf> {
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
    let skip_dir = rel.split('/').any(|seg| {
        matches!(
            seg,
            ".symphony"
                | ".git"
                | "node_modules"
                | "target"
                | "dist"
                | "__pycache__"
                | ".pytest_cache"
                | ".gradle"
                | ".build"
                | "DerivedData"
                | "CMakeFiles"
                | "builddir"
                | "obj"
        )
    });
    if skip_dir
        || lower.starts_with("bin/debug/")
        || lower.contains("/bin/debug/")
        || lower.starts_with("bin/release/")
        || lower.contains("/bin/release/")
    {
        return true;
    }

    if lower.ends_with(".ds_store") {
        return true;
    }

    matches!(
        Path::new(&lower).extension().and_then(|e| e.to_str()),
        Some(
            "pyc"
                | "pyo"
                | "lock"
                | "png"
                | "jpg"
                | "jpeg"
                | "ico"
                | "woff2"
                | "gguf"
                | "wasm"
                | "class"
                | "jar"
                | "war"
                | "o"
                | "a"
                | "so"
                | "dylib"
                | "dll"
                | "exe"
                | "pdb"
                | "pch"
        )
    )
}

/// Returns `true` when `trimmed` looks like a top-level or member symbol/interface declaration
/// across Rust, TypeScript/JavaScript, Python, Go, C/C++, Java/Kotlin, Swift, and C#.
pub(crate) fn is_symbol_signature_line(trimmed: &str) -> bool {
    if trimmed.is_empty()
        || trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
    {
        return false;
    }

    if trimmed.starts_with("export const ")
        || trimmed.starts_with("template<")
        || trimmed.starts_with("template <")
    {
        return true;
    }

    // Track whether the line starts with an explicit OOP visibility modifier (Java/Kotlin/C#/Swift)
    // so we can recognize typed method signatures like `public async Task<User> GetAsync(...)`.
    let has_oop_visibility = [
        "public ",
        "private ",
        "protected ",
        "internal ",
        "open ",
        "fileprivate ",
    ]
    .iter()
    .any(|m| trimmed.starts_with(m));

    // Iteratively strip visibility and declaration modifiers.
    let mut rest = trimmed;
    loop {
        if let Some(after_pub) = rest.strip_prefix("pub(") {
            if let Some((_, tail)) = after_pub.split_once(')') {
                rest = tail.trim_start();
                continue;
            }
        }
        const MODIFIERS: &[&str] = &[
            "pub ",
            "export ",
            "default ",
            "public ",
            "private ",
            "protected ",
            "internal ",
            "open ",
            "fileprivate ",
            "static ",
            "final ",
            "abstract ",
            "sealed ",
            "virtual ",
            "override ",
            "extern ",
            "inline ",
            "constexpr ",
            "async ",
            "unsafe ",
            "suspend ",
            "partial ",
            "readonly ",
            "data ",
            "value ",
            "nonisolated ",
            "mutating ",
        ];
        if let Some(m) = MODIFIERS.iter().find(|m| rest.starts_with(**m)) {
            rest = rest[m.len()..].trim_start();
            continue;
        }
        break;
    }

    let is_keyword_decl = rest.starts_with("fn ")
        || rest.starts_with("const fn ")
        || rest.starts_with("struct ")
        || rest.starts_with("enum ")
        || rest.starts_with("trait ")
        || rest.starts_with("mod ")
        || rest.starts_with("type ")
        || rest.starts_with("typealias ")
        || rest.starts_with("const ")
        || rest.starts_with("impl ")
        || rest.starts_with("impl<")
        || rest.starts_with("macro_rules! ")
        || rest.starts_with("function ")
        || rest.starts_with("interface ")
        || rest.starts_with("class ")
        || rest.starts_with("def ")
        || rest.starts_with("func ")
        || rest.starts_with("fun ")
        || rest.starts_with("object ")
        || rest.starts_with("record ")
        || rest.starts_with("protocol ")
        || rest.starts_with("actor ")
        || rest.starts_with("extension ")
        || rest.starts_with("namespace ")
        || rest.starts_with("union ")
        || rest.starts_with("delegate ")
        || rest.starts_with("init(")
        || rest.starts_with("init?(");

    if is_keyword_decl {
        return true;
    }

    // Java / C# typed method signatures: e.g. `public static void main(String[] args)`
    // or `public async Task<User> GetUserAsync(int id)`.
    if has_oop_visibility {
        if let Some(paren_idx) = rest.find('(') {
            let before_paren = rest[..paren_idx].trim();
            if !before_paren.is_empty() && !before_paren.contains('=') {
                return true;
            }
        }
    }

    false
}

/// Extracts concise top-level symbol/interface lines (Rust, TS/JS, Python, Go, C/C++, Java/Kotlin,
/// Swift, C#) for `TaskPacket` summaries.
pub fn extract_interface_hints(content: &str, max_hints: usize) -> Vec<String> {
    let mut hints = Vec::new();
    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if is_symbol_signature_line(trimmed) {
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
    let mut all_candidates = Vec::new();
    collect_snapshot_files_recursive(&canon_root, &canon_root, &mut all_candidates, 10_000)?;
    all_candidates.sort();
    let total_tracked_files = all_candidates.len();

    let mut files = Vec::new();
    for rel in all_candidates.into_iter().take(max_files.max(1)) {
        let Ok(full_path) = resolve_confined_relative_path(&canon_root, &rel) else {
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
            path: rel,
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

fn collect_snapshot_files_recursive(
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
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel.is_empty() || should_skip_repo_path(&rel) {
            continue;
        }
        if file_type.is_dir() {
            collect_snapshot_files_recursive(root, &path, out, limit)?;
        } else if file_type.is_file() {
            out.push(rel);
        }
    }
    Ok(())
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

/// Collapses internal ASCII whitespace runs and trims edges for fallback matching.
fn normalize_ws_line(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Splits `text` into `(line_str_without_eol, start_byte, end_byte_excluding_eol)` tuples.
fn split_lines_with_spans(text: &str) -> Vec<(&str, usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let bytes = text.as_bytes();
    while start < bytes.len() {
        let mut end = start;
        while end < bytes.len() && bytes[end] != b'\n' {
            end += 1;
        }
        let content_end = if end > start && bytes[end - 1] == b'\r' {
            end - 1
        } else {
            end
        };
        out.push((&text[start..content_end], start, content_end));
        start = if end < bytes.len() { end + 1 } else { end };
    }
    out
}

enum SearchMatch {
    /// Exact or unique whitespace-normalized byte span `[start..end]` to replace.
    Unique(usize, usize),
    /// Multiple locations matched under whitespace-normalized fallback.
    AmbiguousWhitespace(usize),
    /// No match found.
    NotFound,
}

fn find_search_span(existing: &str, search: &str) -> SearchMatch {
    if search.is_empty() {
        return SearchMatch::NotFound;
    }
    if let Some(pos) = existing.find(search) {
        return SearchMatch::Unique(pos, pos + search.len());
    }

    // Fallback: line-wise whitespace-collapsed matching, accepted ONLY when unique.
    let search_lines: Vec<String> = search.lines().map(normalize_ws_line).collect();
    if search_lines.is_empty() || search_lines.iter().all(|l| l.is_empty()) {
        return SearchMatch::NotFound;
    }

    let file_lines = split_lines_with_spans(existing);
    let win = search_lines.len();
    if file_lines.len() < win {
        return SearchMatch::NotFound;
    }

    let file_norm: Vec<String> = file_lines
        .iter()
        .map(|(line, _, _)| normalize_ws_line(line))
        .collect();

    let mut matches: Vec<(usize, usize)> = Vec::new();
    for i in 0..=(file_lines.len() - win) {
        if file_norm[i..i + win] == search_lines[..] {
            let span_start = file_lines[i].1;
            let mut span_end = file_lines[i + win - 1].2;
            // If `search` ended with a trailing newline, include the matched line's EOL too
            // so `replace` preserves trailing-newline symmetry.
            if search.ends_with('\n') {
                let rest = &existing[span_end..];
                if rest.starts_with("\r\n") {
                    span_end += 2;
                } else if rest.starts_with('\n') {
                    span_end += 1;
                }
            }
            matches.push((span_start, span_end));
        }
    }

    match matches.len() {
        1 => SearchMatch::Unique(matches[0].0, matches[0].1),
        n if n > 1 => SearchMatch::AmbiguousWhitespace(n),
        _ => SearchMatch::NotFound,
    }
}

fn format_search_not_found_diagnostic(
    path: &str,
    search: &str,
    existing: &str,
    op_index: usize,
    total_ops: usize,
    ambiguous_count: Option<usize>,
) -> String {
    let prefix = if total_ops > 1 {
        format!(
            "edit #{} of {total_ops} failed (no edits applied): ",
            op_index + 1
        )
    } else {
        String::new()
    };

    let anchor_raw = search
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let anchor_preview: String = anchor_raw.chars().take(100).collect();

    let mut msg = if let Some(n) = ambiguous_count {
        format!(
            "{prefix}search block not found verbatim in '{path}' (matched {n} locations when ignoring whitespace; include more surrounding context lines to make target unique)"
        )
    } else {
        format!("{prefix}search block not found in '{path}'")
    };

    if search.contains("[compacted:") {
        msg.push_str(
            "\nHint: '[compacted: ...]' is a history summary placeholder, not file text. Re-read the relevant lines and pass exact literal file text as 'target'.",
        );
    }

    if !anchor_preview.is_empty() {
        msg.push_str(&format!("\nUnmatched anchor: `{anchor_preview}`"));

        // Score lines in `existing` by shared identifier/token overlap with the anchor line
        // to surface the closest actual lines from the file.
        let anchor_tokens: Vec<String> = anchor_raw
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|tok| tok.len() >= 2)
            .map(str::to_ascii_lowercase)
            .collect();
        let anchor_norm = normalize_ws_line(anchor_raw).to_ascii_lowercase();

        if !anchor_tokens.is_empty() || !anchor_norm.is_empty() {
            let file_lines: Vec<&str> = existing.lines().collect();
            let mut scored: Vec<(usize, usize, &str)> = Vec::new();
            for (idx, line) in file_lines.iter().enumerate() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let lower = trimmed.to_ascii_lowercase();
                let mut score = 0usize;
                if !anchor_norm.is_empty() && lower.contains(&anchor_norm) {
                    score += 100;
                }
                for tok in &anchor_tokens {
                    if lower.contains(tok.as_str()) {
                        score += tok.len();
                    }
                }
                if score > 0 {
                    scored.push((score, idx + 1, *line));
                }
            }
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            if !scored.is_empty() {
                msg.push_str("\nClosest lines in file:");
                let best_line_no = scored[0].1;
                let win_start = best_line_no.saturating_sub(3).max(1);
                let win_end = (best_line_no + 3).min(file_lines.len());
                for line_no in win_start..=win_end {
                    let marker = if line_no == best_line_no { ">" } else { " " };
                    let preview: String = file_lines[line_no - 1].chars().take(120).collect();
                    msg.push_str(&format!("\n{marker} {line_no:>5} | {preview}"));
                }
                for (_, line_no, line) in scored.into_iter().skip(1).take(2) {
                    if line_no < win_start || line_no > win_end {
                        let preview: String = line.chars().take(120).collect();
                        msg.push_str(&format!("\n  {line_no:>5} | {preview}"));
                    }
                }
            }
        }
    }

    msg
}

/// Applies explicit `FileChangeSpec` operations strictly inside an isolated goal worktree.
///
/// All `Write` and `SearchReplace` operations are staged in memory first so a failing edit in a
/// multi-edit batch leaves the workspace completely untouched (all-or-nothing).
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
    let mut staged_writes: std::collections::HashMap<std::path::PathBuf, Option<String>> =
        std::collections::HashMap::new();
    let mut write_order: Vec<std::path::PathBuf> = Vec::new();
    let mut modified_files = Vec::new();
    let mut applied_ops_count = 0usize;
    let total_ops = changes.len();

    for (op_index, change) in changes.iter().enumerate() {
        match change {
            FileChangeSpec::Write { path, content } => {
                if content.contains("[compacted:") {
                    return Err(SymphonyError::Validation(format!(
                        "refusing to write compaction placeholder text ('[compacted: ...]') into '{path}'; provide real file content"
                    )));
                }
                let target = resolve_confined_relative_path(&canon_wt, path)?;
                if !staged_writes.contains_key(&target) {
                    write_order.push(target.clone());
                }
                staged_writes.insert(target, Some(content.clone()));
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
                if replace.contains("[compacted:") {
                    return Err(SymphonyError::Validation(format!(
                        "refusing to write compaction placeholder text ('[compacted: ...]') into '{path}'; provide real replacement text"
                    )));
                }
                let target = resolve_confined_relative_path(&canon_wt, path)?;
                let existing = match staged_writes.get(&target) {
                    Some(Some(buf)) => buf.clone(),
                    Some(None) => {
                        return Err(SymphonyError::Exec(format!(
                            "cannot read '{path}' for search_replace: file was deleted earlier in batch"
                        )));
                    }
                    None => std::fs::read_to_string(&target).map_err(|e| {
                        SymphonyError::Exec(format!("cannot read '{path}' for search_replace: {e}"))
                    })?,
                };
                let (span_start, span_end) = match find_search_span(&existing, search.as_str()) {
                    SearchMatch::Unique(s, e) => (s, e),
                    SearchMatch::AmbiguousWhitespace(n) => {
                        return Err(SymphonyError::Validation(
                            format_search_not_found_diagnostic(
                                path,
                                search,
                                &existing,
                                op_index,
                                total_ops,
                                Some(n),
                            ),
                        ));
                    }
                    SearchMatch::NotFound => {
                        return Err(SymphonyError::Validation(
                            format_search_not_found_diagnostic(
                                path, search, &existing, op_index, total_ops, None,
                            ),
                        ));
                    }
                };
                let mut updated =
                    String::with_capacity(existing.len() - (span_end - span_start) + replace.len());
                updated.push_str(&existing[..span_start]);
                updated.push_str(replace.as_str());
                updated.push_str(&existing[span_end..]);
                if !staged_writes.contains_key(&target) {
                    write_order.push(target.clone());
                }
                staged_writes.insert(target, Some(updated));
                if !modified_files.contains(path) {
                    modified_files.push(path.clone());
                }
                applied_ops_count += 1;
            }
            FileChangeSpec::Delete { path } => {
                let target = resolve_confined_relative_path(&canon_wt, path)?;
                let exists = match staged_writes.get(&target) {
                    Some(Some(_)) => true,
                    Some(None) => false,
                    None => target.is_file(),
                };
                if exists {
                    if !staged_writes.contains_key(&target) {
                        write_order.push(target.clone());
                    }
                    staged_writes.insert(target, None);
                    if !modified_files.contains(path) {
                        modified_files.push(path.clone());
                    }
                    applied_ops_count += 1;
                }
            }
        }
    }

    // Commit all staged mutations to disk only after every operation succeeded.
    for target in write_order {
        if let Some(entry) = staged_writes.remove(&target) {
            match entry {
                Some(content) => {
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&target, content)?;
                }
                None => {
                    if target.is_file() {
                        std::fs::remove_file(&target)?;
                    }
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
        if let Some(rest) = line
            .strip_prefix("+++ ")
            .or_else(|| line.strip_prefix("--- "))
        {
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

#[cfg(test)]
mod search_error_tests {
    use super::format_search_not_found_diagnostic;

    #[test]
    fn format_search_not_found_includes_context_window_and_compacted_hint() {
        let existing = "\
line 1
line 2
  const state = {
    score: 0,
    shake: 0,
    combo: 0,
  };
line 8
";
        let err = format_search_not_found_diagnostic(
            "games/fish-pond/script.js",
            "    shake: 0,\n  };",
            existing,
            0,
            1,
            None,
        );
        assert!(err.contains("Closest lines in file:"));
        assert!(err.contains(">     5 |     shake: 0,"));
        assert!(err.contains("      6 |     combo: 0,"));
        assert!(err.contains("      7 |   };"));

        let compacted_err = format_search_not_found_diagnostic(
            "games/fish-pond/script.js",
            "[compacted: 1196 chars matched in games/fish-pond/script.js]",
            existing,
            0,
            1,
            None,
        );
        assert!(compacted_err.contains("history summary placeholder, not file text"));
    }

    #[test]
    fn apply_file_changes_rejects_compacted_placeholder_in_replace_and_write() {
        use crate::tools::apply_file_changes;
        use crate::FileChangeSpec;
        use symphony_core::domain::{
            CapabilityManifest, ComputeTelemetry, CpuArch, NodeCapability, NodeId,
            NodeLifecycleState, OsFamily, PowerTelemetry, ThermalStatus,
        };

        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("smoke.js");
        std::fs::write(&file_path, "const a = 1;\n").unwrap();

        let manifest = CapabilityManifest {
            node_id: NodeId::new("node_test").unwrap(),
            display_name: "Test Host".into(),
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
                bench_tok_per_sec: 28.0,
                free_mem_mb: 24_000,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: vec![NodeCapability::CodeExec],
        };

        let err_edit = apply_file_changes(
            &manifest,
            dir.path(),
            &[FileChangeSpec::SearchReplace {
                path: "smoke.js".into(),
                search: "const a = 1;".into(),
                replace: "[compacted: 4459 chars written to smoke.js]".into(),
            }],
        )
        .unwrap_err();
        assert!(err_edit.to_string().contains("compaction placeholder"));
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            "const a = 1;\n"
        );

        let err_write = apply_file_changes(
            &manifest,
            dir.path(),
            &[FileChangeSpec::Write {
                path: "smoke.js".into(),
                content: "[compacted: 100 chars written to smoke.js]".into(),
            }],
        )
        .unwrap_err();
        assert!(err_write.to_string().contains("compaction placeholder"));
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            "const a = 1;\n"
        );
    }
}
