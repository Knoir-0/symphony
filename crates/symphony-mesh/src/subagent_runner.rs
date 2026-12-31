//! Privacy-preserving mesh & cloud subagent runner implementing [`SubagentRunnerPort`].

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::Utc;
use symphony_core::domain::{
    ModelTier, NodeCapability, NodeId, RegisteredWorkspace, SubagentMode, SubagentRun,
    SubagentStatus, SubagentToolStep, ThermalStatus,
};
use symphony_core::permissions::TrustProfile;
use symphony_exec::ToolExecutionOutput;
use symphony_orchestrator::{
    run_agent_loop, AgentLoopConfig, AgentLoopContext, AgentLoopEvent, ApprovalWaiterPort,
    BoxFuture, MeshStatusPort, SubagentLoopOptions, SubagentRunnerPort, SubagentSpawnRequest,
    WorkspaceExecPort,
};
use symphony_skills::{McpClientManager, SkillCatalog, ToolRegistry};
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::agent_chat::{emit_agent_event, InferenceRoute, RoutedChatLlmAdapter};
use crate::transport::RemoteAgentChatSseEvent;
use crate::MeshManager;

#[derive(Debug, Clone)]
pub(crate) struct ResolvedSubagentRoute {
    pub route: InferenceRoute,
    pub route_label: String,
    pub node_id: Option<String>,
    pub model_id: Option<String>,
    pub claim_key: Option<String>,
}

/// Candidate LAN peer snapshot used by pure routing selection (and unit tests).
#[derive(Debug, Clone)]
pub(crate) struct PeerRouteCandidate {
    pub node_id: NodeId,
    pub display_name: String,
    pub loaded_model: Option<String>,
    pub has_cached_models: bool,
    pub share_enabled: bool,
    pub available_for_work: bool,
    pub has_inference: bool,
    pub thermal: ThermalStatus,
    pub bench_tok_per_sec: f32,
}

/// Pure, privacy-preserving route resolver:
/// - **Local / LAN parent**: selects an idle paired LAN peer with the lowest active claim count
///   (preferring a peer different from the parent's active node), falling back to the parent's
///   route when no peer is free. **Never** selects `External` or `RemoteExternal`.
/// - **Cloud parent (`External` / `RemoteExternal`)**: stays on the same cloud provider route
///   (natively supporting parallel fan-out), honoring an optional `model_override`.
pub(crate) fn select_subagent_route(
    parent_route: &InferenceRoute,
    local_node_id: &str,
    local_loaded_model: Option<&str>,
    peers: &[PeerRouteCandidate],
    claims: &BTreeMap<String, usize>,
    model_override: Option<&str>,
) -> ResolvedSubagentRoute {
    match parent_route {
        InferenceRoute::External {
            provider_id,
            model_id,
        } => {
            let chosen_model = model_override
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(model_id.as_str())
                .to_string();
            ResolvedSubagentRoute {
                route: InferenceRoute::External {
                    provider_id: provider_id.clone(),
                    model_id: chosen_model.clone(),
                },
                route_label: format!("Cloud · {chosen_model}"),
                node_id: Some(format!("provider:{provider_id}")),
                model_id: Some(chosen_model),
                claim_key: None,
            }
        }
        InferenceRoute::RemoteExternal {
            peer_id,
            provider_id,
            model_id,
        } => {
            let chosen_model = model_override
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(model_id.as_str())
                .to_string();
            ResolvedSubagentRoute {
                route: InferenceRoute::RemoteExternal {
                    peer_id: peer_id.clone(),
                    provider_id: provider_id.clone(),
                    model_id: chosen_model.clone(),
                },
                route_label: format!("Cloud (Relay) · {chosen_model}"),
                node_id: Some(peer_id.to_string()),
                model_id: Some(chosen_model),
                claim_key: None,
            }
        }
        InferenceRoute::Local | InferenceRoute::Remote(_) => {
            let parent_peer_id = match parent_route {
                InferenceRoute::Remote(p) => Some(p),
                _ => None,
            };

            let mut eligible: Vec<&PeerRouteCandidate> = peers
                .iter()
                .filter(|p| {
                    p.share_enabled
                        && p.available_for_work
                        && p.has_inference
                        && (p.loaded_model.is_some() || p.has_cached_models)
                        && !matches!(p.thermal, ThermalStatus::Serious | ThermalStatus::Critical)
                })
                .collect();

            // Prefer idle peers different from the parent's active node, lowest active claims first,
            // then warm models, then higher benchmark tok/s.
            eligible.sort_by(|a, b| {
                let a_is_parent = parent_peer_id.is_some_and(|p| *p == a.node_id);
                let b_is_parent = parent_peer_id.is_some_and(|p| *p == b.node_id);
                let a_claims = claims.get(a.node_id.as_str()).copied().unwrap_or(0);
                let b_claims = claims.get(b.node_id.as_str()).copied().unwrap_or(0);
                let a_warm = a.loaded_model.is_some();
                let b_warm = b.loaded_model.is_some();
                a_is_parent
                    .cmp(&b_is_parent)
                    .then_with(|| a_claims.cmp(&b_claims))
                    .then_with(|| b_warm.cmp(&a_warm))
                    .then_with(|| b.bench_tok_per_sec.total_cmp(&a.bench_tok_per_sec))
                    .then_with(|| a.node_id.cmp(&b.node_id))
            });

            if let Some(best) = eligible.first() {
                return ResolvedSubagentRoute {
                    route: InferenceRoute::Remote(best.node_id.clone()),
                    route_label: format!("{} · LAN", best.display_name),
                    node_id: Some(best.node_id.to_string()),
                    model_id: best.loaded_model.clone(),
                    claim_key: Some(best.node_id.to_string()),
                };
            }

            // Fallback to parent's local/LAN route (strictly never spilling to cloud).
            match parent_route {
                InferenceRoute::Local => ResolvedSubagentRoute {
                    route: InferenceRoute::Local,
                    route_label: "Local".to_string(),
                    node_id: Some(local_node_id.to_string()),
                    model_id: local_loaded_model.map(str::to_string),
                    claim_key: None,
                },
                InferenceRoute::Remote(peer_id) => {
                    let display = peers
                        .iter()
                        .find(|p| p.node_id == *peer_id)
                        .map(|p| p.display_name.clone())
                        .unwrap_or_else(|| peer_id.to_string());
                    let model = peers
                        .iter()
                        .find(|p| p.node_id == *peer_id)
                        .and_then(|p| p.loaded_model.clone());
                    ResolvedSubagentRoute {
                        route: InferenceRoute::Remote(peer_id.clone()),
                        route_label: format!("{display} · LAN"),
                        node_id: Some(peer_id.to_string()),
                        model_id: model,
                        claim_key: Some(peer_id.to_string()),
                    }
                }
                _ => unreachable!(),
            }
        }
    }
}

