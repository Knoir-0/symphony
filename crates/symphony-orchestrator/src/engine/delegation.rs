use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use futures_util::stream::{self, StreamExt};
use symphony_core::domain::{AgentRole, GoalDetailBundle, NodeId};
use symphony_core::{Result, SymphonyError};
use tokio::sync::Mutex as AsyncMutex;

use crate::agent_loop::{
    strip_think_blocks, MeshDeviceStatus, MeshStatusReport, SubagentDelegationPort,
    SubagentProgressUpdate, SubagentTaskResult, SubagentTaskSpec, MAX_DELEGATED_SUBTASKS,
};

use super::{
    ActiveDelegationView, BoxFuture, OrchestratorEngine, RequestGoalRevision,
    SubmitCodingGoalRequest, WorkspaceExecPort, WorktreeWriteLockExecPort,
};

impl SubagentDelegationPort for OrchestratorEngine {
    fn delegate_subtasks(
        &self,
        subtasks: Vec<SubagentTaskSpec>,
    ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
        self.delegate_subtasks_with_progress(subtasks, String::new(), None)
    }

    fn delegate_subtasks_with_progress(
        &self,
        subtasks: Vec<SubagentTaskSpec>,
        call_id: String,
        progress_tx: Option<tokio::sync::mpsc::UnboundedSender<SubagentProgressUpdate>>,
    ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
        Box::pin(async move {
            let capped: Vec<SubagentTaskSpec> =
                subtasks.into_iter().take(MAX_DELEGATED_SUBTASKS).collect();
            if capped.is_empty() {
                return Ok(Vec::new());
            }
            let total_subagents = capped.len();

            if let Some(ref tx) = progress_tx {
                for (idx, spec) in capped.iter().enumerate() {
                    let _ = tx.send(SubagentProgressUpdate {
                        call_id: call_id.clone(),
                        subagent_index: idx,
                        total_subagents,
                        title: spec.title.clone(),
                        role: spec.role,
                        status: "queued".into(),
                        worker_display_name: None,
                        model_id: None,
                        tok_per_sec: None,
                        duration_ms: None,
                        tool_name: None,
                        tool_detail: None,
                        handoff_note: None,
                        output_preview: None,
                        turn: None,
                        max_turns: None,
                        tokens_generated: None,
                    });
                }
            }

            // Pace concurrent dispatch to live fleet capacity (+1 local fallback slot) so large
            // batches drain smoothly across available workers instead of thrashing handoffs.
            let local_id = self.mesh_port.local_node_identity().ok().map(|(id, _)| id);
            let remote_worker_slots = self
                .mesh_port
                .list_worker_candidates()
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|c| {
                    local_id.as_ref() != Some(&c.manifest.node_id)
                        && c.manifest.compute.share_enabled
                        && c.manifest
                            .has_capability(symphony_core::domain::NodeCapability::Inference)
                        && c.manifest.state.is_available_for_work()
                })
                .count()
                .saturating_mul(self.max_slots_per_worker.max(1));
            let prefer_remote = capped.iter().any(|s| s.prefer_remote_workers);
            let max_concurrency = if prefer_remote && remote_worker_slots > 0 {
                // Background delegations with live remote workers pace strictly to remote worker
                // capacity so subtasks don't spill onto the local Conductor and thrash its KV cache.
                remote_worker_slots
                    .clamp(1, MAX_DELEGATED_SUBTASKS)
                    .min(capped.len())
            } else {
                (remote_worker_slots + 1)
                    .clamp(2, MAX_DELEGATED_SUBTASKS)
                    .min(capped.len())
            };

            let has_any_writer = capped.iter().any(|s| s.allow_writes);
            let shared_exec_port: Arc<dyn WorkspaceExecPort> = if has_any_writer {
                Arc::new(WorktreeWriteLockExecPort {
                    inner: Arc::clone(&self.exec_port),
                    write_lock: Arc::new(AsyncMutex::new(())),
                })
            } else {
                Arc::clone(&self.exec_port)
            };

            let futs = capped.into_iter().enumerate().map(|(idx, spec)| {
                let engine = self.clone();
                let exec_port = Arc::clone(&shared_exec_port);
                let progress = progress_tx.as_ref().map(|tx| SubagentProgressCtx {
                    tx: tx.clone(),
                    call_id: call_id.clone(),
                    subagent_index: idx,
                    total_subagents,
                    title: spec.title.clone(),
                    role: spec.role,
                });
                async move {
                    let started = std::time::Instant::now();
                    let title = spec.title.clone();
                    let role = spec.role;
                    let res = match match (spec.workspace, spec.worktree_path) {
                        (Some(ws), Some(wt)) => {
                            engine
                                .execute_ad_hoc_subtask_with_tools(
                                    spec.role,
                                    &spec.title,
                                    spec.system_prompt,
                                    spec.user_prompt,
                                    spec.base_user_prompt,
                                    spec.attached_files,
                                    spec.local_context_length,
                                    ws,
                                    wt,
                                    exec_port,
                                    spec.allow_writes,
                                    spec.owned_target_files,
                                    spec.prefer_remote_workers,
                                    spec.single_shot,
                                    progress.as_ref(),
                                )
                                .await
                        }
                        _ => engine
                            .execute_ad_hoc_subtask_with_preference(
                                spec.role,
                                &spec.title,
                                spec.system_prompt,
                                spec.user_prompt,
                                spec.prefer_remote_workers,
                            )
                            .await
                            .map(|payload| super::scheduling::AdHocSubtaskOutcome {
                                payload,
                                modified_files: Vec::new(),
                                routing_notes: Vec::new(),
                                turn_history: Vec::new(),
                                attachment_summary: Vec::new(),
                                yielded_partial_output: None,
                            }),
                    } {
                        Ok(outcome) => {
                            let super::scheduling::AdHocSubtaskOutcome {
                                payload,
                                modified_files,
                                routing_notes,
                                turn_history,
                                attachment_summary,
                                yielded_partial_output,
                            } = outcome;
                            if let Some(ref p) = progress {
                                let no_tools =
                                    symphony_inference::strip_xml_tool_calls(&payload.content);
                                let brief = strip_think_blocks(&no_tools);
                                let preview: String = brief.chars().take(1_200).collect();
                                p.emit_completed(
                                    &payload.responder_display_name,
                                    &payload.model_id,
                                    payload.tok_per_sec,
                                    payload.tokens_generated,
                                    started.elapsed().as_millis() as u64,
                                    preview,
                                );
                            }
                            Ok(SubagentTaskResult {
                                title,
                                role,
                                content: payload.content,
                                responder_display_name: payload.responder_display_name,
                                model_id: payload.model_id,
                                tok_per_sec: payload.tok_per_sec,
                                prompt_tokens: payload.prompt_tokens,
                                prefill_ms: payload.prefill_ms,
                                truncated: payload.truncated,
                                modified_files,
                                routing_notes,
                                turn_history,
                                attachment_summary,
                                yielded_partial_output,
                            })
                        }
                        Err(err) => {
                            if let Some(ref p) = progress {
                                p.emit_failed(
                                    started.elapsed().as_millis() as u64,
                                    err.to_string(),
                                );
                            }
                            Err((title, role, err))
                        }
                    };
                    (idx, res)
                }
            });

            let mut indexed_results: Vec<(
                usize,
                std::result::Result<SubagentTaskResult, (String, AgentRole, SymphonyError)>,
            )> = stream::iter(futs)
                .buffer_unordered(max_concurrency)
                .collect()
                .await;
            indexed_results.sort_by_key(|(idx, _)| *idx);

            let mut completed = Vec::with_capacity(indexed_results.len());
            let mut failures: Vec<(String, AgentRole, SymphonyError)> = Vec::new();
            for (_, res) in indexed_results {
                match res {
                    Ok(item) => completed.push(item),
                    Err(fail) => failures.push(fail),
                }
            }

            if completed.is_empty() {
                if let Some((_, _, first_err)) = failures.into_iter().next() {
                    return Err(first_err);
                }
            } else {
                for (title, role, err) in failures {
                    completed.push(SubagentTaskResult {
                        title,
                        role,
                        content: format!("[Subagent unavailable after failover: {err}]"),
                        responder_display_name: "unavailable".into(),
                        model_id: "none".into(),
                        tok_per_sec: 0.0,
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                        modified_files: Vec::new(),
                        routing_notes: Vec::new(),
                        turn_history: Vec::new(),
                        attachment_summary: Vec::new(),
                        yielded_partial_output: None,
                    });
                }
            }
            Ok(completed)
        })
    }

    fn escalate_to_coding_goal(
        &self,
        req: SubmitCodingGoalRequest,
    ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
        Box::pin(async move { self.submit_coding_goal(req).await })
    }

    fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
        Box::pin(async move {
            let (local_id, local_name) = self.mesh_port.local_node_identity()?;
            let candidates = self.mesh_port.list_worker_candidates().await?;
            let slots_snapshot: HashMap<NodeId, usize> = self
                .in_flight_slots
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let max_slots = self.max_slots_per_worker;

            let mut by_node: BTreeMap<String, MeshDeviceStatus> = BTreeMap::new();
            for cand in candidates {
                let node_key = cand.manifest.node_id.to_string();
                let in_flight = slots_snapshot
                    .get(&cand.manifest.node_id)
                    .copied()
                    .unwrap_or(0);
                let available = cand.manifest.compute.share_enabled
                    && cand
                        .manifest
                        .has_capability(symphony_core::domain::NodeCapability::Inference)
                    && cand.manifest.state.is_available_for_work()
                    && !matches!(
                        cand.manifest.power.thermal,
                        symphony_core::domain::ThermalStatus::Serious
                            | symphony_core::domain::ThermalStatus::Critical
                    )
                    && (cand.manifest.compute.loaded_model.is_some() || cand.has_cached_models);

                by_node.insert(
                    node_key.clone(),
                    MeshDeviceStatus {
                        node_id: node_key,
                        display_name: cand.manifest.display_name,
                        online: true,
                        platform: Some(cand.platform),
                        state: Some(cand.manifest.state),
                        share_enabled: cand.manifest.compute.share_enabled,
                        available_for_work: available,
                        capabilities: cand.manifest.capabilities,
                        loaded_model: cand.manifest.compute.loaded_model,
                        has_cached_models: cand.has_cached_models,
                        param_billions: cand.manifest.compute.param_billions,
                        context_length: cand.manifest.compute.context_length,
                        bench_tok_per_sec: cand.manifest.compute.bench_tok_per_sec,
                        free_mem_mb: cand.manifest.compute.free_mem_mb,
                        on_ac: Some(cand.manifest.power.on_ac),
                        battery_pct: Some(cand.manifest.power.battery_pct),
                        thermal: Some(cand.manifest.power.thermal),
                        peak_silicon_temp_c: cand.manifest.power.peak_silicon_temp_c(),
                        battery_temp_c: cand.manifest.power.battery_temp_c,
                        in_flight_slots: in_flight,
                        max_slots,
                        peer_profile: cand.peer_profile,
                    },
                );
            }

            if let Ok(paired_peers) = self.store.list_peers() {
                for peer in paired_peers {
                    let node_key = peer.node_id.to_string();
                    if peer.node_id == local_id || by_node.contains_key(&node_key) {
                        continue;
                    }
                    by_node.insert(
                        node_key.clone(),
                        MeshDeviceStatus {
                            node_id: node_key,
                            display_name: peer.display_name,
                            online: false,
                            platform: None,
                            state: None,
                            share_enabled: false,
                            available_for_work: false,
                            capabilities: Vec::new(),
                            loaded_model: None,
                            has_cached_models: false,
                            param_billions: 0,
                            context_length: 0,
                            bench_tok_per_sec: 0.0,
                            free_mem_mb: 0,
                            on_ac: None,
                            battery_pct: None,
                            thermal: None,
                            peak_silicon_temp_c: None,
                            battery_temp_c: None,
                            in_flight_slots: 0,
                            max_slots,
                            peer_profile: None,
                        },
                    );
                }
            }

            Ok(MeshStatusReport {
                local_node_id: local_id.to_string(),
                local_display_name: local_name,
                devices: by_node.into_values().collect(),
                active_delegations: self.list_active_delegations(),
            })
        })
    }

    fn active_delegations(&self) -> Vec<ActiveDelegationView> {
        self.list_active_delegations()
    }

    fn local_node_identity(&self) -> Option<(String, String)> {
        self.mesh_port
            .local_node_identity()
            .ok()
            .map(|(id, name)| (id.to_string(), name))
    }

    fn revise_coding_goal(
        &self,
        req: RequestGoalRevision,
    ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
        Box::pin(async move { self.request_revision(req).await })
    }

    fn run_queued_goals(&self) -> BoxFuture<'_, Result<usize>> {
        Box::pin(async move { self.start_queued_goals().await })
    }
}

