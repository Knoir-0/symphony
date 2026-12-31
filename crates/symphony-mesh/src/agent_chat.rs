//! Routed workspace agent chat execution (local + mTLS 1.3 remote workspace/inference routing).
//!
//! Enables any paired device (including Android phones without local `code_exec` or native
//! `llama.cpp`) to run Plan/Agent mode against synced workspaces owned by desktop/laptop hosts
//! and/or route LLM inference turns to any selected host on the mesh, streaming live text deltas
//! and tool invocations back to the caller in real time.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;
use symphony_core::domain::{
    format_external_model_id, format_peer_external_model_id, parse_external_model_id,
    parse_peer_external_model_id, ChatAttachmentInput, GoalDetailBundle, MessageRole, ModelTier,
    NodeCapability, NodeId, RegisteredWorkspace, ThinkingLevel,
};
use symphony_core::{Result, SymphonyError};
use symphony_inference::{
    build_message_content_with_attachments, parse_xml_tool_calls, persist_chat_attachments,
    required_modalities_for_inputs, strip_xml_tool_calls, AgentChatMessage, ChatCompletionOptions,
    ChatMessageInput, ChatTurnResponse, LocalInferenceRuntime, MessageContent, SupervisorState,
    ToolChatCompletionOutput, XmlToolCallStreamFilter, DEFAULT_SYSTEM_PROMPT,
};
use symphony_orchestrator::{
    run_agent_loop, AgentLlmPort, AgentLoopConfig, AgentLoopContext, AgentLoopEvent,
    ApprovalWaiterPort, BoxFuture, LocalWorkspaceExecPort, SubagentDelegationPort,
    WorkspaceExecPort,
};
use symphony_skills::{
    default_global_skills_dir, load_disabled_tools, McpClientManager, SkillCatalog, ToolRegistry,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::orchestrator_bridge::MeshWorkspaceExecAdapter;
use crate::transport::{
    build_mtls_http_client, format_reqwest_error, MeshLiveChatEvent, RemoteAgentChatRequest,
    RemoteAgentChatSseEvent, RemoteChatDonePayload, RemoteChatRequest, RemoteChatSseEvent,
};
use crate::{LivePeerEntry, LiveTurnGuard, MeshManager};

/// Unified chat request accepted by [`MeshManager::send_chat_turn`] across Tauri (macOS, Linux,
/// Android) and `symphony-daemon` HTTP API.
#[derive(Debug, Clone)]
pub struct SendChatTurnRequest {
    pub goal_id: Uuid,
    pub content: String,
    pub attachments: Vec<ChatAttachmentInput>,
    pub model_id: Option<String>,
    pub target_node_id: Option<String>,
    pub agent_mode: Option<String>,
    pub thinking_level: Option<ThinkingLevel>,
    pub trust_profile_override: Option<symphony_core::permissions::TrustProfile>,
    pub approval_timeout_secs: Option<u64>,
}

struct ActiveRemotePeerGuard {
    mesh: MeshManager,
    goal_id: Uuid,
}

impl Drop for ActiveRemotePeerGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = self.mesh.inner.active_remote_chat_peers.lock() {
            active.remove(&self.goal_id);
        }
    }
}

struct SseOwnedGoalGuard {
    mesh: MeshManager,
    goal_id: Uuid,
}

impl Drop for SseOwnedGoalGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.mesh.inner.sse_owned_goals.lock() {
            guard.remove(&self.goal_id);
        }
    }
}

fn emit_agent_event(
    mesh: &MeshManager,
    goal_id: Uuid,
    evt: RemoteAgentChatSseEvent,
    tx: Option<&mpsc::UnboundedSender<RemoteAgentChatSseEvent>>,
    fanout_to_peers: bool,
) {
    let live_evt = match &evt {
        RemoteAgentChatSseEvent::Delta { delta } => Some(MeshLiveChatEvent::Delta {
            goal_id,
            delta: delta.clone(),
        }),
        RemoteAgentChatSseEvent::SessionContextLoaded { snapshot } => {
            Some(MeshLiveChatEvent::SessionContextLoaded {
                goal_id,
                snapshot: snapshot.clone(),
            })
        }
        RemoteAgentChatSseEvent::SkillLoaded { skill_name, scope } => {
            Some(MeshLiveChatEvent::SkillLoaded {
                goal_id,
                skill_name: skill_name.clone(),
                scope: scope.clone(),
            })
        }
        RemoteAgentChatSseEvent::ToolStart {
            turn,
            call_id,
            tool_name,
            arguments,
        } => Some(MeshLiveChatEvent::ToolStart {
            goal_id,
            turn: *turn,
            call_id: call_id.clone(),
            tool_name: tool_name.clone(),
            arguments: arguments.clone(),
        }),
        RemoteAgentChatSseEvent::ToolEnd {
            turn,
            call_id,
            tool_name,
            success,
            duration_ms,
            output_preview,
            modified_files,
        } => Some(MeshLiveChatEvent::ToolEnd {
            goal_id,
            turn: *turn,
            call_id: call_id.clone(),
            tool_name: tool_name.clone(),
            success: *success,
            duration_ms: *duration_ms,
            output_preview: output_preview.clone(),
            modified_files: modified_files.clone(),
        }),
        RemoteAgentChatSseEvent::ToolBackgrounded {
            turn,
            call_id,
            job_id,
            tool_name,
        } => Some(MeshLiveChatEvent::ToolBackgrounded {
            goal_id,
            turn: *turn,
            call_id: call_id.clone(),
            job_id: job_id.clone(),
            tool_name: tool_name.clone(),
        }),
        RemoteAgentChatSseEvent::BackgroundJobCompleted {
            job_id,
            tool_name,
            success,
            duration_ms,
            output_preview,
            modified_files,
        } => Some(MeshLiveChatEvent::BackgroundJobCompleted {
            goal_id,
            job_id: job_id.clone(),
            tool_name: tool_name.clone(),
            success: *success,
            duration_ms: *duration_ms,
            output_preview: output_preview.clone(),
            modified_files: modified_files.clone(),
        }),
        RemoteAgentChatSseEvent::SubagentProgress { update } => {
            Some(MeshLiveChatEvent::SubagentProgress {
                goal_id,
                update: update.clone(),
            })
        }
        RemoteAgentChatSseEvent::Done { .. } | RemoteAgentChatSseEvent::Error { .. } => None,
    };
    if let Some(live) = live_evt {
        mesh.inner.publish_live_chat_event(live, fanout_to_peers);
    }
    if let Some(sender) = tx {
        let _ = sender.send(evt);
    }
}