struct PeerClaimGuard {
    claims: Arc<Mutex<BTreeMap<String, usize>>>,
    key: Option<String>,
}

impl Drop for PeerClaimGuard {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            if let Ok(mut guard) = self.claims.lock() {
                if let Some(count) = guard.get_mut(&key) {
                    if *count <= 1 {
                        guard.remove(&key);
                    } else {
                        *count -= 1;
                    }
                }
            }
        }
    }
}

struct CancelRegistryGuard {
    mesh: MeshManager,
    subagent_id: String,
}

impl Drop for CancelRegistryGuard {
    fn drop(&mut self) {
        if let Ok(mut cancels) = self.mesh.inner.active_subagent_cancels.lock() {
            cancels.remove(&self.subagent_id);
        }
    }
}

/// Decrements [`SingleSlotSubagentCoordinator::same_node_active_count`] on drop so cancellation,
/// early exit, or completion always releases the parent drain gate.
pub(crate) struct SameNodeActiveGuard {
    coordinator: Arc<SingleSlotSubagentCoordinator>,
}

impl Drop for SameNodeActiveGuard {
    fn drop(&mut self) {
        self.coordinator
            .same_node_active_count
            .fetch_sub(1, Ordering::AcqRel);
    }
}

/// Coordinates subagent execution across single-slot inference targets (`Local` or `Remote(peer)`)
/// so multiple subagents routed to the same `llama-server` execute strictly one-at-a-time to
/// completion, and subagents sharing the parent's own single-slot node wait until the parent
/// yields before touching the KV cache.
pub(crate) struct SingleSlotSubagentCoordinator {
    target_slot_locks: Mutex<BTreeMap<String, Arc<Semaphore>>>,
    parent_waiting_tx: watch::Sender<bool>,
    same_node_active_count: AtomicUsize,
}

impl SingleSlotSubagentCoordinator {
    pub(crate) fn new() -> Self {
        let (parent_waiting_tx, _) = watch::channel(false);
        Self {
            target_slot_locks: Mutex::new(BTreeMap::new()),
            parent_waiting_tx,
            same_node_active_count: AtomicUsize::new(0),
        }
    }

    pub(crate) fn single_slot_target_key(route: &InferenceRoute) -> Option<String> {
        match route {
            InferenceRoute::Local => Some("local".to_string()),
            InferenceRoute::Remote(peer_id) => Some(format!("peer:{peer_id}")),
            InferenceRoute::External { .. } | InferenceRoute::RemoteExternal { .. } => None,
        }
    }

    pub(crate) fn shares_parent_single_slot(
        parent_route: &InferenceRoute,
        resolved_route: &InferenceRoute,
    ) -> bool {
        let Some(target_key) = Self::single_slot_target_key(resolved_route) else {
            return false;
        };
        Self::single_slot_target_key(parent_route).as_deref() == Some(target_key.as_str())
    }

    pub(crate) fn set_parent_waiting(&self, waiting: bool) {
        let _ = self.parent_waiting_tx.send(waiting);
    }

    pub(crate) fn has_active_same_node_subagents(&self) -> bool {
        self.same_node_active_count.load(Ordering::Acquire) > 0
    }

