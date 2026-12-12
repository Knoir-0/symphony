use std::path::Path;
use std::time::Duration;

use symphony_core::domain::{CapabilityManifest, RegisteredWorkspace};
use symphony_core::{Result, SymphonyError};
use symphony_exec::{
    apply_coder_llm_output, authorize_workspace_access, capture_worktree_diff,
    commit_worktree_checkpoint, discard_goal_worktree, execute_exec_tool, merge_goal_worktree,
    provision_goal_worktree, read_confined_files, run_sandboxed_verification,
    snapshot_workspace_files, ApplyChangesResult, DiscardWorktreeResult, MergeWorktreeResult,
    ToolExecutionOutput, VerificationReport, WorkspaceFileContent, WorkspaceSnapshot,
    WorktreeDiffSummary, WorktreeProvisionResult,
};
use uuid::Uuid;

use super::{BoxFuture, WorkspaceExecPort};

/// Canonical local [`WorkspaceExecPort`] backed by `symphony-exec`.
///
/// Enforces `NodeCapability::CodeExec` and path confinement via `manifest` on every operation
/// and runs blocking git/filesystem calls on `tokio::task::spawn_blocking`.
#[derive(Debug, Clone)]
pub struct LocalWorkspaceExecPort {
    manifest: CapabilityManifest,
}

impl LocalWorkspaceExecPort {
    pub fn new(manifest: CapabilityManifest) -> Self {
        Self { manifest }
    }
}

impl WorkspaceExecPort for LocalWorkspaceExecPort {
    fn provision_worktree(
        &self,
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
    ) -> BoxFuture<'_, Result<WorktreeProvisionResult>> {
        let manifest = self.manifest.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                provision_goal_worktree(&manifest, &workspace, goal_id)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("worktree task join error: {e}")))?
        })
    }

    fn snapshot_files(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
    ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
        let manifest = self.manifest.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let confined = authorize_workspace_access(
                    &manifest,
                    Path::new(&workspace.root_path),
                    Path::new(&worktree_path),
                )?;
                snapshot_workspace_files(&manifest, &confined, 48, 1_800)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("snapshot task join error: {e}")))?
        })
    }

    fn read_files(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        paths: Vec<String>,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
        let manifest = self.manifest.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let confined = authorize_workspace_access(
                    &manifest,
                    Path::new(&workspace.root_path),
                    Path::new(&worktree_path),
                )?;
                read_confined_files(&manifest, &confined, &paths, 24_576)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("read_files join error: {e}")))?
        })
    }

    fn apply_coder_output(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        raw_output: String,
    ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
        let manifest = self.manifest.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let confined = authorize_workspace_access(
                    &manifest,
                    Path::new(&workspace.root_path),
                    Path::new(&worktree_path),
                )?;
                apply_coder_llm_output(&manifest, &confined, &raw_output)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("apply_coder join error: {e}")))?
        })
    }

    fn run_verification(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        command_override: Option<String>,
    ) -> BoxFuture<'_, Result<VerificationReport>> {
        let manifest = self.manifest.clone();
        Box::pin(async move {
            let cmd = command_override.or_else(|| workspace.test_command.clone());
            run_sandboxed_verification(
                &manifest,
                Path::new(&workspace.root_path),
                Path::new(&worktree_path),
                cmd.as_deref(),
                Duration::from_secs(90),
            )
            .await
        })
    }

    fn capture_diff_and_checkpoint(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        commit_message: String,
    ) -> BoxFuture<'_, Result<WorktreeDiffSummary>> {
        let manifest = self.manifest.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let confined = authorize_workspace_access(
                    &manifest,
                    Path::new(&workspace.root_path),
                    Path::new(&worktree_path),
                )?;
                let diff = capture_worktree_diff(&confined, &workspace.default_branch)?;
                let _ = commit_worktree_checkpoint(&confined, &commit_message)?;
                Ok::<WorktreeDiffSummary, SymphonyError>(diff)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("capture_diff join error: {e}")))?
        })
    }

    fn merge_worktree(
        &self,
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
        commit_title: String,
    ) -> BoxFuture<'_, Result<MergeWorktreeResult>> {
        let manifest = self.manifest.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                merge_goal_worktree(&manifest, &workspace, goal_id, &commit_title)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("merge_worktree join error: {e}")))?
        })
    }

    fn discard_worktree(
        &self,
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
    ) -> BoxFuture<'_, Result<DiscardWorktreeResult>> {
        let manifest = self.manifest.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                discard_goal_worktree(&manifest, &workspace, goal_id)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("discard_worktree join error: {e}")))?
        })
    }

    fn execute_tool(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        tool_name: String,
        arguments: serde_json::Value,
    ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
        let manifest = self.manifest.clone();
        Box::pin(async move {
            execute_exec_tool(
                &manifest,
                Path::new(&workspace.root_path),
                Path::new(&worktree_path),
                &tool_name,
                &arguments,
            )
            .await
        })
    }
}