/// Returns `Some(model_id)` only if `peer` actually hosts or advertises that model ID, preventing
/// stale local dropdown model IDs (e.g. an Android 2B model) from causing `NotFound` on a desktop peer.
pub(crate) fn sanitize_remote_model_hint(
    peer: &LivePeerEntry,
    model_id_hint: Option<&str>,
) -> Option<String> {
    let hint = model_id_hint.map(str::trim).filter(|s| !s.is_empty())?;
    if let Some((provider_id, upstream_model)) = parse_external_model_id(hint) {
        let exposed = peer.shared_external_providers.iter().any(|p| {
            p.id == provider_id
                && p.models
                    .iter()
                    .any(|m| m.id == upstream_model && m.enabled && m.available)
        });
        return exposed.then(|| hint.to_string());
    }
    if peer.manifest.compute.loaded_model.as_deref() == Some(hint)
        || peer.cached_models.iter().any(|m| m.model_id == hint)
    {
        Some(hint.to_string())
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub(crate) enum InferenceRoute {
    Local,
    Remote(NodeId),
    External {
        provider_id: String,
        model_id: String,
    },
    RemoteExternal {
        peer_id: NodeId,
        provider_id: String,
        model_id: String,
    },
}

pub(crate) fn local_node_can_run_inference(
    runtime: &LocalInferenceRuntime,
    sup_state: SupervisorState,
) -> bool {
    if sup_state == SupervisorState::Ready {
        return true;
    }
    let has_models = runtime
        .store()
        .list_installed_models()
        .map(|m| !m.is_empty())
        .unwrap_or(false);
    has_models && runtime.resolve_llama_binary().is_some()
}

fn local_installed_supports_modalities(
    runtime: &LocalInferenceRuntime,
    model_id_hint: Option<&str>,
    needs_vision: bool,
    needs_audio: bool,
) -> bool {
    if !needs_vision && !needs_audio {
        return true;
    }
    let Ok(installed) = runtime.store().list_installed_models() else {
        return false;
    };
    let matches_caps = |m: &symphony_core::domain::InstalledModel| {
        let has_mmproj = m
            .mmproj_path
            .as_deref()
            .is_some_and(|p| std::path::Path::new(p).is_file());
        has_mmproj && (!needs_vision || m.supports_vision) && (!needs_audio || m.supports_audio)
    };
    if let Some(hint) = model_id_hint.map(str::trim).filter(|s| !s.is_empty()) {
        installed
            .iter()
            .find(|m| m.model_id == hint)
            .is_some_and(matches_caps)
    } else {
        installed.iter().any(matches_caps)
    }
}

fn peer_supports_modalities(peer: &LivePeerEntry, needs_vision: bool, needs_audio: bool) -> bool {
    if !peer.online
        || !peer.manifest.compute.share_enabled
        || !peer.manifest.has_capability(NodeCapability::Inference)
    {
        return false;
    }
    (!needs_vision || peer.manifest.compute.supports_vision)
        && (!needs_audio || peer.manifest.compute.supports_audio)
}

pub(crate) async fn resolve_inference_route_for_modalities(
    mesh: &MeshManager,
    target_node_id: Option<&str>,
    model_id_hint: Option<&str>,
    needs_vision: bool,
    needs_audio: bool,
) -> Result<InferenceRoute> {
    let local_cfg = mesh.inner.runtime.node_config()?;

    if let Some((peer_node_str, provider_id, upstream_model)) = model_id_hint
        .map(str::trim)
        .and_then(parse_peer_external_model_id)
    {
        if peer_node_str == local_cfg.node_id.as_str() {
            return Ok(InferenceRoute::External {
                provider_id: provider_id.to_string(),
                model_id: upstream_model.to_string(),
            });
        }
        let peer_id = NodeId::new(peer_node_str)?;
        let is_online = mesh
            .inner
            .live_peers
            .read()
            .ok()
            .and_then(|g| g.get(&peer_id).map(|p| p.online))
            .unwrap_or(false);
        if !is_online {
            let _ = mesh.sync_peers_now().await;
        }
        return Ok(InferenceRoute::RemoteExternal {
            peer_id,
            provider_id: provider_id.to_string(),
            model_id: upstream_model.to_string(),
        });
    }

    if let Some((provider_id, upstream_model)) = model_id_hint
        .map(str::trim)
        .and_then(parse_external_model_id)
    {
        return Ok(InferenceRoute::External {
            provider_id: provider_id.to_string(),
            model_id: upstream_model.to_string(),
        });
    }

    let sup = mesh.inner.runtime.supervisor().status().await;
    let local_can_run = local_node_can_run_inference(&mesh.inner.runtime, sup.state);
    let local_caps_ok = if sup.state == SupervisorState::Ready {
        (!needs_vision || sup.supports_vision) && (!needs_audio || sup.supports_audio)
    } else {
        local_installed_supports_modalities(
            &mesh.inner.runtime,
            model_id_hint,
            needs_vision,
            needs_audio,
        )
    };

    let clean_target = target_node_id
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "auto");

    if clean_target == Some("local") || clean_target == Some(local_cfg.node_id.as_str()) {
        return Ok(InferenceRoute::Local);
    }

    if let Some(explicit_peer_str) = clean_target {
        let peer_id = NodeId::new(explicit_peer_str)?;
        let is_online = mesh
            .inner
            .live_peers
            .read()
            .ok()
            .and_then(|g| g.get(&peer_id).map(|p| p.online))
            .unwrap_or(false);
        if !is_online {
            let _ = mesh.sync_peers_now().await;
        }
        return Ok(InferenceRoute::Remote(peer_id));
    }

    // Auto routing: prefer local only when a real local model is already warm, matches the hint,
    // and supports any attached image/audio modalities.
    let local_warm_matches = sup.state == SupervisorState::Ready
        && local_caps_ok
        && model_id_hint
            .map(|hint| sup.loaded_model_id.as_deref() == Some(hint))
            .unwrap_or(true);
    if local_warm_matches {
        return Ok(InferenceRoute::Local);
    }

    if !local_can_run || ((needs_vision || needs_audio) && !local_caps_ok) {
        let _ = mesh.sync_peers_now().await;
    }

    if needs_vision || needs_audio {
        // When media is attached in Auto mode, prefer a peer advertising the needed modality.
        let matching_peer = mesh.inner.live_peers.read().ok().and_then(|g| {
            g.values()
                .find(|p| peer_supports_modalities(p, needs_vision, needs_audio))
                .map(|p| p.node_id.clone())
        });
        if let Some(peer_id) = matching_peer {
            return Ok(InferenceRoute::Remote(peer_id));
        }
        if local_can_run && local_caps_ok {
            return Ok(InferenceRoute::Local);
        }
        let kind_label = if needs_audio { "audio" } else { "vision/image" };
        return Err(SymphonyError::Validation(format!(
            "No local model or online peer currently has {kind_label} (mmproj) enabled. Download a multimodal model projector in Models or route to a capable desktop peer."
        )));
    }

    let overview = mesh.fleet_overview().await?;
    if let Some(ref elected) = overview.elected_conductor {
        if !elected.is_local {
            return Ok(InferenceRoute::Remote(NodeId::new(&elected.node_id)?));
        }
    }

    if local_can_run {
        return Ok(InferenceRoute::Local);
    }

    let fallback_peer = mesh.inner.live_peers.read().ok().and_then(|g| {
        g.values()
            .find(|p| {
                p.online
                    && p.manifest.compute.share_enabled
                    && p.manifest.has_capability(NodeCapability::Inference)
            })
            .map(|p| p.node_id.clone())
    });

    if let Some(peer_id) = fallback_peer {
        return Ok(InferenceRoute::Remote(peer_id));
    }

    Err(SymphonyError::Validation(
        "No local GGUF model is available and no online paired LAN peer has an active shared model. Pair a desktop host in Network or load a model on a paired peer.".into(),
    ))
}

fn flatten_agent_messages_for_compat(messages: &[AgentChatMessage]) -> Vec<ChatMessageInput> {
    let mut out = Vec::with_capacity(messages.len());
    for m in messages {
        let role = match m.role.as_str() {
            "system" => "system",
            "assistant" => "assistant",
            _ => "user",
        };
        if role == "user" && m.role != "tool" && m.content_parts.is_some() {
            out.push(ChatMessageInput {
                role: role.to_string(),
                content: m.to_message_content(),
            });
            continue;
        }
        let mut content = m.content.clone().unwrap_or_default();
        if role == "assistant" {
            if let Some(rc) = m
                .reasoning_content
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if content.is_empty() {
                    content = format!("<think>{rc}</think>");
                } else {
                    content = format!("<think>{rc}</think>\n{content}");
                }
            }
        }
        if m.role == "tool" {
            let tool_label = m.tool_call_id.as_deref().unwrap_or("tool");
            content = format!("[Tool Result: {tool_label}]\n{content}");
        } else if let Some(ref calls) = m.tool_calls {
            if !calls.is_empty() {
                for call in calls {
                    let fn_obj = call.get("function");
                    let name = fn_obj
                        .and_then(|f| f.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool");
                    let args = fn_obj
                        .and_then(|f| f.get("arguments"))
                        .map(|v| match v {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        })
                        .unwrap_or_else(|| "{}".to_string());
                    if !content.is_empty() {
                        content.push('\n');
                    }
                    content.push_str(&format!("<tool_call name=\"{name}\">{args}</tool_call>"));
                }
            }
        }
        if role == "assistant" {
            if let Some(last) = out
                .last_mut()
                .filter(|msg: &&mut ChatMessageInput| msg.role == "assistant")
            {
                last.content.push_text_paragraph(&content);
                continue;
            }
        }
        out.push(ChatMessageInput {
            role: role.to_string(),
            content: MessageContent::Text(content),
        });
    }
    out
}

struct RoutedChatLlmAdapter {
    mesh: MeshManager,
    goal_id: Uuid,
    route: InferenceRoute,
    model_id_hint: Option<String>,
    thinking_level: Option<ThinkingLevel>,
    cancel_token: CancellationToken,
    tx: Option<mpsc::UnboundedSender<RemoteAgentChatSseEvent>>,
    last_responder: Arc<Mutex<Option<(String, String)>>>,
}

impl AgentLlmPort for RoutedChatLlmAdapter {
    fn complete_turn<'a>(
        &'a self,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<Value>,
    ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
        Box::pin(async move {
            match &self.route {
                InferenceRoute::Local => {
                    let rt = &self.mesh.inner.runtime;
                    rt.sync_thermal_throttle();
                    let mesh_delta = self.mesh.clone();
                    let goal_delta = self.goal_id;
                    let tx_delta = self.tx.clone();
                    let xml_filter = Arc::new(Mutex::new(XmlToolCallStreamFilter::new()));
                    let xml_filter_cb = Arc::clone(&xml_filter);
                    let out = rt
                        .supervisor()
                        .stream_chat_completion_with_tools(
                            &messages,
                            Some(&openai_tools),
                            ChatCompletionOptions::new()
                                .with_thinking(self.thinking_level)
                                .with_cancel(Some(self.cancel_token.clone())),
                            move |delta| {
                                let filtered = xml_filter_cb
                                    .lock()
                                    .map(|mut f| f.push(delta))
                                    .unwrap_or_else(|_| delta.to_string());
                                if !filtered.is_empty() {
                                    emit_agent_event(
                                        &mesh_delta,
                                        goal_delta,
                                        RemoteAgentChatSseEvent::Delta { delta: filtered },
                                        tx_delta.as_ref(),
                                        true,
                                    );
                                }
                            },
                        )
                        .await?;
                    if let Ok(mut f) = xml_filter.lock() {
                        let tail = f.flush();
                        if !tail.is_empty() {
                            emit_agent_event(
                                &self.mesh,
                                self.goal_id,
                                RemoteAgentChatSseEvent::Delta { delta: tail },
                                self.tx.as_ref(),
                                true,
                            );
                        }
                    }
                    let _ = rt
                        .store()
                        .update_model_benchmark(&out.model_id, out.tok_per_sec);
                    if let Ok(cfg) = rt.node_config() {
                        if let Ok(mut guard) = self.last_responder.lock() {
                            *guard = Some((cfg.node_id.to_string(), cfg.display_name));
                        }
                    }
                    Ok(out)
                }
                InferenceRoute::Remote(peer_id) => {
                    self.complete_turn_remote(
                        peer_id,
                        None,
                        messages,
                        openai_tools,
                        self.thinking_level,
                        true,
                    )
                    .await
                }
                InferenceRoute::RemoteExternal {
                    peer_id,
                    provider_id,
                    model_id,
                } => {
                    let proxy_hint = format_external_model_id(provider_id, model_id);
                    let mut out = self
                        .complete_turn_remote(
                            peer_id,
                            Some(proxy_hint),
                            messages,
                            openai_tools,
                            self.thinking_level,
                            true,
                        )
                        .await?;
                    out.model_id =
                        format_peer_external_model_id(peer_id.as_str(), provider_id, model_id);
                    Ok(out)
                }
                InferenceRoute::External {
                    provider_id,
                    model_id,
                } => {
                    let rt = &self.mesh.inner.runtime;
                    let mesh_delta = self.mesh.clone();
                    let goal_delta = self.goal_id;
                    let tx_delta = self.tx.clone();
                    let out = rt
                        .stream_external_provider_chat(
                            provider_id,
                            model_id,
                            &messages,
                            &openai_tools,
                            &ChatCompletionOptions::new()
                                .with_thinking(self.thinking_level)
                                .with_cancel(Some(self.cancel_token.clone())),
                            move |delta| {
                                if !delta.is_empty() {
                                    emit_agent_event(
                                        &mesh_delta,
                                        goal_delta,
                                        RemoteAgentChatSseEvent::Delta {
                                            delta: delta.to_string(),
                                        },
                                        tx_delta.as_ref(),
                                        true,
                                    );
                                }
                            },
                        )
                        .await?;
                    let provider_label = rt
                        .get_external_provider(provider_id)
                        .ok()
                        .flatten()
                        .map(|p| p.name)
                        .unwrap_or_else(|| provider_id.clone());
                    if let Ok(mut guard) = self.last_responder.lock() {
                        *guard = Some((format!("provider:{provider_id}"), provider_label));
                    }
                    Ok(out)
                }
            }
        })
    }

    fn complete_internal<'a>(
        &'a self,
        messages: Vec<AgentChatMessage>,
    ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
        Box::pin(async move {
            let silent_thinking = Some(ThinkingLevel::Off);
            let empty_tools: Vec<Value> = Vec::new();
            match &self.route {
                InferenceRoute::Local => {
                    let rt = &self.mesh.inner.runtime;
                    rt.sync_thermal_throttle();
                    rt.supervisor()
                        .stream_chat_completion_with_tools(
                            &messages,
                            Some(&empty_tools),
                            ChatCompletionOptions::new()
                                .with_thinking(silent_thinking)
                                .with_cancel(Some(self.cancel_token.clone())),
                            |_| {},
                        )
                        .await
                }
                InferenceRoute::Remote(peer_id) => {
                    self.complete_turn_remote(
                        peer_id,
                        None,
                        messages,
                        empty_tools,
                        silent_thinking,
                        false,
                    )
                    .await
                }
                InferenceRoute::RemoteExternal {
                    peer_id,
                    provider_id,
                    model_id,
                } => {
                    let proxy_hint = format_external_model_id(provider_id, model_id);
                    let mut out = self
                        .complete_turn_remote(
                            peer_id,
                            Some(proxy_hint),
                            messages,
                            empty_tools,
                            silent_thinking,
                            false,
                        )
                        .await?;
                    out.model_id =
                        format_peer_external_model_id(peer_id.as_str(), provider_id, model_id);
                    Ok(out)
                }
                InferenceRoute::External {
                    provider_id,
                    model_id,
                } => {
                    let rt = &self.mesh.inner.runtime;
                    rt.stream_external_provider_chat(
                        provider_id,
                        model_id,
                        &messages,
                        &empty_tools,
                        &ChatCompletionOptions::new()
                            .with_thinking(silent_thinking)
                            .with_cancel(Some(self.cancel_token.clone())),
                        |_| {},
                    )
                    .await
                }
            }
        })
    }
}