    pub(crate) fn register_same_node_active(self: &Arc<Self>) -> SameNodeActiveGuard {
        self.same_node_active_count.fetch_add(1, Ordering::AcqRel);
        SameNodeActiveGuard {
            coordinator: Arc::clone(self),
        }
    }

    fn semaphore_for_target(&self, target_key: &str) -> Arc<Semaphore> {
        let mut locks = self
            .target_slot_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            locks
                .entry(target_key.to_string())
                .or_insert_with(|| Arc::new(Semaphore::new(1))),
        )
    }

    /// Waits for the parent to yield (when `shares_parent_single_slot` is `true`) and acquires the
    /// single-slot execution permit for `target_key` (when `Some`). Returns `None` if cancelled
    /// while queued, or `Some(permit)` (`permit` is `None` for parallel cloud routes).
    pub(crate) async fn acquire_execution_slot(
        &self,
        shares_parent_single_slot: bool,
        target_key: Option<&str>,
        cancel_token: &CancellationToken,
    ) -> Option<Option<OwnedSemaphorePermit>> {
        if cancel_token.is_cancelled() {
            return None;
        }
        if shares_parent_single_slot {
            let mut rx = self.parent_waiting_tx.subscribe();
            if !*rx.borrow_and_update() {
                let waited = tokio::select! {
                    biased;
                    _ = cancel_token.cancelled() => return None,
                    res = rx.wait_for(|&waiting| waiting) => res,
                };
                if waited.is_err() {
                    return None;
                }
            }
        }
        if let Some(key) = target_key {
            let sem = self.semaphore_for_target(key);
            let permit = tokio::select! {
                biased;
                _ = cancel_token.cancelled() => return None,
                res = sem.acquire_owned() => res.ok()?,
            };
            Some(Some(permit))
        } else {
            Some(None)
        }
    }
}

fn summarize_args_brief(args: &serde_json::Value) -> String {
    if let Some(obj) = args.as_object() {
        let mut parts = Vec::new();
        for key in ["action", "path", "pattern", "query", "scope"] {
            if let Some(val) = obj.get(key).and_then(|v| v.as_str()) {
                if !val.trim().is_empty() {
                    parts.push(val.trim().to_string());
                }
            }
        }
        if let Some(argv) = obj.get("argv").and_then(|v| v.as_array()) {
            let cmd: Vec<&str> = argv.iter().filter_map(|v| v.as_str()).take(4).collect();
            if !cmd.is_empty() {
                parts.push(cmd.join(" "));
            }
        }
        if !parts.is_empty() {
            let joined = parts.join(" ");
            return if joined.chars().count() > 72 {
                format!("{}…", joined.chars().take(71).collect::<String>())
            } else {
                joined
            };
        }
    }
    String::new()
}

pub(crate) struct MeshSubagentRunner {
    pub mesh: MeshManager,
    pub parent_route: InferenceRoute,
    pub workspace: RegisteredWorkspace,
    pub exec_port: Arc<dyn WorkspaceExecPort>,
    pub tool_registry: ToolRegistry,
    pub skill_catalog: SkillCatalog,
    pub mcp_manager: McpClientManager,
    pub mesh_status_port: Arc<dyn MeshStatusPort>,
    pub approval_waiter: Arc<dyn ApprovalWaiterPort>,
    pub context_length: u32,
    pub model_tier: Option<ModelTier>,
    pub trust_profile_override: Option<TrustProfile>,
    pub approval_timeout_secs: Option<u64>,
    pub sse_tx: Option<mpsc::UnboundedSender<RemoteAgentChatSseEvent>>,
    pub peer_claims: Arc<Mutex<BTreeMap<String, usize>>>,
    pub coordinator: Arc<SingleSlotSubagentCoordinator>,
}

impl MeshSubagentRunner {
    fn resolve_route(&self, model_override: Option<&str>) -> ResolvedSubagentRoute {
        let local_node_id = self
            .mesh
            .inner
            .runtime
            .node_config()
            .map(|c| c.node_id.to_string())
            .unwrap_or_else(|_| "local".into());
        let local_loaded_model = self
            .mesh
            .inner
            .runtime
            .supervisor()
            .status_snapshot_sync()
            .loaded_model_id;

        let peers: Vec<PeerRouteCandidate> = self
            .mesh
            .inner
            .live_peers
            .read()
            .ok()
            .map(|guard| {
                guard
                    .values()
                    .filter(|p| p.online)
                    .map(|p| PeerRouteCandidate {
                        node_id: p.manifest.node_id.clone(),
                        display_name: p.manifest.display_name.clone(),
                        loaded_model: p.manifest.compute.loaded_model.clone(),
                        has_cached_models: !p.cached_models.is_empty(),
                        share_enabled: p.manifest.compute.share_enabled,
                        available_for_work: p.manifest.state.is_available_for_work(),
                        has_inference: p.manifest.has_capability(NodeCapability::Inference),
                        thermal: p.manifest.power.thermal,
                        bench_tok_per_sec: p.manifest.compute.bench_tok_per_sec,
                    })
                    .collect()
            })
            .unwrap_or_default();

        let claims = self
            .peer_claims
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        let resolved = select_subagent_route(
            &self.parent_route,
            &local_node_id,
            local_loaded_model.as_deref(),
            &peers,
            &claims,
            model_override,
        );

        if let Some(ref key) = resolved.claim_key {
            if let Ok(mut guard) = self.peer_claims.lock() {
                *guard.entry(key.clone()).or_insert(0) += 1;
            }
        }
        resolved
    }
}

