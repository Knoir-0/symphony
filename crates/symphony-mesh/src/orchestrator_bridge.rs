use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use symphony_core::domain::{NodeCapability, NodeId, RegisteredWorkspace};
use symphony_core::{Result, SymphonyError};
use symphony_exec::{
    ApplyChangesResult, ToolExecutionOutput, WorkspaceFileContent, WorkspaceSnapshot,
};
use symphony_orchestrator::{
    BoxFuture, ElectionCandidate, InferenceMeshPort, LocalWorkspaceExecPort, WorkspaceExecPort,
};
use uuid::Uuid;

use crate::transport::{build_mtls_http_client, format_reqwest_error};
use crate::MeshInner;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RemoteExecRpcRequest {
    SnapshotFiles {
        workspace_id: Uuid,
        worktree_path: String,
    },
    ReadFiles {
        workspace_id: Uuid,
        worktree_path: String,
        paths: Vec<String>,
    },
    ApplyCoderOutput {
        workspace_id: Uuid,
        worktree_path: String,
        raw_output: String,
    },
    ExecuteTool {
        workspace_id: Uuid,
        worktree_path: String,
        tool_name: String,
        arguments: serde_json::Value,
    },
}

/// Response returned by `POST /mesh/v1/exec/rpc`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "result", content = "data", rename_all = "snake_case")]
pub enum RemoteExecRpcResponse {
    Snapshot(WorkspaceSnapshot),
    Files(Vec<WorkspaceFileContent>),
    Applied(ApplyChangesResult),
    ToolResult(ToolExecutionOutput),
}

/// Executes an incoming or local `RemoteExecRpcRequest` against this node's registered workspaces,
/// enforcing `NodeCapability::CodeExec` and path confinement inside `workspace.root_path`.
pub async fn execute_local_exec_rpc(
    inner: &MeshInner,
    req: RemoteExecRpcRequest,
) -> Result<RemoteExecRpcResponse> {
    let manifest = inner.build_local_capability_manifest().await?;
    if !manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "host '{}' ({}) does not have opt-in code_exec enabled",
            manifest.display_name, manifest.node_id
        )));
    }

    let load_ws = |ws_id: Uuid| -> Result<RegisteredWorkspace> {
        inner.runtime.store().get_workspace(ws_id)?.ok_or_else(|| {
            SymphonyError::NotFound(format!("workspace {ws_id} not registered on host"))
        })
    };

    let local_exec =
        LocalWorkspaceExecPort::new(manifest).with_data_dir(inner.runtime.paths().data_dir.clone());

    match req {
        RemoteExecRpcRequest::SnapshotFiles {
            workspace_id,
            worktree_path,
        } => {
            let ws = load_ws(workspace_id)?;
            Ok(RemoteExecRpcResponse::Snapshot(
                local_exec.snapshot_files(ws, worktree_path).await?,
            ))
        }
        RemoteExecRpcRequest::ReadFiles {
            workspace_id,
            worktree_path,
            paths,
        } => {
            let ws = load_ws(workspace_id)?;
            Ok(RemoteExecRpcResponse::Files(
                local_exec.read_files(ws, worktree_path, paths).await?,
            ))
        }
        RemoteExecRpcRequest::ApplyCoderOutput {
            workspace_id,
            worktree_path,
            raw_output,
        } => {
            let ws = load_ws(workspace_id)?;
            Ok(RemoteExecRpcResponse::Applied(
                local_exec
                    .apply_coder_output(ws, worktree_path, raw_output)
                    .await?,
            ))
        }
        RemoteExecRpcRequest::ExecuteTool {
            workspace_id,
            worktree_path,
            tool_name,
            arguments,
        } => {
            let ws = load_ws(workspace_id)?;
            Ok(RemoteExecRpcResponse::ToolResult(
                local_exec
                    .execute_tool(ws, worktree_path, tool_name, arguments)
                    .await?,
            ))
        }
    }
}

pub(crate) struct MeshOrchestratorInferenceAdapter {
    pub(crate) inner: Arc<MeshInner>,
}

impl InferenceMeshPort for MeshOrchestratorInferenceAdapter {
    fn local_node_identity(&self) -> Result<(NodeId, String)> {
        let cfg = self.inner.runtime.node_config()?;
        Ok((cfg.node_id, cfg.display_name))
    }

    fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
        Box::pin(async move {
            let candidates = self
                .inner
                .live_peers
                .read()
                .map(|g| {
                    g.values()
                        .filter(|p| p.online)
                        .map(|p| ElectionCandidate {
                            manifest: p.manifest.clone(),
                            platform: p.platform,
                            has_cached_models: !p.cached_models.is_empty(),
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            Ok(candidates)
        })
    }

}

pub(crate) struct MeshWorkspaceExecAdapter {
    pub(crate) inner: Arc<MeshInner>,
}

impl MeshWorkspaceExecAdapter {
    async fn dispatch_exec_rpc(
        &self,
        workspace: &RegisteredWorkspace,
        req: RemoteExecRpcRequest,
    ) -> Result<RemoteExecRpcResponse> {
        let local_cfg = self.inner.runtime.node_config()?;
        let is_local_owner = match workspace.owner_node_id {
            None => true,
            Some(ref owner_id) => *owner_id == local_cfg.node_id,
        };

        if is_local_owner {
            return execute_local_exec_rpc(&self.inner, req).await;
        }

        let owner_id = workspace
            .owner_node_id
            .as_ref()
            .expect("remote workspace owner_id");
        let peer_entry = self
            .inner
            .live_peers
            .read()
            .map_err(|_| SymphonyError::Network("peer table lock poisoned".into()))?
            .get(owner_id)
            .cloned()
            .ok_or_else(|| {
                SymphonyError::NotFound(format!(
                    "code_exec host '{}' for workspace '{}' is not paired/online",
                    owner_id, workspace.name
                ))
            })?;

        if !peer_entry.online {
            return Err(SymphonyError::Network(format!(
                "code_exec host '{}' ({}) is currently offline",
                peer_entry.manifest.display_name, owner_id
            )));
        }

        let local_identity = self.inner.current_identity()?;
        let (client, base_url) =
            build_mtls_http_client(&local_identity, Some(owner_id), peer_entry.endpoint)?;
        let resp = client
            .post(format!("{base_url}/mesh/v1/exec/rpc"))
            .timeout(Duration::from_secs(120))
            .json(&req)
            .send()
            .await
            .map_err(|e| {
                SymphonyError::Network(format!(
                    "remote code_exec RPC to {} failed: {}",
                    peer_entry.endpoint,
                    format_reqwest_error(&e)
                ))
            })?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let raw = resp.text().await.unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(msg) = v.get("error").and_then(|x| x.as_str()) {
                    return Err(SymphonyError::Exec(msg.to_string()));
                }
            }
            return Err(SymphonyError::Exec(format!(
                "remote code_exec host returned HTTP {status}: {raw}"
            )));
        }

        resp.json::<RemoteExecRpcResponse>()
            .await
            .map_err(|e| SymphonyError::Network(format!("invalid RemoteExecRpcResponse: {e}")))
    }
}

impl WorkspaceExecPort for MeshWorkspaceExecAdapter {
    fn snapshot_files(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
    ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
        Box::pin(async move {
            match self
                .dispatch_exec_rpc(
                    &workspace,
                    RemoteExecRpcRequest::SnapshotFiles {
                        workspace_id: workspace.id,
                        worktree_path,
                    },
                )
                .await?
            {
                RemoteExecRpcResponse::Snapshot(s) => Ok(s),
                _ => Err(SymphonyError::Exec(
                    "unexpected SnapshotFiles RPC variant".into(),
                )),
            }
        })
    }

    fn read_files(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        paths: Vec<String>,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
        Box::pin(async move {
            match self
                .dispatch_exec_rpc(
                    &workspace,
                    RemoteExecRpcRequest::ReadFiles {
                        workspace_id: workspace.id,
                        worktree_path,
                        paths,
                    },
                )
                .await?
            {
                RemoteExecRpcResponse::Files(f) => Ok(f),
                _ => Err(SymphonyError::Exec(
                    "unexpected ReadFiles RPC variant".into(),
                )),
            }
        })
    }

    fn apply_coder_output(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        raw_output: String,
    ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
        Box::pin(async move {
            match self
                .dispatch_exec_rpc(
                    &workspace,
                    RemoteExecRpcRequest::ApplyCoderOutput {
                        workspace_id: workspace.id,
                        worktree_path,
                        raw_output,
                    },
                )
                .await?
            {
                RemoteExecRpcResponse::Applied(a) => Ok(a),
                _ => Err(SymphonyError::Exec(
                    "unexpected ApplyCoderOutput RPC variant".into(),
                )),
            }
        })
    }

    fn execute_tool(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        tool_name: String,
        arguments: serde_json::Value,
    ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
        Box::pin(async move {
            match self
                .dispatch_exec_rpc(
                    &workspace,
                    RemoteExecRpcRequest::ExecuteTool {
                        workspace_id: workspace.id,
                        worktree_path,
                        tool_name,
                        arguments,
                    },
                )
                .await?
            {
                RemoteExecRpcResponse::ToolResult(out) => Ok(out),
                _ => Err(SymphonyError::Exec(
                    "unexpected ExecuteTool RPC variant".into(),
                )),
            }
        })
    }
}

