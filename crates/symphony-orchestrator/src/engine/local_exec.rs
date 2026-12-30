use std::path::{Path, PathBuf};
use std::time::Duration;

use symphony_core::domain::{CapabilityManifest, RegisteredWorkspace};
use symphony_core::{Result, SymphonyError};
use symphony_exec::{
    apply_coder_llm_output, authorize_workspace_access, checkpoint_store_dir,
    execute_exec_tool_with_checkpoint_store, list_scratch_snapshots, read_confined_files,
    run_sandboxed_verification, snapshot_workspace_files, worktree_checkpoint_store_dir,
    ApplyChangesResult, ExecCheckpointContext, ToolExecutionOutput, VerificationReport,
    WorkspaceFileContent, WorkspaceSnapshot,
};

use super::{BoxFuture, WorkspaceExecPort};

/// Canonical local [`WorkspaceExecPort`] backed by `symphony-exec`.
///
/// Enforces `NodeCapability::CodeExec` and path confinement via `manifest` on every operation
/// and runs blocking git/filesystem calls on `tokio::task::spawn_blocking`.
#[derive(Debug, Clone)]
pub struct LocalWorkspaceExecPort {
    manifest: CapabilityManifest,
    data_dir: Option<PathBuf>,
    scratch_scope: Option<String>,
}

impl LocalWorkspaceExecPort {
    pub fn new(manifest: CapabilityManifest) -> Self {
        Self {
            manifest,
            data_dir: None,
            scratch_scope: None,
        }
    }

    pub fn with_data_dir(mut self, data_dir: PathBuf) -> Self {
        self.data_dir = Some(data_dir);
        self
    }

    pub fn with_scratch_scope(mut self, scope: impl Into<String>) -> Self {
        self.scratch_scope = Some(scope.into());
        self
    }
}

impl WorkspaceExecPort for LocalWorkspaceExecPort {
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

    fn execute_tool(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        tool_name: String,
        arguments: serde_json::Value,
    ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
        let manifest = self.manifest.clone();
        let data_dir = self.data_dir.clone();
        let scratch_scope = self.scratch_scope.clone();
        Box::pin(async move {
            let ws_root = Path::new(&workspace.root_path);
            let wt_root = Path::new(&worktree_path);
            let checkpoint_ctx = data_dir.map(|dir| {
                let same_root = ws_root
                    .canonicalize()
                    .ok()
                    .zip(wt_root.canonicalize().ok())
                    .is_some_and(|(a, b)| a == b);
                let store_git_dir = if same_root {
                    checkpoint_store_dir(&dir, workspace.id)
                } else {
                    worktree_checkpoint_store_dir(&dir, wt_root)
                };
                ExecCheckpointContext {
                    store_git_dir,
                    scope: scratch_scope.unwrap_or_else(|| "default".to_string()),
                }
            });
            execute_exec_tool_with_checkpoint_store(
                &manifest,
                ws_root,
                wt_root,
                &tool_name,
                &arguments,
                checkpoint_ctx.as_ref(),
            )
            .await
        })
    }

    fn list_scratch_snapshots(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
    ) -> BoxFuture<'_, Result<Vec<String>>> {
        let data_dir = self.data_dir.clone();
        let scratch_scope = self.scratch_scope.clone();
        Box::pin(async move {
            let Some(dir) = data_dir else {
                return Ok(Vec::new());
            };
            tokio::task::spawn_blocking(move || {
                let ws_root = Path::new(&workspace.root_path);
                let wt_root = Path::new(&worktree_path);
                let same_root = ws_root
                    .canonicalize()
                    .ok()
                    .zip(wt_root.canonicalize().ok())
                    .is_some_and(|(a, b)| a == b);
                let store_git_dir = if same_root {
                    checkpoint_store_dir(&dir, workspace.id)
                } else {
                    worktree_checkpoint_store_dir(&dir, wt_root)
                };
                let scope = scratch_scope.unwrap_or_else(|| "default".to_string());
                Ok(list_scratch_snapshots(&store_git_dir, wt_root, &scope))
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("list_scratch_snapshots join error: {e}")))?
        })
    }
}
