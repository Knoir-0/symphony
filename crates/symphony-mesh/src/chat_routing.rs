use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use symphony_core::domain::{Goal, MessageRole, NodeCapability, NodeId};
use symphony_core::protocol::YieldEvent;
use symphony_core::{Result, SymphonyError};
use symphony_inference::{
    build_chat_title_messages, fallback_chat_title_from_prompt, is_default_chat_title,
    sanitize_chat_title, ChatCompletionOptions, ChatMessageInput, ChatTurnResponse,
    SupervisorState, DEFAULT_SYSTEM_PROMPT,
};
use symphony_orchestrator::{rank_idle_workers, ElectionCandidate};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info};
use uuid::Uuid;

use crate::agent_chat;
use crate::transport::format_reqwest_error;
use crate::{
    build_mtls_http_client, GoalReadStateEntry, LivePeerEntry, LiveTurnGuard, MeshLiveChatEvent,
    MeshManager, RemoteAbortRequest, RemoteAbortResponse, RemoteAgentChatSseEvent,
    RemoteChatDonePayload, RemoteChatRequest, RemoteChatSseEvent, RemoteSubtaskRequest,
    RemoteSubtaskSseEvent, SendChatTurnRequest, SubtaskDispatchRequest, SubtaskDispatchResult,
};

impl MeshManager {
    /// Creates a new chat session (optionally scoped to a project `workspace_id`)
    /// and immediately broadcasts it to all connected peers across the network.
    pub async fn create_chat_session(
        &self,
        workspace_id: Option<Uuid>,
        title: Option<String>,
    ) -> Result<Goal> {
        let goal = self
            .inner
            .runtime
            .create_chat_session_in_workspace(workspace_id, title)?;
        self.inner.broadcast_goal_bundle(goal.id).await;
        Ok(goal)
    }

    /// Deletes a chat session locally and propagates the deletion to all connected peers.
    pub async fn delete_chat_session(&self, goal_id: Uuid) -> Result<bool> {
        let deleted = self.inner.runtime.delete_chat_session(goal_id)?;
        if deleted {
            self.inner.broadcast_goal_deleted(goal_id).await;
        }
        Ok(deleted)
    }

