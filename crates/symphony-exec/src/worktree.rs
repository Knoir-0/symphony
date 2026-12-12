use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use symphony_core::domain::{CapabilityManifest, NodeCapability, RegisteredWorkspace};
use symphony_core::{Result, SymphonyError};
use uuid::Uuid;

use crate::goal_worktree_path;

/// Metadata discovered when inspecting a candidate local Git repository for registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRepoMetadata {
    pub root_path: String,
    pub repo_name: String,
    pub default_branch: String,
    pub suggested_test_command: Option<String>,
    pub head_commit: Option<String>,
}

/// Result of provisioning (or re-attaching) an isolated git worktree for a coding goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeProvisionResult {
    pub goal_id: Uuid,
    pub workspace_id: Uuid,
    pub worktree_path: String,
    pub branch_name: String,
    pub base_branch: String,
    pub reused_existing: bool,
}

/// Captured unified diff and change statistics from an isolated goal worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeDiffSummary {
    pub unified_diff: String,
    pub changed_files: Vec<String>,
    pub insertions: usize,
    pub deletions: usize,
    pub diff_sha256: String,
    pub head_commit: Option<String>,
    pub captured_at: DateTime<Utc>,
}

/// Result of approving and merging an isolated goal worktree back into `default_branch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeWorktreeResult {
    pub goal_id: Uuid,
    pub merged_branch: String,
    pub target_branch: String,
    pub merge_commit: String,
    pub worktree_removed: bool,
}

/// Result of discarding an isolated goal worktree and deleting its temporary branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscardWorktreeResult {
    pub goal_id: Uuid,
    pub discarded_branch: String,
    pub worktree_removed: bool,
}

/// Canonical temporary git branch name for an autonomous goal.
pub fn goal_branch_name(goal_id: Uuid) -> String {
    let simple = goal_id.simple().to_string();
    format!("symphony/goal-{}", &simple[..12])
}

pub(crate) fn run_git_sync(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .output()
        .map_err(|e| SymphonyError::Exec(format!("failed invoking git {:?}: {e}", args)))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(SymphonyError::Exec(format!(
            "git {} failed: {}",
            args.join(" "),
            detail
        )));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Inspects a local filesystem path, confirming it is a valid Git repository and detecting
/// its canonical toplevel root, active/default branch, and standard test command.
pub fn inspect_git_repository(candidate_path: &Path) -> Result<GitRepoMetadata> {
    if !candidate_path.exists() {
        return Err(SymphonyError::NotFound(format!(
            "workspace path '{}' does not exist",
            candidate_path.display()
        )));
    }
    let canon = candidate_path.canonicalize()?;
    let toplevel_raw = run_git_sync(&canon, &["rev-parse", "--show-toplevel"]).map_err(|_| {
        SymphonyError::Validation(format!(
            "'{}' is not inside an initialized Git repository",
            canon.display()
        ))
    })?;
    let root = PathBuf::from(toplevel_raw).canonicalize()?;

    let repo_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspace")
        .to_string();

    let symbolic = run_git_sync(&root, &["symbolic-ref", "--short", "HEAD"]).ok();
    let default_branch = symbolic
        .filter(|b| !b.is_empty())
        .or_else(|| {
            run_git_sync(&root, &["rev-parse", "--abbrev-ref", "HEAD"])
                .ok()
                .filter(|b| !b.is_empty() && b != "HEAD")
        })
        .unwrap_or_else(|| "main".to_string());

    let head_commit = run_git_sync(&root, &["rev-parse", "HEAD"]).ok();
    let suggested_test_command = crate::runner::detect_default_test_command(&root);

    Ok(GitRepoMetadata {
        root_path: root.display().to_string(),
        repo_name,
        default_branch,
        suggested_test_command,
        head_commit,
    })
}

/// Ensures `.symphony/` is listed in `<git-dir>/info/exclude` so isolated worktrees inside
/// `<workspace_root>/.symphony/worktrees/` never appear as untracked files in `git status`.
pub fn ensure_symphony_git_exclude(workspace_root: &Path) -> Result<()> {
    let git_common = run_git_sync(workspace_root, &["rev-parse", "--git-common-dir"])?;
    let git_dir = if Path::new(&git_common).is_absolute() {
        PathBuf::from(git_common)
    } else {
        workspace_root.join(git_common)
    };
    let info_dir = git_dir.join("info");
    std::fs::create_dir_all(&info_dir)?;
    let exclude_path = info_dir.join("exclude");
    let existing = std::fs::read_to_string(&exclude_path).unwrap_or_default();
    if !existing
        .lines()
        .any(|line| matches!(line.trim(), ".symphony" | ".symphony/" | "/.symphony/"))
    {
        let mut updated = existing;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(".symphony/\n");
        std::fs::write(&exclude_path, updated)?;
    }
    Ok(())
}

/// Provisions an isolated git worktree at `<workspace_root>/.symphony/worktrees/goal-<goal_id>`
/// on dedicated branch `symphony/goal-<short_id>` (`PLAN.md` §6.4).
pub fn provision_goal_worktree(
    host_manifest: &CapabilityManifest,
    workspace: &RegisteredWorkspace,
    goal_id: Uuid,
) -> Result<WorktreeProvisionResult> {
    if !host_manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "node {} does not have opt-in code_exec authorization",
            host_manifest.node_id
        )));
    }

    let ws_root = PathBuf::from(&workspace.root_path).canonicalize()?;
    ensure_symphony_git_exclude(&ws_root)?;

    // Ensure repository has at least one initial commit so `git worktree add` succeeds.
    if run_git_sync(&ws_root, &["rev-parse", "--verify", "HEAD"]).is_err() {
        return Err(SymphonyError::Validation(format!(
            "workspace '{}' has no commits yet; create an initial git commit before running autonomous goals",
            workspace.name
        )));
    }

    let _ = run_git_sync(&ws_root, &["worktree", "prune"]);

    let wt_path = goal_worktree_path(&ws_root, goal_id);
    let branch = goal_branch_name(goal_id);

    if wt_path.join(".git").exists() {
        let canon_wt = wt_path.canonicalize()?;
        return Ok(WorktreeProvisionResult {
            goal_id,
            workspace_id: workspace.id,
            worktree_path: canon_wt.display().to_string(),
            branch_name: branch,
            base_branch: workspace.default_branch.clone(),
            reused_existing: true,
        });
    }

    if let Some(parent) = wt_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let base_ref = if run_git_sync(
        &ws_root,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{}", workspace.default_branch),
        ],
    )
    .is_ok()
    {
        workspace.default_branch.clone()
    } else {
        "HEAD".to_string()
    };

    let wt_str = wt_path.to_string_lossy().to_string();
    run_git_sync(
        &ws_root,
        &["worktree", "add", "-B", &branch, &wt_str, &base_ref],
    )?;

    let canon_wt = wt_path.canonicalize()?;
    Ok(WorktreeProvisionResult {
        goal_id,
        workspace_id: workspace.id,
        worktree_path: canon_wt.display().to_string(),
        branch_name: branch,
        base_branch: base_ref,
        reused_existing: false,
    })
}