#[derive(Clone)]
pub(super) struct SubagentProgressCtx {
    pub(super) tx: tokio::sync::mpsc::UnboundedSender<SubagentProgressUpdate>,
    pub(super) call_id: String,
    pub(super) subagent_index: usize,
    pub(super) total_subagents: usize,
    pub(super) title: String,
    pub(super) role: AgentRole,
}

impl SubagentProgressCtx {
    pub(super) fn base(&self, status: &str) -> SubagentProgressUpdate {
        SubagentProgressUpdate {
            call_id: self.call_id.clone(),
            subagent_index: self.subagent_index,
            total_subagents: self.total_subagents,
            title: self.title.clone(),
            role: self.role,
            status: status.into(),
            worker_display_name: None,
            model_id: None,
            tok_per_sec: None,
            duration_ms: None,
            tool_name: None,
            tool_detail: None,
            handoff_note: None,
            output_preview: None,
            turn: None,
            max_turns: None,
            tokens_generated: None,
        }
    }

    pub(super) fn emit_running(
        &self,
        worker: &str,
        model_id: Option<String>,
        turn: usize,
        max_turns: usize,
        tokens_generated: Option<u32>,
    ) {
        let mut ev = self.base("running");
        ev.worker_display_name = Some(worker.to_string());
        ev.model_id = model_id;
        ev.turn = Some(turn);
        ev.max_turns = Some(max_turns);
        ev.tokens_generated = tokens_generated;
        let _ = self.tx.send(ev);
    }

