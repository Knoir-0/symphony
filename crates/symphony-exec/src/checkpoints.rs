use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use symphony_core::{Result, SymphonyError};
use uuid::Uuid;

use crate::git::run_git_sync;

/// Resolved Git worktree and branch for an automation or session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeBranchInfo {
    pub worktree_path: PathBuf,
    pub branch_name: String,
}

/// Parameters for creating an atomic Git checkpoint commit.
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

/// Metadata returned after creating an atomic checkpoint commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedCheckpointCommit {
    pub commit_sha: String,
    pub parent_sha: Option<String>,
    pub branch_name: String,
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

/// Raw Git-level conflict reported when a reverse-patch cannot apply cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitUndoConflict {
    pub file_path: String,
    pub conflicting_commit_sha: String,
}

/// Outcome of attempting a clean reverse-patch undo in Git.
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

/// Returns `true` if `path` is inside an initialized Git repository with at least one commit.
pub fn is_git_repo_with_head(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    run_git_sync(path, &["rev-parse", "--verify", "HEAD"]).is_ok()
}

/// Lists all modified, added, deleted, or untracked workspace-relative file paths inside
/// `worktree_root` (excluding `.symphony/`). Used in isolated automation worktrees so changes
/// made via `run_shell` are also captured in checkpoints.
pub fn list_dirty_worktree_files(worktree_root: &Path) -> Vec<String> {
    let Ok(output) = Command::new("git")
        .current_dir(worktree_root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["status", "--porcelain", "-z", "-uall", "--", "."])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }

    let rel_prefix =
        run_git_sync(worktree_root, &["rev-parse", "--show-prefix"]).unwrap_or_default();
    let rel_prefix = rel_prefix.trim();

    // With `-z`, each record is `XY <path>\0` (and renames/copies have a second `<orig>\0`
    // entry immediately following; we skip the original path for `R`/`C` records).
    let mut out = BTreeSet::new();
    let mut entries = output.stdout.split(|&b| b == 0).peekable();
    while let Some(raw_entry) = entries.next() {
        if raw_entry.len() < 4 {
            continue;
        }
        let status_x = raw_entry[0];
        let status_y = raw_entry[1];
        let raw_rel = String::from_utf8_lossy(&raw_entry[3..]);
        let raw_rel = raw_rel.trim_start_matches("./");
        if matches!(status_x, b'R' | b'C') || matches!(status_y, b'R' | b'C') {
            let _ = entries.next();
        }

        let rel = if !rel_prefix.is_empty() {
            match raw_rel.strip_prefix(rel_prefix) {
                Some(stripped) => stripped,
                None => continue,
            }
        } else {
            raw_rel
        };

        if !rel.is_empty() && !rel.starts_with(".symphony/") {
            out.insert(rel.to_string());
        }
    }
    out.into_iter().collect()
}

/// Returns the current Git branch name (or `"HEAD"` if detached).
pub fn current_git_branch(path: &Path) -> Result<String> {
    if let Ok(branch) = run_git_sync(path, &["symbolic-ref", "--short", "HEAD"]) {
        if !branch.is_empty() {
            return Ok(branch);
        }
    }
    let abbrev = run_git_sync(path, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    Ok(if abbrev.is_empty() {
        "HEAD".to_string()
    } else {
        abbrev
    })
}

/// Sanitizes an automation name into a valid Git branch slug.
pub fn slugify_branch_segment(name: &str) -> String {
    let mut out = String::with_capacity(name.len().min(32));
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 28 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "run".to_string()
    } else {
        trimmed
    }
}

/// Ensures `.symphony/` is ignored in `.git/info/exclude` without modifying tracked `.gitignore`.
fn ensure_symphony_git_exclude(repo_root: &Path) -> Result<()> {
    let git_common = run_git_sync(repo_root, &["rev-parse", "--git-common-dir"])?;
    let common_dir = if Path::new(&git_common).is_absolute() {
        PathBuf::from(git_common)
    } else {
        repo_root.join(git_common)
    };
    let info_dir = common_dir.join("info");
    std::fs::create_dir_all(&info_dir)?;
    let exclude_path = info_dir.join("exclude");
    let existing = std::fs::read_to_string(&exclude_path).unwrap_or_default();
    if !existing.lines().any(|l| l.trim() == ".symphony/") {
        let mut updated = existing;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(".symphony/\n");
        std::fs::write(&exclude_path, updated)?;
    }
    Ok(())
}