impl RoutedChatLlmAdapter {
    async fn complete_turn_remote(
        &self,
        peer_id: &NodeId,
        explicit_model_override: Option<String>,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<Value>,
        thinking_level: Option<ThinkingLevel>,
        emit_deltas: bool,
    ) -> Result<ToolChatCompletionOutput> {
        let peer_entry = {
            let guard = self
                .mesh
                .inner
                .live_peers
                .read()
                .map_err(|_| SymphonyError::Network("peer table lock poisoned".into()))?;
            guard.get(peer_id).cloned()
        }
        .ok_or_else(|| SymphonyError::NotFound(format!("paired peer '{peer_id}' is not online")))?;

        if !peer_entry.online {
            return Err(SymphonyError::Network(format!(
                "paired peer '{}' ({}) is currently offline",
                peer_entry.manifest.display_name, peer_id
            )));
        }

        let local_identity = self.mesh.inner.current_identity()?;
        let (client, base_url) =
            build_mtls_http_client(&local_identity, Some(peer_id), peer_entry.endpoint)?;

        let remote_model_hint = explicit_model_override
            .or_else(|| sanitize_remote_model_hint(&peer_entry, self.model_id_hint.as_deref()));
        let compat_messages = flatten_agent_messages_for_compat(&messages);

        if let Ok(mut active) = self.mesh.inner.active_remote_chat_peers.lock() {
            active.insert(self.goal_id, peer_id.clone());
        }
        let _remote_peer_guard = ActiveRemotePeerGuard {
            mesh: self.mesh.clone(),
            goal_id: self.goal_id,
        };

        let resp_res = tokio::select! {
            _ = self.cancel_token.cancelled() => {
                if let Ok(mut active) = self.mesh.inner.active_remote_chat_peers.lock() {
                    active.remove(&self.goal_id);
                }
                let mesh_abort = self.mesh.clone();
                let peer_abort = peer_id.clone();
                let gid_abort = self.goal_id;
                tokio::spawn(async move {
                    let _ = mesh_abort
                        .send_remote_abort_to_peer(&peer_abort, Some(gid_abort))
                        .await;
                });
                return Ok(ToolChatCompletionOutput {
                    model_id: peer_entry.manifest.compute.loaded_model.unwrap_or_else(|| "remote".into()),
                    ..Default::default()
                });
            }
            r = client
                .post(format!("{base_url}/mesh/v1/chat/completions"))
                .json(&RemoteChatRequest {
                    messages: compat_messages,
                    model_id: remote_model_hint,
                    temperature: Some(0.2),
                    stream: true,
                    thinking_level,
                    agent_messages: messages,
                    tools: openai_tools,
                    goal_id: Some(self.goal_id),
                    cache_prompt: None,
                })
                .send() => r,
        };

        let resp = match resp_res {
            Ok(r) => r,
            Err(e) => {
                if let Ok(mut active) = self.mesh.inner.active_remote_chat_peers.lock() {
                    active.remove(&self.goal_id);
                }
                return Err(SymphonyError::Network(format!(
                    "remote peer agent inference request to {} failed: {}",
                    peer_entry.endpoint,
                    format_reqwest_error(&e)
                )));
            }
        };

        if !resp.status().is_success() {
            if let Ok(mut active) = self.mesh.inner.active_remote_chat_peers.lock() {
                active.remove(&self.goal_id);
            }
            let status = resp.status().as_u16();
            let raw = resp.text().await.unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(msg) = v.get("error").and_then(|s| s.as_str()) {
                    return Err(SymphonyError::Inference(msg.to_string()));
                }
            }
            return Err(SymphonyError::Network(format!(
                "remote peer returned HTTP {status}: {raw}"
            )));
        }

        let mut xml_filter = XmlToolCallStreamFilter::new();
        let mut sse_buf = String::new();
        let mut final_done: Option<RemoteChatDonePayload> = None;
        let mut stream = resp.bytes_stream();

        loop {
            let next_chunk = tokio::select! {
                _ = self.cancel_token.cancelled() => {
                    if let Ok(mut active) = self.mesh.inner.active_remote_chat_peers.lock() {
                        active.remove(&self.goal_id);
                    }
                    let mesh_abort = self.mesh.clone();
                    let peer_abort = peer_id.clone();
                    let gid_abort = self.goal_id;
                    tokio::spawn(async move {
                        let _ = mesh_abort
                            .send_remote_abort_to_peer(&peer_abort, Some(gid_abort))
                            .await;
                    });
                    let tail = xml_filter.flush();
                    if emit_deltas && !tail.is_empty() {
                        emit_agent_event(
                            &self.mesh,
                            self.goal_id,
                            RemoteAgentChatSseEvent::Delta { delta: tail },
                            self.tx.as_ref(),
                            true,
                        );
                    }
                    return Ok(ToolChatCompletionOutput {
                        model_id: peer_entry.manifest.compute.loaded_model.unwrap_or_else(|| "remote".into()),
                        ..Default::default()
                    });
                }
                c = stream.next() => c,
            };

            let Some(chunk_res) = next_chunk else {
                break;
            };
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(e) => {
                    if let Ok(mut active) = self.mesh.inner.active_remote_chat_peers.lock() {
                        active.remove(&self.goal_id);
                    }
                    return Err(SymphonyError::Network(format!(
                        "remote peer agent SSE stream error: {e}"
                    )));
                }
            };
            sse_buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(idx) = sse_buf.find('\n') {
                let line = sse_buf[..idx].trim().to_string();
                sse_buf.drain(..=idx);
                if let Some(raw_data) = line.strip_prefix("data:") {
                    let payload = raw_data.trim();
                    if payload.is_empty() {
                        continue;
                    }
                    if let Ok(evt) = serde_json::from_str::<RemoteChatSseEvent>(payload) {
                        match evt {
                            RemoteChatSseEvent::Delta { delta } => {
                                if emit_deltas {
                                    let filtered = xml_filter.push(&delta);
                                    if !filtered.is_empty() {
                                        emit_agent_event(
                                            &self.mesh,
                                            self.goal_id,
                                            RemoteAgentChatSseEvent::Delta { delta: filtered },
                                            self.tx.as_ref(),
                                            true,
                                        );
                                    }
                                }
                            }
                            RemoteChatSseEvent::Done { payload } => {
                                final_done = Some(payload);
                            }
                            RemoteChatSseEvent::Yielded { event } => {
                                if let Ok(mut active) =
                                    self.mesh.inner.active_remote_chat_peers.lock()
                                {
                                    active.remove(&self.goal_id);
                                }
                                self.mesh.inner.record_yield_event(event.clone());
                                return Err(SymphonyError::Preempted {
                                    reason: format!(
                                        "worker {} yielded ({:?}) in {}ms",
                                        event.worker_node_id, event.reason, event.abort_latency_ms
                                    ),
                                });
                            }
                            RemoteChatSseEvent::Error { error } => {
                                if let Ok(mut active) =
                                    self.mesh.inner.active_remote_chat_peers.lock()
                                {
                                    active.remove(&self.goal_id);
                                }
                                return Err(SymphonyError::Inference(error));
                            }
                        }
                    }
                }
            }
        }

        if let Ok(mut active) = self.mesh.inner.active_remote_chat_peers.lock() {
            active.remove(&self.goal_id);
        }

        let tail = xml_filter.flush();
        if !tail.is_empty() {
            emit_agent_event(
                &self.mesh,
                self.goal_id,
                RemoteAgentChatSseEvent::Delta { delta: tail },
                self.tx.as_ref(),
                true,
            );
        }

        let done = final_done.ok_or_else(|| {
            SymphonyError::Network(
                "remote peer mTLS stream closed before delivering final completion".into(),
            )
        })?;

        if let Ok(mut guard) = self.last_responder.lock() {
            *guard = Some((
                done.responder_node_id.clone(),
                done.responder_display_name.clone(),
            ));
        }

        let mut tool_calls = done.tool_calls;
        let mut content = done.content;
        if tool_calls.is_empty() {
            let xml_calls = parse_xml_tool_calls(&content);
            if !xml_calls.is_empty() {
                tool_calls = xml_calls;
                content = strip_xml_tool_calls(&content);
            }
        }

        Ok(ToolChatCompletionOutput {
            content,
            tool_calls,
            tokens_generated: done.tokens_generated,
            tok_per_sec: done.tok_per_sec,
            model_id: done.model_id,
            prompt_tokens: done.prompt_tokens,
            cached_prompt_tokens: None,
            prefill_ms: done.prefill_ms,
            truncated: done.truncated,
        })
    }
}

