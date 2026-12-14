use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use symphony_core::domain::{
    GoalDetailBundle, NodeCapability, NodeId, OsFamily, PeerModelProfile, PeerModelTurnSample,
    RegisteredWorkspace, ThinkingLevel,
};
use symphony_core::{Result, SymphonyError};
use symphony_exec::{
    ApplyChangesResult, DiscardWorktreeResult, MergeWorktreeResult, ToolExecutionOutput,
    VerificationReport, WorkspaceFileContent, WorkspaceSnapshot, WorktreeDiffSummary,
    WorktreeProvisionResult,
};
use symphony_inference::{AgentChatMessage, ChatCompletionOptions, ChatMessageInput};
use symphony_orchestrator::{
    BoxFuture, ElectionCandidate, InferenceMeshPort, LocalWorkspaceExecPort,
    WorkerCompletionPayload, WorkerSubtaskStep, WorkspaceExecPort,
};
use uuid::Uuid;

use crate::transport::{
    build_mtls_http_client, format_reqwest_error, RemoteSubtaskRequest, RemoteSubtaskSseEvent,
};
use crate::MeshInner;

/// Maximum time to wait for the first `RemoteSubtaskSseEvent` (delta, completed, yielded, or error)
/// from a remote worker before treating the turn as stalled and failing over.
const DEFAULT_REMOTE_SUBTASK_FIRST_EVENT_TIMEOUT_SECS: u64 = 180;

/// Maximum time to wait between consecutive `RemoteSubtaskSseEvent` frames once tokens have started
/// streaming (SSE keep-alive comments do NOT reset this timer).
const DEFAULT_REMOTE_SUBTASK_IDLE_TIMEOUT_SECS: u64 = 90;

fn is_small_edge_peer(manifest: &symphony_core::domain::CapabilityManifest) -> bool {
    manifest.os == OsFamily::Android
        || (manifest.compute.context_length > 0 && manifest.compute.context_length <= 12_288)
        || (manifest.compute.bench_tok_per_sec > 0.0 && manifest.compute.bench_tok_per_sec < 15.0)
}

fn is_gemma4_model(model_id: Option<&str>) -> bool {
    model_id.is_some_and(|m| {
        let lower = m.to_ascii_lowercase();
        lower.contains("gemma-4") || lower.contains("gemma4")
    })
}

fn remote_subtask_thinking_level(
    manifest: &symphony_core::domain::CapabilityManifest,
) -> Option<ThinkingLevel> {
    if !is_small_edge_peer(manifest) {
        return None;
    }
    // Gemma 4 E2B/E4B frequently ignores closed empty `<|channel>thought\n<channel|>` prefills on
    // analytical prompts and emits raw reasoning without reopening `<|channel>thought`, bypassing
    // `thought_budget_tokens`. Requesting `ThinkingLevel::Low` keeps Gemma 4 in its native thought
    // channel so the edge thought budget (`384` tokens) fires deterministically and transitions
    // cleanly to a concise final answer without truncation.
    if is_gemma4_model(manifest.compute.loaded_model.as_deref()) {
        Some(ThinkingLevel::Low)
    } else {
        Some(ThinkingLevel::Off)
    }
}

/// Bounds per-turn generation on small/edge or slower peers so an unknown or verbose reasoning
/// model cannot burn tens of minutes on a single subtask turn.
fn remote_subtask_max_tokens(
    manifest: &symphony_core::domain::CapabilityManifest,
    has_tools: bool,
) -> Option<u32> {
    if !is_small_edge_peer(manifest) {
        return None;
    }
    let ctx = manifest.compute.context_length;
    let base = if has_tools { 1_536 } else { 1_024 };
    if ctx > 0 {
        Some(base.min((ctx / 3).max(512)))
    } else {
        Some(base)
    }
}