/// Resolves the effective workspace directory inside a checked-out Git worktree.
///
/// `git worktree add` always checks out the repository root, so when `workspace_root`
/// is a subdirectory of a Git repository (non-empty `git rev-parse --show-prefix`),
/// the corresponding subdirectory inside `worktree_dir` must be returned.
fn resolve_worktree_workspace_dir(worktree_dir: PathBuf, rel_prefix: &str) -> PathBuf {
    let trimmed = rel_prefix.trim().trim_matches(|c| c == '/' || c == '\\');
    if trimmed.is_empty() {
        return worktree_dir;
    }
    let sub = worktree_dir.join(trimmed);
    if sub.is_dir() {
        sub
    } else {
        worktree_dir
    }
}

/// Ensures a persistent per-automation Git worktree exists under `<workspace_root>/.symphony/worktrees/`
/// checked out on a dedicated branch `symphony/auto/<slug>-<short8>`.
pub fn ensure_automation_worktree(
    workspace_root: &Path,
    default_branch: &str,
    automation_id: Uuid,
    automation_name: &str,
) -> Result<WorktreeBranchInfo> {
    if !is_git_repo_with_head(workspace_root) {
        return Err(SymphonyError::Validation(format!(
            "'{}' is not a Git repository with an initial commit",
            workspace_root.display()
        )));
    }
    ensure_symphony_git_exclude(workspace_root)?;

    let rel_prefix =
        run_git_sync(workspace_root, &["rev-parse", "--show-prefix"]).unwrap_or_default();

    let short_id = &automation_id.simple().to_string()[..8];
    let slug = slugify_branch_segment(automation_name);
    let branch_name = format!("symphony/auto/{slug}-{short_id}");
    let worktree_dir = workspace_root
        .join(".symphony")
        .join("worktrees")
        .join(format!("auto-{short_id}"));

    if worktree_dir.exists() && is_git_repo_with_head(&worktree_dir) {
        let active_branch = current_git_branch(&worktree_dir).unwrap_or(branch_name);
        return Ok(WorktreeBranchInfo {
            worktree_path: resolve_worktree_workspace_dir(worktree_dir, &rel_prefix),
            branch_name: active_branch,
        });
    }

    if let Some(parent) = worktree_dir.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let branch_exists = run_git_sync(
        workspace_root,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch_name}"),
        ],
    )
    .is_ok();

    let wt_str = worktree_dir.to_string_lossy().to_string();
    if branch_exists {
        run_git_sync(workspace_root, &["worktree", "add", &wt_str, &branch_name])?;
    } else {
        let base_ref = if !default_branch.trim().is_empty()
            && run_git_sync(workspace_root, &["rev-parse", "--verify", default_branch]).is_ok()
        {
            default_branch
        } else {
            "HEAD"
        };
        run_git_sync(
            workspace_root,
            &["worktree", "add", "-b", &branch_name, &wt_str, base_ref],
        )?;
    }

    Ok(WorktreeBranchInfo {
        worktree_path: resolve_worktree_workspace_dir(worktree_dir, &rel_prefix),
        branch_name,
    })
}

