use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use symphony_core::{Result, SymphonyError};

/// Metadata discovered when inspecting a candidate local Git repository for registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRepoMetadata {
    pub root_path: String,
    pub repo_name: String,
    pub default_branch: String,
    pub suggested_test_command: Option<String>,
    pub head_commit: Option<String>,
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