impl SubagentRunnerPort for MeshSubagentRunner {
    fn set_parent_waiting(&self, waiting: bool) {
        self.coordinator.set_parent_waiting(waiting);
    }

    fn has_active_same_node_subagents(&self) -> bool {
        self.coordinator.has_active_same_node_subagents()
    }

    fn spawn_subagent(
        &self,
        req: SubagentSpawnRequest,
        cancel_token: CancellationToken,
        on_event: Arc<dyn Fn(AgentLoopEvent) + Send + Sync>,
    ) -> BoxFuture<'static, ToolExecutionOutput> {
        // Resolve routing and register same-node tracking synchronously before returning the
        // future so peer claim counts and the parent's same-node drain gate are race-free.
        let resolved = self.resolve_route(req.model_override.as_deref());
        let target_slot_key =
            SingleSlotSubagentCoordinator::single_slot_target_key(&resolved.route);
        let shares_parent_single_slot = SingleSlotSubagentCoordinator::shares_parent_single_slot(
            &self.parent_route,
            &resolved.route,
        );
        let same_node_guard = shares_parent_single_slot
            .then(|| self.coordinator.register_same_node_active());
        let claim_guard = PeerClaimGuard {
            claims: Arc::clone(&self.peer_claims),
            key: resolved.claim_key.clone(),
        };

        let mesh = self.mesh.clone();
        let parent_route = self.parent_route.clone();
        let workspace = self.workspace.clone();
        let exec_port = Arc::clone(&self.exec_port);
        let tool_registry = self.tool_registry.clone();
        let skill_catalog = self.skill_catalog.clone();
        let mcp_manager = self.mcp_manager.clone();
        let mesh_status_port = Arc::clone(&self.mesh_status_port);
        let approval_waiter = Arc::clone(&self.approval_waiter);
        let context_length = self.context_length;
        let model_tier = self.model_tier;
        let trust_profile_override = self.trust_profile_override;
        let approval_timeout_secs = self.approval_timeout_secs;
        let sse_tx = self.sse_tx.clone();
        let coordinator = Arc::clone(&self.coordinator);

