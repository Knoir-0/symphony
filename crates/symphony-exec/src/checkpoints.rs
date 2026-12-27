use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use symphony_core::{Result, SymphonyError};
use uuid::Uuid;

/// Parameters for creating an atomic checkpoint commit in Symphony's isolated internal Git store.
#[derive(Debug, Clone)]
pub struct CreateCheckpointCommitRequest {
    pub checkpoint_id: Uuid,
    pub goal_id: Uuid,
    pub run_id: Option<Uuid>,
    pub agent_role: String,
    pub agent_label: String,
    pub summary: String,
    pub modified_files: Vec<String>,
}

/// Per-file diff stat captured when committing a checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointFileStat {
    pub file_path: String,
    pub additions: u32,
    pub deletions: u32,
}

/// Metadata returned after creating an atomic checkpoint commit in the internal store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedCheckpointCommit {
    pub commit_sha: String,
    pub parent_sha: Option<String>,
    pub store_git_dir: PathBuf,
    pub files: Vec<CheckpointFileStat>,
}

/// A single commit (or subset of files in that commit) to reverse-apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoTargetCommit {
    pub checkpoint_id: Uuid,
    pub commit_sha: String,
    pub parent_sha: Option<String>,
    /// When `Some`, only these workspace-relative paths are reversed; when `None`, the full commit is reversed.
    pub file_paths: Option<Vec<String>>,
}

/// Raw conflict reported when a reverse-patch cannot apply cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitUndoConflict {
    pub file_path: String,
    pub conflicting_commit_sha: String,
}

/// Outcome of attempting a clean reverse-patch undo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitUndoOutcome {
    Reverted {
        revert_commit_sha: String,
        reverted_files: Vec<String>,
    },
    Conflict {
        conflicts: Vec<GitUndoConflict>,
        detail: String,
    },
}

/// Returns the isolated internal Git store directory for a workspace under Symphony's `data_dir`.
///
/// This directory lives strictly under Symphony's app data dir (`<data_dir>/checkpoints/<ws_id>.git`)
/// and NEVER touches any external `.git` directory, branch, index, or `.gitignore` in the workspace.
pub fn checkpoint_store_dir(data_dir: &Path, workspace_id: Uuid) -> PathBuf {
    data_dir
        .join("checkpoints")
        .join(format!("{workspace_id}.git"))
}