fn stage_clean_untracked_files(canon_wt: &Path, intent_only: bool) {
    if let Ok(untracked) = run_git_sync(canon_wt, &["ls-files", "--others", "--exclude-standard"]) {
        for rel in untracked
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !crate::tools::should_skip_repo_path(s))
        {
            if intent_only {
                let _ = run_git_sync(canon_wt, &["add", "-N", "--", rel]);
            } else {
                let _ = run_git_sync(canon_wt, &["add", "--", rel]);
            }
        }
    }
}

/// Captures a complete unified diff (including newly created files) inside an isolated goal worktree
/// relative to `base_branch`.
pub fn capture_worktree_diff(
    worktree_path: &Path,
    base_branch: &str,
) -> Result<WorktreeDiffSummary> {
    let canon_wt = worktree_path.canonicalize()?;

    // Mark clean untracked source files with intent-to-add (`git add -N`) so `git diff` includes newly created files
    // without accidentally staging ephemeral test caches (`__pycache__`, `.pyc`, `target/`, etc.)!
    stage_clean_untracked_files(&canon_wt, true);

    let compare_target = if run_git_sync(&canon_wt, &["rev-parse", "--verify", base_branch]).is_ok()
    {
        base_branch
    } else {
        "HEAD"
    };

    let raw_diff_out = Command::new("git")
        .current_dir(&canon_wt)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["diff", "--no-color", compare_target, "--", "."])
        .output()
        .map_err(|e| SymphonyError::Exec(format!("failed running git diff: {e}")))?;

    let unified_diff = String::from_utf8_lossy(&raw_diff_out.stdout).to_string();

    let name_only = run_git_sync(
        &canon_wt,
        &["diff", "--name-only", compare_target, "--", "."],
    )
    .unwrap_or_default();
    let changed_files: Vec<String> = name_only
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !crate::tools::should_skip_repo_path(s))
        .map(ToString::to_string)
        .collect();

    let mut insertions = 0usize;
    let mut deletions = 0usize;
    for line in unified_diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            insertions += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            deletions += 1;
        }
    }

    let mut hasher = Sha256::new();
    hasher.update(unified_diff.as_bytes());
    let diff_sha256 = hex::encode(hasher.finalize());
    let head_commit = run_git_sync(&canon_wt, &["rev-parse", "HEAD"]).ok();

    Ok(WorktreeDiffSummary {
        unified_diff,
        changed_files,
        insertions,
        deletions,
        diff_sha256,
        head_commit,
        captured_at: Utc::now(),
    })
}