        Box::pin(async move {
            let started = Instant::now();
            let _claim_guard = claim_guard;
            let same_node_guard = same_node_guard;
            if let Ok(mut cancels) = mesh.inner.active_subagent_cancels.lock() {
                cancels.insert(req.subagent_id.clone(), cancel_token.clone());
            }
            let _cancel_guard = CancelRegistryGuard {
                mesh: mesh.clone(),
                subagent_id: req.subagent_id.clone(),
            };

            let store = mesh.inner.runtime.store().clone();
            let initial_run = SubagentRun {
                id: req.subagent_id.clone(),
                parent_goal_id: req.parent_goal_id,
                role: req.role.clone(),
                task: req.task.clone(),
                mode: req.mode,
                route_label: resolved.route_label.clone(),
                node_id: resolved.node_id.clone(),
                model_id: resolved.model_id.clone(),
                status: SubagentStatus::Running,
                turns_used: 0,
                tokens_generated: 0,
                duration_ms: 0,
                summary_output: None,
                modified_files: Vec::new(),
                trace: Vec::new(),
                created_at: Utc::now(),
                completed_at: None,
            };
            let _ = store.insert_subagent_run(&initial_run);

            let started_ev = AgentLoopEvent::SubagentStarted {
                subagent_id: req.subagent_id.clone(),
                role: req.role.clone(),
                task: req.task.clone(),
                mode: req.mode,
                route_label: resolved.route_label.clone(),
                model_id: resolved.model_id.clone(),
            };
            on_event(started_ev);
            emit_agent_event(
                &mesh,
                req.parent_goal_id,
                RemoteAgentChatSseEvent::SubagentStarted {
                    subagent_id: req.subagent_id.clone(),
                    role: req.role.clone(),
                    task: req.task.clone(),
                    mode: req.mode,
                    route_label: resolved.route_label.clone(),
                    model_id: resolved.model_id.clone(),
                },
                sse_tx.as_ref(),
                true,
            );

            let read_only = matches!(req.mode, SubagentMode::ReadOnly);
            let child_cfg = AgentLoopConfig {
                max_turns: Some(req.max_turns),
                context_length: Some(context_length),
                model_tier,
                read_only,
                goal_id: req.parent_goal_id,
                task_id: None,
                workspace: workspace.clone(),
                worktree_path: workspace.root_path.clone(),
                include_xml_tool_guide: false,
                allow_web_tools: true,
                background_tool_grace_ms: Some(0),
                trust_profile_override,
                approval_timeout_secs,
                subagent_options: SubagentLoopOptions {
                    depth: req.depth,
                    max_depth: req.depth, // Strictly prevent further nesting (depth-1 cap).
                    max_concurrent: 0,
                    identity: Some((req.subagent_id.clone(), req.role.clone())),
                },
            };

            let mode_note = if read_only {
                "You are running in read-only mode. Inspect files and return a concise, concrete report with exact file paths and findings."
            } else {
                "You are running in write mode inside the workspace. Make focused, minimal edits for your assigned task and report exact modified files and verification results."
            };
            // Keep static workspace/mode instructions at the front and variable role at the end
            // so consecutive subagents share the longest possible KV-cacheable system prompt prefix.
            let sys_prompt = format!(
                "You are a focused Symphony subagent working inside workspace `{}`.\n{}\nReturn a concise, high-signal final answer for the parent agent.\nAssigned role: `{}`",
                workspace.name, mode_note, req.role
            );

            let llm_port = RoutedChatLlmAdapter {
                mesh: mesh.clone(),
                goal_id: req.parent_goal_id,
                route: resolved.route.clone(),
                model_id_hint: resolved.model_id.clone(),
                thinking_level: None,
                cancel_token: cancel_token.clone(),
                tx: None,
                emit_deltas: false,
                last_responder: Arc::new(Mutex::new(None)),
            };

            let trace_state: Arc<Mutex<Vec<SubagentToolStep>>> = Arc::new(Mutex::new(Vec::new()));
            let modified_state: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

            let make_child_event_handler = || {
                let sa_id_ev = req.subagent_id.clone();
                let store_ev = store.clone();
                let mesh_ev = mesh.clone();
                let sse_tx_ev = sse_tx.clone();
                let trace_ev = Arc::clone(&trace_state);
                let mod_ev = Arc::clone(&modified_state);
                let on_event_ev = Arc::clone(&on_event);
                let parent_goal_id = req.parent_goal_id;
                move |ev: AgentLoopEvent| match ev {
                    AgentLoopEvent::ToolStart {
                        turn,
                        tool_name,
                        arguments,
                        ..
                    } => {
                        let args_summary = summarize_args_brief(&arguments);
                        if let Ok(mut t) = trace_ev.lock() {
                            t.push(SubagentToolStep {
                                tool_name: tool_name.clone(),
                                args_summary: args_summary.clone(),
                                status: "running".to_string(),
                                duration_ms: None,
                            });
                            let mods = mod_ev.lock().map(|g| g.clone()).unwrap_or_default();
                            let _ = store_ev.update_subagent_progress(
                                &sa_id_ev,
                                SubagentStatus::Running,
                                turn as u32,
                                started.elapsed().as_millis() as u64,
                                &t,
                                &mods,
                            );
                        }
                        let dur = started.elapsed().as_millis() as u64;
                        on_event_ev(AgentLoopEvent::SubagentProgress {
                            subagent_id: sa_id_ev.clone(),
                            status: SubagentStatus::Running,
                            turns_used: turn as u32,
                            active_tool: Some(tool_name.clone()),
                            active_args_summary: Some(args_summary.clone()),
                            duration_ms: dur,
                        });
                        emit_agent_event(
                            &mesh_ev,
                            parent_goal_id,
                            RemoteAgentChatSseEvent::SubagentProgress {
                                subagent_id: sa_id_ev.clone(),
                                status: SubagentStatus::Running,
                                turns_used: turn as u32,
                                active_tool: Some(tool_name),
                                active_args_summary: Some(args_summary),
                                duration_ms: dur,
                            },
                            sse_tx_ev.as_ref(),
                            true,
                        );
                    }
                    AgentLoopEvent::ToolEnd {
                        turn,
                        tool_name,
                        success,
                        duration_ms,
                        modified_files,
                        ..
                    } => {
                        if let Ok(mut mods) = mod_ev.lock() {
                            for f in modified_files {
                                if !mods.contains(&f) {
                                    mods.push(f);
                                }
                            }
                        }
                        if let Ok(mut t) = trace_ev.lock() {
                            if let Some(last) = t
                                .iter_mut()
                                .rev()
                                .find(|s| s.tool_name == tool_name && s.status == "running")
                            {
                                last.status = if success { "ok" } else { "error" }.to_string();
                                last.duration_ms = Some(duration_ms);
                            }
                            let mods = mod_ev.lock().map(|g| g.clone()).unwrap_or_default();
                            let _ = store_ev.update_subagent_progress(
                                &sa_id_ev,
                                SubagentStatus::Running,
                                turn as u32,
                                started.elapsed().as_millis() as u64,
                                &t,
                                &mods,
                            );
                        }
                    }
                    AgentLoopEvent::SubagentProgress {
                        subagent_id,
                        status,
                        turns_used,
                        active_tool,
                        active_args_summary,
                        duration_ms,
                    } => {
                        if let Ok(t) = trace_ev.lock() {
                            let mods = mod_ev.lock().map(|g| g.clone()).unwrap_or_default();
                            let _ = store_ev.update_subagent_progress(
                                &subagent_id,
                                status,
                                turns_used,
                                started.elapsed().as_millis() as u64,
                                &t,
                                &mods,
                            );
                        }
                        on_event_ev(AgentLoopEvent::SubagentProgress {
                            subagent_id: subagent_id.clone(),
                            status,
                            turns_used,
                            active_tool: active_tool.clone(),
                            active_args_summary: active_args_summary.clone(),
                            duration_ms,
                        });
                        emit_agent_event(
                            &mesh_ev,
                            parent_goal_id,
                            RemoteAgentChatSseEvent::SubagentProgress {
                                subagent_id,
                                status,
                                turns_used,
                                active_tool,
                                active_args_summary,
                                duration_ms,
                            },
                            sse_tx_ev.as_ref(),
                            true,
                        );
                    }
                    AgentLoopEvent::ApprovalRequired { approval } => {
                        on_event_ev(AgentLoopEvent::ApprovalRequired { approval });
                        let m = mesh_ev.clone();
                        tokio::spawn(async move {
                            m.broadcast_goal_bundle(parent_goal_id).await;
                        });
                    }
                    _ => {}
                }
            };

            // Acquire the single-slot execution gate (if targeting a single-slot local/LAN node)
            // and hold the permit across the entire subagent run to prevent KV cache thrashing.
            let slot_permit = coordinator
                .acquire_execution_slot(
                    shares_parent_single_slot,
                    target_slot_key.as_deref(),
                    &cancel_token,
                )
                .await;

            let mut loop_res = match slot_permit {
                None => Err(symphony_core::SymphonyError::Inference(
                    "Subagent cancelled while waiting for execution slot.".into(),
                )),
                Some(_slot_permit) => {
                    run_agent_loop(
                        &child_cfg,
                        &sys_prompt,
                        &req.task,
                        Vec::new(),
                        AgentLoopContext {
                            store: &store,
                            exec_port: &exec_port,
                            llm_port: &llm_port,
                            tool_registry: &tool_registry,
                            skill_catalog: &skill_catalog,
                            mcp_manager: Some(&mcp_manager),
                            mesh_status_port: Some(Arc::clone(&mesh_status_port)),
                            approval_waiter: Some(Arc::clone(&approval_waiter)),
                            subagent_runner: None,
                            cancel_token: Some(cancel_token.clone()),
                        },
                        make_child_event_handler(),
                    )
                    .await
                }
            };

            // If an offloaded remote LAN peer yielded or disconnected mid-run, retry once
            // transparently on the parent's fallback route before failing.
            let was_remote_offload = matches!(resolved.route, InferenceRoute::Remote(_))
                && resolved.route != parent_route;
            if let Err(ref first_err) = loop_res {
                if was_remote_offload && !cancel_token.is_cancelled() {
                    tracing::warn!(
                        subagent_id = %req.subagent_id,
                        role = %req.role,
                        error = %first_err,
                        "Remote LAN peer failed/yielded during subagent execution; retrying once on parent fallback route"
                    );
                    let fallback_slot_key =
                        SingleSlotSubagentCoordinator::single_slot_target_key(&parent_route);
                    let fallback_shares_parent =
                        SingleSlotSubagentCoordinator::shares_parent_single_slot(
                            &parent_route,
                            &parent_route,
                        );
                    let _fallback_same_node_guard = fallback_shares_parent
                        .then(|| coordinator.register_same_node_active());
                    let fallback_permit = coordinator
                        .acquire_execution_slot(
                            fallback_shares_parent,
                            fallback_slot_key.as_deref(),
                            &cancel_token,
                        )
                        .await;
                    if let Some(_fallback_permit) = fallback_permit {
                        let fallback_llm = RoutedChatLlmAdapter {
                            mesh: mesh.clone(),
                            goal_id: req.parent_goal_id,
                            route: parent_route.clone(),
                            model_id_hint: None,
                            thinking_level: None,
                            cancel_token: cancel_token.clone(),
                            tx: None,
                            emit_deltas: false,
                            last_responder: Arc::new(Mutex::new(None)),
                        };
                        loop_res = run_agent_loop(
                            &child_cfg,
                            &sys_prompt,
                            &req.task,
                            Vec::new(),
                            AgentLoopContext {
                                store: &store,
                                exec_port: &exec_port,
                                llm_port: &fallback_llm,
                                tool_registry: &tool_registry,
                                skill_catalog: &skill_catalog,
                                mcp_manager: Some(&mcp_manager),
                                mesh_status_port: Some(mesh_status_port),
                                approval_waiter: Some(approval_waiter),
                                subagent_runner: None,
                                cancel_token: Some(cancel_token.clone()),
                            },
                            make_child_event_handler(),
                        )
                        .await;
                    }
                }
            }

            let elapsed_ms = started.elapsed().as_millis() as u64;
            let final_trace = trace_state.lock().map(|g| g.clone()).unwrap_or_default();

            let (status, success, turns_used, tokens_generated, output_text, modified_files) =
                if cancel_token.is_cancelled() {
                    let mods = modified_state.lock().map(|g| g.clone()).unwrap_or_default();
                    (
                        SubagentStatus::Cancelled,
                        false,
                        0u32,
                        0u32,
                        "Subagent cancelled.".to_string(),
                        mods,
                    )
                } else {
                    match loop_res {
                        Ok(res) => (
                            SubagentStatus::Succeeded,
                            true,
                            res.turns_used as u32,
                            res.tokens_generated,
                            res.final_content,
                            res.modified_files,
                        ),
                        Err(err) => {
                            let mods =
                                modified_state.lock().map(|g| g.clone()).unwrap_or_default();
                            (
                                SubagentStatus::Failed,
                                false,
                                0u32,
                                0u32,
                                format!("Subagent failed: {err}"),
                                mods,
                            )
                        }
                    }
                };

            let _ = store.complete_subagent_run(
                &req.subagent_id,
                status,
                turns_used,
                tokens_generated,
                elapsed_ms,
                Some(&output_text),
                &modified_files,
                &final_trace,
            );

            let preview = if output_text.chars().count() > 600 {
                format!("{}…", output_text.chars().take(599).collect::<String>())
            } else {
                output_text.clone()
            };

            on_event(AgentLoopEvent::SubagentCompleted {
                subagent_id: req.subagent_id.clone(),
                role: req.role.clone(),
                success,
                status,
                turns_used,
                tokens_generated,
                duration_ms: elapsed_ms,
                output_preview: preview.clone(),
                modified_files: modified_files.clone(),
            });
            emit_agent_event(
                &mesh,
                req.parent_goal_id,
                RemoteAgentChatSseEvent::SubagentCompleted {
                    subagent_id: req.subagent_id.clone(),
                    role: req.role.clone(),
                    success,
                    status,
                    turns_used,
                    tokens_generated,
                    duration_ms: elapsed_ms,
                    output_preview: preview,
                    modified_files: modified_files.clone(),
                },
                sse_tx.as_ref(),
                true,
            );
            let m = mesh.clone();
            let gid = req.parent_goal_id;
            tokio::spawn(async move {
                m.broadcast_goal_bundle(gid).await;
            });

            let mut exec_out = if success {
                ToolExecutionOutput::ok("subagent", output_text, elapsed_ms)
            } else {
                ToolExecutionOutput::err("subagent", output_text, elapsed_ms)
            };
            exec_out.modified_files = modified_files;
            // Release the same-node active guard right before returning `ToolExecutionOutput` so
            // the parent's drain loop observes the decremented count as `completed_tx` fires.
            drop(same_node_guard);
            exec_out
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(id: &str, name: &str, model: Option<&str>, tps: f32) -> PeerRouteCandidate {
        PeerRouteCandidate {
            node_id: NodeId::new(id).unwrap(),
            display_name: name.into(),
            loaded_model: model.map(str::to_string),
            has_cached_models: true,
            share_enabled: true,
            available_for_work: true,
            has_inference: true,
            thermal: ThermalStatus::Nominal,
            bench_tok_per_sec: tps,
        }
    }

    #[test]
    fn local_parent_spreads_across_idle_lan_peers_and_never_spills_to_cloud() {
        let peers = vec![
            peer("node_mac_11111111", "Mac Studio", Some("qwen3-32b"), 45.0),
            peer("node_lin_22222222", "Linux Box", Some("qwen3-14b"), 35.0),
        ];
        let mut claims = BTreeMap::new();

        // First subagent picks fastest idle LAN peer.
        let r1 = select_subagent_route(
            &InferenceRoute::Local,
            "node_local_00000000",
            Some("qwen3-32b"),
            &peers,
            &claims,
            None,
        );
        assert!(matches!(r1.route, InferenceRoute::Remote(ref p) if p.as_str() == "node_mac_11111111"));
        claims.insert("node_mac_11111111".into(), 1);

        // Second subagent spreads to the other idle LAN peer.
        let r2 = select_subagent_route(
            &InferenceRoute::Local,
            "node_local_00000000",
            Some("qwen3-32b"),
            &peers,
            &claims,
            None,
        );
        assert!(matches!(r2.route, InferenceRoute::Remote(ref p) if p.as_str() == "node_lin_22222222"));

        // When no peers are available, falls back to Local (never External).
        let r3 = select_subagent_route(
            &InferenceRoute::Local,
            "node_local_00000000",
            Some("qwen3-32b"),
            &[],
            &BTreeMap::new(),
            None,
        );
        assert!(matches!(r3.route, InferenceRoute::Local));
    }

    #[test]
    fn cloud_parent_inherits_cloud_route_and_honors_model_override() {
        let parent = InferenceRoute::External {
            provider_id: "anthropic".into(),
            model_id: "claude-sonnet-4".into(),
        };
        let inherited = select_subagent_route(&parent, "node_local_00000000", None, &[], &BTreeMap::new(), None);
        assert!(matches!(
            inherited.route,
            InferenceRoute::External { ref provider_id, ref model_id }
            if provider_id == "anthropic" && model_id == "claude-sonnet-4"
        ));

        let overridden = select_subagent_route(
            &parent,
            "node_local_00000000",
            None,
            &[],
            &BTreeMap::new(),
            Some("claude-haiku-4"),
        );
        assert!(matches!(
            overridden.route,
            InferenceRoute::External { ref provider_id, ref model_id }
            if provider_id == "anthropic" && model_id == "claude-haiku-4"
        ));
    }

    #[tokio::test]
    async fn single_slot_same_node_subagents_defer_until_parent_waits_and_serialize() {
        let coord = Arc::new(SingleSlotSubagentCoordinator::new());
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let started_count = Arc::new(AtomicUsize::new(0));

        assert!(SingleSlotSubagentCoordinator::shares_parent_single_slot(
            &InferenceRoute::Local,
            &InferenceRoute::Local,
        ));
        let target_key = SingleSlotSubagentCoordinator::single_slot_target_key(&InferenceRoute::Local);
        assert_eq!(target_key.as_deref(), Some("local"));

        let mut handles = Vec::new();
        for _ in 0..3 {
            let guard = coord.register_same_node_active();
            let c = Arc::clone(&coord);
            let cur = Arc::clone(&in_flight);
            let max = Arc::clone(&max_in_flight);
            let started = Arc::clone(&started_count);
            let cancel = CancellationToken::new();
            handles.push(tokio::spawn(async move {
                let _guard = guard;
                let permit = c
                    .acquire_execution_slot(true, Some("local"), &cancel)
                    .await
                    .expect("not cancelled");
                assert!(permit.is_some());
                started.fetch_add(1, Ordering::SeqCst);
                let active = cur.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(active, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                cur.fetch_sub(1, Ordering::SeqCst);
                drop(permit);
            }));
        }

        assert!(coord.has_active_same_node_subagents());
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        assert_eq!(
            started_count.load(Ordering::SeqCst),
            0,
            "same-node subagents must stay deferred while parent is not waiting"
        );

        coord.set_parent_waiting(true);
        for h in handles {
            h.await.unwrap();
        }
        assert_eq!(started_count.load(Ordering::SeqCst), 3);
        assert_eq!(
            max_in_flight.load(Ordering::SeqCst),
            1,
            "single-slot subagents must serialize strictly one at a time"
        );
        assert!(!coord.has_active_same_node_subagents());
    }

    #[tokio::test]
    async fn cloud_and_distinct_peers_run_in_parallel_without_waiting_for_parent() {
        let coord = Arc::new(SingleSlotSubagentCoordinator::new());
        let cloud_route = InferenceRoute::External {
            provider_id: "anthropic".into(),
            model_id: "claude-sonnet-4".into(),
        };
        assert!(!SingleSlotSubagentCoordinator::shares_parent_single_slot(
            &cloud_route,
            &cloud_route,
        ));
        assert!(SingleSlotSubagentCoordinator::single_slot_target_key(&cloud_route).is_none());

        let peer_a = InferenceRoute::Remote(NodeId::new("node_mac_11111111").unwrap());
        let peer_b = InferenceRoute::Remote(NodeId::new("node_lin_22222222").unwrap());
        assert!(!SingleSlotSubagentCoordinator::shares_parent_single_slot(
            &InferenceRoute::Local,
            &peer_a,
        ));

        let cancel = CancellationToken::new();
        // Neither cloud nor distinct LAN peers block when parent_waiting == false.
        let p_cloud = coord
            .acquire_execution_slot(false, None, &cancel)
            .await
            .expect("cloud acquires immediately");
        assert!(p_cloud.is_none());

        let key_a = SingleSlotSubagentCoordinator::single_slot_target_key(&peer_a);
        let key_b = SingleSlotSubagentCoordinator::single_slot_target_key(&peer_b);
        let p_a = coord
            .acquire_execution_slot(false, key_a.as_deref(), &cancel)
            .await
            .expect("peer A acquires immediately");
        let p_b = coord
            .acquire_execution_slot(false, key_b.as_deref(), &cancel)
            .await
            .expect("peer B acquires concurrently with peer A");
        assert!(p_a.is_some());
        assert!(p_b.is_some());
    }

    #[tokio::test]
    async fn cancelled_deferred_subagent_unblocks_and_releases_active_count() {
        let coord = Arc::new(SingleSlotSubagentCoordinator::new());
        let guard = coord.register_same_node_active();
        let cancel = CancellationToken::new();
        let c = Arc::clone(&coord);
        let tok = cancel.clone();

        let h = tokio::spawn(async move {
            let _guard = guard;
            c.acquire_execution_slot(true, Some("local"), &tok).await
        });

        assert!(coord.has_active_same_node_subagents());
        cancel.cancel();
        let res = h.await.unwrap();
        assert!(res.is_none());
        assert!(!coord.has_active_same_node_subagents());
    }
}