    pub(super) fn emit_token_progress(
        &self,
        worker: &str,
        model_id: Option<String>,
        turn: usize,
        max_turns: usize,
        tokens_generated: u32,
    ) {
        let mut ev = self.base("running");
        ev.worker_display_name = Some(worker.to_string());
        ev.model_id = model_id;
        ev.turn = Some(turn);
        ev.max_turns = Some(max_turns);
        ev.tokens_generated = Some(tokens_generated);
        let _ = self.tx.send(ev);
    }

    pub(super) fn emit_yielded(
        &self,
        from_worker: &str,
        reason: String,
        turn: usize,
        max_turns: usize,
        tokens_generated: Option<u32>,
    ) {
        let mut ev = self.base("yielded");
        ev.worker_display_name = Some(from_worker.to_string());
        ev.handoff_note = Some(format!("{from_worker} yielded ({reason}) → failing over"));
        ev.turn = Some(turn);
        ev.max_turns = Some(max_turns);
        ev.tokens_generated = tokens_generated;
        let _ = self.tx.send(ev);
    }

    pub(super) fn emit_failover(
        &self,
        from_worker: &str,
        reason: String,
        turn: usize,
        max_turns: usize,
    ) {
        let mut ev = self.base("yielded");
        ev.worker_display_name = Some(from_worker.to_string());
        ev.handoff_note = Some(format!("{from_worker} failed ({reason}) → failing over"));
        ev.turn = Some(turn);
        ev.max_turns = Some(max_turns);
        let _ = self.tx.send(ev);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_tool_call(
        &self,
        worker: &str,
        model_id: Option<String>,
        tool_name: &str,
        tool_detail: String,
        turn: usize,
        max_turns: usize,
        tokens_generated: Option<u32>,
    ) {
        let mut ev = self.base("tool_call");
        ev.worker_display_name = Some(worker.to_string());
        ev.model_id = model_id;
        ev.tool_name = Some(tool_name.to_string());
        ev.tool_detail = Some(tool_detail);
        ev.turn = Some(turn);
        ev.max_turns = Some(max_turns);
        ev.tokens_generated = tokens_generated;
        let _ = self.tx.send(ev);
    }

    pub(super) fn emit_completed(
        &self,
        worker: &str,
        model_id: &str,
        tok_per_sec: f32,
        tokens_generated: u32,
        duration_ms: u64,
        output_preview: String,
    ) {
        let mut ev = self.base("completed");
        ev.worker_display_name = Some(worker.to_string());
        ev.model_id = Some(model_id.to_string());
        ev.tok_per_sec = Some(tok_per_sec);
        ev.tokens_generated = Some(tokens_generated);
        ev.duration_ms = Some(duration_ms);
        ev.output_preview = Some(output_preview);
        let _ = self.tx.send(ev);
    }

    pub(super) fn emit_failed(&self, duration_ms: u64, error: String) {
        let mut ev = self.base("failed");
        ev.duration_ms = Some(duration_ms);
        ev.output_preview = Some(error);
        let _ = self.tx.send(ev);
    }
}

pub(super) fn summarize_subagent_tool_args(tool_name: &str, args: &serde_json::Value) -> String {
    let (canon_name, canon_args) = symphony_skills::normalize_legacy_tool_call(tool_name, args);
    match canon_name.as_str() {
        "file" => {
            let action = canon_args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("read");
            let path = canon_args
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if action == "read" {
                let start = canon_args.get("start_line").and_then(|v| v.as_u64());
                let end = canon_args.get("end_line").and_then(|v| v.as_u64());
                match (start, end) {
                    (Some(s), Some(e)) => format!("{path} ({s}–{e})"),
                    (Some(s), None) => format!("{path} (from line {s})"),
                    _ => path.to_string(),
                }
            } else {
                format!("{action} {path}")
            }
        }
        "git" => canon_args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("status")
            .to_string(),
        "files" => match canon_args.get("action").and_then(|v| v.as_str()) {
            Some("find") => canon_args
                .get("pattern")
                .and_then(|v| v.as_str())
                .unwrap_or("*")
                .to_string(),
            Some("grep") => {
                let q = canon_args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match canon_args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    Some(p) => format!("\"{q}\" in {p}"),
                    None => format!("\"{q}\""),
                }
            }
            _ => canon_args
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or(".")
                .to_string(),
        },
        _ => String::new(),
    }
}