/// Stages only `req.modified_files` inside `worktree_root` and creates an atomic Git commit
/// with Symphony checkpoint trailers. Returns `Ok(None)` if no staged diff exists.
pub fn create_checkpoint_commit(
    worktree_root: &Path,
    req: &CreateCheckpointCommitRequest,
) -> Result<Option<CreatedCheckpointCommit>> {
    if req.modified_files.is_empty() || !is_git_repo_with_head(worktree_root) {
        return Ok(None);
    }

    let rel_prefix =
        run_git_sync(worktree_root, &["rev-parse", "--show-prefix"]).unwrap_or_default();
    let rel_prefix = rel_prefix.trim();

    let candidate_paths: Vec<String> = req
        .modified_files
        .iter()
        .map(|p| {
            let trimmed = p.trim().trim_start_matches("./");
            if !rel_prefix.is_empty() && !worktree_root.join(trimmed).exists() {
                trimmed.strip_prefix(rel_prefix).unwrap_or(trimmed)
            } else {
                trimmed
            }
            .to_string()
        })
        .filter(|p| !p.is_empty() && !p.starts_with(".symphony/"))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    if candidate_paths.is_empty() {
        return Ok(None);
    }

    // Stage only paths that exist on disk or are tracked by Git (skip ephemeral untracked files
    // that the agent created and deleted within the same turn).
    let mut unique_paths: Vec<String> = Vec::new();
    for p in &candidate_paths {
        let on_disk = worktree_root.join(p).exists();
        let tracked = on_disk
            || run_git_sync(worktree_root, &["ls-files", "--error-unmatch", "--", p]).is_ok();
        if tracked {
            unique_paths.push(p.clone());
        }
    }

    if unique_paths.is_empty() {
        return Ok(None);
    }

    // Stage only the agent's modified files (including deletions/new files) without touching unrelated WIP.
    let mut add_args: Vec<&str> = vec!["add", "--all", "--"];
    for p in &unique_paths {
        add_args.push(p.as_str());
    }
    run_git_sync(worktree_root, &add_args)?;

    // Inspect staged numstat for just those paths (relative to worktree_root so
    // subdirectory workspaces record workspace-relative paths).
    let mut numstat_args: Vec<&str> = vec!["diff", "--cached", "--relative", "--numstat", "--"];
    for p in &unique_paths {
        numstat_args.push(p.as_str());
    }
    let numstat_raw = run_git_sync(worktree_root, &numstat_args)?;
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

    unique_paths = file_stats.iter().map(|f| f.file_path.clone()).collect();
    let parent_sha = run_git_sync(worktree_root, &["rev-parse", "HEAD"]).ok();
    let branch_name = current_git_branch(worktree_root)?;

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

    let mut commit_args: Vec<String> = Vec::new();
    if run_git_sync(worktree_root, &["config", "user.name"]).is_err() {
        commit_args.push("-c".into());
        commit_args.push("user.name=Symphony".into());
    }
    if run_git_sync(worktree_root, &["config", "user.email"]).is_err() {
        commit_args.push("-c".into());
        commit_args.push("user.email=symphony@local".into());
    }
    commit_args.push("commit".into());
    commit_args.push("--no-verify".into());
    commit_args.push("-m".into());
    commit_args.push(message);
    commit_args.push("--".into());
    for p in &unique_paths {
        commit_args.push(p.clone());
    }
    let commit_arg_refs: Vec<&str> = commit_args.iter().map(String::as_str).collect();
    run_git_sync(worktree_root, &commit_arg_refs)?;

    let commit_sha = run_git_sync(worktree_root, &["rev-parse", "HEAD"])?;

    Ok(Some(CreatedCheckpointCommit {
        commit_sha,
        parent_sha,
        branch_name,
        files: file_stats,
    }))
}

/// Extracts the unified diff for a specific file in a checkpoint commit.
pub fn get_checkpoint_file_diff(
    worktree_root: &Path,
    commit_sha: &str,
    parent_sha: Option<&str>,
    file_path: &str,
) -> Result<String> {
    if let Some(parent) = parent_sha.filter(|s| !s.trim().is_empty()) {
        run_git_sync(
            worktree_root,
            &["diff", parent, commit_sha, "--", file_path],
        )
    } else {
        run_git_sync(
            worktree_root,
            &["show", "--format=", commit_sha, "--", file_path],
        )
    }
}