/// Runs a multi-turn workspace agent turn on this node (honoring `target_node_id` for LLM routing).
/// If `exec_port_override` is `None`, tools execute locally against `workspace.root_path`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_workspace_agent_turn_on_node(
    mesh: &MeshManager,
    mcp: &McpClientManager,
    goal_id: Uuid,
    workspace: RegisteredWorkspace,
    prompt: String,
    attachments: Vec<ChatAttachmentInput>,
    model_id_hint: Option<String>,
    target_node_id: Option<String>,
    thinking_level: Option<ThinkingLevel>,
    read_only: bool,
    tx: Option<mpsc::UnboundedSender<RemoteAgentChatSseEvent>>,
    exec_port_override: Option<Arc<dyn WorkspaceExecPort>>,
    external_cancel: Option<CancellationToken>,
    trust_profile_override: Option<symphony_core::permissions::TrustProfile>,
    approval_timeout_secs: Option<u64>,
) -> Result<ChatTurnResponse> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() && attachments.is_empty() {
        return Err(SymphonyError::Validation(
            "chat prompt cannot be empty".into(),
        ));
    }

    let runtime = mesh.inner.runtime.clone();
    let mode_str = if read_only { "plan" } else { "agent" };
    let normalized_target = match target_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None | Some("auto") => "auto".to_string(),
        Some("local") => runtime
            .node_config()
            .map(|cfg| cfg.node_id.to_string())
            .unwrap_or_else(|_| "auto".to_string()),
        Some(other) => other.to_string(),
    };
    let _ = runtime.store().update_goal_preferences(
        goal_id,
        Some(mode_str),
        model_id_hint.as_deref(),
        thinking_level.map(|lvl| lvl.as_str()),
        Some(&normalized_target),
    );
    let (cancel_token, _cancel_guard) = match external_cancel {
        Some(tok) => (tok, None),
        None => {
            let (tok, guard) = runtime.begin_goal_turn(goal_id);
            (tok, Some(guard))
        }
    };
    if cancel_token.is_cancelled() {
        return Err(SymphonyError::Inference("generation cancelled".into()));
    }

    let (needs_vision, needs_audio) = required_modalities_for_inputs(&attachments);
    let route = tokio::select! {
        biased;
        _ = cancel_token.cancelled() => {
            return Err(SymphonyError::Inference("generation cancelled".into()));
        }
        res = resolve_inference_route_for_modalities(
            mesh,
            target_node_id.as_deref(),
            model_id_hint.as_deref(),
            needs_vision,
            needs_audio,
        ) => res?,
    };

    let include_media = match &route {
        InferenceRoute::Local => {
            tokio::select! {
                biased;
                _ = cancel_token.cancelled() => {
                    return Err(SymphonyError::Inference("generation cancelled".into()));
                }
                res = runtime.ensure_model_ready(model_id_hint.as_deref()) => res?,
            }
            let sup = runtime.supervisor().status().await;
            if needs_vision && !sup.supports_vision {
                return Err(SymphonyError::Validation(
                    "The loaded local model does not have vision (mmproj) enabled. Download its projector in Models or select a vision-capable model/peer.".into(),
                ));
            }
            if needs_audio && !sup.supports_audio {
                return Err(SymphonyError::Validation(
                    "The loaded local model does not support audio input. Select an audio-capable model (e.g. Gemma 4 E2B/E4B) with its projector installed.".into(),
                ));
            }
            sup.supports_vision || sup.supports_audio
        }
        InferenceRoute::Remote(peer_id) => {
            let peer_caps = mesh
                .inner
                .live_peers
                .read()
                .ok()
                .and_then(|g| {
                    g.get(peer_id).map(|p| {
                        (
                            p.manifest.compute.supports_vision,
                            p.manifest.compute.supports_audio,
                        )
                    })
                })
                .unwrap_or((false, false));
            peer_caps.0 || peer_caps.1 || needs_vision || needs_audio
        }
        InferenceRoute::External { .. } | InferenceRoute::RemoteExternal { .. } => true,
    };

    let persisted_attachments = persist_chat_attachments(runtime.paths(), &attachments)?;

    let cfg = runtime.node_config()?;
    let user_msg = runtime.store().append_message_with_attachments(
        goal_id,
        None,
        MessageRole::User,
        Some(cfg.node_id.clone()),
        trimmed,
        persisted_attachments,
    )?;

    let live_turn_guard =
        LiveTurnGuard::start(mesh.inner.clone(), goal_id, cfg.node_id.to_string(), true);
    mesh.broadcast_goal_bundle(goal_id).await;

    mesh.ensure_goal_attachments_cached(goal_id).await;
    let history_raw: Vec<_> = runtime
        .store()
        .list_messages_for_goal(goal_id)?
        .into_iter()
        .filter(|m| m.id != user_msg.id)
        .collect();
    let mut history: Vec<AgentChatMessage> = if let Some(cached) =
        mesh.inner.get_cached_agent_transcript(
            goal_id,
            history_raw.len(),
            history_raw.last().map(|m| m.id),
            read_only,
            include_media,
        ) {
        cached
    } else {
        let mut rebuilt: Vec<AgentChatMessage> = Vec::new();
        for m in history_raw {
            match m.sender_role {
                MessageRole::User => {
                    let mc = build_message_content_with_attachments(
                        runtime.paths(),
                        &m.content,
                        &m.attachments,
                        include_media,
                    )?;
                    rebuilt.push(AgentChatMessage::user_with_content(mc));
                }
                MessageRole::Conductor | MessageRole::Worker => {
                    if let Some(last) = rebuilt.last_mut().filter(|msg| msg.role == "assistant") {
                        if let Some(existing) = last.content.as_mut() {
                            if !existing.is_empty() && !m.content.is_empty() {
                                existing.push_str("\n\n");
                            }
                            existing.push_str(&m.content);
                        } else {
                            last.content = Some(m.content);
                        }
                    } else {
                        rebuilt.push(AgentChatMessage::assistant(m.content));
                    }
                }
                MessageRole::System => {
                    let trimmed_sys = m.content.trim();
                    if !trimmed_sys.is_empty() {
                        rebuilt.push(AgentChatMessage::user(format!(
                            "[System Notice] {trimmed_sys}"
                        )));
                    }
                }
            }
        }
        rebuilt
    };

    let current_user_mc = build_message_content_with_attachments(
        runtime.paths(),
        trimmed,
        &user_msg.attachments,
        include_media,
    )?;
    let initial_prompt_for_loop = match current_user_mc {
        MessageContent::Text(s) => s,
        multimodal => {
            history.push(AgentChatMessage::user_with_content(multimodal));
            String::new()
        }
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = match exec_port_override {
        Some(port) => port,
        None => {
            let mut manifest = tokio::select! {
                biased;
                _ = cancel_token.cancelled() => {
                    live_turn_guard.finish(Some("generation cancelled".into()));
                    return Err(SymphonyError::Inference("generation cancelled".into()));
                }
                res = mesh.inner.build_local_capability_manifest() => res?,
            };
            if !manifest.capabilities.contains(&NodeCapability::CodeExec) && read_only {
                manifest.capabilities.push(NodeCapability::CodeExec);
            }
            Arc::new(
                LocalWorkspaceExecPort::new(manifest)
                    .with_data_dir(runtime.paths().data_dir.clone())
                    .with_scratch_scope(goal_id.to_string()),
            )
        }
    };

    if cancel_token.is_cancelled() {
        live_turn_guard.finish(Some("generation cancelled".into()));
        return Err(SymphonyError::Inference("generation cancelled".into()));
    }

    let last_responder = Arc::new(Mutex::new(None::<(String, String)>));
    let llm_port = RoutedChatLlmAdapter {
        mesh: mesh.clone(),
        goal_id,
        route: route.clone(),
        model_id_hint,
        thinking_level,
        cancel_token: cancel_token.clone(),
        tx: tx.clone(),
        last_responder: Arc::clone(&last_responder),
    };

    let gdir = default_global_skills_dir(&runtime.paths().data_dir);
    let disabled_tools = load_disabled_tools(&gdir);
    let mut registry = ToolRegistry::with_builtins_and_disabled(&disabled_tools);
    mcp.sync_into_registry(&mut registry);
    let is_local_ws = workspace
        .owner_node_id
        .as_ref()
        .map_or(true, |owner| *owner == cfg.node_id);
    let catalog = SkillCatalog::discover(
        Some(&gdir),
        (is_local_ws && !workspace.is_android_hosted())
            .then(|| std::path::Path::new(&workspace.root_path)),
    );

    let (active_context_length, active_model_tier) = match &route {
        InferenceRoute::Local => {
            let sup = runtime.supervisor().status().await;
            let ctx = sup.context_length.unwrap_or(8_192);
            let tier = sup.loaded_model_id.as_deref().and_then(|id| {
                runtime
                    .store()
                    .list_installed_models()
                    .ok()
                    .and_then(|ms| ms.into_iter().find(|m| m.model_id == id))
                    .filter(|m| m.param_billions > 0)
                    .map(|m| ModelTier::from_param_billions(m.param_billions))
            });
            (ctx, tier)
        }
        InferenceRoute::Remote(peer_id) => mesh
            .inner
            .live_peers
            .read()
            .ok()
            .and_then(|g| {
                g.get(peer_id).map(|p| {
                    let ctx = if p.manifest.compute.context_length > 0 {
                        p.manifest.compute.context_length
                    } else {
                        16_384
                    };
                    let tier = (p.manifest.compute.param_billions > 0)
                        .then(|| ModelTier::from_param_billions(p.manifest.compute.param_billions));
                    (ctx, tier)
                })
            })
            .unwrap_or((16_384, None)),
        InferenceRoute::External {
            provider_id,
            model_id,
        } => {
            let ctx = runtime
                .get_external_provider(provider_id)
                .ok()
                .flatten()
                .and_then(|p| {
                    p.models
                        .into_iter()
                        .find(|m| m.id == *model_id)
                        .and_then(|m| m.context_length)
                })
                .filter(|&c| c > 0)
                .unwrap_or(128_000);
            (ctx, Some(ModelTier::Large))
        }
        InferenceRoute::RemoteExternal {
            peer_id,
            provider_id,
            model_id,
        } => {
            let ctx = mesh
                .inner
                .live_peers
                .read()
                .ok()
                .and_then(|g| {
                    g.get(peer_id).and_then(|peer| {
                        peer.shared_external_providers
                            .iter()
                            .find(|p| p.id == *provider_id)
                            .and_then(|p| p.models.iter().find(|m| m.id == *model_id))
                            .and_then(|m| m.context_length)
                    })
                })
                .filter(|&c| c > 0)
                .unwrap_or(128_000);
            (ctx, Some(ModelTier::Large))
        }
    };

    let active_run_id = runtime
        .store()
        .find_automation_run_id_by_goal(goal_id)
        .ok()
        .flatten();
    let checkpoint_store_dir =
        symphony_exec::checkpoint_store_dir(&runtime.paths().data_dir, workspace.id);
    let checkpointing_enabled = !read_only && !workspace.is_android_hosted();
    if checkpointing_enabled {
        if let Err(err) = symphony_exec::sync_turn_baseline(
            &checkpoint_store_dir,
            std::path::Path::new(&workspace.root_path),
        ) {
            tracing::warn!(
                goal_id = %goal_id,
                error = %err,
                "failed syncing isolated checkpoint baseline before turn"
            );
        }
    }

    let loop_cfg = AgentLoopConfig {
        max_turns: None,
        context_length: Some(active_context_length),
        model_tier: active_model_tier,
        thinking_level,
        read_only,
        goal_id,
        task_id: None,
        workspace: workspace.clone(),
        worktree_path: workspace.root_path.clone(),
        include_xml_tool_guide: false,
        allow_web_tools: true,
        allow_git_push: cfg.allow_git_push,
        background_tool_grace_ms: None,
        trust_profile_override,
        approval_timeout_secs,
    };

    let sys_prompt = if read_only {
        format!(
            "{DEFAULT_SYSTEM_PROMPT}\nYou are in Plan mode inside the registered workspace `{}`. Use your read-only tools and skills to inspect the codebase, research requirements, and produce a clear, actionable implementation plan or design without modifying repo files. When a plan or design is ready for a fresh build session, offer to save it in Workspace Memory under `plans/` or `designs/`.",
            workspace.name
        )
    } else {
        format!(
            "{DEFAULT_SYSTEM_PROMPT}\nYou are operating in Agent mode inside the registered workspace `{}`. Use `files` and `file` for inspecting, searching, editing, copying, moving, diffing, and reverting files.",
            workspace.name
        )
    };

    struct MeshApprovalWaiter {
        inner: Arc<crate::MeshInner>,
    }

    struct WaiterCleanupGuard {
        inner: Arc<crate::MeshInner>,
        approval_id: Uuid,
    }

    impl Drop for WaiterCleanupGuard {
        fn drop(&mut self) {
            if let Ok(mut waiters) = self.inner.pending_approval_waiters.lock() {
                waiters.remove(&self.approval_id);
            }
        }
    }

    impl ApprovalWaiterPort for MeshApprovalWaiter {
        fn register_waiter(
            &self,
            approval_id: Uuid,
        ) -> BoxFuture<'static, Option<symphony_core::permissions::PermissionApprovalStatus>>
        {
            let (tx, rx) = tokio::sync::oneshot::channel();
            if let Ok(mut waiters) = self.inner.pending_approval_waiters.lock() {
                waiters.insert(approval_id, tx);
            }
            let guard = WaiterCleanupGuard {
                inner: Arc::clone(&self.inner),
                approval_id,
            };
            Box::pin(async move {
                let _guard = guard;
                rx.await.ok()
            })
        }
    }

    let approval_waiter: Arc<dyn ApprovalWaiterPort> = Arc::new(MeshApprovalWaiter {
        inner: Arc::clone(&mesh.inner),
    });

    let tx_ev = tx.clone();
    let store_ev = runtime.store().clone();
    let node_id_ev = cfg.node_id.clone();
    let mesh_for_sync = mesh.clone();
    let workspace_id_for_sync = loop_cfg.workspace.id;
    let created_checkpoint_ids: Arc<Mutex<Vec<Uuid>>> = Arc::new(Mutex::new(Vec::new()));

    struct CheckpointingDelegationPort {
        inner: Arc<dyn SubagentDelegationPort>,
        store: symphony_core::SymphonyStore,
        workspace_id: Uuid,
        goal_id: Uuid,
        run_id: Option<Uuid>,
        store_git_dir: std::path::PathBuf,
        workspace_root: String,
        enabled: bool,
        created_ids: Arc<Mutex<Vec<Uuid>>>,
    }

    impl CheckpointingDelegationPort {
        fn record_single_checkpoint(
            &self,
            agent_role: &str,
            agent_label: String,
            summary: String,
            modified_files: Vec<String>,
        ) {
            if !self.enabled || modified_files.is_empty() {
                return;
            }
            let cp_id = Uuid::now_v7();
            match symphony_exec::create_checkpoint_commit(
                &self.store_git_dir,
                std::path::Path::new(&self.workspace_root),
                &symphony_exec::CreateCheckpointCommitRequest {
                    checkpoint_id: cp_id,
                    goal_id: self.goal_id,
                    run_id: self.run_id,
                    agent_role: agent_role.to_string(),
                    agent_label: agent_label.clone(),
                    summary: summary.clone(),
                    modified_files,
                },
            ) {
                Ok(Some(committed)) => {
                    let cp = symphony_core::domain::ChangeCheckpoint {
                        id: cp_id,
                        workspace_id: self.workspace_id,
                        goal_id: self.goal_id,
                        run_id: self.run_id,
                        turn_message_id: None,
                        agent_role: agent_role.to_string(),
                        agent_label,
                        branch_name: "internal".into(),
                        worktree_path: self.workspace_root.clone(),
                        commit_sha: committed.commit_sha,
                        parent_sha: committed.parent_sha,
                        summary,
                        status: symphony_core::domain::CheckpointStatus::Active,
                        reverted_by_sha: None,
                        created_at: chrono::Utc::now(),
                        reverted_at: None,
                        files: committed
                            .files
                            .into_iter()
                            .map(|f| symphony_core::domain::ChangeCheckpointFile {
                                checkpoint_id: cp_id,
                                file_path: f.file_path,
                                additions: f.additions,
                                deletions: f.deletions,
                                status: symphony_core::domain::CheckpointFileStatus::Active,
                                reverted_by_sha: None,
                            })
                            .collect(),
                    };
                    if self.store.insert_change_checkpoint(&cp).is_ok() {
                        if let Ok(mut guard) = self.created_ids.lock() {
                            guard.push(cp_id);
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(
                        goal_id = %self.goal_id,
                        agent_role = %agent_role,
                        error = %err,
                        "skipped internal checkpoint commit"
                    );
                }
            }
        }

        /// Flushes any dirty edits already made by the Main Agent before write-enabled subagents
        /// execute, so subagent checkpoints never steal prior Main Agent changes.
        fn flush_main_agent_dirty_before_delegation(&self) {
            if !self.enabled {
                return;
            }
            let dirty = symphony_exec::list_dirty_internal_files(
                &self.store_git_dir,
                std::path::Path::new(&self.workspace_root),
            );
            if !dirty.is_empty() {
                self.record_single_checkpoint(
                    "conductor",
                    "Main Agent".into(),
                    "Edits before subagent delegation".into(),
                    dirty,
                );
            }
        }

        fn subtasks_have_overlapping_writes(
            subtasks: &[symphony_orchestrator::SubagentTaskSpec],
        ) -> bool {
            let writers: Vec<&symphony_orchestrator::SubagentTaskSpec> =
                subtasks.iter().filter(|s| s.allow_writes).collect();
            if writers.len() <= 1 {
                return false;
            }
            let mut seen = std::collections::HashSet::new();
            for w in writers {
                if w.owned_target_files.is_empty() {
                    return true;
                }
                for f in &w.owned_target_files {
                    let norm = f.trim().trim_start_matches("./").replace('\\', "/");
                    if !seen.insert(norm) {
                        return true;
                    }
                }
            }
            false
        }

        fn record_subagent_checkpoints(
            &self,
            results: &[symphony_orchestrator::SubagentTaskResult],
            include_dirty_fallback: bool,
        ) {
            if !self.enabled {
                return;
            }
            for sub in results {
                let mut files = sub.modified_files.clone();
                if include_dirty_fallback {
                    for dirty in symphony_exec::list_dirty_internal_files(
                        &self.store_git_dir,
                        std::path::Path::new(&self.workspace_root),
                    ) {
                        if !files.contains(&dirty) {
                            files.push(dirty);
                        }
                    }
                }
                if files.is_empty() {
                    continue;
                }
                let label = format!("Subagent · {}", sub.title.trim());
                let summary = clean_checkpoint_summary(&sub.content, sub.title.as_str());
                self.record_single_checkpoint("subagent", label, summary, files);
            }
        }
    }

    impl SubagentDelegationPort for CheckpointingDelegationPort {
        fn delegate_subtasks(
            &self,
            subtasks: Vec<symphony_orchestrator::SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<symphony_orchestrator::SubagentTaskResult>>> {
            Box::pin(async move {
                let has_writers = subtasks.iter().any(|s| s.allow_writes);
                if has_writers {
                    self.flush_main_agent_dirty_before_delegation();
                }
                if has_writers && Self::subtasks_have_overlapping_writes(&subtasks) {
                    let mut all_results = Vec::with_capacity(subtasks.len());
                    for spec in subtasks {
                        let is_writer = spec.allow_writes;
                        let batch = self.inner.delegate_subtasks(vec![spec]).await?;
                        self.record_subagent_checkpoints(&batch, is_writer);
                        all_results.extend(batch);
                    }
                    return Ok(all_results);
                }
                let single_writer =
                    subtasks.iter().filter(|s| s.allow_writes).count() == 1 && subtasks.len() == 1;
                let results = self.inner.delegate_subtasks(subtasks).await?;
                self.record_subagent_checkpoints(&results, single_writer);
                Ok(results)
            })
        }

        fn delegate_subtasks_with_progress(
            &self,
            subtasks: Vec<symphony_orchestrator::SubagentTaskSpec>,
            call_id: String,
            progress_tx: Option<
                tokio::sync::mpsc::UnboundedSender<symphony_orchestrator::SubagentProgressUpdate>,
            >,
        ) -> BoxFuture<'_, Result<Vec<symphony_orchestrator::SubagentTaskResult>>> {
            Box::pin(async move {
                let has_writers = subtasks.iter().any(|s| s.allow_writes);
                if has_writers {
                    self.flush_main_agent_dirty_before_delegation();
                }
                if has_writers && Self::subtasks_have_overlapping_writes(&subtasks) {
                    let mut all_results = Vec::with_capacity(subtasks.len());
                    for spec in subtasks {
                        let is_writer = spec.allow_writes;
                        let batch = self
                            .inner
                            .delegate_subtasks_with_progress(
                                vec![spec],
                                call_id.clone(),
                                progress_tx.clone(),
                            )
                            .await?;
                        self.record_subagent_checkpoints(&batch, is_writer);
                        all_results.extend(batch);
                    }
                    return Ok(all_results);
                }
                let single_writer =
                    subtasks.iter().filter(|s| s.allow_writes).count() == 1 && subtasks.len() == 1;
                let results = self
                    .inner
                    .delegate_subtasks_with_progress(subtasks, call_id, progress_tx)
                    .await?;
                self.record_subagent_checkpoints(&results, single_writer);
                Ok(results)
            })
        }

        fn mesh_status(&self) -> BoxFuture<'_, Result<symphony_orchestrator::MeshStatusReport>> {
            self.inner.mesh_status()
        }

        fn active_delegations(&self) -> Vec<symphony_orchestrator::ActiveDelegationView> {
            self.inner.active_delegations()
        }
    }

    let delegation_port: Arc<dyn SubagentDelegationPort> = Arc::new(CheckpointingDelegationPort {
        inner: Arc::new(mesh.orchestrator()),
        store: runtime.store().clone(),
        workspace_id: workspace.id,
        goal_id,
        run_id: active_run_id,
        store_git_dir: checkpoint_store_dir.clone(),
        workspace_root: workspace.root_path.clone(),
        enabled: checkpointing_enabled,
        created_ids: Arc::clone(&created_checkpoint_ids),
    });
    let loop_res = run_agent_loop(
        &loop_cfg,
        &sys_prompt,
        &initial_prompt_for_loop,
        history,
        AgentLoopContext {
            store: runtime.store(),
            exec_port: &exec_port,
            llm_port: &llm_port,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: Some(mcp),
            delegation_port: Some(delegation_port),
            approval_waiter: Some(approval_waiter),
            cancel_token: Some(cancel_token.clone()),
        },
        move |ev| {
            if let AgentLoopEvent::TextDelta { ref delta } = ev {
                let trimmed_prose = delta.trim();
                if !trimmed_prose.is_empty() {
                    let _ = store_ev.append_message(
                        goal_id,
                        None,
                        MessageRole::Conductor,
                        Some(node_id_ev.clone()),
                        trimmed_prose,
                    );
                }
            }
            let should_sync_bundle = matches!(
                ev,
                AgentLoopEvent::ToolEnd { .. }
                    | AgentLoopEvent::BackgroundJobCompleted { .. }
                    | AgentLoopEvent::ApprovalRequired { .. }
            );
            let should_sync_memories = matches!(
                ev,
                AgentLoopEvent::ToolEnd {
                    ref tool_name,
                    success: true,
                    ..
                } if tool_name == "memory"
            );
            let mapped = match ev {
                AgentLoopEvent::TextDelta { .. } => None,
                AgentLoopEvent::SessionContextLoaded { snapshot } => {
                    Some(RemoteAgentChatSseEvent::SessionContextLoaded { snapshot })
                }
                AgentLoopEvent::SkillLoaded { skill_name, scope } => {
                    Some(RemoteAgentChatSseEvent::SkillLoaded { skill_name, scope })
                }
                AgentLoopEvent::ToolStart {
                    turn,
                    call_id,
                    tool_name,
                    arguments,
                } => Some(RemoteAgentChatSseEvent::ToolStart {
                    turn,
                    call_id,
                    tool_name,
                    arguments,
                }),
                AgentLoopEvent::ToolEnd {
                    turn,
                    call_id,
                    tool_name,
                    success,
                    duration_ms,
                    output_preview,
                    modified_files,
                } => Some(RemoteAgentChatSseEvent::ToolEnd {
                    turn,
                    call_id,
                    tool_name,
                    success,
                    duration_ms,
                    output_preview,
                    modified_files,
                }),
                AgentLoopEvent::ToolBackgrounded {
                    turn,
                    call_id,
                    job_id,
                    tool_name,
                } => Some(RemoteAgentChatSseEvent::ToolBackgrounded {
                    turn,
                    call_id,
                    job_id,
                    tool_name,
                }),
                AgentLoopEvent::BackgroundJobCompleted {
                    job_id,
                    tool_name,
                    success,
                    duration_ms,
                    output_preview,
                    modified_files,
                } => Some(RemoteAgentChatSseEvent::BackgroundJobCompleted {
                    job_id,
                    tool_name,
                    success,
                    duration_ms,
                    output_preview,
                    modified_files,
                }),
                AgentLoopEvent::SubagentProgress(update) => {
                    Some(RemoteAgentChatSseEvent::SubagentProgress { update })
                }
                AgentLoopEvent::ApprovalRequired { .. } => None,
            };
            if let Some(sse_evt) = mapped {
                emit_agent_event(&mesh_for_sync, goal_id, sse_evt, tx_ev.as_ref(), true);
            }
            if should_sync_bundle {
                let m = mesh_for_sync.clone();
                tokio::spawn(async move {
                    m.broadcast_goal_bundle(goal_id).await;
                });
            }
            if should_sync_memories {
                mesh_for_sync
                    .inner
                    .notify_workspace_memories_updated(workspace_id_for_sync);
                let m = mesh_for_sync.clone();
                tokio::spawn(async move {
                    m.broadcast_workspace_memories(workspace_id_for_sync).await;
                });
            }
        },
    )
    .await;

    // Helper that records any remaining dirty/modified files into Symphony's isolated internal
    // checkpoint store and binds all turn checkpoints — invoked on success, error, AND cancellation
    // so failed or interrupted agent runs never leave un-undoable workspace mutations.
    let finalize_turn_checkpoints = |explicit_modified: &[String],
                                     agent_label: &str,
                                     summary: &str,
                                     turn_msg_id: Option<Uuid>|
     -> usize {
        if checkpointing_enabled {
            let mut main_modified = explicit_modified.to_vec();
            for dirty in symphony_exec::list_dirty_internal_files(
                &checkpoint_store_dir,
                std::path::Path::new(&workspace.root_path),
            ) {
                if !main_modified.contains(&dirty) {
                    main_modified.push(dirty);
                }
            }
            if !main_modified.is_empty() {
                let main_cp_id = Uuid::now_v7();
                let clean_summary = clean_checkpoint_summary(summary, "Agent changes");
                match symphony_exec::create_checkpoint_commit(
                    &checkpoint_store_dir,
                    std::path::Path::new(&workspace.root_path),
                    &symphony_exec::CreateCheckpointCommitRequest {
                        checkpoint_id: main_cp_id,
                        goal_id,
                        run_id: active_run_id,
                        agent_role: "conductor".into(),
                        agent_label: agent_label.to_string(),
                        summary: clean_summary.clone(),
                        modified_files: main_modified,
                    },
                ) {
                    Ok(Some(committed)) => {
                        let cp = symphony_core::domain::ChangeCheckpoint {
                            id: main_cp_id,
                            workspace_id: workspace.id,
                            goal_id,
                            run_id: active_run_id,
                            turn_message_id: turn_msg_id,
                            agent_role: "conductor".into(),
                            agent_label: agent_label.to_string(),
                            branch_name: "internal".into(),
                            worktree_path: workspace.root_path.clone(),
                            commit_sha: committed.commit_sha,
                            parent_sha: committed.parent_sha,
                            summary: clean_summary,
                            status: symphony_core::domain::CheckpointStatus::Active,
                            reverted_by_sha: None,
                            created_at: chrono::Utc::now(),
                            reverted_at: None,
                            files: committed
                                .files
                                .into_iter()
                                .map(|f| symphony_core::domain::ChangeCheckpointFile {
                                    checkpoint_id: main_cp_id,
                                    file_path: f.file_path,
                                    additions: f.additions,
                                    deletions: f.deletions,
                                    status: symphony_core::domain::CheckpointFileStatus::Active,
                                    reverted_by_sha: None,
                                })
                                .collect(),
                        };
                        if runtime.store().insert_change_checkpoint(&cp).is_ok() {
                            if let Ok(mut guard) = created_checkpoint_ids.lock() {
                                guard.push(main_cp_id);
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(
                            goal_id = %goal_id,
                            error = %err,
                            "skipped main-agent internal checkpoint commit"
                        );
                    }
                }
            }
        }

        if checkpointing_enabled {
            let _ = symphony_exec::prune_scratch_snapshots(
                &checkpoint_store_dir,
                std::path::Path::new(&workspace.root_path),
                Some(&goal_id.to_string()),
            );
        }

        let ids: Vec<Uuid> = created_checkpoint_ids
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if !ids.is_empty() {
            let _ = runtime
                .store()
                .bind_checkpoints_to_turn(&ids, turn_msg_id, active_run_id);
        }
        ids.len()
    };

    let res = match loop_res {
        Ok(r) => {
            if runtime
                .store()
                .dismiss_pending_permission_approvals(goal_id)
                .unwrap_or(0)
                > 0
            {
                mesh.broadcast_goal_bundle(goal_id).await;
            }
            r
        }
        Err(err) => {
            if runtime
                .store()
                .dismiss_pending_permission_approvals(goal_id)
                .unwrap_or(0)
                > 0
            {
                mesh.broadcast_goal_bundle(goal_id).await;
            }
            let err_msg = err.to_string();
            let is_cancelled = matches!(
                &err,
                SymphonyError::Inference(m) if m.eq_ignore_ascii_case("generation cancelled")
            ) || err_msg
                .to_ascii_lowercase()
                .ends_with("generation cancelled");
            if !is_cancelled {
                // `run_agent_loop` and the top-level caller (HTTP/scheduler) already log the failure.
                tracing::debug!(goal_id = %goal_id, "{err_msg}");
            }
            let cp_label = if is_cancelled {
                "Main Agent (cancelled)"
            } else {
                "Main Agent (failed)"
            };
            let cp_summary = if is_cancelled {
                "Partial edits before turn cancellation"
            } else {
                "Partial edits before turn failure"
            };
            let count = finalize_turn_checkpoints(&[], cp_label, cp_summary, None);
            if count > 0 {
                if active_run_id.is_none() {
                    let notice = if is_cancelled {
                        "Generation was cancelled. Partial file edits from this turn were saved as a checkpoint for selective undo."
                    } else {
                        "Turn ended with an error. Partial file edits from this turn were saved as a checkpoint for selective undo."
                    };
                    if let Ok(sys_msg) = runtime.store().append_message(
                        goal_id,
                        None,
                        MessageRole::System,
                        Some(cfg.node_id.clone()),
                        notice,
                    ) {
                        if let Ok(ids) = created_checkpoint_ids.lock() {
                            let _ = runtime.store().bind_checkpoints_to_turn(
                                &ids,
                                Some(sys_msg.id),
                                active_run_id,
                            );
                        }
                    }
                }
                mesh.broadcast_goal_bundle(goal_id).await;
            }
            live_turn_guard.finish(Some(err_msg));
            return Err(err);
        }
    };

    if cancel_token.is_cancelled() {
        let mut partial_transcript = res.transcript;
        if !res.final_content.trim().is_empty() {
            let (routed_node_id, _) = last_responder
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or_else(|| (cfg.node_id.to_string(), cfg.display_name.clone()));
            let responder_node_id =
                NodeId::new(&routed_node_id).unwrap_or_else(|_| cfg.node_id.clone());
            let _ = runtime.store().append_message(
                goal_id,
                None,
                MessageRole::Conductor,
                Some(responder_node_id),
                &res.final_content,
            );
        }

        let count = finalize_turn_checkpoints(
            &res.modified_files,
            "Main Agent (cancelled)",
            "Partial edits before turn cancellation",
            None,
        );
        if count > 0 && active_run_id.is_none() {
            let notice = "Generation was cancelled. Partial file edits from this turn were saved as a checkpoint for selective undo.";
            if let Ok(sys_msg) = runtime.store().append_message(
                goal_id,
                None,
                MessageRole::System,
                Some(cfg.node_id.clone()),
                notice,
            ) {
                if let Ok(ids) = created_checkpoint_ids.lock() {
                    let _ = runtime.store().bind_checkpoints_to_turn(
                        &ids,
                        Some(sys_msg.id),
                        active_run_id,
                    );
                }
                partial_transcript.push(symphony_inference::AgentChatMessage::user(format!(
                    "[System Notice] {notice}"
                )));
            }
        }

        if !partial_transcript.is_empty() {
            if let Ok(persisted_after) = runtime.store().list_messages_for_goal(goal_id) {
                mesh.inner.put_cached_agent_transcript(
                    goal_id,
                    persisted_after.len(),
                    persisted_after.last().map(|m| m.id),
                    read_only,
                    include_media,
                    partial_transcript,
                );
            }
        }

        live_turn_guard.finish(Some("generation cancelled".into()));
        mesh.broadcast_goal_bundle(goal_id).await;
        return Err(SymphonyError::Inference("generation cancelled".into()));
    }

    let (routed_node_id, routed_display_name) = last_responder
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_else(|| (cfg.node_id.to_string(), cfg.display_name.clone()));

    let responder_node_id = NodeId::new(&routed_node_id).unwrap_or_else(|_| cfg.node_id.clone());

    let assistant_msg = runtime.store().append_message(
        goal_id,
        None,
        MessageRole::Conductor,
        Some(responder_node_id),
        &res.final_content,
    )?;

    let _ = finalize_turn_checkpoints(
        &res.modified_files,
        "Main Agent",
        &res.final_content,
        Some(assistant_msg.id),
    );

    if !res.transcript.is_empty() {
        if let Ok(persisted_after) = runtime.store().list_messages_for_goal(goal_id) {
            mesh.inner.put_cached_agent_transcript(
                goal_id,
                persisted_after.len(),
                persisted_after.last().map(|m| m.id),
                read_only,
                include_media,
                res.transcript,
            );
        }
    }

    mesh.broadcast_goal_bundle(goal_id).await;
    live_turn_guard.finish(None);

    Ok(ChatTurnResponse {
        goal_id,
        user_message: user_msg,
        assistant_message: assistant_msg,
        tokens_generated: res.tokens_generated,
        tok_per_sec: res.tok_per_sec,
        model_id: res.model_id,
        routed_node_id: Some(routed_node_id),
        routed_display_name: Some(routed_display_name),
    })
}

/// Forwards a workspace agent turn over mTLS 1.3 (`POST /mesh/v1/chat/agent`) to the peer that owns
/// `workspace`, streaming live deltas and tool events back to the caller in real time.
///
/// If the remote workspace owner is running an older Symphony version that lacks `/mesh/v1/chat/agent`
/// (HTTP 404), transparently falls back to running the agent loop here while dispatching workspace
/// tools over `/mesh/v1/exec/rpc` and LLM inference over `/mesh/v1/chat/completions`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_remote_workspace_agent_turn(
    mesh: &MeshManager,
    mcp: &McpClientManager,
    goal_id: Uuid,
    workspace: RegisteredWorkspace,
    owner_id: &NodeId,
    prompt: String,
    attachments: Vec<ChatAttachmentInput>,
    model_id_hint: Option<String>,
    target_node_id: Option<String>,
    thinking_level: Option<ThinkingLevel>,
    read_only: bool,
    tx: Option<mpsc::UnboundedSender<RemoteAgentChatSseEvent>>,
    external_cancel: Option<CancellationToken>,
    trust_profile_override: Option<symphony_core::permissions::TrustProfile>,
    approval_timeout_secs: Option<u64>,
) -> Result<ChatTurnResponse> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() && attachments.is_empty() {
        return Err(SymphonyError::Validation(
            "chat prompt cannot be empty".into(),
        ));
    }

    let (cancel_token, _cancel_guard) = match external_cancel {
        Some(tok) => (tok, None),
        None => {
            let (tok, guard) = mesh.inner.runtime.begin_goal_turn(goal_id);
            (tok, Some(guard))
        }
    };
    if cancel_token.is_cancelled() {
        return Err(SymphonyError::Inference("generation cancelled".into()));
    }

    let local_cfg = mesh.inner.runtime.node_config()?;
    let sup = mesh.inner.runtime.supervisor().status().await;
    let local_can_run = local_node_can_run_inference(&mesh.inner.runtime, sup.state);

    let clean_target = target_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "auto");

    let parsed_peer_ext = model_id_hint
        .as_deref()
        .map(str::trim)
        .and_then(parse_peer_external_model_id);
    let is_external_hint = parsed_peer_ext.is_some()
        || model_id_hint
            .as_deref()
            .map(str::trim)
            .and_then(parse_external_model_id)
            .is_some();

    if !is_external_hint
        && (clean_target == Some("local") || clean_target == Some(local_cfg.node_id.as_str()))
        && !local_can_run
    {
        return Err(SymphonyError::Validation(
            "Local on-device inference is not available on this device. Route execution to Auto or select a paired desktop host instead.".into(),
        ));
    }

    // Ensure workspace owner peer is online (refreshing once if needed).
    let mut peer_entry = mesh
        .inner
        .live_peers
        .read()
        .ok()
        .and_then(|g| g.get(owner_id).cloned());
    if peer_entry.as_ref().map_or(true, |p| !p.online) {
        let _ = mesh.sync_peers_now().await;
        peer_entry = mesh
            .inner
            .live_peers
            .read()
            .ok()
            .and_then(|g| g.get(owner_id).cloned());
    }

    let peer_entry = peer_entry.ok_or_else(|| {
        SymphonyError::NotFound(format!(
            "workspace host '{owner_id}' for project '{}' is not paired",
            workspace.name
        ))
    })?;
    if !peer_entry.online {
        return Err(SymphonyError::Network(format!(
            "workspace host '{}' ({}) is currently offline",
            peer_entry.manifest.display_name, owner_id
        )));
    }

    let local_identity = mesh.inner.current_identity()?;
    let (client, base_url) =
        build_mtls_http_client(&local_identity, Some(owner_id), peer_entry.endpoint)?;

    // Synchronously ensure the workspace owner has the latest Goal + message history before starting.
    if let Ok(Some(bundle)) = mesh.inner.runtime.store().get_goal_bundle(goal_id) {
        let _ = client
            .post(format!("{base_url}/mesh/v1/goals/sync-bundle"))
            .timeout(Duration::from_secs(5))
            .json(&bundle)
            .send()
            .await;
    }

    // Translate `"local"` into this device's real NodeId so the remote owner doesn't mistake it for itself.
    let forwarded_target = match clean_target {
        None => None,
        Some("local") => Some(local_cfg.node_id.to_string()),
        Some(other) => Some(other.to_string()),
    };
    let forwarded_model_hint = if let Some((peer_node_str, provider_id, upstream_model)) =
        parsed_peer_ext
    {
        if peer_node_str == owner_id.as_str() {
            Some(format_external_model_id(provider_id, upstream_model))
        } else {
            Some(format_peer_external_model_id(
                peer_node_str,
                provider_id,
                upstream_model,
            ))
        }
    } else {
        match forwarded_target.as_deref() {
            Some(t) if t == local_cfg.node_id.as_str() => model_id_hint.clone(),
            Some(t) if t == owner_id.as_str() => {
                sanitize_remote_model_hint(&peer_entry, model_id_hint.as_deref())
            }
            None => sanitize_remote_model_hint(&peer_entry, model_id_hint.as_deref()),
            Some(other_id) => {
                if let Ok(pid) = NodeId::new(other_id) {
                    mesh.inner.live_peers.read().ok().and_then(|g| {
                        g.get(&pid)
                            .and_then(|p| sanitize_remote_model_hint(p, model_id_hint.as_deref()))
                    })
                } else {
                    None
                }
            }
        }
    };

    if let Ok(mut owned) = mesh.inner.sse_owned_goals.lock() {
        owned.insert(goal_id);
    }
    let _sse_owned_guard = SseOwnedGoalGuard {
        mesh: mesh.clone(),
        goal_id,
    };

    if let Ok(mut active) = mesh.inner.active_remote_chat_peers.lock() {
        active.insert(goal_id, owner_id.clone());
    }
    let _remote_peer_guard = ActiveRemotePeerGuard {
        mesh: mesh.clone(),
        goal_id,
    };

    let live_turn_guard = LiveTurnGuard::start(
        mesh.inner.clone(),
        goal_id,
        local_cfg.node_id.to_string(),
        false,
    );

    let resp_res = tokio::select! {
        _ = cancel_token.cancelled() => {
            if let Ok(mut active) = mesh.inner.active_remote_chat_peers.lock() {
                active.remove(&goal_id);
            }
            let mesh_abort = mesh.clone();
            let owner_abort = owner_id.clone();
            tokio::spawn(async move {
                let _ = mesh_abort
                    .send_remote_abort_to_peer(&owner_abort, Some(goal_id))
                    .await;
            });
            live_turn_guard.finish(Some("generation cancelled".into()));
            return Err(SymphonyError::Inference("generation cancelled".into()));
        }
        r = client
            .post(format!("{base_url}/mesh/v1/chat/agent"))
            .json(&RemoteAgentChatRequest {
                goal_id,
                workspace_id: workspace.id,
                content: trimmed.to_string(),
                model_id: forwarded_model_hint,
                target_node_id: forwarded_target,
                read_only,
                thinking_level,
                attachments: attachments.clone(),
                trust_profile_override,
                approval_timeout_secs,
            })
            .send() => r,
    };

    let resp = match resp_res {
        Ok(r) => r,
        Err(e) => {
            if let Ok(mut active) = mesh.inner.active_remote_chat_peers.lock() {
                active.remove(&goal_id);
            }
            let err_msg = format_reqwest_error(&e);
            live_turn_guard.finish(Some(err_msg.clone()));
            return Err(SymphonyError::Network(format!(
                "remote workspace agent chat request to {} failed: {err_msg}",
                peer_entry.endpoint
            )));
        }
    };

    // Backwards-compatibility fallback: if the workspace owner is on an older build without
    // `/mesh/v1/chat/agent`, run the ReAct loop here while delegating workspace tools via
    // `/mesh/v1/exec/rpc` and inference via `/mesh/v1/chat/completions`.
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        if let Ok(mut active) = mesh.inner.active_remote_chat_peers.lock() {
            active.remove(&goal_id);
        }
        live_turn_guard.disarm();
        drop(_remote_peer_guard);
        drop(_sse_owned_guard);
        let remote_exec: Arc<dyn WorkspaceExecPort> = Arc::new(MeshWorkspaceExecAdapter {
            inner: mesh.inner.clone(),
        });
        let fallback_target = target_node_id.or_else(|| Some(owner_id.to_string()));
        return run_workspace_agent_turn_on_node(
            mesh,
            mcp,
            goal_id,
            workspace,
            prompt,
            attachments,
            model_id_hint,
            fallback_target,
            thinking_level,
            read_only,
            tx,
            Some(remote_exec),
            Some(cancel_token),
            trust_profile_override,
            approval_timeout_secs,
        )
        .await;
    }

    if !resp.status().is_success() {
        if let Ok(mut active) = mesh.inner.active_remote_chat_peers.lock() {
            active.remove(&goal_id);
        }
        let status = resp.status().as_u16();
        let raw = resp.text().await.unwrap_or_default();
        let err_msg = serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v.get("error").and_then(|s| s.as_str()).map(str::to_string))
            .unwrap_or_else(|| format!("workspace host returned HTTP {status}: {raw}"));
        live_turn_guard.finish(Some(err_msg.clone()));
        return Err(SymphonyError::Inference(err_msg));
    }

    let mut sse_buf = String::new();
    let mut final_response: Option<ChatTurnResponse> = None;
    let mut final_bundle: Option<GoalDetailBundle> = None;
    let mut stream = resp.bytes_stream();

    loop {
        let next_chunk = tokio::select! {
            _ = cancel_token.cancelled() => {
                if let Ok(mut active) = mesh.inner.active_remote_chat_peers.lock() {
                    active.remove(&goal_id);
                }
                let mesh_abort = mesh.clone();
                let owner_abort = owner_id.clone();
                tokio::spawn(async move {
                    let _ = mesh_abort
                        .send_remote_abort_to_peer(&owner_abort, Some(goal_id))
                        .await;
                });
                live_turn_guard.finish(Some("generation cancelled".into()));
                return Err(SymphonyError::Inference("generation cancelled".into()));
            }
            c = stream.next() => c,
        };

        let Some(chunk_res) = next_chunk else {
            break;
        };
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(e) => {
                if let Ok(mut active) = mesh.inner.active_remote_chat_peers.lock() {
                    active.remove(&goal_id);
                }
                live_turn_guard.finish(Some(e.to_string()));
                return Err(SymphonyError::Network(format!(
                    "remote workspace agent SSE stream error: {e}"
                )));
            }
        };

        sse_buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(idx) = sse_buf.find('\n') {
            let line = sse_buf[..idx].trim().to_string();
            sse_buf.drain(..=idx);
            if let Some(raw_data) = line.strip_prefix("data:") {
                let payload = raw_data.trim();
                if payload.is_empty() {
                    continue;
                }
                if let Ok(evt) = serde_json::from_str::<RemoteAgentChatSseEvent>(payload) {
                    match evt {
                        RemoteAgentChatSseEvent::Done { response, bundle } => {
                            final_response = Some(*response);
                            final_bundle = bundle.map(|b| *b);
                        }
                        RemoteAgentChatSseEvent::Error { error } => {
                            if let Ok(mut active) = mesh.inner.active_remote_chat_peers.lock() {
                                active.remove(&goal_id);
                            }
                            if !error.eq_ignore_ascii_case("generation cancelled") {
                                tracing::error!(goal_id = %goal_id, peer_id = %owner_id, "{error}");
                            }
                            live_turn_guard.finish(Some(error.clone()));
                            return Err(SymphonyError::Inference(error));
                        }
                        other => {
                            emit_agent_event(mesh, goal_id, other, tx.as_ref(), false);
                        }
                    }
                }
            }
        }
    }

    if let Ok(mut active) = mesh.inner.active_remote_chat_peers.lock() {
        active.remove(&goal_id);
    }

    if let Some(bundle) = final_bundle {
        let _ = mesh.inner.runtime.store().sync_goal_bundle(&bundle);
    } else if let Ok(resp) = client
        .get(format!("{base_url}/mesh/v1/goals/{goal_id}"))
        .timeout(Duration::from_secs(4))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(bundle) = resp.json::<GoalDetailBundle>().await {
                let _ = mesh.inner.runtime.store().sync_goal_bundle(&bundle);
            }
        }
    }

    mesh.inner
        .publish_live_chat_event(MeshLiveChatEvent::BundleSynced { goal_id }, false);
    live_turn_guard.finish(None);

    final_response.ok_or_else(|| {
        SymphonyError::Network(
            "remote workspace agent stream closed before delivering final response".into(),
        )
    })
}

