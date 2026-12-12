use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use symphony_core::domain::{
    GoalDetailBundle, NodeCapability, NodeId, RegisteredWorkspace,
};
use symphony_core::{Result, SymphonyError};
use symphony_exec::{
    apply_coder_llm_output, capture_worktree_diff, commit_worktree_checkpoint,
    discard_goal_worktree, execute_exec_tool, merge_goal_worktree, provision_goal_worktree,
    read_confined_files, run_sandboxed_verification, snapshot_workspace_files, ApplyChangesResult,
    DiscardWorktreeResult, MergeWorktreeResult, ToolExecutionOutput, VerificationReport,
    WorkspaceFileContent, WorkspaceSnapshot, WorktreeDiffSummary, WorktreeProvisionResult,
};
use symphony_inference::{AgentChatMessage, ChatMessageInput};
use symphony_orchestrator::{
    BoxFuture, ElectionCandidate, InferenceMeshPort, WorkerCompletionPayload, WorkerSubtaskStep,
    WorkspaceExecPort,
};
use uuid::Uuid;

use crate::transport::{
    build_mtls_http_client, RemoteSubtaskRequest, RemoteSubtaskSseEvent,
};
use crate::MeshInner;

/// Authenticated mTLS 1.3 RPC sent from the elected Conductor to a paired `code_exec` dev host
/// (`POST /mesh/v1/exec/rpc`) when the target git workspace lives on another machine (`PLAN.md` §6.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RemoteExecRpcRequest {
    ProvisionWorktree {
        workspace_id: Uuid,
        goal_id: Uuid,
    },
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
    RunVerification {
        workspace_id: Uuid,
        worktree_path: String,
        command_override: Option<String>,
    },
    CaptureDiffAndCheckpoint {
        workspace_id: Uuid,
        worktree_path: String,
        commit_message: String,
    },
    MergeWorktree {
        workspace_id: Uuid,
        goal_id: Uuid,
        commit_title: String,
    },
    DiscardWorktree {
        workspace_id: Uuid,
        goal_id: Uuid,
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
    Provisioned(WorktreeProvisionResult),
    Snapshot(WorkspaceSnapshot),
    Files(Vec<WorkspaceFileContent>),
    Applied(ApplyChangesResult),
    Verified(VerificationReport),
    Diff(WorktreeDiffSummary),
    Merged(MergeWorktreeResult),
    Discarded(DiscardWorktreeResult),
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
        inner
            .runtime
            .store()
            .get_workspace(ws_id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("workspace {ws_id} not registered on host")))
    };

    match req {
        RemoteExecRpcRequest::ProvisionWorktree {
            workspace_id,
            goal_id,
        } => {
            let ws = load_ws(workspace_id)?;
            let res = tokio::task::spawn_blocking(move || {
                provision_goal_worktree(&manifest, &ws, goal_id)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("worktree task join error: {e}")))??;
            Ok(RemoteExecRpcResponse::Provisioned(res))
        }
        RemoteExecRpcRequest::SnapshotFiles {
            workspace_id,
            worktree_path,
        } => {
            let ws = load_ws(workspace_id)?;
            let res = tokio::task::spawn_blocking(move || {
                let confined = symphony_exec::authorize_workspace_access(
                    &manifest,
                    Path::new(&ws.root_path),
                    Path::new(&worktree_path),
                )?;
                snapshot_workspace_files(&manifest, &confined, 48, 1_800)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("snapshot task join error: {e}")))??;
            Ok(RemoteExecRpcResponse::Snapshot(res))
        }
        RemoteExecRpcRequest::ReadFiles {
            workspace_id,
            worktree_path,
            paths,
        } => {
            let ws = load_ws(workspace_id)?;
            let res = tokio::task::spawn_blocking(move || {
                let confined = symphony_exec::authorize_workspace_access(
                    &manifest,
                    Path::new(&ws.root_path),
                    Path::new(&worktree_path),
                )?;
                read_confined_files(&manifest, &confined, &paths, 24_576)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("read_files join error: {e}")))??;
            Ok(RemoteExecRpcResponse::Files(res))
        }
        RemoteExecRpcRequest::ApplyCoderOutput {
            workspace_id,
            worktree_path,
            raw_output,
        } => {
            let ws = load_ws(workspace_id)?;
            let res = tokio::task::spawn_blocking(move || {
                let confined = symphony_exec::authorize_workspace_access(
                    &manifest,
                    Path::new(&ws.root_path),
                    Path::new(&worktree_path),
                )?;
                apply_coder_llm_output(&manifest, &confined, &raw_output)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("apply_coder join error: {e}")))??;
            Ok(RemoteExecRpcResponse::Applied(res))
        }
        RemoteExecRpcRequest::RunVerification {
            workspace_id,
            worktree_path,
            command_override,
        } => {
            let ws = load_ws(workspace_id)?;
            let cmd = command_override.or_else(|| ws.test_command.clone());
            let rep = run_sandboxed_verification(
                &manifest,
                Path::new(&ws.root_path),
                Path::new(&worktree_path),
                cmd.as_deref(),
                Duration::from_secs(90),
            )
            .await?;
            Ok(RemoteExecRpcResponse::Verified(rep))
        }
        RemoteExecRpcRequest::CaptureDiffAndCheckpoint {
            workspace_id,
            worktree_path,
            commit_message,
        } => {
            let ws = load_ws(workspace_id)?;
            let res = tokio::task::spawn_blocking(move || {
                let confined = symphony_exec::authorize_workspace_access(
                    &manifest,
                    Path::new(&ws.root_path),
                    Path::new(&worktree_path),
                )?;
                let diff = capture_worktree_diff(&confined, &ws.default_branch)?;
                let _ = commit_worktree_checkpoint(&confined, &commit_message)?;
                Ok::<WorktreeDiffSummary, SymphonyError>(diff)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("capture_diff join error: {e}")))??;
            Ok(RemoteExecRpcResponse::Diff(res))
        }
        RemoteExecRpcRequest::MergeWorktree {
            workspace_id,
            goal_id,
            commit_title,
        } => {
            let ws = load_ws(workspace_id)?;
            let res = tokio::task::spawn_blocking(move || {
                merge_goal_worktree(&manifest, &ws, goal_id, &commit_title)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("merge_worktree join error: {e}")))??;
            Ok(RemoteExecRpcResponse::Merged(res))
        }
        RemoteExecRpcRequest::DiscardWorktree {
            workspace_id,
            goal_id,
        } => {
            let ws = load_ws(workspace_id)?;
            let res = tokio::task::spawn_blocking(move || {
                discard_goal_worktree(&manifest, &ws, goal_id)
            })
            .await
            .map_err(|e| SymphonyError::Exec(format!("discard_worktree join error: {e}")))??;
            Ok(RemoteExecRpcResponse::Discarded(res))
        }
        RemoteExecRpcRequest::ExecuteTool {
            workspace_id,
            worktree_path,
            tool_name,
            arguments,
        } => {
            let ws = load_ws(workspace_id)?;
            let out = execute_exec_tool(
                &manifest,
                Path::new(&ws.root_path),
                Path::new(&worktree_path),
                &tool_name,
                &arguments,
            )
            .await?;
            Ok(RemoteExecRpcResponse::ToolResult(out))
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

    fn execute_on_remote_worker(
        &self,
        worker_id: NodeId,
        task_id: Uuid,
        lease_id: Uuid,
        system_prompt: String,
        user_prompt: String,
    ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
        Box::pin(async move {
            let peer_entry = self
                .inner
                .live_peers
                .read()
                .map_err(|_| SymphonyError::Network("peer table lock poisoned".into()))?
                .get(&worker_id)
                .cloned()
                .ok_or_else(|| SymphonyError::NotFound(format!("paired peer '{worker_id}'")))?;

            if !peer_entry.online {
                return Err(SymphonyError::Network(format!(
                    "worker '{worker_id}' is offline"
                )));
            }

            let local_identity = self.inner.current_identity()?;
            let (client, base_url) =
                build_mtls_http_client(&local_identity, Some(&worker_id), peer_entry.endpoint)?;

            let resp = client
                .post(format!("{base_url}/mesh/v1/subtasks/execute"))
                .json(&RemoteSubtaskRequest {
                    task_id,
                    lease_id,
                    prompt: user_prompt,
                    system_prompt: Some(system_prompt),
                    model_id: None,
                    temperature: Some(0.2),
                    messages: Vec::new(),
                    tools: Vec::new(),
                    thinking_level: None,
                })
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("subtask RPC failed: {e}")))?;

            if !resp.status().is_success() {
                let status = resp.status().as_u16();
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Network(format!(
                    "worker returned HTTP {status}: {raw}"
                )));
            }

            let mut sse_buf = String::new();
            let mut stream = resp.bytes_stream();
            while let Some(chunk_res) = stream.next().await {
                let chunk = chunk_res
                    .map_err(|e| SymphonyError::Network(format!("subtask SSE error: {e}")))?;
                sse_buf.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(idx) = sse_buf.find('\n') {
                    let line = sse_buf[..idx].trim().to_string();
                    sse_buf.drain(..=idx);
                    if let Some(raw_data) = line.strip_prefix("data:") {
                        let payload = raw_data.trim();
                        if payload.is_empty() {
                            continue;
                        }
                        if let Ok(evt) = serde_json::from_str::<RemoteSubtaskSseEvent>(payload) {
                            match evt {
                                RemoteSubtaskSseEvent::Delta { .. } => {}
                                RemoteSubtaskSseEvent::Completed { payload } => {
                                    let responder_id = NodeId::new(&payload.responder_node_id)
                                        .unwrap_or_else(|_| worker_id.clone());
                                    return Ok(WorkerSubtaskStep::Completed(
                                        WorkerCompletionPayload {
                                            content: payload.content,
                                            tokens_generated: payload.tokens_generated,
                                            tok_per_sec: payload.tok_per_sec,
                                            model_id: payload.model_id,
                                            responder_node_id: responder_id,
                                            responder_display_name: payload.responder_display_name,
                                            tool_calls: payload.tool_calls,
                                        },
                                    ));
                                }
                                RemoteSubtaskSseEvent::Yielded { event } => {
                                    self.inner.record_yield_event(event.clone());
                                    return Ok(WorkerSubtaskStep::Yielded(event));
                                }
                                RemoteSubtaskSseEvent::Error { error } => {
                                    return Err(SymphonyError::Inference(error));
                                }
                            }
                        }
                    }
                }
            }

            Err(SymphonyError::Network(
                "worker subtask stream closed without terminal event".into(),
            ))
        })
    }

    fn execute_on_local_conductor(
        &self,
        system_prompt: String,
        user_prompt: String,
    ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
        Box::pin(async move {
            let cfg = self.inner.runtime.node_config()?;
            let messages = vec![
                ChatMessageInput {
                    role: "system".into(),
                    content: system_prompt,
                },
                ChatMessageInput {
                    role: "user".into(),
                    content: user_prompt,
                },
            ];

            // Try local `llama-server` first if available, else fall back to best online inference peer!
            let has_local_model = self.inner.runtime.resolve_llama_binary().is_some()
                && self
                    .inner
                    .runtime
                    .store()
                    .list_installed_models()
                    .map(|m| !m.is_empty())
                    .unwrap_or(false);

            if has_local_model {
                self.inner.runtime.ensure_model_ready(None).await?;
                let mut noop = |_: &str| {};
                let out = self
                    .inner
                    .runtime
                    .supervisor()
                    .stream_chat_completion(&messages, Some(0.2), &mut noop)
                    .await?;
                let _ = self
                    .inner
                    .runtime
                    .store()
                    .update_model_benchmark(&out.model_id, out.tok_per_sec);
                return Ok(WorkerCompletionPayload {
                    content: out.content,
                    tokens_generated: out.tokens_generated,
                    tok_per_sec: out.tok_per_sec,
                    model_id: out.model_id,
                    responder_node_id: cfg.node_id,
                    responder_display_name: cfg.display_name,
                    tool_calls: Vec::new(),
                });
            }

            // Fallback: route over mTLS to an online, idle-available paired inference peer if Conductor itself has no model loaded.
            let fallback_peer = self
                .inner
                .live_peers
                .read()
                .ok()
                .and_then(|g| {
                    g.values()
                        .find(|p| {
                            p.online
                                && p.manifest.compute.share_enabled
                                && p.manifest.has_capability(NodeCapability::Inference)
                                && p.manifest.state.is_available_for_work()
                                && !matches!(
                                    p.manifest.power.thermal,
                                    symphony_core::domain::ThermalStatus::Serious
                                        | symphony_core::domain::ThermalStatus::Critical
                                )
                        })
                        .cloned()
                })
                .ok_or_else(|| {
                    SymphonyError::Validation(
                        "No local GGUF model is installed on the Conductor and no online paired peer is currently available for idle inference.".into(),
                    )
                })?;

            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(
                &ident,
                Some(&fallback_peer.node_id),
                fallback_peer.endpoint,
            )?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/chat/completions"))
                .json(&crate::transport::RemoteChatRequest {
                    messages,
                    model_id: None,
                    temperature: Some(0.2),
                    stream: false,
                    thinking_level: None,
                    agent_messages: Vec::new(),
                    tools: Vec::new(),
                })
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("remote conductor fallback failed: {e}")))?;
            if !resp.status().is_success() {
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Inference(raw));
            }
            let done: crate::transport::RemoteChatDonePayload = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            let rid =
                NodeId::new(&done.responder_node_id).unwrap_or(fallback_peer.node_id);
            Ok(WorkerCompletionPayload {
                content: done.content,
                tokens_generated: done.tokens_generated,
                tok_per_sec: done.tok_per_sec,
                model_id: done.model_id,
                responder_node_id: rid,
                responder_display_name: done.responder_display_name,
                tool_calls: done.tool_calls,
            })
        })
    }

    fn execute_on_remote_worker_with_tools(
        &self,
        worker_id: NodeId,
        task_id: Uuid,
        lease_id: Uuid,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<serde_json::Value>,
    ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
        Box::pin(async move {
            let peer_entry = self
                .inner
                .live_peers
                .read()
                .map_err(|_| SymphonyError::Network("peer table lock poisoned".into()))?
                .get(&worker_id)
                .cloned()
                .ok_or_else(|| SymphonyError::NotFound(format!("paired peer '{worker_id}'")))?;

            if !peer_entry.online {
                return Err(SymphonyError::Network(format!(
                    "worker '{worker_id}' is offline"
                )));
            }

            let local_identity = self.inner.current_identity()?;
            let (client, base_url) =
                build_mtls_http_client(&local_identity, Some(&worker_id), peer_entry.endpoint)?;

            let resp = client
                .post(format!("{base_url}/mesh/v1/subtasks/execute"))
                .json(&RemoteSubtaskRequest {
                    task_id,
                    lease_id,
                    prompt: String::new(),
                    system_prompt: None,
                    model_id: None,
                    temperature: Some(0.2),
                    messages,
                    tools: openai_tools,
                    thinking_level: None,
                })
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("tool subtask RPC failed: {e}")))?;

            if !resp.status().is_success() {
                let status = resp.status().as_u16();
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Network(format!(
                    "worker returned HTTP {status}: {raw}"
                )));
            }

            let mut sse_buf = String::new();
            let mut stream = resp.bytes_stream();
            while let Some(chunk_res) = stream.next().await {
                let chunk = chunk_res
                    .map_err(|e| SymphonyError::Network(format!("subtask SSE error: {e}")))?;
                sse_buf.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(idx) = sse_buf.find('\n') {
                    let line = sse_buf[..idx].trim().to_string();
                    sse_buf.drain(..=idx);
                    if let Some(raw_data) = line.strip_prefix("data:") {
                        let payload = raw_data.trim();
                        if payload.is_empty() {
                            continue;
                        }
                        if let Ok(evt) = serde_json::from_str::<RemoteSubtaskSseEvent>(payload) {
                            match evt {
                                RemoteSubtaskSseEvent::Delta { .. } => {}
                                RemoteSubtaskSseEvent::Completed { payload } => {
                                    let responder_id = NodeId::new(&payload.responder_node_id)
                                        .unwrap_or_else(|_| worker_id.clone());
                                    return Ok(WorkerSubtaskStep::Completed(
                                        WorkerCompletionPayload {
                                            content: payload.content,
                                            tokens_generated: payload.tokens_generated,
                                            tok_per_sec: payload.tok_per_sec,
                                            model_id: payload.model_id,
                                            responder_node_id: responder_id,
                                            responder_display_name: payload.responder_display_name,
                                            tool_calls: payload.tool_calls,
                                        },
                                    ));
                                }
                                RemoteSubtaskSseEvent::Yielded { event } => {
                                    self.inner.record_yield_event(event.clone());
                                    return Ok(WorkerSubtaskStep::Yielded(event));
                                }
                                RemoteSubtaskSseEvent::Error { error } => {
                                    return Err(SymphonyError::Inference(error));
                                }
                            }
                        }
                    }
                }
            }

            Err(SymphonyError::Network(
                "worker subtask stream closed without terminal event".into(),
            ))
        })
    }

    fn execute_on_local_conductor_with_tools(
        &self,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<serde_json::Value>,
    ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
        Box::pin(async move {
            let cfg = self.inner.runtime.node_config()?;
            let has_local_model = self.inner.runtime.resolve_llama_binary().is_some()
                && self
                    .inner
                    .runtime
                    .store()
                    .list_installed_models()
                    .map(|m| !m.is_empty())
                    .unwrap_or(false);

            if has_local_model {
                self.inner.runtime.ensure_model_ready(None).await?;
                let tools_slice = (!openai_tools.is_empty()).then_some(openai_tools.as_slice());
                let out = self
                    .inner
                    .runtime
                    .supervisor()
                    .stream_chat_completion_with_tools(
                        &messages,
                        tools_slice,
                        Some(0.2),
                        None,
                        |_| {},
                    )
                    .await?;
                let _ = self
                    .inner
                    .runtime
                    .store()
                    .update_model_benchmark(&out.model_id, out.tok_per_sec);
                return Ok(WorkerCompletionPayload {
                    content: out.content,
                    tokens_generated: out.tokens_generated,
                    tok_per_sec: out.tok_per_sec,
                    model_id: out.model_id,
                    responder_node_id: cfg.node_id,
                    responder_display_name: cfg.display_name,
                    tool_calls: out.tool_calls,
                });
            }

            // Fallback to flattened remote completion if Conductor has no local model installed.
            let sys = messages
                .iter()
                .find(|m| m.role == "system")
                .and_then(|m| m.content.clone())
                .unwrap_or_default();
            let user = messages
                .iter()
                .filter(|m| m.role != "system")
                .filter_map(|m| m.content.as_deref())
                .collect::<Vec<_>>()
                .join("\n\n");
            self.execute_on_local_conductor(sys, user).await
        })
    }

    fn on_goal_bundle_updated(&self, bundle: GoalDetailBundle) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let Ok(identity) = self.inner.current_identity() else {
                return;
            };
            let peers: Vec<(NodeId, SocketAddr)> = self
                .inner
                .live_peers
                .read()
                .map(|g| {
                    g.values()
                        .filter(|p| p.online)
                        .map(|p| (p.node_id.clone(), p.endpoint))
                        .collect()
                })
                .unwrap_or_default();

            if peers.is_empty() {
                return;
            }

            tokio::spawn(async move {
                for (pid, addr) in peers {
                    if let Ok((client, base_url)) =
                        build_mtls_http_client(&identity, Some(&pid), addr)
                    {
                        let _ = client
                            .post(format!("{base_url}/mesh/v1/goals/sync-bundle"))
                            .timeout(Duration::from_secs(3))
                            .json(&bundle)
                            .send()
                            .await;
                    }
                }
            });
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
            .map_err(|e| SymphonyError::Network(format!("remote code_exec RPC failed: {e}")))?;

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
    fn provision_worktree(
        &self,
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
    ) -> BoxFuture<'_, Result<WorktreeProvisionResult>> {
        Box::pin(async move {
            match self
                .dispatch_exec_rpc(
                    &workspace,
                    RemoteExecRpcRequest::ProvisionWorktree {
                        workspace_id: workspace.id,
                        goal_id,
                    },
                )
                .await?
            {
                RemoteExecRpcResponse::Provisioned(r) => Ok(r),
                _ => Err(SymphonyError::Exec("unexpected ProvisionWorktree RPC variant".into())),
            }
        })
    }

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
                _ => Err(SymphonyError::Exec("unexpected SnapshotFiles RPC variant".into())),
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
                _ => Err(SymphonyError::Exec("unexpected ReadFiles RPC variant".into())),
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
                _ => Err(SymphonyError::Exec("unexpected ApplyCoderOutput RPC variant".into())),
            }
        })
    }

    fn run_verification(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        command_override: Option<String>,
    ) -> BoxFuture<'_, Result<VerificationReport>> {
        Box::pin(async move {
            match self
                .dispatch_exec_rpc(
                    &workspace,
                    RemoteExecRpcRequest::RunVerification {
                        workspace_id: workspace.id,
                        worktree_path,
                        command_override,
                    },
                )
                .await?
            {
                RemoteExecRpcResponse::Verified(v) => Ok(v),
                _ => Err(SymphonyError::Exec("unexpected RunVerification RPC variant".into())),
            }
        })
    }

    fn capture_diff_and_checkpoint(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        commit_message: String,
    ) -> BoxFuture<'_, Result<WorktreeDiffSummary>> {
        Box::pin(async move {
            match self
                .dispatch_exec_rpc(
                    &workspace,
                    RemoteExecRpcRequest::CaptureDiffAndCheckpoint {
                        workspace_id: workspace.id,
                        worktree_path,
                        commit_message,
                    },
                )
                .await?
            {
                RemoteExecRpcResponse::Diff(d) => Ok(d),
                _ => Err(SymphonyError::Exec("unexpected CaptureDiff RPC variant".into())),
            }
        })
    }

    fn merge_worktree(
        &self,
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
        commit_title: String,
    ) -> BoxFuture<'_, Result<MergeWorktreeResult>> {
        Box::pin(async move {
            match self
                .dispatch_exec_rpc(
                    &workspace,
                    RemoteExecRpcRequest::MergeWorktree {
                        workspace_id: workspace.id,
                        goal_id,
                        commit_title,
                    },
                )
                .await?
            {
                RemoteExecRpcResponse::Merged(m) => Ok(m),
                _ => Err(SymphonyError::Exec("unexpected MergeWorktree RPC variant".into())),
            }
        })
    }

    fn discard_worktree(
        &self,
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
    ) -> BoxFuture<'_, Result<DiscardWorktreeResult>> {
        Box::pin(async move {
            match self
                .dispatch_exec_rpc(
                    &workspace,
                    RemoteExecRpcRequest::DiscardWorktree {
                        workspace_id: workspace.id,
                        goal_id,
                    },
                )
                .await?
            {
                RemoteExecRpcResponse::Discarded(d) => Ok(d),
                _ => Err(SymphonyError::Exec("unexpected DiscardWorktree RPC variant".into())),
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
                _ => Err(SymphonyError::Exec("unexpected ExecuteTool RPC variant".into())),
            }
        })
    }
}