/// Extracts a raw patch for a commit (all files or a specific subset of files).
fn extract_commit_patch(
    worktree_root: &Path,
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
    let output = Command::new("git")
        .current_dir(worktree_root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(&args)
        .output()
        .map_err(|e| SymphonyError::Exec(format!("failed invoking git diff: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(SymphonyError::Exec(format!(
            "git {} failed: {stderr}",
            args.join(" ")
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_git_apply_with_stdin(
    worktree_root: &Path,
    args: &[&str],
    patch: &str,
) -> std::result::Result<(), String> {
    let mut child = Command::new("git")
        .current_dir(worktree_root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed spawning git apply: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(patch.as_bytes())
            .map_err(|e| format!("failed writing patch to git apply: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("failed waiting for git apply: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Err(if !stderr.is_empty() { stderr } else { stdout })
    }
}

/// Lists the workspace-relative files touched by `commit_sha`.
fn list_commit_files(
    worktree_root: &Path,
    commit_sha: &str,
    parent_sha: Option<&str>,
) -> Result<Vec<String>> {
    let raw = if let Some(parent) = parent_sha.filter(|s| !s.trim().is_empty()) {
        run_git_sync(
            worktree_root,
            &["diff", "--relative", "--name-only", parent, commit_sha],
        )?
    } else {
        run_git_sync(
            worktree_root,
            &[
                "diff-tree",
                "--no-commit-id",
                "--name-only",
                "--relative",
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

/// Finds later commits (`commit_sha..HEAD`) that modified `file_path`.
fn find_later_commits_touching_file(
    worktree_root: &Path,
    commit_sha: &str,
    file_path: &str,
) -> Vec<String> {
    let range = format!("{commit_sha}..HEAD");
    match run_git_sync(
        worktree_root,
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
/// in reverse chronological order.
///
/// Before mutating the working tree, every target is validated. If any hunk overlaps a later
/// edit, zero files are modified and [`GitUndoOutcome::Conflict`] is returned with the exact
/// conflicting later commit SHAs.
pub fn undo_checkpoint_commits(
    worktree_root: &Path,
    targets: &[UndoTargetCommit],
    commit_message: &str,
) -> Result<GitUndoOutcome> {
    if targets.is_empty() {
        return Err(SymphonyError::Validation(
            "no checkpoint commits provided to undo".into(),
        ));
    }
    if !is_git_repo_with_head(worktree_root) {
        return Err(SymphonyError::Validation(format!(
            "'{}' is not a valid Git worktree",
            worktree_root.display()
        )));
    }

    // Extract patches and target file lists first.
    let mut prepared: Vec<(&UndoTargetCommit, Vec<String>, String)> = Vec::new();
    let mut all_target_files: BTreeSet<String> = BTreeSet::new();

    for target in targets {
        let files = match &target.file_paths {
            Some(list) if !list.is_empty() => list.clone(),
            _ => list_commit_files(
                worktree_root,
                &target.commit_sha,
                target.parent_sha.as_deref(),
            )?,
        };
        let patch = extract_commit_patch(
            worktree_root,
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

    // Ensure none of the target files have unsaved local modifications that would be clobbered.
    let mut status_args: Vec<&str> = vec!["status", "--porcelain", "--"];
    for f in &all_target_files {
        status_args.push(f.as_str());
    }
    let dirty_status = run_git_sync(worktree_root, &status_args)?;
    if !dirty_status.trim().is_empty() {
        return Err(SymphonyError::Validation(format!(
            "target files have uncommitted local changes; commit or stash them before undoing:\n{}",
            dirty_status.trim()
        )));
    }

    // Dry-run validation: when undoing a single target, `--check` is exact.
    // For multi-target undo (e.g. a run with 2+ commits), we apply sequentially and rollback
    // via `git checkout -- <files>` + removing newly created files if a later step fails.
    let mut applied_files: BTreeSet<String> = BTreeSet::new();
    let mut pre_existing_files: BTreeMap<String, bool> = BTreeMap::new();
    for f in &all_target_files {
        pre_existing_files.insert(f.clone(), worktree_root.join(f).exists());
    }

    for (target, files, patch) in &prepared {
        if let Err(err_detail) =
            run_git_apply_with_stdin(worktree_root, &["apply", "--reverse", "--check"], patch)
        {
            rollback_working_tree_files(worktree_root, &applied_files, &pre_existing_files);

            // Identify which files conflicted and which later commits touched them.
            let mut conflicts = Vec::new();
            for file in files {
                let single_patch = extract_commit_patch(
                    worktree_root,
                    &target.commit_sha,
                    target.parent_sha.as_deref(),
                    Some(std::slice::from_ref(file)),
                )
                .unwrap_or_default();
                let file_failed = single_patch.trim().is_empty()
                    || run_git_apply_with_stdin(
                        worktree_root,
                        &["apply", "--reverse", "--check"],
                        &single_patch,
                    )
                    .is_err();
                if file_failed {
                    let later =
                        find_later_commits_touching_file(worktree_root, &target.commit_sha, file);
                    if let Some(latest_sha) = later.first() {
                        conflicts.push(GitUndoConflict {
                            file_path: file.clone(),
                            conflicting_commit_sha: latest_sha.clone(),
                        });
                    } else {
                        conflicts.push(GitUndoConflict {
                            file_path: file.clone(),
                            conflicting_commit_sha: target.commit_sha.clone(),
                        });
                    }
                }
            }

            return Ok(GitUndoOutcome::Conflict {
                conflicts,
                detail: err_detail,
            });
        }

        // Apply the verified reverse patch.
        if let Err(err_detail) =
            run_git_apply_with_stdin(worktree_root, &["apply", "--reverse"], patch)
        {
            rollback_working_tree_files(worktree_root, &applied_files, &pre_existing_files);
            return Err(SymphonyError::Exec(format!(
                "failed applying reverse patch: {err_detail}"
            )));
        }
        for f in files {
            applied_files.insert(f.clone());
        }
    }

    // Stage only the reverted files and commit.
    let reverted_files: Vec<String> = applied_files.into_iter().collect();
    let mut add_args: Vec<&str> = vec!["add", "--all", "--"];
    for f in &reverted_files {
        add_args.push(f.as_str());
    }
    run_git_sync(worktree_root, &add_args)?;

    let mut commit_args: Vec<String> = Vec::new();
    if run_git_sync(worktree_root, &["config", "user.name"]).is_err() {
        commit_args.push("-c".into());
        commit_args.push("user.name=Symphony".into());
    }
    if run_git_sync(worktree_root, &["config", "user.email"]).is_err() {
        commit_args.push("-c".into());
        commit_args.push("user.email=symphony@local".into());
    }
    commit_args.push("commit".into());
    commit_args.push("--no-verify".into());
    commit_args.push("-m".into());
    commit_args.push(commit_message.to_string());
    commit_args.push("--".into());
    for f in &reverted_files {
        commit_args.push(f.clone());
    }
    let commit_arg_refs: Vec<&str> = commit_args.iter().map(String::as_str).collect();
    run_git_sync(worktree_root, &commit_arg_refs)?;

    let revert_commit_sha = run_git_sync(worktree_root, &["rev-parse", "HEAD"])?;
    Ok(GitUndoOutcome::Reverted {
        revert_commit_sha,
        reverted_files,
    })
}

fn rollback_working_tree_files(
    worktree_root: &Path,
    applied_files: &BTreeSet<String>,
    pre_existing: &BTreeMap<String, bool>,
) {
    if applied_files.is_empty() {
        return;
    }
    let mut restore_existing: Vec<&str> = vec!["checkout", "HEAD", "--"];
    let mut to_remove: Vec<PathBuf> = Vec::new();
    for f in applied_files {
        if pre_existing.get(f).copied().unwrap_or(false) {
            restore_existing.push(f.as_str());
        } else {
            to_remove.push(worktree_root.join(f));
        }
    }
    if restore_existing.len() > 3 {
        let _ = run_git_sync(worktree_root, &restore_existing);
    }
    for p in to_remove {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn init_repo(dir: &Path) {
        run_git_sync(dir, &["init", "-b", "main"]).unwrap();
        run_git_sync(dir, &["config", "user.name", "Test"]).unwrap();
        run_git_sync(dir, &["config", "user.email", "test@local"]).unwrap();
        std::fs::write(dir.join("auth.rs"), "fn check() -> bool {\n    false\n}\n").unwrap();
        std::fs::write(dir.join("README.md"), "# Repo\n").unwrap();
        run_git_sync(dir, &["add", "."]).unwrap();
        run_git_sync(dir, &["commit", "-m", "initial"]).unwrap();
    }

    #[test]
    fn selective_undo_file_and_conflict_detection() {
        let tmp = tempdir().unwrap();
        init_repo(tmp.path());

        let auto_id = Uuid::now_v7();
        let wt =
            ensure_automation_worktree(tmp.path(), "main", auto_id, "Nightly Refactor").unwrap();
        assert!(wt
            .branch_name
            .starts_with("symphony/auto/nightly-refactor-"));

        // Subagent 1 edits auth.rs and pairing.rs
        std::fs::write(
            wt.worktree_path.join("auth.rs"),
            "fn check() -> bool {\n    true // subagent 1\n}\n",
        )
        .unwrap();
        std::fs::write(
            wt.worktree_path.join("pairing.rs"),
            "pub fn pin_ok(p: &str) -> bool { p.len() == 6 }\n",
        )
        .unwrap();

        let cp1_id = Uuid::now_v7();
        let cp1 = create_checkpoint_commit(
            &wt.worktree_path,
            &CreateCheckpointCommitRequest {
                checkpoint_id: cp1_id,
                goal_id: Uuid::now_v7(),
                run_id: None,
                agent_role: "subagent".into(),
                agent_label: "Subagent · Auth".into(),
                summary: "Update auth and pairing".into(),
                modified_files: vec!["auth.rs".into(), "pairing.rs".into()],
            },
        )
        .unwrap()
        .expect("cp1 should commit");
        assert_eq!(cp1.files.len(), 2);

        // Later commit modifies the exact same line in auth.rs
        std::fs::write(
            wt.worktree_path.join("auth.rs"),
            "fn check() -> bool {\n    true // later main agent\n}\n",
        )
        .unwrap();
        let cp2_id = Uuid::now_v7();
        let cp2 = create_checkpoint_commit(
            &wt.worktree_path,
            &CreateCheckpointCommitRequest {
                checkpoint_id: cp2_id,
                goal_id: Uuid::now_v7(),
                run_id: None,
                agent_role: "conductor".into(),
                agent_label: "Main Agent".into(),
                summary: "Refine auth".into(),
                modified_files: vec!["auth.rs".into()],
            },
        )
        .unwrap()
        .expect("cp2 should commit");

        // 1. Undoing cp1 as a whole must detect overlap on auth.rs and NOT touch pairing.rs
        let outcome = undo_checkpoint_commits(
            &wt.worktree_path,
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
                assert_eq!(conflicts[0].file_path, "auth.rs");
                assert_eq!(conflicts[0].conflicting_commit_sha, cp2.commit_sha);
            }
            other => panic!("expected Conflict, got {other:?}"),
        }
        assert!(wt.worktree_path.join("pairing.rs").exists());

        // 2. Undoing just pairing.rs from cp1 succeeds cleanly!
        let file_undo = undo_checkpoint_commits(
            &wt.worktree_path,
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
        assert!(!wt.worktree_path.join("pairing.rs").exists());

        // 3. Undo cp2 first, then undo auth.rs from cp1 cleanly!
        let undo_cp2 = undo_checkpoint_commits(
            &wt.worktree_path,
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
            &wt.worktree_path,
            &[UndoTargetCommit {
                checkpoint_id: cp1_id,
                commit_sha: cp1.commit_sha.clone(),
                parent_sha: cp1.parent_sha.clone(),
                file_paths: Some(vec!["auth.rs".into()]),
            }],
            "[symphony] Revert auth.rs",
        )
        .unwrap();
        assert!(matches!(undo_cp1_auth, GitUndoOutcome::Reverted { .. }));
        assert_eq!(
            std::fs::read_to_string(wt.worktree_path.join("auth.rs")).unwrap(),
            "fn check() -> bool {\n    false\n}\n"
        );
    }

    #[test]
    fn subdirectory_workspace_worktree_and_checkpoints() {
        let tmp = tempdir().unwrap();
        let repo_root = tmp.path();
        run_git_sync(repo_root, &["init", "-b", "main"]).unwrap();
        run_git_sync(repo_root, &["config", "user.name", "Test"]).unwrap();
        run_git_sync(repo_root, &["config", "user.email", "test@local"]).unwrap();
        std::fs::write(repo_root.join("index.html"), "<h1>Root</h1>\n").unwrap();
        let playground = repo_root.join("playground");
        std::fs::create_dir_all(playground.join("games/peg-panic")).unwrap();
        std::fs::write(
            playground.join("games/peg-panic/script.js"),
            "let paused = false;\n",
        )
        .unwrap();
        run_git_sync(repo_root, &["add", "."]).unwrap();
        run_git_sync(repo_root, &["commit", "-m", "initial"]).unwrap();

        let auto_id = Uuid::now_v7();
        let wt = ensure_automation_worktree(&playground, "main", auto_id, "Bug Fix").unwrap();
        assert!(
            wt.worktree_path.ends_with("playground"),
            "expected worktree_path to point to playground subdir, got {}",
            wt.worktree_path.display()
        );
        assert!(wt.worktree_path.join("games/peg-panic/script.js").is_file());

        // Second call (existing worktree path) must also resolve to the subdirectory.
        let wt_again = ensure_automation_worktree(&playground, "main", auto_id, "Bug Fix").unwrap();
        assert_eq!(wt_again.worktree_path, wt.worktree_path);

        // Edit an existing file and add a new file using workspace-relative paths.
        std::fs::write(
            wt.worktree_path.join("games/peg-panic/script.js"),
            "let paused = true;\n",
        )
        .unwrap();
        std::fs::write(
            wt.worktree_path.join("smoke-peg.js"),
            "console.log('ok');\n",
        )
        .unwrap();

        // `list_dirty_worktree_files` MUST strip the repo prefix (`playground/`) and return
        // workspace-relative paths so staging from `wt.worktree_path` succeeds.
        let dirty = list_dirty_worktree_files(&wt.worktree_path);
        assert_eq!(dirty, vec!["games/peg-panic/script.js", "smoke-peg.js"]);

        let cp_id = Uuid::now_v7();
        let mut modified_with_ephemeral = dirty;
        modified_with_ephemeral.push("ephemeral-deleted-in-turn.js".into());
        let cp = create_checkpoint_commit(
            &wt.worktree_path,
            &CreateCheckpointCommitRequest {
                checkpoint_id: cp_id,
                goal_id: Uuid::now_v7(),
                run_id: None,
                agent_role: "conductor".into(),
                agent_label: "Main Agent".into(),
                summary: "Pause on blur".into(),
                modified_files: modified_with_ephemeral,
            },
        )
        .unwrap()
        .expect("checkpoint commit should succeed in subdirectory workspace");

        let recorded_paths: Vec<&str> = cp.files.iter().map(|f| f.file_path.as_str()).collect();
        assert_eq!(
            recorded_paths,
            vec!["games/peg-panic/script.js", "smoke-peg.js"]
        );

        // Diff lookup must work with workspace-relative paths.
        let diff = get_checkpoint_file_diff(
            &wt.worktree_path,
            &cp.commit_sha,
            cp.parent_sha.as_deref(),
            "games/peg-panic/script.js",
        )
        .unwrap();
        assert!(diff.contains("let paused = true;"));

        // Single-file undo works cleanly.
        let single_undo = undo_checkpoint_commits(
            &wt.worktree_path,
            &[UndoTargetCommit {
                checkpoint_id: cp_id,
                commit_sha: cp.commit_sha.clone(),
                parent_sha: cp.parent_sha.clone(),
                file_paths: Some(vec!["smoke-peg.js".into()]),
            }],
            "[symphony] Revert smoke-peg.js",
        )
        .unwrap();
        assert!(matches!(single_undo, GitUndoOutcome::Reverted { .. }));
        assert!(!wt.worktree_path.join("smoke-peg.js").exists());
        assert_eq!(
            std::fs::read_to_string(wt.worktree_path.join("games/peg-panic/script.js")).unwrap(),
            "let paused = true;\n"
        );

        // Undo the remaining file from the checkpoint.
        let rest_undo = undo_checkpoint_commits(
            &wt.worktree_path,
            &[UndoTargetCommit {
                checkpoint_id: cp_id,
                commit_sha: cp.commit_sha.clone(),
                parent_sha: cp.parent_sha.clone(),
                file_paths: Some(vec!["games/peg-panic/script.js".into()]),
            }],
            "[symphony] Revert script.js",
        )
        .unwrap();
        assert!(matches!(rest_undo, GitUndoOutcome::Reverted { .. }));
        assert_eq!(
            std::fs::read_to_string(wt.worktree_path.join("games/peg-panic/script.js")).unwrap(),
            "let paused = false;\n"
        );
    }
}