/// Extracts a single-line human-readable checkpoint summary from raw assistant/subagent output,
/// stripping XML tool-call wrappers and `<think>` / `<|channel>thought` reasoning blocks first.
fn clean_checkpoint_summary(raw: &str, fallback: &str) -> String {
    let no_tools = symphony_inference::strip_xml_tool_calls(raw);
    let visible = symphony_orchestrator::strip_think_blocks_visible(&no_tools);
    let fallback_clean = fallback.trim();
    let line = visible
        .as_deref()
        .and_then(|v| v.lines().find(|l| !l.trim().is_empty()))
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .unwrap_or(if fallback_clean.is_empty() {
            "Agent changes"
        } else {
            fallback_clean
        });
    line.chars().take(120).collect()
}

#[cfg(test)]
mod checkpoint_summary_tests {
    use super::clean_checkpoint_summary;

    #[test]
    fn strips_think_and_gemma_thought_blocks_from_checkpoint_summary() {
        assert_eq!(
            clean_checkpoint_summary(
                "<think>Done. Let me summarize.</think>\n\nFixed **BUG-TETRIS-3** in tetris.",
                "Agent changes"
            ),
            "Fixed **BUG-TETRIS-3** in tetris."
        );
        assert_eq!(
            clean_checkpoint_summary(
                "<|channel>thought\nAll checks passed.<channel|>\nUpdated gravity-well input handling.",
                "Agent changes"
            ),
            "Updated gravity-well input handling."
        );
    }

    #[test]
    fn falls_back_cleanly_when_output_only_contains_reasoning_or_tool_calls() {
        assert_eq!(
            clean_checkpoint_summary("<think>Only internal reasoning</think>", "Agent changes"),
            "Agent changes"
        );
        assert_eq!(
            clean_checkpoint_summary(
                "<think>Unclosed reasoning without final answer",
                "Refactor parser"
            ),
            "Refactor parser"
        );
        assert_eq!(
            clean_checkpoint_summary(
                "<tool_call>{\"name\":\"file\",\"arguments\":{}}</tool_call>",
                "Edit script"
            ),
            "Edit script"
        );
    }
}