    /// Marks `goal_id` as read locally and broadcasts the updated `last_read_at` watermark
    /// to all online workspace-sync peers.
    pub async fn mark_chat_read(
        &self,
        goal_id: Uuid,
    ) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
        let read_at = self.inner.runtime.store().mark_goal_read(goal_id)?;
        if let Some(ts) = read_at {
            self.inner
                .broadcast_goal_read_states(vec![GoalReadStateEntry {
                    goal_id,
                    last_read_at: ts,
                }])
                .await;
        }
        Ok(read_at)
    }

    /// Marks all currently unread chats as read locally and broadcasts the updated watermarks
    /// in a single batch to all online workspace-sync peers.
    pub async fn mark_all_chats_read(&self) -> Result<usize> {
        let updated = self.inner.runtime.store().mark_all_goals_read()?;
        let count = updated.len();
        if !updated.is_empty() {
            let entries = updated
                .into_iter()
                .map(|(goal_id, last_read_at)| GoalReadStateEntry {
                    goal_id,
                    last_read_at,
                })
                .collect();
            self.inner.broadcast_goal_read_states(entries).await;
        }
        Ok(count)
    }

    /// Broadcasts the current `GoalDetailBundle` (messages, tool invocations, tasks, artifacts)
    /// for `goal_id` to all online paired peers.
    pub async fn broadcast_goal_bundle(&self, goal_id: Uuid) {
        self.inner.broadcast_goal_bundle(goal_id).await;
    }

    /// If `goal_id` still has the default `"New Chat"` title, uses the routed LLM (local or remote mesh peer)
    /// to summarize `prompt` into a concise title, persists it in SQLite, and broadcasts the updated bundle.
    ///
    /// Returns `Ok(Some(new_title))` when the title was updated, or `Ok(None)` when the session already
    /// had a custom title or the LLM produced no usable title.
    pub async fn summarize_chat_session_title(
        &self,
        goal_id: Uuid,
        prompt: &str,
        model_id_hint: Option<String>,
        target_node_id: Option<String>,
    ) -> Result<Option<String>> {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }

        let Some(goal) = self.inner.runtime.store().get_goal(goal_id)? else {
            return Err(SymphonyError::NotFound(format!("chat session {goal_id}")));
        };
        if !is_default_chat_title(&goal.title) {
            return Ok(None);
        }

        let local_cfg = self.inner.runtime.node_config()?;
        let sup = self.inner.runtime.supervisor().status().await;
        let local_installed = self.inner.runtime.store().list_installed_models()?;
        let local_can_run = sup.state == SupervisorState::Ready
            || (!local_installed.is_empty() && self.inner.runtime.resolve_llama_binary().is_some());

        let clean_target = target_node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "auto");

        let is_external_model = model_id_hint.as_deref().map(str::trim).is_some_and(|raw| {
            symphony_core::domain::parse_external_model_id(raw).is_some()
                || symphony_core::domain::parse_peer_external_model_id(raw).is_some()
        });

        let llm_title_res: Result<Option<String>> = if is_external_model {
            // For external cloud-provider chats, prefer an already-warm on-device model to avoid
            // extra cloud API calls or cold-loading a local GGUF just for title generation.
            if sup.state == SupervisorState::Ready {
                self.inner.runtime.summarize_chat_title(trimmed, None).await
            } else {
                Ok(None)
            }
        } else if clean_target == Some("local") || clean_target == Some(local_cfg.node_id.as_str())
        {
            self.inner
                .runtime
                .summarize_chat_title(trimmed, model_id_hint)
                .await
        } else if let Some(explicit_peer_str) = clean_target {
            let peer_id = NodeId::new(explicit_peer_str)?;
            self.summarize_title_from_remote_peer(trimmed, model_id_hint, &peer_id)
                .await
        } else {
            let local_warm_matches = sup.state == SupervisorState::Ready
                && model_id_hint
                    .as_deref()
                    .map(|hint| sup.loaded_model_id.as_deref() == Some(hint))
                    .unwrap_or(true);

            if local_warm_matches {
                self.inner
                    .runtime
                    .summarize_chat_title(trimmed, model_id_hint)
                    .await
            } else {
                if !local_can_run {
                    let _ = self.sync_peers_now().await;
                }
                let overview = self.fleet_overview().await?;
                if let Some(ref elected) = overview.elected_conductor {
                    if !elected.is_local {
                        let remote_id = NodeId::new(&elected.node_id)?;
                        self.summarize_title_from_remote_peer(trimmed, model_id_hint, &remote_id)
                            .await
                    } else if local_can_run {
                        self.inner
                            .runtime
                            .summarize_chat_title(trimmed, model_id_hint)
                            .await
                    } else {
                        Ok(None)
                    }
                } else if local_can_run {
                    self.inner
                        .runtime
                        .summarize_chat_title(trimmed, model_id_hint)
                        .await
                } else {
                    let fallback_peer = {
                        let guard = self.inner.live_peers.read().ok();
                        guard.and_then(|g| {
                            g.values()
                                .find(|p| {
                                    p.online
                                        && p.manifest.compute.share_enabled
                                        && p.manifest.has_capability(NodeCapability::Inference)
                                })
                                .map(|p| p.node_id.clone())
                        })
                    };
                    if let Some(peer_id) = fallback_peer {
                        self.summarize_title_from_remote_peer(trimmed, model_id_hint, &peer_id)
                            .await
                    } else {
                        Ok(None)
                    }
                }
            }
        };

        let maybe_title = match llm_title_res {
            Ok(Some(title)) => Some(title),
            Ok(None) => fallback_chat_title_from_prompt(trimmed),
            Err(err) => {
                debug!(
                    goal_id = %goal_id,
                    error = %err,
                    "LLM chat title summarization failed; falling back to truncated prompt"
                );
                fallback_chat_title_from_prompt(trimmed)
            }
        };

        if let Some(ref title) = maybe_title {
            self.inner
                .runtime
                .store()
                .update_goal_title(goal_id, title)?;
            self.inner.publish_live_chat_event(
                MeshLiveChatEvent::TitleUpdated {
                    goal_id,
                    title: title.clone(),
                },
                true,
            );
            self.inner.broadcast_goal_bundle(goal_id).await;
        }
        Ok(maybe_title)
    }

    /// Single unified chat execution pipeline shared identically across Tauri (macOS, Linux,
    /// Android) and `symphony-daemon` HTTP API.
    ///
    /// Handles title summarization, routed workspace Plan/Agent execution (running on the
    /// workspace owner while honoring `target_node_id` for LLM inference), and routed plain chat
    /// — publishing every live event onto the mesh-wide sync bus so all devices stay in sync.
    /// Reads a content-addressed attachment blob locally, or fetches & caches it from an online
    /// paired peer over mTLS 1.3 (`GET /mesh/v1/attachments/:sha256`).
    pub async fn get_attachment_blob(&self, sha256: &str) -> Result<Option<Vec<u8>>> {
        if let Some(local) = self.inner.runtime.paths().read_attachment_blob(sha256)? {
            return Ok(Some(local));
        }
        let peers: Vec<LivePeerEntry> = self
            .inner
            .live_peers
            .read()
            .ok()
            .map(|g| g.values().filter(|p| p.online).cloned().collect())
            .unwrap_or_default();
        if peers.is_empty() {
            return Ok(None);
        }
        let local_identity = self.inner.current_identity()?;
        for peer in peers {
            let Ok((client, base_url)) =
                build_mtls_http_client(&local_identity, Some(&peer.node_id), peer.endpoint)
            else {
                continue;
            };
            let url = format!("{base_url}/mesh/v1/attachments/{sha256}");
            if let Ok(resp) = client
                .get(&url)
                .timeout(Duration::from_secs(5))
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(bytes) = resp.bytes().await {
                        let raw = bytes.to_vec();
                        let _ = self.inner.runtime.paths().write_attachment_blob(&raw);
                        return Ok(Some(raw));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Ensures any historical attachment blobs referenced by messages in `goal_id` are present
    /// in the local content-addressed attachment store, lazily fetching missing blobs from
    /// online paired peers before reconstructing LLM prompt history.
    pub(crate) async fn ensure_goal_attachments_cached(&self, goal_id: Uuid) {
        let Ok(messages) = self.inner.runtime.store().list_messages_for_goal(goal_id) else {
            return;
        };
        let mut seen = std::collections::BTreeSet::new();
        for msg in messages {
            for att in msg.attachments {
                if !seen.insert(att.sha256.clone()) {
                    continue;
                }
                let already_local = self
                    .inner
                    .runtime
                    .paths()
                    .read_attachment_blob(&att.sha256)
                    .ok()
                    .flatten()
                    .is_some();
                if !already_local {
                    let _ = self.get_attachment_blob(&att.sha256).await;
                }
            }
        }
    }

    pub async fn send_chat_turn(
        &self,
        req: SendChatTurnRequest,
        mcp_override: Option<&symphony_skills::McpClientManager>,
        tx: Option<tokio::sync::mpsc::UnboundedSender<RemoteAgentChatSseEvent>>,
    ) -> Result<ChatTurnResponse> {
        let (cancel_token, _cancel_guard) = self.inner.runtime.begin_goal_turn(req.goal_id);
        let needs_title_summary = self
            .inner
            .runtime
            .store()
            .get_goal(req.goal_id)
            .ok()
            .flatten()
            .is_some_and(|g| is_default_chat_title(&g.title));

        if needs_title_summary && !req.content.trim().is_empty() {
            let summary_res = tokio::select! {
                biased;
                _ = cancel_token.cancelled() => {
                    return Err(SymphonyError::Inference("generation cancelled".into()));
                }
                res = self.summarize_chat_session_title(
                    req.goal_id,
                    &req.content,
                    req.model_id.clone(),
                    req.target_node_id.clone(),
                ) => res,
            };
            if let Err(err) = summary_res {
                debug!(
                    goal_id = %req.goal_id,
                    error = %err,
                    "chat title summarization skipped"
                );
            }
        }

        if cancel_token.is_cancelled() {
            return Err(SymphonyError::Inference("generation cancelled".into()));
        }

        let normalized_mode = req
            .agent_mode
            .as_deref()
            .map(str::trim)
            .unwrap_or("chat")
            .to_ascii_lowercase();

        // Persist per-chat composer preferences on send so they survive restarts
        // and replicate across paired peers via GoalDetailBundle sync.
        let persisted_target = match req
            .target_node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            None | Some("auto") => "auto".to_string(),
            Some("local") => self
                .inner
                .runtime
                .node_config()
                .map(|cfg| cfg.node_id.to_string())
                .unwrap_or_else(|_| "auto".to_string()),
            Some(other) => other.to_string(),
        };
        let persisted_thinking = req.thinking_level.map(|lvl| lvl.as_str());
        let persisted_model_hint = req
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let _ = self.inner.runtime.store().update_goal_preferences(
            req.goal_id,
            Some(&normalized_mode),
            persisted_model_hint.as_deref(),
            persisted_thinking,
            Some(&persisted_target),
        );

        let result = if matches!(normalized_mode.as_str(), "plan" | "agent") {
            let maybe_workspace = self
                .inner
                .runtime
                .store()
                .get_goal(req.goal_id)
                .ok()
                .flatten()
                .and_then(|g| g.workspace_id)
                .and_then(|wid| self.inner.runtime.store().get_workspace(wid).ok().flatten());

            if let Some(workspace) = maybe_workspace {
                let read_only = normalized_mode == "plan";
                let local_cfg = self.inner.runtime.node_config()?;
                let mcp = mcp_override.unwrap_or(&self.inner.mcp_manager);
                let remote_owner = workspace
                    .owner_node_id
                    .as_ref()
                    .filter(|owner| **owner != local_cfg.node_id)
                    .cloned();

                if let Some(owner_id) = remote_owner {
                    // When the user explicitly picked a local on-device external provider
                    // (`provider:...` or `peer_provider:<local_node_id>:...`), run the agent loop
                    // locally with remote workspace exec RPC so API keys never leave this device.
                    let uses_local_external_provider =
                        req.model_id.as_deref().map(str::trim).is_some_and(|raw| {
                            symphony_core::domain::parse_external_model_id(raw).is_some()
                                || symphony_core::domain::parse_peer_external_model_id(raw)
                                    .is_some_and(|(peer_id, _, _)| {
                                        peer_id == local_cfg.node_id.as_str()
                                    })
                        });
                    if uses_local_external_provider {
                        let remote_exec: Arc<dyn symphony_orchestrator::WorkspaceExecPort> =
                            Arc::new(crate::orchestrator_bridge::MeshWorkspaceExecAdapter {
                                inner: self.inner.clone(),
                            });
                        agent_chat::run_workspace_agent_turn_on_node(
                            self,
                            mcp,
                            req.goal_id,
                            workspace,
                            req.content,
                            req.attachments,
                            req.model_id,
                            req.target_node_id,
                            req.thinking_level,
                            read_only,
                            tx,
                            Some(remote_exec),
                            Some(cancel_token),
                            req.trust_profile_override,
                            req.approval_timeout_secs,
                        )
                        .await
                    } else {
                        agent_chat::run_remote_workspace_agent_turn(
                            self,
                            mcp,
                            req.goal_id,
                            workspace,
                            &owner_id,
                            req.content,
                            req.attachments,
                            req.model_id,
                            req.target_node_id,
                            req.thinking_level,
                            read_only,
                            tx,
                            Some(cancel_token),
                            req.trust_profile_override,
                            req.approval_timeout_secs,
                        )
                        .await
                    }
                } else {
                    agent_chat::run_workspace_agent_turn_on_node(
                        self,
                        mcp,
                        req.goal_id,
                        workspace,
                        req.content,
                        req.attachments,
                        req.model_id,
                        req.target_node_id,
                        req.thinking_level,
                        read_only,
                        tx,
                        None,
                        Some(cancel_token),
                        req.trust_profile_override,
                        req.approval_timeout_secs,
                    )
                    .await
                }
            } else {
                let tx_delta = tx.clone();
                self.send_routed_chat_streaming_with_attachments_cancellable(
                    req.goal_id,
                    req.content,
                    req.attachments,
                    req.model_id,
                    req.target_node_id,
                    req.thinking_level,
                    Some(cancel_token),
                    move |delta| {
                        if let Some(ref sender) = tx_delta {
                            let _ = sender.send(RemoteAgentChatSseEvent::Delta {
                                delta: delta.to_string(),
                            });
                        }
                    },
                )
                .await
            }
        } else {
            let tx_delta = tx.clone();
            self.send_routed_chat_streaming_with_attachments_cancellable(
                req.goal_id,
                req.content,
                req.attachments,
                req.model_id,
                req.target_node_id,
                req.thinking_level,
                Some(cancel_token),
                move |delta| {
                    if let Some(ref sender) = tx_delta {
                        let _ = sender.send(RemoteAgentChatSseEvent::Delta {
                            delta: delta.to_string(),
                        });
                    }
                },
            )
            .await
        };

        if let Ok(ref resp) = result {
            if persisted_model_hint.is_none() && !resp.model_id.trim().is_empty() {
                let _ = self.inner.runtime.store().update_goal_preferences(
                    req.goal_id,
                    None,
                    Some(resp.model_id.trim()),
                    None,
                    None,
                );
            }
        }

        result
    }

    async fn summarize_title_from_remote_peer(
        &self,
        prompt: &str,
        model_id_hint: Option<String>,
        peer_id: &NodeId,
    ) -> Result<Option<String>> {
        let peer_entry = {
            let guard = self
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

        let local_identity = self.inner.current_identity()?;
        let (client, base_url) =
            build_mtls_http_client(&local_identity, Some(peer_id), peer_entry.endpoint)?;
        let sanitized_model =
            agent_chat::sanitize_remote_model_hint(&peer_entry, model_id_hint.as_deref());

        let resp = client
            .post(format!("{base_url}/mesh/v1/chat/completions"))
            .json(&RemoteChatRequest {
                messages: build_chat_title_messages(prompt),
                model_id: sanitized_model,
                temperature: Some(0.2),
                stream: false,
                thinking_level: Some(symphony_core::domain::ThinkingLevel::Off),
                agent_messages: Vec::new(),
                tools: Vec::new(),
                goal_id: None,
                cache_prompt: Some(false),
            })
            .send()
            .await
            .map_err(|e| {
                SymphonyError::Network(format!(
                    "remote title summary request to {} failed: {}",
                    peer_entry.endpoint,
                    format_reqwest_error(&e)
                ))
            })?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let raw = resp.text().await.unwrap_or_default();
            return Err(SymphonyError::Network(format!(
                "remote peer title summary returned HTTP {status}: {raw}"
            )));
        }

        let done: RemoteChatDonePayload = resp.json().await.map_err(|e| {
            SymphonyError::Network(format!("invalid remote title summary payload: {e}"))
        })?;
        Ok(sanitize_chat_title(&done.content))
    }

    /// Routes a chat prompt either locally or across the LAN over mutual TLS 1.3 SSE (`PLAN.md` §9 Phase 2).
    ///
    /// - When this device has no loaded/installed model, prompts seamlessly stream from the elected Conductor
    ///   (or highest-scoring online paired peer) and persist locally in SQLite WAL.
    /// - Callers can also explicitly target `"local"` or a specific peer `NodeId`.
    /// - After each turn completes, the updated chat bundle is broadcast to all connected peers.
    #[allow(clippy::too_many_arguments)]
    async fn send_routed_chat_streaming_with_attachments_cancellable<F>(
        &self,
        goal_id: Uuid,
        content: String,
        attachments: Vec<symphony_core::domain::ChatAttachmentInput>,
        model_id_hint: Option<String>,
        target_node_id: Option<String>,
        thinking_level: Option<symphony_core::domain::ThinkingLevel>,
        external_cancel: Option<CancellationToken>,
        mut on_delta: F,
    ) -> Result<ChatTurnResponse>
    where
        F: FnMut(&str) + Send,
    {
        let trimmed = content.trim().to_string();
        if trimmed.is_empty() && attachments.is_empty() {
            return Err(SymphonyError::Validation(
                "chat prompt cannot be empty".into(),
            ));
        }

        if self.inner.runtime.store().get_goal(goal_id)?.is_none() {
            return Err(SymphonyError::NotFound(format!("chat session {goal_id}")));
        }

        let (cancel_token, _cancel_guard) = match external_cancel {
            Some(tok) => (tok, None),
            None => {
                let (tok, guard) = self.inner.runtime.begin_goal_turn(goal_id);
                (tok, Some(guard))
            }
        };
        if cancel_token.is_cancelled() {
            return Err(SymphonyError::Inference("generation cancelled".into()));
        }

        let local_cfg = self.inner.runtime.node_config()?;
        let (needs_vision, needs_audio) =
            symphony_inference::required_modalities_for_inputs(&attachments);
        let route = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                return Err(SymphonyError::Inference("generation cancelled".into()));
            }
            res = agent_chat::resolve_inference_route_for_modalities(
                self,
                target_node_id.as_deref(),
                model_id_hint.as_deref(),
                needs_vision,
                needs_audio,
            ) => res?,
        };

        let live_turn_guard = LiveTurnGuard::start(
            self.inner.clone(),
            goal_id,
            local_cfg.node_id.to_string(),
            true,
        );

        let inner_delta = self.inner.clone();
        let mut forward_delta = |delta: &str| {
            if !delta.is_empty() {
                inner_delta.publish_live_chat_event(
                    MeshLiveChatEvent::Delta {
                        goal_id,
                        delta: delta.to_string(),
                    },
                    true,
                );
            }
            on_delta(delta);
        };

        let result = match route {
            agent_chat::InferenceRoute::Local => {
                self.ensure_goal_attachments_cached(goal_id).await;
                self.inner
                    .runtime
                    .send_chat_turn(
                        goal_id,
                        &trimmed,
                        &attachments,
                        ChatCompletionOptions::new()
                            .with_model_hint(model_id_hint)
                            .with_thinking(thinking_level)
                            .with_cancel(Some(cancel_token)),
                        &mut forward_delta,
                    )
                    .await
            }
            agent_chat::InferenceRoute::Remote(peer_id) => {
                self.stream_chat_from_remote_peer(
                    goal_id,
                    &trimmed,
                    &attachments,
                    model_id_hint,
                    thinking_level,
                    &peer_id,
                    cancel_token,
                    &mut forward_delta,
                )
                .await
            }
            agent_chat::InferenceRoute::External {
                provider_id,
                model_id,
            } => {
                self.stream_chat_from_external_provider(
                    goal_id,
                    &trimmed,
                    &attachments,
                    &provider_id,
                    &model_id,
                    thinking_level,
                    cancel_token,
                    &mut forward_delta,
                )
                .await
            }
            agent_chat::InferenceRoute::RemoteExternal {
                peer_id,
                provider_id,
                model_id,
            } => {
                let proxy_hint =
                    symphony_core::domain::format_external_model_id(&provider_id, &model_id);
                let mut res = self
                    .stream_chat_from_remote_peer(
                        goal_id,
                        &trimmed,
                        &attachments,
                        Some(proxy_hint),
                        thinking_level,
                        &peer_id,
                        cancel_token,
                        &mut forward_delta,
                    )
                    .await?;
                res.model_id = symphony_core::domain::format_peer_external_model_id(
                    peer_id.as_str(),
                    &provider_id,
                    &model_id,
                );
                Ok(res)
            }
        };

        match result {
            Ok(res) => {
                self.inner.broadcast_goal_bundle(goal_id).await;
                live_turn_guard.finish(None);
                Ok(res)
            }
            Err(err) => {
                let err_msg = err.to_string();
                if !err_msg.eq_ignore_ascii_case("generation cancelled") {
                    tracing::error!(goal_id = %goal_id, "{err_msg}");
                }
                live_turn_guard.finish(Some(err_msg));
                Err(err)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn stream_chat_from_external_provider<F>(
        &self,
        goal_id: Uuid,
        trimmed_prompt: &str,
        attachments: &[symphony_core::domain::ChatAttachmentInput],
        provider_id: &str,
        upstream_model: &str,
        thinking_level: Option<symphony_core::domain::ThinkingLevel>,
        cancel_token: CancellationToken,
        on_delta: &mut F,
    ) -> Result<ChatTurnResponse>
    where
        F: FnMut(&str),
    {
        let rt = &self.inner.runtime;
        let cfg = rt.node_config()?;
        let persisted_attachments =
            symphony_inference::persist_chat_attachments(rt.paths(), attachments)?;
        let user_message = rt.store().append_message_with_attachments(
            goal_id,
            None,
            MessageRole::User,
            Some(cfg.node_id.clone()),
            trimmed_prompt.to_string(),
            persisted_attachments,
        )?;
        self.ensure_goal_attachments_cached(goal_id).await;
        let history = rt.store().list_messages_for_goal(goal_id)?;
        let mut llm_messages = vec![symphony_inference::AgentChatMessage {
            role: "system".into(),
            content: Some(DEFAULT_SYSTEM_PROMPT.into()),
            content_parts: None,
            reasoning_content: None,
            tool_call_id: None,
            tool_calls: None,
        }];
        for msg in &history {
            let role = match msg.sender_role {
                MessageRole::System => "system",
                MessageRole::User => "user",
                MessageRole::Conductor | MessageRole::Worker => "assistant",
            };
            let built = symphony_inference::build_message_content_with_attachments(
                rt.paths(),
                &msg.content,
                &msg.attachments,
                true,
            )?;
            let (content, content_parts) = match built {
                symphony_inference::MessageContent::Text(t) => (Some(t), None),
                symphony_inference::MessageContent::Parts(p) => (None, Some(p)),
            };
            llm_messages.push(symphony_inference::AgentChatMessage {
                role: role.into(),
                content,
                content_parts,
                reasoning_content: None,
                tool_call_id: None,
                tool_calls: None,
            });
        }

        let out = rt
            .stream_external_provider_chat(
                provider_id,
                upstream_model,
                &llm_messages,
                &[],
                &ChatCompletionOptions::new()
                    .with_thinking(thinking_level)
                    .with_cancel(Some(cancel_token)),
                on_delta,
            )
            .await?;

        let provider_label = rt
            .get_external_provider(provider_id)?
            .map(|p| p.name)
            .unwrap_or_else(|| provider_id.to_string());
        let assistant_message = rt.store().append_message(
            goal_id,
            None,
            MessageRole::Conductor,
            Some(cfg.node_id),
            out.content.clone(),
        )?;

        Ok(ChatTurnResponse {
            goal_id,
            user_message,
            assistant_message,
            model_id: out.model_id,
            tokens_generated: out.tokens_generated,
            tok_per_sec: out.tok_per_sec,
            routed_node_id: Some(format!("provider:{provider_id}")),
            routed_display_name: Some(provider_label),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn stream_chat_from_remote_peer<F>(
        &self,
        goal_id: Uuid,
        prompt: &str,
        attachments: &[symphony_core::domain::ChatAttachmentInput],
        model_id_hint: Option<String>,
        thinking_level: Option<symphony_core::domain::ThinkingLevel>,
        peer_id: &NodeId,
        cancel_token: CancellationToken,
        on_delta: &mut F,
    ) -> Result<ChatTurnResponse>
    where
        F: FnMut(&str) + Send,
    {
        let peer_entry = {
            let guard = self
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

        let parsed_external_proxy = model_id_hint
            .as_deref()
            .map(str::trim)
            .and_then(symphony_core::domain::parse_external_model_id);
        let (needs_vision, needs_audio) =
            symphony_inference::required_modalities_for_inputs(attachments);
        if let Some((provider_id, upstream_model)) = parsed_external_proxy {
            let shared_model = peer_entry
                .shared_external_providers
                .iter()
                .find(|p| p.id == provider_id)
                .and_then(|p| p.models.iter().find(|m| m.id == upstream_model));
            if needs_vision && shared_model.is_some_and(|m| !m.supports_vision) {
                return Err(SymphonyError::Validation(format!(
                    "Proxied model '{upstream_model}' on '{}' does not advertise vision support.",
                    peer_entry.manifest.display_name
                )));
            }
        } else {
            if needs_vision && !peer_entry.manifest.compute.supports_vision {
                return Err(SymphonyError::Validation(format!(
                    "Peer '{}' does not advertise vision (mmproj) support on its active model.",
                    peer_entry.manifest.display_name
                )));
            }
            if needs_audio && !peer_entry.manifest.compute.supports_audio {
                return Err(SymphonyError::Validation(format!(
                    "Peer '{}' does not advertise audio support on its active model.",
                    peer_entry.manifest.display_name
                )));
            }
        }

        let persisted_attachments =
            symphony_inference::persist_chat_attachments(self.inner.runtime.paths(), attachments)?;

        let local_cfg = self.inner.runtime.node_config()?;
        let user_msg = self.inner.runtime.store().append_message_with_attachments(
            goal_id,
            None,
            MessageRole::User,
            Some(local_cfg.node_id),
            prompt,
            persisted_attachments,
        )?;

        self.ensure_goal_attachments_cached(goal_id).await;
        let history = self.inner.runtime.store().list_messages_for_goal(goal_id)?;
        let include_media = parsed_external_proxy.is_some()
            || peer_entry.manifest.compute.supports_vision
            || peer_entry.manifest.compute.supports_audio;
        let mut llm_messages = Vec::with_capacity(history.len() + 1);
        llm_messages.push(ChatMessageInput::text("system", DEFAULT_SYSTEM_PROMPT));
        for m in history {
            let role = match m.sender_role {
                MessageRole::User => "user",
                MessageRole::Conductor | MessageRole::Worker => "assistant",
                MessageRole::System => "system",
            };
            if role == "assistant" {
                if let Some(last) = llm_messages
                    .last_mut()
                    .filter(|msg| msg.role == "assistant")
                {
                    last.content.push_text_paragraph(&m.content);
                    continue;
                }
            }
            let mc = symphony_inference::build_message_content_with_attachments(
                self.inner.runtime.paths(),
                &m.content,
                &m.attachments,
                include_media,
            )?;
            llm_messages.push(ChatMessageInput {
                role: role.to_string(),
                content: mc,
            });
        }

        let local_identity = self.inner.current_identity()?;
        let (client, base_url) =
            build_mtls_http_client(&local_identity, Some(peer_id), peer_entry.endpoint)?;
        let sanitized_model = if parsed_external_proxy.is_some() {
            model_id_hint
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        } else {
            agent_chat::sanitize_remote_model_hint(&peer_entry, model_id_hint.as_deref())
        };

        if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
            active.insert(goal_id, peer_id.clone());
        }

        let resp_res = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                    active.remove(&goal_id);
                }
                let mesh_abort = self.clone();
                let peer_abort = peer_id.clone();
                tokio::spawn(async move {
                    let _ = mesh_abort
                        .send_remote_abort_to_peer(&peer_abort, Some(goal_id))
                        .await;
                });
                return Err(SymphonyError::Inference("generation cancelled".into()));
            }
            r = client
                .post(format!("{base_url}/mesh/v1/chat/completions"))
                .json(&RemoteChatRequest {
                    messages: llm_messages,
                    model_id: sanitized_model,
                    temperature: Some(0.3),
                    stream: true,
                    thinking_level,
                    agent_messages: Vec::new(),
                    tools: Vec::new(),
                    goal_id: Some(goal_id),
                    cache_prompt: None,
                })
                .send() => r,
        };

        let resp = match resp_res {
            Ok(r) => r,
            Err(e) => {
                if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                    active.remove(&goal_id);
                }
                return Err(SymphonyError::Network(format!(
                    "remote peer chat request to {} failed: {}",
                    peer_entry.endpoint,
                    format_reqwest_error(&e)
                )));
            }
        };

        if !resp.status().is_success() {
            if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                active.remove(&goal_id);
            }
            let status = resp.status().as_u16();
            let raw = resp.text().await.unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(msg) = v.get("error").and_then(|s| s.as_str()) {
                    return Err(SymphonyError::Inference(msg.to_string()));
                }
            }
            return Err(SymphonyError::Network(format!(
                "remote peer returned HTTP {status}: {raw}"
            )));
        }

        self.inner.mark_peer_subtask_started(peer_id);
        let mut sse_buf = String::new();
        let mut partial_content = String::new();
        let mut final_done: Option<RemoteChatDonePayload> = None;
        let mut was_cancelled = false;
        let mut stream = resp.bytes_stream();

        loop {
            let next_chunk = tokio::select! {
                biased;
                _ = cancel_token.cancelled() => {
                    was_cancelled = true;
                    break;
                }
                c = stream.next() => c,
            };
            let Some(chunk_res) = next_chunk else {
                break;
            };
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(e) => {
                    if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                        active.remove(&goal_id);
                    }
                    return Err(SymphonyError::Network(format!(
                        "remote mTLS SSE stream error: {e}"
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
                                partial_content.push_str(&delta);
                                on_delta(&delta);
                            }
                            RemoteChatSseEvent::Done { payload } => {
                                final_done = Some(payload);
                            }
                            RemoteChatSseEvent::Yielded { event } => {
                                if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                                    active.remove(&goal_id);
                                }
                                self.inner.record_yield_event(event.clone());
                                return Err(SymphonyError::Preempted {
                                    reason: format!(
                                        "worker {} yielded ({:?}) in {}ms",
                                        event.worker_node_id, event.reason, event.abort_latency_ms
                                    ),
                                });
                            }
                            RemoteChatSseEvent::Error { error } => {
                                if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                                    active.remove(&goal_id);
                                }
                                return Err(SymphonyError::Inference(error));
                            }
                        }
                    }
                }
            }
        }
        drop(stream);

        if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
            active.remove(&goal_id);
        }

        if was_cancelled {
            let mesh_abort = self.clone();
            let peer_abort = peer_id.clone();
            tokio::spawn(async move {
                let _ = mesh_abort
                    .send_remote_abort_to_peer(&peer_abort, Some(goal_id))
                    .await;
            });
            if partial_content.trim().is_empty() {
                return Err(SymphonyError::Inference("generation cancelled".into()));
            }
            let assistant_msg = self.inner.runtime.store().append_message(
                goal_id,
                None,
                MessageRole::Conductor,
                Some(peer_id.clone()),
                &partial_content,
            )?;
            return Ok(ChatTurnResponse {
                goal_id,
                user_message: user_msg,
                assistant_message: assistant_msg,
                tokens_generated: 0,
                tok_per_sec: 0.0,
                model_id: peer_entry
                    .manifest
                    .compute
                    .loaded_model
                    .clone()
                    .unwrap_or_else(|| "remote".into()),
                routed_node_id: Some(peer_id.to_string()),
                routed_display_name: Some(peer_entry.manifest.display_name.clone()),
            });
        }

        let done = final_done.ok_or_else(|| {
            SymphonyError::Network(
                "remote peer mTLS stream closed before delivering final completion".into(),
            )
        })?;

        let assistant_msg = self.inner.runtime.store().append_message(
            goal_id,
            None,
            MessageRole::Conductor,
            Some(peer_id.clone()),
            &done.content,
        )?;

        Ok(ChatTurnResponse {
            goal_id,
            user_message: user_msg,
            assistant_message: assistant_msg,
            tokens_generated: done.tokens_generated,
            tok_per_sec: done.tok_per_sec,
            model_id: done.model_id,
            routed_node_id: Some(done.responder_node_id),
            routed_display_name: Some(done.responder_display_name),
        })
    }

    /// Aborts active generation for a specific chat goal (if provided) or all active chats.
    pub async fn abort_chat_for_goal(&self, goal_id: Option<Uuid>) -> bool {
        self.abort_chat_for_goal_from_peer(goal_id, None).await
    }

    /// Aborts active generation for `goal_id`, avoiding bouncing the abort RPC back to `caller_peer`.
    pub(crate) async fn abort_chat_for_goal_from_peer(
        &self,
        goal_id: Option<Uuid>,
        caller_peer: Option<&NodeId>,
    ) -> bool {
        let Some(gid) = goal_id else {
            return self.abort_active_chat_from_peer(caller_peer).await;
        };
        let local_id = self
            .inner
            .runtime
            .node_config()
            .ok()
            .map(|c| c.node_id.to_string());
        let local_aborted = self.inner.runtime.abort_goal_generation(gid);

        let stream_origin = self
            .inner
            .active_chat_streams
            .read()
            .ok()
            .and_then(|g| g.get(&gid).map(|snap| snap.origin_node_id.clone()));

        let remote_peer = self
            .inner
            .active_remote_chat_peers
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&gid))
            .or_else(|| {
                stream_origin.as_deref().and_then(|origin| {
                    if local_id.as_deref() == Some(origin) {
                        None
                    } else {
                        NodeId::new(origin).ok()
                    }
                })
            })
            .filter(|peer_id| caller_peer != Some(peer_id));

        if let Some(peer_id) = remote_peer {
            self.inner.record_remote_goal_aborted(gid, peer_id.as_str());
            let remote_aborted = self.send_remote_abort_to_peer(&peer_id, Some(gid)).await;

            // If this node was mirroring a remote-origin stream (or had a stale stream entry after
            // both local and remote reported no active turn), immediately clear it locally so
            // `list_active_chat_streams()` and UI hydration don't keep showing it as active while
            // waiting for the peer's `TurnFinished`.
            let is_mirrored_remote = stream_origin
                .as_deref()
                .is_some_and(|origin| local_id.as_deref() != Some(origin));
            let had_stale = self
                .inner
                .active_chat_streams
                .read()
                .ok()
                .is_some_and(|g| g.contains_key(&gid));
            if had_stale && (is_mirrored_remote || (!local_aborted && !remote_aborted)) {
                self.inner.publish_live_chat_event(
                    MeshLiveChatEvent::TurnFinished {
                        goal_id: gid,
                        error: Some("generation cancelled".into()),
                    },
                    false,
                );
            }
            return local_aborted || remote_aborted;
        }

        if !local_aborted {
            if let Some(origin) = stream_origin {
                let is_local_origin = local_id.as_deref() == Some(origin.as_str());
                if !is_local_origin {
                    self.inner.record_remote_goal_aborted(gid, &origin);
                }
                self.inner.publish_live_chat_event(
                    MeshLiveChatEvent::TurnFinished {
                        goal_id: gid,
                        error: Some("generation cancelled".into()),
                    },
                    is_local_origin,
                );
            }
        }
        local_aborted
    }

    pub(crate) async fn send_remote_abort_to_peer(
        &self,
        peer_id: &NodeId,
        goal_id: Option<Uuid>,
    ) -> bool {
        let entry = self
            .inner
            .live_peers
            .read()
            .ok()
            .and_then(|g| g.get(peer_id).cloned());
        if let (Some(peer), Ok(ident)) = (entry, self.inner.current_identity()) {
            if let Ok((client, base_url)) =
                build_mtls_http_client(&ident, Some(peer_id), peer.endpoint)
            {
                if let Ok(resp) = client
                    .post(format!("{base_url}/mesh/v1/chat/abort"))
                    .timeout(Duration::from_secs(3))
                    .json(&RemoteAbortRequest { goal_id })
                    .send()
                    .await
                {
                    if let Ok(ab) = resp.json::<RemoteAbortResponse>().await {
                        return ab.aborted;
                    }
                }
            }
        }
        false
    }

    /// Aborts active local generation or forwards an abort RPC over mTLS 1.3 to active remote peers.
    pub async fn abort_active_chat(&self) -> bool {
        self.abort_active_chat_from_peer(None).await
    }

    async fn abort_active_chat_from_peer(&self, caller_peer: Option<&NodeId>) -> bool {
        let local_aborted = self.inner.runtime.abort_generation();
        let remote_peers: Vec<(Uuid, NodeId)> = self
            .inner
            .active_remote_chat_peers
            .lock()
            .ok()
            .map(|mut g| {
                let peers: Vec<(Uuid, NodeId)> =
                    g.iter().map(|(gid, pid)| (*gid, pid.clone())).collect();
                g.clear();
                peers
            })
            .unwrap_or_default();

        let mut any_remote_aborted = false;
        for (gid, peer_id) in remote_peers {
            if caller_peer == Some(&peer_id) {
                continue;
            }
            self.inner.record_remote_goal_aborted(gid, peer_id.as_str());
            if self.send_remote_abort_to_peer(&peer_id, Some(gid)).await {
                any_remote_aborted = true;
            }
        }
        local_aborted || any_remote_aborted
    }

    /// Dispatches a preemptible inference subtask across eligible idle mesh workers (`IDLE_ELIGIBLE` or `MODEL_WARM`),
    /// seamlessly re-queuing on the next idle peer (or local Conductor fallback) if a worker yields (`<500ms` contract).
    pub async fn dispatch_inference_subtask<F>(
        &self,
        req: SubtaskDispatchRequest,
        mut on_delta: F,
    ) -> Result<SubtaskDispatchResult>
    where
        F: FnMut(&str) + Send,
    {
        let prompt = req.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(SymphonyError::Validation(
                "subtask prompt cannot be empty".into(),
            ));
        }

        let task_id = Uuid::new_v4();
        let mut excluded: Vec<NodeId> = Vec::new();
        let mut yield_history: Vec<YieldEvent> = Vec::new();
        let local_cfg = self.inner.runtime.node_config()?;

        // Attempt up to 4 worker handoffs across idle LAN peers before falling back to local Conductor execution.
        for _attempt in 0..4 {
            let candidate_peer = if let Some(pref) = req
                .preferred_worker_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "auto")
            {
                let pid = NodeId::new(pref)?;
                (!excluded.contains(&pid) && pid != local_cfg.node_id).then_some(pid)
            } else {
                let remote_candidates: Vec<ElectionCandidate> = self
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
                                peer_profile: None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                rank_idle_workers(&remote_candidates, &excluded)
                    .into_iter()
                    .next()
            };

            let Some(worker_id) = candidate_peer else {
                break;
            };

            let lease_id = Uuid::new_v4();
            match self
                .execute_subtask_on_remote_worker(
                    &worker_id,
                    task_id,
                    lease_id,
                    &prompt,
                    req.system_prompt.clone(),
                    req.model_id.clone(),
                    &mut on_delta,
                )
                .await
            {
                Ok(PreemptibleSubtaskStep::Completed(done)) => {
                    return Ok(SubtaskDispatchResult {
                        task_id,
                        content: done.content,
                        tokens_generated: done.tokens_generated,
                        tok_per_sec: done.tok_per_sec,
                        model_id: done.model_id,
                        completed_by_node_id: done.responder_node_id,
                        completed_by_display_name: done.responder_display_name,
                        yield_history,
                    });
                }
                Ok(PreemptibleSubtaskStep::Yielded(ev)) => {
                    info!(
                        worker = %ev.worker_node_id,
                        reason = ?ev.reason,
                        abort_latency_ms = ev.abort_latency_ms,
                        "worker yielded active subtask; re-queuing to next eligible node"
                    );
                    self.inner.record_yield_event(ev.clone());
                    excluded.push(worker_id);
                    yield_history.push(ev);
                }
                Err(err) => {
                    debug!(worker = %worker_id, error = %err, "remote worker subtask attempt failed; failing over");
                    excluded.push(worker_id);
                }
            }
        }

        // Fallback: execute on local Conductor runtime if local host has an installed model & `llama-server`.
        let sys_prompt = req
            .system_prompt
            .unwrap_or_else(|| DEFAULT_SYSTEM_PROMPT.to_string());
        let messages = vec![
            ChatMessageInput::text("system", sys_prompt),
            ChatMessageInput::text("user", prompt),
        ];

        self.inner
            .runtime
            .ensure_model_ready(req.model_id.as_deref())
            .await?;
        let out = self
            .inner
            .runtime
            .supervisor()
            .stream_chat_completion(
                &messages,
                ChatCompletionOptions::new().with_temperature(Some(0.3)),
                &mut on_delta,
            )
            .await?;
        let _ = self
            .inner
            .runtime
            .store()
            .update_model_benchmark(&out.model_id, out.tok_per_sec);

        Ok(SubtaskDispatchResult {
            task_id,
            content: out.content,
            tokens_generated: out.tokens_generated,
            tok_per_sec: out.tok_per_sec,
            model_id: out.model_id,
            completed_by_node_id: local_cfg.node_id.to_string(),
            completed_by_display_name: local_cfg.display_name,
            yield_history,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_subtask_on_remote_worker<F>(
        &self,
        peer_id: &NodeId,
        task_id: Uuid,
        lease_id: Uuid,
        prompt: &str,
        system_prompt: Option<String>,
        model_id: Option<String>,
        on_delta: &mut F,
    ) -> Result<PreemptibleSubtaskStep>
    where
        F: FnMut(&str) + Send,
    {
        let peer_entry = self
            .inner
            .live_peers
            .read()
            .map_err(|_| SymphonyError::Network("peer table lock poisoned".into()))?
            .get(peer_id)
            .cloned()
            .ok_or_else(|| SymphonyError::NotFound(format!("paired peer '{peer_id}'")))?;

        if !peer_entry.online {
            return Err(SymphonyError::Network(format!(
                "worker '{peer_id}' is offline"
            )));
        }

        let local_identity = self.inner.current_identity()?;
        let (client, base_url) =
            build_mtls_http_client(&local_identity, Some(peer_id), peer_entry.endpoint)?;

        let resp = client
            .post(format!("{base_url}/mesh/v1/subtasks/execute"))
            .json(&RemoteSubtaskRequest {
                task_id,
                lease_id,
                prompt: prompt.to_string(),
                system_prompt,
                model_id,
                temperature: Some(0.3),
                messages: Vec::new(),
                tools: Vec::new(),
                thinking_level: None,
                max_tokens: None,
                thought_budget_tokens: None,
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

        self.inner.mark_peer_subtask_started(peer_id);
        let mut sse_buf = String::new();
        let mut stream = resp.bytes_stream();

        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|e| {
                SymphonyError::Network(format!(
                    "subtask SSE error from {}: {}",
                    peer_entry.endpoint,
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
                        match evt {
                            RemoteSubtaskSseEvent::Delta { delta } => on_delta(&delta),
                            RemoteSubtaskSseEvent::Completed { payload } => {
                                self.inner.mark_peer_subtask_completed(
                                    peer_id,
                                    &payload.model_id,
                                    payload.tok_per_sec,
                                );
                                return Ok(PreemptibleSubtaskStep::Completed(payload));
                            }
                            RemoteSubtaskSseEvent::Yielded { event } => {
                                self.inner.mark_peer_subtask_yielded(peer_id);
                                return Ok(PreemptibleSubtaskStep::Yielded(event));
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
    }
}

enum PreemptibleSubtaskStep {
    Completed(RemoteChatDonePayload),
    Yielded(YieldEvent),
}