fn run_internal_git(store_git_dir: &Path, workspace_root: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(workspace_root)
        .env("GIT_DIR", store_git_dir)
        .env("GIT_WORK_TREE", workspace_root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()
        .map_err(|e| {
            SymphonyError::Exec(format!("failed invoking internal git {:?}: {e}", args))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(SymphonyError::Exec(format!(
            "internal git {} failed: {detail}",
            args.join(" ")
        )));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn run_internal_git_raw(
    store_git_dir: &Path,
    workspace_root: &Path,
    args: &[&str],
) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .current_dir(workspace_root)
        .env("GIT_DIR", store_git_dir)
        .env("GIT_WORK_TREE", workspace_root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()
        .map_err(|e| {
            SymphonyError::Exec(format!("failed invoking internal git {:?}: {e}", args))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(SymphonyError::Exec(format!(
            "internal git {} failed: {detail}",
            args.join(" ")
        )));
    }

    Ok(output.stdout)
}

fn run_internal_git_apply(
    store_git_dir: &Path,
    workspace_root: &Path,
    args: &[&str],
    patch: &str,
) -> std::result::Result<(), String> {
    let mut child = Command::new("git")
        .current_dir(workspace_root)
        .env("GIT_DIR", store_git_dir)
        .env("GIT_WORK_TREE", workspace_root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed spawning internal git apply: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(patch.as_bytes())
            .map_err(|e| format!("failed writing patch to internal git apply: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("failed waiting for internal git apply: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Err(if !stderr.is_empty() { stderr } else { stdout })
    }
}

/// Ensures Symphony's isolated internal Git repository exists at `store_git_dir` with `.git/`
/// and build-artifact directories excluded, without ever touching any external `.git` folder.
pub fn ensure_internal_checkpoint_repo(store_git_dir: &Path, workspace_root: &Path) -> Result<()> {
    if !workspace_root.exists() {
        return Err(SymphonyError::NotFound(format!(
            "workspace '{}' does not exist",
            workspace_root.display()
        )));
    }

    if !store_git_dir.join("HEAD").exists() {
        std::fs::create_dir_all(store_git_dir)?;
        let init_out = Command::new("git")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["init", "--bare", &store_git_dir.to_string_lossy()])
            .output()
            .map_err(|e| SymphonyError::Exec(format!("failed initializing internal store: {e}")))?;
        if !init_out.status.success() {
            return Err(SymphonyError::Exec(format!(
                "internal git init failed: {}",
                String::from_utf8_lossy(&init_out.stderr).trim()
            )));
        }
        let _ = run_internal_git(
            store_git_dir,
            workspace_root,
            &["config", "core.bare", "false"],
        );
        let _ = run_internal_git(
            store_git_dir,
            workspace_root,
            &["config", "user.name", "Symphony"],
        );
        let _ = run_internal_git(
            store_git_dir,
            workspace_root,
            &["config", "user.email", "symphony@local"],
        );
        let _ = run_internal_git(
            store_git_dir,
            workspace_root,
            &["config", "commit.gpgsign", "false"],
        );
    }

    // Always exclude any external `.git/` folder and heavy build artifacts inside the internal store.
    let info_dir = store_git_dir.join("info");
    std::fs::create_dir_all(&info_dir)?;
    let exclude_path = info_dir.join("exclude");
    let required_excludes = [
        ".git/",
        ".symphony/",
        "node_modules/",
        "target/",
        ".DS_Store",
    ];
    let existing = std::fs::read_to_string(&exclude_path).unwrap_or_default();
    let mut updated = existing.clone();
    let mut changed = false;
    for entry in required_excludes {
        if !existing.lines().any(|l| l.trim() == entry) {
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(entry);
            updated.push('\n');
            changed = true;
        }
    }
    if changed {
        std::fs::write(&exclude_path, updated)?;
    }

    Ok(())
}

/// Synchronizes Symphony's isolated internal checkpoint store with the current workspace state
/// right before an agent turn starts, so any user edits made outside Symphony become the clean
/// baseline and are never attributed to the agent's checkpoint.
pub fn sync_turn_baseline(store_git_dir: &Path, workspace_root: &Path) -> Result<()> {
    ensure_internal_checkpoint_repo(store_git_dir, workspace_root)?;

    let has_head = run_internal_git(
        store_git_dir,
        workspace_root,
        &["rev-parse", "--verify", "HEAD"],
    )
    .is_ok();
    run_internal_git(store_git_dir, workspace_root, &["add", "--all", "--", "."])?;

    let dirty = run_internal_git(
        store_git_dir,
        workspace_root,
        &["diff", "--cached", "--name-only"],
    )?;
    if !dirty.trim().is_empty() || !has_head {
        let mut args = vec!["commit", "--no-verify", "-m", "[symphony] baseline"];
        if !has_head {
            args.push("--allow-empty");
        }
        run_internal_git(store_git_dir, workspace_root, &args)?;
    }

    Ok(())
}

/// Lists all workspace-relative files modified, added, deleted, or untracked relative to the
/// isolated internal checkpoint store's `HEAD`.
pub fn list_dirty_internal_files(store_git_dir: &Path, workspace_root: &Path) -> Vec<String> {
    let Ok(stdout) = run_internal_git_raw(
        store_git_dir,
        workspace_root,
        &["status", "--porcelain", "-z", "-uall", "--", "."],
    ) else {
        return Vec::new();
    };

    let mut out = BTreeSet::new();
    let mut entries = stdout.split(|&b| b == 0).peekable();
    while let Some(raw_entry) = entries.next() {
        if raw_entry.len() < 4 {
            continue;
        }
        let status_x = raw_entry[0];
        let status_y = raw_entry[1];
        let raw_rel = String::from_utf8_lossy(&raw_entry[3..]);
        let rel = raw_rel.trim_start_matches("./");
        if matches!(status_x, b'R' | b'C') || matches!(status_y, b'R' | b'C') {
            let _ = entries.next();
        }
        if !rel.is_empty() && !rel.starts_with(".git/") && !rel.starts_with(".symphony/") {
            out.insert(rel.to_string());
        }
    }
    out.into_iter().collect()
}

/// Stages only `req.modified_files` in Symphony's isolated internal Git store and records an
/// atomic checkpoint commit. Returns `Ok(None)` if no staged diff exists.
pub fn create_checkpoint_commit(
    store_git_dir: &Path,
    workspace_root: &Path,
    req: &CreateCheckpointCommitRequest,
) -> Result<Option<CreatedCheckpointCommit>> {
    if req.modified_files.is_empty() || !workspace_root.exists() {
        return Ok(None);
    }
    ensure_internal_checkpoint_repo(store_git_dir, workspace_root)?;

    let candidate_paths: Vec<String> = req
        .modified_files
        .iter()
        .map(|p| p.trim().trim_start_matches("./").to_string())
        .filter(|p| !p.is_empty() && !p.starts_with(".git/") && !p.starts_with(".symphony/"))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    if candidate_paths.is_empty() {
        return Ok(None);
    }

    // Filter out ephemeral untracked files created and deleted within the same turn.
    let mut unique_paths = Vec::new();
    for p in &candidate_paths {
        let on_disk = workspace_root.join(p).exists();
        let tracked = on_disk
            || run_internal_git(
                store_git_dir,
                workspace_root,
                &["ls-files", "--error-unmatch", "--", p],
            )
            .is_ok();
        if tracked {
            unique_paths.push(p.clone());
        }
    }
    if unique_paths.is_empty() {
        return Ok(None);
    }

    // Reset internal index to HEAD before staging just this checkpoint's files so partial
    // staging from an earlier failed call can never leak in.
    let _ = run_internal_git(store_git_dir, workspace_root, &["reset", "--quiet", "HEAD"]);

    let mut add_args: Vec<&str> = vec!["add", "--all", "--"];
    for p in &unique_paths {
        add_args.push(p.as_str());
    }
    run_internal_git(store_git_dir, workspace_root, &add_args)?;

    let mut numstat_args: Vec<&str> = vec!["diff", "--cached", "--numstat", "--"];
    for p in &unique_paths {
        numstat_args.push(p.as_str());
    }
    let numstat_raw = run_internal_git(store_git_dir, workspace_root, &numstat_args)?;
    let mut file_stats = Vec::new();
    for line in numstat_raw.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 3 {
            let additions = parts[0].trim().parse::<u32>().unwrap_or(0);
            let deletions = parts[1].trim().parse::<u32>().unwrap_or(0);
            let path = parts[2].trim().to_string();
            if !path.is_empty() {
                file_stats.push(CheckpointFileStat {
                    file_path: path,
                    additions,
                    deletions,
                });
            }
        }
    }

    if file_stats.is_empty() {
        return Ok(None);
    }

    let parent_sha = run_internal_git(store_git_dir, workspace_root, &["rev-parse", "HEAD"]).ok();

    let clean_summary = req
        .summary
        .lines()
        .next()
        .unwrap_or("Agent changes")
        .trim()
        .chars()
        .take(72)
        .collect::<String>();
    let mut message = format!(
        "[symphony] {}: {}\n\nSymphony-Checkpoint: {}\nSymphony-Goal: {}\nSymphony-Agent: {}\nSymphony-Role: {}",
        req.agent_label,
        if clean_summary.is_empty() {
            "Agent changes"
        } else {
            &clean_summary
        },
        req.checkpoint_id,
        req.goal_id,
        req.agent_label,
        req.agent_role,
    );
    if let Some(run_id) = req.run_id {
        message.push_str(&format!("\nSymphony-Run: {run_id}"));
    }

    run_internal_git(
        store_git_dir,
        workspace_root,
        &["commit", "--no-verify", "-m", &message],
    )?;

    let commit_sha = run_internal_git(store_git_dir, workspace_root, &["rev-parse", "HEAD"])?;

    Ok(Some(CreatedCheckpointCommit {
        commit_sha,
        parent_sha,
        store_git_dir: store_git_dir.to_path_buf(),
        files: file_stats,
    }))
}

/// Extracts the unified diff for a specific file in a checkpoint commit from the internal store.
pub fn get_checkpoint_file_diff(
    store_git_dir: &Path,
    workspace_root: &Path,
    commit_sha: &str,
    parent_sha: Option<&str>,
    file_path: &str,
) -> Result<String> {
    let raw = if let Some(parent) = parent_sha.filter(|s| !s.trim().is_empty()) {
        run_internal_git_raw(
            store_git_dir,
            workspace_root,
            &["diff", parent, commit_sha, "--", file_path],
        )?
    } else {
        run_internal_git_raw(
            store_git_dir,
            workspace_root,
            &["show", "--format=", commit_sha, "--", file_path],
        )?
    };
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn extract_commit_patch(
    store_git_dir: &Path,
    workspace_root: &Path,
    commit_sha: &str,
    parent_sha: Option<&str>,
    file_paths: Option<&[String]>,
) -> Result<String> {
    let mut args: Vec<&str> = if let Some(parent) = parent_sha.filter(|s| !s.trim().is_empty()) {
        vec!["diff", "--binary", parent, commit_sha]
    } else {
        vec!["show", "--binary", "--format=", commit_sha]
    };
    if let Some(paths) = file_paths {
        if !paths.is_empty() {
            args.push("--");
            for p in paths {
                args.push(p.as_str());
            }
        }
    }
    let raw = run_internal_git_raw(store_git_dir, workspace_root, &args)?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn list_commit_files(
    store_git_dir: &Path,
    workspace_root: &Path,
    commit_sha: &str,
    parent_sha: Option<&str>,
) -> Result<Vec<String>> {
    let raw = if let Some(parent) = parent_sha.filter(|s| !s.trim().is_empty()) {
        run_internal_git(
            store_git_dir,
            workspace_root,
            &["diff", "--name-only", parent, commit_sha],
        )?
    } else {
        run_internal_git(
            store_git_dir,
            workspace_root,
            &[
                "diff-tree",
                "--no-commit-id",
                "--name-only",
                "-r",
                commit_sha,
            ],
        )?
    };
    Ok(raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToString::to_string)
        .collect())
}

fn find_later_commits_touching_file(
    store_git_dir: &Path,
    workspace_root: &Path,
    commit_sha: &str,
    file_path: &str,
) -> Vec<String> {
    let range = format!("{commit_sha}..HEAD");
    match run_internal_git(
        store_git_dir,
        workspace_root,
        &["log", "--format=%H", &range, "--", file_path],
    ) {
        Ok(out) => out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToString::to_string)
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Cleanly reverse-applies one or more checkpoint commits (or individual files within them)
/// against `workspace_root` using Symphony's isolated internal Git store.
///
/// Never touches any external `.git` directory. If any hunk overlaps a later edit, zero files
/// are modified and [`GitUndoOutcome::Conflict`] is returned with the conflicting commit SHAs.
pub fn undo_checkpoint_commits(
    store_git_dir: &Path,
    workspace_root: &Path,
    targets: &[UndoTargetCommit],
    commit_message: &str,
) -> Result<GitUndoOutcome> {
    if targets.is_empty() {
        return Err(SymphonyError::Validation(
            "no checkpoint commits provided to undo".into(),
        ));
    }
    if !store_git_dir.join("HEAD").exists() {
        return Err(SymphonyError::Validation(
            "internal checkpoint store not initialized for this workspace".into(),
        ));
    }

    let mut prepared: Vec<(&UndoTargetCommit, Vec<String>, String)> = Vec::new();
    let mut all_target_files: BTreeSet<String> = BTreeSet::new();

    for target in targets {
        let files = match &target.file_paths {
            Some(list) if !list.is_empty() => list.clone(),
            _ => list_commit_files(
                store_git_dir,
                workspace_root,
                &target.commit_sha,
                target.parent_sha.as_deref(),
            )?,
        };
        let patch = extract_commit_patch(
            store_git_dir,
            workspace_root,
            &target.commit_sha,
            target.parent_sha.as_deref(),
            target.file_paths.as_deref(),
        )?;
        if patch.trim().is_empty() {
            continue;
        }
        for f in &files {
            all_target_files.insert(f.clone());
        }
        prepared.push((target, files, patch));
    }

    if prepared.is_empty() {
        return Err(SymphonyError::Validation(
            "selected checkpoint contains no diffable changes to undo".into(),
        ));
    }

    // Snapshot pre-undo bytes of all target files in memory so multi-target undo is 100% atomic.
    let mut pre_undo_bytes: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    for f in &all_target_files {
        let full = workspace_root.join(f);
        let bytes = if full.exists() {
            Some(std::fs::read(&full)?)
        } else {
            None
        };
        pre_undo_bytes.insert(f.clone(), bytes);
    }

    let mut applied_files: BTreeSet<String> = BTreeSet::new();

    for (target, files, patch) in &prepared {
        if let Err(err_detail) = run_internal_git_apply(
            store_git_dir,
            workspace_root,
            &["apply", "--reverse", "--check"],
            patch,
        ) {
            restore_files_from_memory(workspace_root, &applied_files, &pre_undo_bytes);

            let mut conflicts = Vec::new();
            for file in files {
                let single_patch = extract_commit_patch(
                    store_git_dir,
                    workspace_root,
                    &target.commit_sha,
                    target.parent_sha.as_deref(),
                    Some(std::slice::from_ref(file)),
                )
                .unwrap_or_default();
                let file_failed = single_patch.trim().is_empty()
                    || run_internal_git_apply(
                        store_git_dir,
                        workspace_root,
                        &["apply", "--reverse", "--check"],
                        &single_patch,
                    )
                    .is_err();
                if file_failed {
                    let later = find_later_commits_touching_file(
                        store_git_dir,
                        workspace_root,
                        &target.commit_sha,
                        file,
                    );
                    let sha = later
                        .first()
                        .cloned()
                        .unwrap_or_else(|| target.commit_sha.clone());
                    conflicts.push(GitUndoConflict {
                        file_path: file.clone(),
                        conflicting_commit_sha: sha,
                    });
                }
            }

            return Ok(GitUndoOutcome::Conflict {
                conflicts,
                detail: err_detail,
            });
        }

        if let Err(err_detail) = run_internal_git_apply(
            store_git_dir,
            workspace_root,
            &["apply", "--reverse"],
            patch,
        ) {
            restore_files_from_memory(workspace_root, &applied_files, &pre_undo_bytes);
            return Err(SymphonyError::Exec(format!(
                "failed applying reverse patch: {err_detail}"
            )));
        }
        for f in files {
            applied_files.insert(f.clone());
        }
    }

    // Record the revert in Symphony's isolated internal store (never touching external `.git`).
    let reverted_files: Vec<String> = applied_files.into_iter().collect();
    let _ = run_internal_git(store_git_dir, workspace_root, &["reset", "--quiet", "HEAD"]);
    let mut add_args: Vec<&str> = vec!["add", "--all", "--"];
    for f in &reverted_files {
        add_args.push(f.as_str());
    }
    run_internal_git(store_git_dir, workspace_root, &add_args)?;
    run_internal_git(
        store_git_dir,
        workspace_root,
        &[
            "commit",
            "--no-verify",
            "--allow-empty",
            "-m",
            commit_message,
        ],
    )?;

    let revert_commit_sha =
        run_internal_git(store_git_dir, workspace_root, &["rev-parse", "HEAD"])?;
    Ok(GitUndoOutcome::Reverted {
        revert_commit_sha,
        reverted_files,
    })
}

fn restore_files_from_memory(
    workspace_root: &Path,
    applied_files: &BTreeSet<String>,
    pre_undo_bytes: &BTreeMap<String, Option<Vec<u8>>>,
) {
    for f in applied_files {
        let full = workspace_root.join(f);
        match pre_undo_bytes.get(f) {
            Some(Some(bytes)) => {
                if let Some(parent) = full.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&full, bytes);
            }
            Some(None) => {
                let _ = std::fs::remove_file(&full);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::run_git_sync;
    use tempfile::tempdir;

    #[test]
    fn isolated_store_never_touches_external_git_and_handles_selective_undo_and_conflicts() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("symphony-data");
        let ext_repo = tmp.path().join("external-repo");
        let workspace = ext_repo.join("playground");
        std::fs::create_dir_all(workspace.join("games")).unwrap();

        // Initialize an external user Git repo with a subdirectory workspace.
        run_git_sync(&ext_repo, &["init", "-b", "main"]).unwrap();
        run_git_sync(&ext_repo, &["config", "user.name", "User"]).unwrap();
        run_git_sync(&ext_repo, &["config", "user.email", "user@example.com"]).unwrap();
        std::fs::write(
            workspace.join("games/auth.rs"),
            "fn check() -> bool {\n    false\n}\n",
        )
        .unwrap();
        run_git_sync(&ext_repo, &["add", "."]).unwrap();
        run_git_sync(&ext_repo, &["commit", "-m", "user initial commit"]).unwrap();

        let ext_head_before = run_git_sync(&ext_repo, &["rev-parse", "HEAD"]).unwrap();
        let ext_branches_before = run_git_sync(&ext_repo, &["branch", "--list"]).unwrap();

        let ws_id = Uuid::now_v7();
        let store_dir = checkpoint_store_dir(&data_dir, ws_id);

        // Turn 1 baseline
        sync_turn_baseline(&store_dir, &workspace).unwrap();

        // Subagent 1 edits games/auth.rs and creates pairing.rs
        std::fs::write(
            workspace.join("games/auth.rs"),
            "fn check() -> bool {\n    true // subagent 1\n}\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("pairing.rs"),
            "pub fn pin_ok(p: &str) -> bool { p.len() == 6 }\n",
        )
        .unwrap();

        let dirty = list_dirty_internal_files(&store_dir, &workspace);
        assert_eq!(dirty, vec!["games/auth.rs", "pairing.rs"]);

        let cp1_id = Uuid::now_v7();
        let cp1 = create_checkpoint_commit(
            &store_dir,
            &workspace,
            &CreateCheckpointCommitRequest {
                checkpoint_id: cp1_id,
                goal_id: Uuid::now_v7(),
                run_id: None,
                agent_role: "subagent".into(),
                agent_label: "Subagent · Auth".into(),
                summary: "Update auth and pairing".into(),
                modified_files: vec![
                    "games/auth.rs".into(),
                    "pairing.rs".into(),
                    "ephemeral-deleted.tmp".into(),
                ],
            },
        )
        .unwrap()
        .expect("cp1 should commit in isolated store");
        assert_eq!(cp1.files.len(), 2);

        // Later agent modifies overlapping line in games/auth.rs
        std::fs::write(
            workspace.join("games/auth.rs"),
            "fn check() -> bool {\n    true // later main agent\n}\n",
        )
        .unwrap();
        let cp2_id = Uuid::now_v7();
        let cp2 = create_checkpoint_commit(
            &store_dir,
            &workspace,
            &CreateCheckpointCommitRequest {
                checkpoint_id: cp2_id,
                goal_id: Uuid::now_v7(),
                run_id: None,
                agent_role: "conductor".into(),
                agent_label: "Main Agent".into(),
                summary: "Refine auth".into(),
                modified_files: vec!["games/auth.rs".into()],
            },
        )
        .unwrap()
        .expect("cp2 should commit in isolated store");

        // Verify external user Git repo is 100% UNTOUCHED (same HEAD, same branches, no .symphony dir).
        assert_eq!(
            run_git_sync(&ext_repo, &["rev-parse", "HEAD"]).unwrap(),
            ext_head_before
        );
        assert_eq!(
            run_git_sync(&ext_repo, &["branch", "--list"]).unwrap(),
            ext_branches_before
        );
        assert!(!workspace.join(".symphony").exists());

        // 1. Undoing cp1 as a whole detects overlap on games/auth.rs and leaves pairing.rs intact.
        let outcome = undo_checkpoint_commits(
            &store_dir,
            &workspace,
            &[UndoTargetCommit {
                checkpoint_id: cp1_id,
                commit_sha: cp1.commit_sha.clone(),
                parent_sha: cp1.parent_sha.clone(),
                file_paths: None,
            }],
            "[symphony] Revert Subagent · Auth",
        )
        .unwrap();
        match outcome {
            GitUndoOutcome::Conflict { conflicts, .. } => {
                assert_eq!(conflicts.len(), 1);
                assert_eq!(conflicts[0].file_path, "games/auth.rs");
                assert_eq!(conflicts[0].conflicting_commit_sha, cp2.commit_sha);
            }
            other => panic!("expected Conflict, got {other:?}"),
        }
        assert!(workspace.join("pairing.rs").exists());

        // 2. Single-file undo of pairing.rs succeeds cleanly.
        let file_undo = undo_checkpoint_commits(
            &store_dir,
            &workspace,
            &[UndoTargetCommit {
                checkpoint_id: cp1_id,
                commit_sha: cp1.commit_sha.clone(),
                parent_sha: cp1.parent_sha.clone(),
                file_paths: Some(vec!["pairing.rs".into()]),
            }],
            "[symphony] Revert pairing.rs",
        )
        .unwrap();
        assert!(matches!(file_undo, GitUndoOutcome::Reverted { .. }));
        assert!(!workspace.join("pairing.rs").exists());

        // 3. Undo cp2 first, then undo games/auth.rs from cp1 cleanly.
        let undo_cp2 = undo_checkpoint_commits(
            &store_dir,
            &workspace,
            &[UndoTargetCommit {
                checkpoint_id: cp2_id,
                commit_sha: cp2.commit_sha.clone(),
                parent_sha: cp2.parent_sha.clone(),
                file_paths: None,
            }],
            "[symphony] Revert Main Agent",
        )
        .unwrap();
        assert!(matches!(undo_cp2, GitUndoOutcome::Reverted { .. }));

        let undo_cp1_auth = undo_checkpoint_commits(
            &store_dir,
            &workspace,
            &[UndoTargetCommit {
                checkpoint_id: cp1_id,
                commit_sha: cp1.commit_sha.clone(),
                parent_sha: cp1.parent_sha.clone(),
                file_paths: Some(vec!["games/auth.rs".into()]),
            }],
            "[symphony] Revert games/auth.rs",
        )
        .unwrap();
        assert!(matches!(undo_cp1_auth, GitUndoOutcome::Reverted { .. }));
        assert_eq!(
            std::fs::read_to_string(workspace.join("games/auth.rs")).unwrap(),
            "fn check() -> bool {\n    false\n}\n"
        );

        // External Git repo is STILL 100% untouched after all undos!
        assert_eq!(
            run_git_sync(&ext_repo, &["rev-parse", "HEAD"]).unwrap(),
            ext_head_before
        );
    }
}