/// Stages and commits all changes inside the isolated goal worktree onto its `symphony/goal-*` branch
/// (leaving the user's `main` branch completely untouched until explicit review approval).
pub fn commit_worktree_checkpoint(worktree_path: &Path, message: &str) -> Result<Option<String>> {
    let canon_wt = worktree_path.canonicalize()?;
    run_git_sync(&canon_wt, &["add", "-u"])?;
    stage_clean_untracked_files(&canon_wt, false);

    let staged = run_git_sync(&canon_wt, &["diff", "--cached", "--name-only"])?;
    if staged.trim().is_empty() {
        return Ok(run_git_sync(&canon_wt, &["rev-parse", "HEAD"]).ok());
    }

    run_git_sync(
        &canon_wt,
        &[
            "-c",
            "user.name=Symphony Agent",
            "-c",
            "user.email=agent@symphony.local",
            "commit",
            "-m",
            message,
        ],
    )?;

    let commit_sha = run_git_sync(&canon_wt, &["rev-parse", "HEAD"])?;
    Ok(Some(commit_sha))
}

/// Merges a verified goal worktree branch into `workspace.default_branch`, cleans up the isolated
/// worktree directory, and deletes the temporary `symphony/goal-*` branch (`PLAN.md` §6.4 & §8.4).
pub fn merge_goal_worktree(
    host_manifest: &CapabilityManifest,
    workspace: &RegisteredWorkspace,
    goal_id: Uuid,
    commit_title: &str,
) -> Result<MergeWorktreeResult> {
    if !host_manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "node {} does not have opt-in code_exec authorization",
            host_manifest.node_id
        )));
    }

    let ws_root = PathBuf::from(&workspace.root_path).canonicalize()?;
    let wt_path = goal_worktree_path(&ws_root, goal_id);
    let branch = goal_branch_name(goal_id);

    if wt_path.exists() {
        let _ = commit_worktree_checkpoint(&wt_path, commit_title)?;
    }

    // Ensure main workspace has no conflicting uncommitted tracked edits before merging.
    let main_status = run_git_sync(&ws_root, &["status", "--porcelain", "--untracked-files=no"])?;
    if !main_status.trim().is_empty() {
        return Err(SymphonyError::Validation(format!(
            "Main workspace '{}' has uncommitted local changes; commit or stash them before merging '{}'",
            workspace.name, branch
        )));
    }

    // Remove the isolated worktree first so its branch lock is cleanly released if needed, keeping the branch ref.
    let mut worktree_removed = false;
    if wt_path.exists() {
        let wt_str = wt_path.to_string_lossy().to_string();
        run_git_sync(&ws_root, &["worktree", "remove", "--force", &wt_str])?;
        worktree_removed = true;
    }
    let _ = run_git_sync(&ws_root, &["worktree", "prune"]);

    // Checkout target branch in primary workspace if not already active.
    let active_branch =
        run_git_sync(&ws_root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    if active_branch != workspace.default_branch {
        run_git_sync(&ws_root, &["checkout", &workspace.default_branch])?;
    }

    let merge_msg = format!("Merge Symphony goal: {commit_title}");
    run_git_sync(
        &ws_root,
        &[
            "-c",
            "user.name=Symphony Agent",
            "-c",
            "user.email=agent@symphony.local",
            "merge",
            "--no-ff",
            "-m",
            &merge_msg,
            &branch,
        ],
    )?;

    let merge_commit = run_git_sync(&ws_root, &["rev-parse", "HEAD"])?;
    let _ = run_git_sync(&ws_root, &["branch", "-d", &branch]);

    Ok(MergeWorktreeResult {
        goal_id,
        merged_branch: branch,
        target_branch: workspace.default_branch.clone(),
        merge_commit,
        worktree_removed,
    })
}

/// Discards an isolated goal worktree and deletes its `symphony/goal-*` branch without touching `default_branch`.
pub fn discard_goal_worktree(
    host_manifest: &CapabilityManifest,
    workspace: &RegisteredWorkspace,
    goal_id: Uuid,
) -> Result<DiscardWorktreeResult> {
    if !host_manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "node {} does not have opt-in code_exec authorization",
            host_manifest.node_id
        )));
    }

    let ws_root = PathBuf::from(&workspace.root_path).canonicalize()?;
    let wt_path = goal_worktree_path(&ws_root, goal_id);
    let branch = goal_branch_name(goal_id);

    let mut worktree_removed = false;
    if wt_path.exists() {
        let wt_str = wt_path.to_string_lossy().to_string();
        if run_git_sync(&ws_root, &["worktree", "remove", "--force", &wt_str]).is_err() {
            let _ = std::fs::remove_dir_all(&wt_path);
        }
        worktree_removed = true;
    }
    let _ = run_git_sync(&ws_root, &["worktree", "prune"]);
    let _ = run_git_sync(&ws_root, &["branch", "-D", &branch]);

    Ok(DiscardWorktreeResult {
        goal_id,
        discarded_branch: branch,
        worktree_removed,
    })
}