/// Caps internal reasoning/thought tokens on small/edge peers so even models that reopen a
/// thought channel despite `ThinkingLevel::Off` transition cleanly to a concise visible answer.
fn remote_subtask_thought_budget(
    manifest: &symphony_core::domain::CapabilityManifest,
) -> Option<u32> {
    if is_small_edge_peer(manifest) {
        Some(384)
    } else {
        None
    }
}

fn remote_subtask_first_event_timeout() -> Duration {
    std::env::var("SYMPHONY_REMOTE_SUBTASK_FIRST_TOKEN_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&s| s > 0)
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(DEFAULT_REMOTE_SUBTASK_FIRST_EVENT_TIMEOUT_SECS))
}

fn remote_subtask_idle_timeout() -> Duration {
    std::env::var("SYMPHONY_REMOTE_SUBTASK_IDLE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&s| s > 0)
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(DEFAULT_REMOTE_SUBTASK_IDLE_TIMEOUT_SECS))
}

async fn consume_remote_subtask_sse_stream(
    inner: &MeshInner,
    worker_id: &NodeId,
    expected_model_id: Option<&str>,
    endpoint: SocketAddr,
    resp: reqwest::Response,
    on_token_progress: Option<Arc<dyn Fn(u32) + Send + Sync>>,
) -> Result<WorkerSubtaskStep> {
    inner.mark_peer_subtask_started(worker_id);
    let first_event_timeout = remote_subtask_first_event_timeout();
    let idle_timeout = remote_subtask_idle_timeout();
    let mut saw_any_event = false;
    let mut last_event_at = Instant::now();
    let mut streamed_tokens: u32 = 0;
    let mut last_progress_tokens: u32 = 0;
    let mut last_progress_at = Instant::now();
    let mut sse_buf = String::new();
    let mut stream = resp.bytes_stream();

    loop {
        let active_limit = if saw_any_event {
            idle_timeout
        } else {
            first_event_timeout
        };
        let elapsed = last_event_at.elapsed();
        if elapsed >= active_limit {
            let phase = if saw_any_event {
                "mid-stream"
            } else {
                "before first token"
            };
            if let Some(model) = expected_model_id {
                let _ = inner.runtime.store().record_peer_model_turn(
                    worker_id,
                    model,
                    PeerModelTurnSample::Errored,
                );
            }
            return Err(SymphonyError::Network(format!(
                "remote worker {} stalled {} ({}s without inference events)",
                endpoint,
                phase,
                active_limit.as_secs()
            )));
        }
        let remaining = active_limit - elapsed;

        let next_chunk = match tokio::time::timeout(remaining, stream.next()).await {
            Ok(Some(chunk_res)) => chunk_res,
            Ok(None) => break,
            Err(_) => {
                let phase = if saw_any_event {
                    "mid-stream"
                } else {
                    "before first token"
                };
                return Err(SymphonyError::Network(format!(
                    "remote worker {} stalled {} ({}s without inference events)",
                    endpoint,
                    phase,
                    active_limit.as_secs()
                )));
            }
        };

        let chunk = next_chunk.map_err(|e| {
            SymphonyError::Network(format!(
                "subtask SSE error from {}: {}",
                endpoint,
                format_reqwest_error(&e)
            ))
        })?;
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
                    saw_any_event = true;
                    last_event_at = Instant::now();
                    match evt {
                        RemoteSubtaskSseEvent::Delta { delta } => {
                            if !delta.is_empty() {
                                streamed_tokens = streamed_tokens.saturating_add(1);
                                if let Some(ref cb) = on_token_progress {
                                    let should_emit = streamed_tokens == 1
                                        || streamed_tokens.saturating_sub(last_progress_tokens)
                                            >= 16
                                        || last_progress_at.elapsed() >= Duration::from_secs(2);
                                    if should_emit {
                                        last_progress_tokens = streamed_tokens;
                                        last_progress_at = Instant::now();
                                        cb(streamed_tokens);
                                    }
                                }
                            }
                        }
                        RemoteSubtaskSseEvent::Completed { payload } => {
                            inner.mark_peer_subtask_completed(
                                worker_id,
                                &payload.model_id,
                                payload.tok_per_sec,
                            );
                            let _ = inner.runtime.store().record_peer_model_turn(
                                worker_id,
                                &payload.model_id,
                                PeerModelTurnSample::Completed {
                                    decode_tok_per_sec: (payload.tok_per_sec > 0.0)
                                        .then_some(payload.tok_per_sec),
                                    prefill_ms: payload.prefill_ms,
                                    prompt_tokens: payload.prompt_tokens,
                                    truncated: payload.truncated,
                                },
                            );
                            let responder_id = NodeId::new(&payload.responder_node_id)
                                .unwrap_or_else(|_| worker_id.clone());
                            return Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                                content: payload.content,
                                tokens_generated: payload.tokens_generated,
                                tok_per_sec: payload.tok_per_sec,
                                model_id: payload.model_id,
                                responder_node_id: responder_id,
                                responder_display_name: payload.responder_display_name,
                                tool_calls: payload.tool_calls,
                                prompt_tokens: payload.prompt_tokens,
                                prefill_ms: payload.prefill_ms,
                                truncated: payload.truncated,
                            }));
                        }
                        RemoteSubtaskSseEvent::Yielded { event } => {
                            inner.mark_peer_subtask_yielded(worker_id);
                            inner.record_yield_event(event.clone());
                            if let Some(model) = expected_model_id {
                                let _ = inner.runtime.store().record_peer_model_turn(
                                    worker_id,
                                    model,
                                    PeerModelTurnSample::Yielded,
                                );
                            }
                            return Ok(WorkerSubtaskStep::Yielded(event));
                        }
                        RemoteSubtaskSseEvent::Error { error } => {
                            if let Some(model) = expected_model_id {
                                let _ = inner.runtime.store().record_peer_model_turn(
                                    worker_id,
                                    model,
                                    PeerModelTurnSample::Errored,
                                );
                            }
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
}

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
        inner.runtime.store().get_workspace(ws_id)?.ok_or_else(|| {
            SymphonyError::NotFound(format!("workspace {ws_id} not registered on host"))
        })
    };

    let local_exec = LocalWorkspaceExecPort::new(manifest);

    match req {
        RemoteExecRpcRequest::ProvisionWorktree {
            workspace_id,
            goal_id,
        } => {
            let ws = load_ws(workspace_id)?;
            Ok(RemoteExecRpcResponse::Provisioned(
                local_exec.provision_worktree(ws, goal_id).await?,
            ))
        }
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
        RemoteExecRpcRequest::RunVerification {
            workspace_id,
            worktree_path,
            command_override,
        } => {
            let ws = load_ws(workspace_id)?;
            Ok(RemoteExecRpcResponse::Verified(
                local_exec
                    .run_verification(ws, worktree_path, command_override)
                    .await?,
            ))
        }
        RemoteExecRpcRequest::CaptureDiffAndCheckpoint {
            workspace_id,
            worktree_path,
            commit_message,
        } => {
            let ws = load_ws(workspace_id)?;
            Ok(RemoteExecRpcResponse::Diff(
                local_exec
                    .capture_diff_and_checkpoint(ws, worktree_path, commit_message)
                    .await?,
            ))
        }
        RemoteExecRpcRequest::MergeWorktree {
            workspace_id,
            goal_id,
            commit_title,
        } => {
            let ws = load_ws(workspace_id)?;
            Ok(RemoteExecRpcResponse::Merged(
                local_exec.merge_worktree(ws, goal_id, commit_title).await?,
            ))
        }
        RemoteExecRpcRequest::DiscardWorktree {
            workspace_id,
            goal_id,
        } => {
            let ws = load_ws(workspace_id)?;
            Ok(RemoteExecRpcResponse::Discarded(
                local_exec.discard_worktree(ws, goal_id).await?,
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
            let profiles: std::collections::HashMap<(String, String), PeerModelProfile> = self
                .inner
                .runtime
                .store()
                .list_peer_model_profiles()
                .unwrap_or_default()
                .into_iter()
                .map(|p| ((p.node_id.to_string(), p.model_id.clone()), p))
                .collect();
            let candidates = self
                .inner
                .live_peers
                .read()
                .map(|g| {
                    g.values()
                        .filter(|p| p.online)
                        .map(|p| {
                            let peer_profile =
                                p.manifest.compute.loaded_model.as_deref().and_then(|m| {
                                    profiles
                                        .get(&(p.manifest.node_id.to_string(), m.to_string()))
                                        .cloned()
                                });
                            ElectionCandidate {
                                manifest: p.manifest.clone(),
                                platform: p.platform,
                                has_cached_models: !p.cached_models.is_empty(),
                                peer_profile,
                            }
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
                    thinking_level: remote_subtask_thinking_level(&peer_entry.manifest),
                    max_tokens: remote_subtask_max_tokens(&peer_entry.manifest, false),
                    thought_budget_tokens: remote_subtask_thought_budget(&peer_entry.manifest),
                })
                .send()
                .await
                .map_err(|e| {
                    SymphonyError::Network(format!(
                        "subtask RPC to {} failed: {}",
                        peer_entry.endpoint,
                        format_reqwest_error(&e)
                    ))
                })?;

            if !resp.status().is_success() {
                let status = resp.status().as_u16();
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Network(format!(
                    "worker returned HTTP {status}: {raw}"
                )));
            }

            consume_remote_subtask_sse_stream(
                &self.inner,
                &worker_id,
                peer_entry.manifest.compute.loaded_model.as_deref(),
                peer_entry.endpoint,
                resp,
                None,
            )
            .await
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
                ChatMessageInput::text("system", system_prompt),
                ChatMessageInput::text("user", user_prompt),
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
                    .stream_chat_completion(
                        &messages,
                        ChatCompletionOptions::new().with_temperature(Some(0.2)),
                        &mut noop,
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
                    tool_calls: Vec::new(),
                    prompt_tokens: out.prompt_tokens,
                    prefill_ms: out.prefill_ms,
                    truncated: out.truncated,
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
                    goal_id: None,
                })
                .send()
                .await
                .map_err(|e| {
                    SymphonyError::Network(format!(
                        "remote conductor fallback to {} failed: {}",
                        fallback_peer.endpoint,
                        format_reqwest_error(&e)
                    ))
                })?;
            if !resp.status().is_success() {
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Inference(raw));
            }
            let done: crate::transport::RemoteChatDonePayload = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            let rid = NodeId::new(&done.responder_node_id).unwrap_or(fallback_peer.node_id);
            Ok(WorkerCompletionPayload {
                content: done.content,
                tokens_generated: done.tokens_generated,
                tok_per_sec: done.tok_per_sec,
                model_id: done.model_id,
                responder_node_id: rid,
                responder_display_name: done.responder_display_name,
                tool_calls: done.tool_calls,
                prompt_tokens: done.prompt_tokens,
                prefill_ms: done.prefill_ms,
                truncated: done.truncated,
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
        self.execute_on_remote_worker_with_tools_streaming(
            worker_id,
            task_id,
            lease_id,
            messages,
            openai_tools,
            None,
        )
    }

    fn execute_on_remote_worker_with_tools_streaming(
        &self,
        worker_id: NodeId,
        task_id: Uuid,
        lease_id: Uuid,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<serde_json::Value>,
        on_token_progress: Option<Arc<dyn Fn(u32) + Send + Sync>>,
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
                    tools: openai_tools.clone(),
                    thinking_level: remote_subtask_thinking_level(&peer_entry.manifest),
                    max_tokens: remote_subtask_max_tokens(
                        &peer_entry.manifest,
                        !openai_tools.is_empty(),
                    ),
                    thought_budget_tokens: remote_subtask_thought_budget(&peer_entry.manifest),
                })
                .send()
                .await
                .map_err(|e| {
                    SymphonyError::Network(format!(
                        "tool subtask RPC to {} failed: {}",
                        peer_entry.endpoint,
                        format_reqwest_error(&e)
                    ))
                })?;

            if !resp.status().is_success() {
                let status = resp.status().as_u16();
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Network(format!(
                    "worker returned HTTP {status}: {raw}"
                )));
            }

            consume_remote_subtask_sse_stream(
                &self.inner,
                &worker_id,
                peer_entry.manifest.compute.loaded_model.as_deref(),
                peer_entry.endpoint,
                resp,
                on_token_progress,
            )
            .await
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
                        ChatCompletionOptions::new(),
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
                    prompt_tokens: out.prompt_tokens,
                    prefill_ms: out.prefill_ms,
                    truncated: out.truncated,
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
                _ => Err(SymphonyError::Exec(
                    "unexpected ProvisionWorktree RPC variant".into(),
                )),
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
                _ => Err(SymphonyError::Exec(
                    "unexpected RunVerification RPC variant".into(),
                )),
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
                _ => Err(SymphonyError::Exec(
                    "unexpected CaptureDiff RPC variant".into(),
                )),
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
                _ => Err(SymphonyError::Exec(
                    "unexpected MergeWorktree RPC variant".into(),
                )),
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
                _ => Err(SymphonyError::Exec(
                    "unexpected DiscardWorktree RPC variant".into(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use symphony_core::domain::{
        CapabilityManifest, ComputeTelemetry, CpuArch, NodeLifecycleState, PowerTelemetry,
        ThermalStatus,
    };

    fn test_manifest(
        os: OsFamily,
        loaded_model: Option<&str>,
        context_length: u32,
        bench_tok_per_sec: f32,
    ) -> CapabilityManifest {
        CapabilityManifest {
            node_id: NodeId::new("node_test").unwrap(),
            display_name: "Test".into(),
            os,
            arch: CpuArch::Arm64,
            state: NodeLifecycleState::ModelWarm,
            power: PowerTelemetry {
                on_ac: false,
                battery_pct: 80,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(30.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
            compute: ComputeTelemetry {
                share_enabled: true,
                loaded_model: loaded_model.map(str::to_string),
                param_billions: 4,
                context_length,
                bench_tok_per_sec,
                free_mem_mb: 3_600,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: vec![NodeCapability::Inference],
        }
    }

    #[test]
    fn remote_subtask_thinking_level_uses_bounded_low_for_gemma4_edge_peers() {
        let android_gemma4 = test_manifest(
            OsFamily::Android,
            Some("gemma-4-e4b-it-qat-ud-q4_k_xl"),
            8_192,
            7.1,
        );
        assert_eq!(
            remote_subtask_thinking_level(&android_gemma4),
            Some(ThinkingLevel::Low)
        );
        assert_eq!(remote_subtask_thought_budget(&android_gemma4), Some(384));
        assert_eq!(
            remote_subtask_max_tokens(&android_gemma4, false),
            Some(1_024)
        );

        let android_qwen = test_manifest(
            OsFamily::Android,
            Some("qwen3.5-4b-ud-q4_k_xl"),
            8_192,
            10.5,
        );
        assert_eq!(
            remote_subtask_thinking_level(&android_qwen),
            Some(ThinkingLevel::Off)
        );
        assert_eq!(remote_subtask_thought_budget(&android_qwen), Some(384));

        let desktop = test_manifest(
            OsFamily::Macos,
            Some("gemma-4-31b-it-ud-q4_k_xl"),
            65_536,
            45.0,
        );
        assert_eq!(remote_subtask_thinking_level(&desktop), None);
        assert_eq!(remote_subtask_thought_budget(&desktop), None);
    }
}
