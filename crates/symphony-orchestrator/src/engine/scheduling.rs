use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use symphony_core::domain::{AgentRole, Goal, MessageRole, NodeId, RegisteredWorkspace, TaskNode};
use symphony_core::{Result, SymphonyError};
use symphony_inference::{parse_xml_tool_calls, AgentChatMessage, ToolCallRequest};
use symphony_skills::ToolRegistry;
use tracing::{info, warn};
use uuid::Uuid;

use crate::agent_loop::{
    clip_chars_at_line_boundary, compact_subagent_turn0_attachments, estimate_messages_tokens,
    normalize_rel_path, parse_read_file_delivered_range, precompact_succeeded_tool_call_arguments,
    render_subagent_user_prompt_with_summary, strip_think_blocks,
    suggested_read_chunk_lines_for_ctx, SubagentAttachedFile,
};
use crate::{rank_workers_for_role_with_load, ElectionCandidate};

use super::{
    delegation::summarize_subagent_tool_args, flatten_agent_messages, ActiveDelegationView,
    OrchestratorEngine, SubagentProgressCtx, WorkerCompletionPayload, WorkerSlotGuard,
    WorkerSubtaskStep, WorkspaceExecPort, DEFAULT_LEASE_TTL_SECS, MAX_SUBAGENT_TOOL_CALLS_PER_TURN,
    MAX_SUBAGENT_TOOL_TURNS, MAX_WORKER_HANDOFFS_PER_TASK, SUBAGENT_READ_ONLY_TOOLS,
    SUBAGENT_SCOPED_WRITE_TOOLS, SUBAGENT_TOOL_RESULT_MAX_CHARS,
};

pub(super) struct AdHocSubtaskOutcome {
    pub(super) payload: WorkerCompletionPayload,
    pub(super) modified_files: Vec<String>,
    pub(super) routing_notes: Vec<String>,
    pub(super) turn_history: Vec<String>,
    pub(super) attachment_summary: Vec<String>,
    pub(super) yielded_partial_output: Option<String>,
}

fn clean_yield_partial_excerpt(raw: &str, max_chars: usize) -> Option<String> {
    let no_tools = symphony_inference::strip_xml_tool_calls(raw);
    let cleaned = strip_think_blocks(&no_tools);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() > max_chars {
        let clipped: String = trimmed.chars().take(max_chars).collect();
        Some(format!("{}…", clipped.trim_end()))
    } else {
        Some(trimmed.to_string())
    }
}

fn append_handoff_checkpoint(msgs: &mut Vec<AgentChatMessage>, checkpoint: &str) {
    if let Some(last) = msgs.last_mut() {
        if last.role == "user" && last.tool_calls.is_none() {
            let mut merged = last.content.take().unwrap_or_default();
            if !merged.is_empty() {
                merged.push_str("\n\n");
            }
            merged.push_str(checkpoint);
            last.content = Some(merged);
            return;
        }
    }
    msgs.push(AgentChatMessage::user(checkpoint.to_string()));
}

fn is_empty_worker_completion(done: &WorkerCompletionPayload) -> bool {
    done.content.trim().is_empty() && done.tool_calls.is_empty()
}

/// Safe prompt token ceiling for dispatching a turn to a worker with `context_length` tokens,
/// leaving headroom for model decode and chat-template / XML tool-guide overhead.
fn worker_prompt_token_ceiling(context_length: u32) -> usize {
    let ctx = context_length as usize;
    ((ctx * 75) / 100)
        .min(ctx.saturating_sub(1_024))
        .max(ctx / 2)
}

/// Returns `true` when `candidate`'s advertised context window can safely fit `estimated_prompt_tokens`
/// without overflowing and forcing destructive truncation or multi-minute mobile CPU prefill.
fn remote_candidate_fits_prompt(
    candidate: &ElectionCandidate,
    estimated_prompt_tokens: usize,
) -> bool {
    let ctx = candidate.manifest.compute.context_length;
    if ctx == 0 {
        return true;
    }
    estimated_prompt_tokens <= worker_prompt_token_ceiling(ctx)
}

const SINGLE_SHOT_RESEARCHER_SYSTEM_PROMPT: &str = "You are a Symphony Researcher subagent. All required source excerpts are attached directly in the user message; answer in a single concise response without requesting external tools. For every bug, defect, or code claim you report, quote the exact verbatim source line(s) you observed. Never speculate beyond the attached lines. If no genuine defects are found, briefly state the specific checks you verified rather than guessing.";

fn is_small_edge_candidate(candidate: &ElectionCandidate) -> bool {
    candidate.platform == symphony_core::domain::PlatformTarget::Android
        || (candidate.manifest.compute.context_length > 0
            && candidate.manifest.compute.context_length <= 12_288)
        || (candidate.manifest.compute.bench_tok_per_sec > 0.0
            && candidate.manifest.compute.bench_tok_per_sec < 15.0)
}

fn format_turn_trace_metrics(completion: &WorkerCompletionPayload) -> String {
    let mut parts = Vec::with_capacity(4);
    let prompt_tok = completion.prompt_tokens.filter(|&n| n > 0);
    let prefill_ms = completion.prefill_ms.filter(|&m| m > 0);
    match (prompt_tok, prefill_ms) {
        (Some(ptok), Some(ms)) => {
            let secs = (ms as f64) / 1000.0;
            let prefill_tps = (ptok as f64) / secs.max(0.001);
            let dur = if ms >= 1_000 {
                format!("{secs:.1}s prefill")
            } else {
                format!("{ms}ms prefill")
            };
            parts.push(format!("prompt {ptok} tok ({dur}, {prefill_tps:.1} tok/s)"));
        }
        (Some(ptok), None) => {
            parts.push(format!("prompt {ptok} tok"));
        }
        (None, Some(ms)) => {
            if ms >= 1_000 {
                parts.push(format!("{:.1}s prefill", (ms as f64) / 1000.0));
            } else {
                parts.push(format!("{ms}ms prefill"));
            }
        }
        (None, None) => {}
    }
    parts.push(format!(
        "gen {} tok ({:.1} tok/s)",
        completion.tokens_generated, completion.tok_per_sec
    ));
    if completion.truncated {
        parts.push("truncated".to_string());
    }
    parts.join(", ")
}

struct RenderedTurnPrompt {
    prompt: String,
    attachment_summaries: Vec<String>,
    all_attachments_complete: bool,
}

/// Builds a Turn-0 message list tailored to `worker_ctx` when raw `target_files` attachments are
/// available, returning the tailored messages and (when re-rendered) the rendered user prompt,
/// its per-file attachment coverage summary, and whether every attached file fit completely.
fn build_turn_messages_for_worker_ctx(
    messages: &[AgentChatMessage],
    turn0_attachments: Option<(&str, &[SubagentAttachedFile])>,
    worker_ctx: Option<u32>,
) -> (Vec<AgentChatMessage>, Option<RenderedTurnPrompt>) {
    if let Some((base_prompt, files)) = turn0_attachments {
        if !files.is_empty() && messages.len() == 2 && messages[1].role == "user" {
            let rendered = render_subagent_user_prompt_with_summary(base_prompt, files, worker_ctx);
            let mut tailored = messages.to_vec();
            tailored[1] = AgentChatMessage::user(rendered.prompt.clone());
            return (
                tailored,
                Some(RenderedTurnPrompt {
                    prompt: rendered.prompt,
                    attachment_summaries: rendered.attachment_summaries,
                    all_attachments_complete: rendered.all_attachments_complete,
                }),
            );
        }
    }
    (messages.to_vec(), None)
}

/// Estimates prompt tokens for dispatching `messages` to a specific remote candidate, accounting
/// for per-worker Turn-0 `target_files` attachment sizing and single-shot tool omission.
fn estimated_prompt_tokens_for_candidate(
    messages: &[AgentChatMessage],
    openai_tools: &[serde_json::Value],
    turn0_attachments: Option<(&str, &[SubagentAttachedFile])>,
    default_estimated_tokens: usize,
    candidate: &ElectionCandidate,
    role: AgentRole,
    single_shot: Option<bool>,
) -> usize {
    let candidate_ctx = candidate.manifest.compute.context_length;
    if turn0_attachments.is_some() && messages.len() == 2 {
        let ctx_opt = (candidate_ctx > 0).then_some(candidate_ctx);
        let (tailored, rendered) =
            build_turn_messages_for_worker_ctx(messages, turn0_attachments, ctx_opt);
        let all_complete = rendered
            .as_ref()
            .is_some_and(|r| r.all_attachments_complete);
        let omit_tools = role == AgentRole::Researcher
            && (single_shot == Some(true)
                || (single_shot.is_none() && is_small_edge_candidate(candidate) && all_complete));
        let tools_slice = if omit_tools { &[][..] } else { openai_tools };
        estimate_messages_tokens(&tailored, tools_slice)
    } else {
        default_estimated_tokens
    }
}

/// Keeps a subagent's multi-turn message history within a worker's safe prompt budget by
/// compacting older tool outputs (from prior turns) first, and — on Turn 2+ when Turn-0 inline
/// `target_files` attachments still leave insufficient headroom — compacting `messages[1]`'s
/// file bodies down to metadata stubs while preserving the system prompt, task instructions, and
/// the latest turn's assistant + tool messages.
fn trim_subagent_messages_to_budget(
    messages: &mut [AgentChatMessage],
    openai_tools: &[serde_json::Value],
    worker_ctx: u32,
    base_user_prompt: Option<&str>,
    attachment_summaries: &[String],
    reserve_tokens: usize,
) {
    if worker_ctx == 0 || messages.len() <= 3 {
        return;
    }
    let target_tokens = ((worker_ctx as usize) * 65 / 100)
        .min((worker_ctx as usize).saturating_sub(1_024))
        .max((worker_ctx as usize) / 2);
    let desired_ceiling = target_tokens.saturating_sub(reserve_tokens);
    if estimate_messages_tokens(messages, openai_tools) <= desired_ceiling {
        return;
    }

    // Find the start of the most recent assistant turn so we never trim the latest tool results.
    let latest_turn_start = messages
        .iter()
        .rposition(|m| m.role == "assistant")
        .unwrap_or(messages.len());

    for idx in 2..latest_turn_start {
        if messages[idx].role != "tool" {
            continue;
        }
        let current_len = messages[idx]
            .content
            .as_deref()
            .map(|s| s.chars().count())
            .unwrap_or(0);
        if current_len <= 320 {
            continue;
        }
        let head: String = messages[idx]
            .content
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(240)
            .collect();
        messages[idx].content = Some(format!(
            "{head}\n...[earlier tool output compacted to fit {worker_ctx}-token worker context]"
        ));
        if estimate_messages_tokens(messages, openai_tools) <= desired_ceiling {
            return;
        }
    }

    // On Turn 2+ (`latest_turn_start >= 4`, meaning at least one prior tool round already
    // completed and reused the Turn-0 KV prefix), compact Turn-0's inline file attachments if
    // prompt tokens still exceed `desired_ceiling` so later `read_file` pages don't starve.
    if latest_turn_start >= 4
        && messages.len() > 1
        && estimate_messages_tokens(messages, openai_tools) > desired_ceiling
    {
        compact_subagent_turn0_attachments(
            &mut messages[1],
            base_user_prompt,
            attachment_summaries,
        );
    }
}

impl OrchestratorEngine {
    /// Atomically selects the highest-ranked available remote worker for `role` that still has free
    /// concurrency capacity (`< max_slots_per_worker`) and reserves a slot via an RAII `WorkerSlotGuard`.
    fn try_reserve_best_worker(
        &self,
        role: AgentRole,
        remote_candidates: &[ElectionCandidate],
        excluded: &[NodeId],
        preferred_worker: Option<&NodeId>,
    ) -> Option<(NodeId, WorkerSlotGuard)> {
        let mut slots = self.in_flight_slots.lock().ok()?;
        let ranked = rank_workers_for_role_with_load(
            role,
            remote_candidates,
            excluded,
            &slots,
            self.max_slots_per_worker,
            preferred_worker,
        );
        let worker_id = ranked.into_iter().next()?;
        *slots.entry(worker_id.clone()).or_insert(0) += 1;
        let guard = WorkerSlotGuard {
            slots: self.in_flight_slots.clone(),
            slot_released: self.slot_released.clone(),
            worker_id: worker_id.clone(),
        };
        Some((worker_id, guard))
    }

    /// Returns `true` if there is at least one non-excluded remote worker that is currently busy
    /// computing another in-flight subtask (and therefore may soon free a slot to take over a
    /// yielded/failed task if local Conductor fallback is unavailable).
    fn has_busy_eligible_remote_worker(
        &self,
        role: AgentRole,
        remote_candidates: &[ElectionCandidate],
        excluded: &[NodeId],
    ) -> bool {
        let Ok(slots) = self.in_flight_slots.lock() else {
            return false;
        };
        if slots.is_empty() {
            return false;
        }
        let empty = HashMap::new();
        let all_eligible = rank_workers_for_role_with_load(
            role,
            remote_candidates,
            excluded,
            &empty,
            usize::MAX,
            None,
        );
        all_eligible
            .iter()
            .any(|wid| slots.get(wid).copied().unwrap_or(0) > 0)
            || remote_candidates.iter().any(|c| {
                !excluded.contains(&c.manifest.node_id)
                    && c.manifest.compute.share_enabled
                    && c.manifest
                        .has_capability(symphony_core::domain::NodeCapability::Inference)
                    && slots.get(&c.manifest.node_id).copied().unwrap_or(0) > 0
            })
    }

    /// Returns concise diagnostic reasons why non-excluded remote candidates were not eligible
    /// for dispatch (e.g. `Android: state=ActiveUser`, `Android: busy 1/1`).
    fn describe_ineligible_remote_workers(
        &self,
        remote_candidates: &[ElectionCandidate],
        excluded: &[NodeId],
    ) -> Vec<String> {
        let slots = self
            .in_flight_slots
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mut notes = Vec::new();
        for c in remote_candidates {
            if excluded.contains(&c.manifest.node_id) {
                continue;
            }
            let m = &c.manifest;
            let in_flight = slots.get(&m.node_id).copied().unwrap_or(0);
            let mut reasons = Vec::new();
            if !m.compute.share_enabled {
                reasons.push("sharing paused".to_string());
            }
            if !m.has_capability(symphony_core::domain::NodeCapability::Inference) {
                reasons.push("no inference capability".to_string());
            }
            if m.compute.loaded_model.is_none() && !c.has_cached_models {
                reasons.push("no loaded or cached model".to_string());
            }
            if !m.state.is_available_for_work() {
                reasons.push(format!("state={:?}", m.state));
            }
            if matches!(
                m.power.thermal,
                symphony_core::domain::ThermalStatus::Serious
                    | symphony_core::domain::ThermalStatus::Critical
            ) {
                reasons.push(format!("thermal={:?}", m.power.thermal));
            }
            if in_flight >= self.max_slots_per_worker {
                reasons.push(format!("busy {in_flight}/{}", self.max_slots_per_worker));
            }
            if !reasons.is_empty() {
                notes.push(format!(
                    "{} skipped ({})",
                    m.display_name,
                    reasons.join(", ")
                ));
            }
        }
        notes
    }

    /// Executes an ad-hoc subagent inference subtask (e.g. from Workspace Chat's `delegate_subtasks`
    /// tool) across idle connected devices using the same per-worker slot reservation, role-aware
    /// ranking, and `<500ms` preemption handoff as Autonomous Coding Goals.
    pub async fn execute_ad_hoc_subtask(
        &self,
        role: AgentRole,
        title: &str,
        system_prompt: String,
        user_prompt: String,
    ) -> Result<WorkerCompletionPayload> {
        self.execute_ad_hoc_subtask_with_preference(role, title, system_prompt, user_prompt, false)
            .await
    }

    pub(super) async fn execute_ad_hoc_subtask_with_preference(
        &self,
        role: AgentRole,
        title: &str,
        system_prompt: String,
        user_prompt: String,
        prefer_remote_workers: bool,
    ) -> Result<WorkerCompletionPayload> {
        let (local_conductor_id, _local_conductor_name) = self.mesh_port.local_node_identity()?;
        let mut excluded: Vec<NodeId> = Vec::new();
        let task_id = Uuid::new_v4();
        let max_wait_rounds = if prefer_remote_workers {
            20
        } else {
            MAX_WORKER_HANDOFFS_PER_TASK
        };

        for _wait_round in 0..=max_wait_rounds {
            let mut waited_for_busy_remote = false;
            if role != AgentRole::Conductor {
                for _attempt in 0..MAX_WORKER_HANDOFFS_PER_TASK {
                    let candidates = self
                        .mesh_port
                        .list_worker_candidates()
                        .await
                        .unwrap_or_default();
                    let remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| c.manifest.node_id != local_conductor_id)
                        .collect();

                    let Some((worker_id, _slot_guard)) =
                        self.try_reserve_best_worker(role, &remote_candidates, &excluded, None)
                    else {
                        if prefer_remote_workers
                            && self.has_busy_eligible_remote_worker(
                                role,
                                &remote_candidates,
                                &excluded,
                            )
                        {
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(30),
                                self.slot_released.notified(),
                            )
                            .await;
                            waited_for_busy_remote = true;
                        }
                        break;
                    };

                    let lease_id = Uuid::new_v4();
                    let step_res = self
                        .mesh_port
                        .execute_on_remote_worker(
                            worker_id.clone(),
                            task_id,
                            lease_id,
                            system_prompt.clone(),
                            user_prompt.clone(),
                        )
                        .await;

                    match step_res {
                        Ok(WorkerSubtaskStep::Completed(done))
                            if is_empty_worker_completion(&done) =>
                        {
                            warn!(
                                task = %title,
                                worker = %worker_id,
                                "ad-hoc subagent returned empty output; failing over"
                            );
                            excluded.push(worker_id);
                        }
                        Ok(WorkerSubtaskStep::Completed(done)) => return Ok(done),
                        Ok(WorkerSubtaskStep::Yielded(ev)) => {
                            info!(
                                task = %title,
                                worker = %worker_id,
                                reason = ?ev.reason,
                                "ad-hoc subagent yielded; failing over to next eligible device"
                            );
                            excluded.push(worker_id);
                        }
                        Err(err) => {
                            warn!(
                                task = %title,
                                worker = %worker_id,
                                error = %err,
                                "ad-hoc subagent failed; failing over"
                            );
                            excluded.push(worker_id);
                        }
                    }
                }
            }
            if waited_for_busy_remote {
                continue;
            }

            match self
                .mesh_port
                .execute_on_local_conductor(system_prompt.clone(), user_prompt.clone())
                .await
            {
                Ok(done) => return Ok(done),
                Err(local_err) => {
                    // If other non-excluded remote devices are currently computing their own tasks,
                    // wait for a slot to free up and hand off to them instead of failing the wave!
                    let candidates = self
                        .mesh_port
                        .list_worker_candidates()
                        .await
                        .unwrap_or_default();
                    let remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| c.manifest.node_id != local_conductor_id)
                        .collect();
                    if role != AgentRole::Conductor
                        && self.has_busy_eligible_remote_worker(role, &remote_candidates, &excluded)
                    {
                        info!(
                            task = %title,
                            error = %local_err,
                            "local conductor fallback unavailable while sibling workers are busy; waiting for next free worker slot"
                        );
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(30),
                            self.slot_released.notified(),
                        )
                        .await;
                        continue;
                    }
                    return Err(local_err);
                }
            }
        }

        self.mesh_port
            .execute_on_local_conductor(system_prompt, user_prompt)
            .await
    }

    /// Executes a single structured inference turn for an ad-hoc delegated subagent with sticky
    /// worker KV-cache affinity, `<500ms` preemption handoff, and busy-worker slot waiting.
    /// When `allow_failover` is `false` (i.e. after a scoped write has already mutated disk),
    /// a yield or error returns immediately instead of blindly retrying on another peer.
    #[allow(clippy::too_many_arguments)]
    async fn execute_ad_hoc_turn(
        &self,
        task_id: Uuid,
        role: AgentRole,
        title: &str,
        turn_index: usize,
        max_turns: usize,
        prior_tokens: u32,
        messages: &mut [AgentChatMessage],
        openai_tools: Vec<serde_json::Value>,
        turn0_attachments: Option<(&str, &[SubagentAttachedFile])>,
        local_context_length: Option<u32>,
        allow_failover: bool,
        prefer_remote_workers: bool,
        single_shot: Option<bool>,
        progress: Option<&SubagentProgressCtx>,
        routing_notes: &mut Vec<String>,
        turn_history: &mut Vec<String>,
        attachment_summary: &mut Vec<String>,
        yielded_partial_output: &mut Option<String>,
    ) -> Result<WorkerCompletionPayload> {
        let turn_num = turn_index + 1;
        let (local_conductor_id, local_conductor_name) = self.mesh_port.local_node_identity()?;
        let mut excluded: Vec<NodeId> = Vec::new();
        let mut yield_handoff_checkpoint: Option<String> = None;
        let use_structured = !openai_tools.is_empty() || messages.len() > 2;
        let estimated_prompt_tokens = estimate_messages_tokens(messages, &openai_tools);
        let max_wait_rounds = if !allow_failover {
            0
        } else if prefer_remote_workers {
            20
        } else {
            MAX_WORKER_HANDOFFS_PER_TASK
        };

        for _wait_round in 0..=max_wait_rounds {
            let mut waited_for_busy_remote = false;
            let preferred_worker = self
                .task_worker_affinity
                .read()
                .ok()
                .and_then(|m| m.get(&task_id).cloned());
            // Keep multi-turn subagents that already started on the local Conductor sticky on the
            // local Conductor so we reuse its KV cache and never migrate large-context tool
            // histories onto a smaller remote worker (e.g. an 8K Android phone).
            let pinned_to_local =
                preferred_worker.as_ref() == Some(&local_conductor_id) && messages.len() > 2;

            if role != AgentRole::Conductor && !pinned_to_local {
                let max_attempts = if allow_failover {
                    MAX_WORKER_HANDOFFS_PER_TASK
                } else {
                    1
                };
                for _attempt in 0..max_attempts {
                    let candidates = self
                        .mesh_port
                        .list_worker_candidates()
                        .await
                        .unwrap_or_default();
                    let all_remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| c.manifest.node_id != local_conductor_id)
                        .collect();
                    let mut remote_candidates: Vec<ElectionCandidate> = Vec::new();
                    for c in all_remote_candidates {
                        let cand_est_tokens = estimated_prompt_tokens_for_candidate(
                            messages,
                            &openai_tools,
                            turn0_attachments,
                            estimated_prompt_tokens,
                            &c,
                            role,
                            single_shot,
                        );
                        if remote_candidate_fits_prompt(&c, cand_est_tokens) {
                            remote_candidates.push(c);
                        } else if !excluded.contains(&c.manifest.node_id) {
                            let note = format!(
                                "{} skipped (prompt ~{} tok exceeds {} ctx)",
                                c.manifest.display_name,
                                cand_est_tokens,
                                c.manifest.compute.context_length
                            );
                            if !routing_notes.contains(&note) {
                                routing_notes.push(note);
                            }
                        }
                    }

                    let preferred_worker = self
                        .task_worker_affinity
                        .read()
                        .ok()
                        .and_then(|m| m.get(&task_id).cloned());

                    let Some((worker_id, _slot_guard)) = self.try_reserve_best_worker(
                        role,
                        &remote_candidates,
                        &excluded,
                        preferred_worker.as_ref(),
                    ) else {
                        if prefer_remote_workers
                            && allow_failover
                            && self.has_busy_eligible_remote_worker(
                                role,
                                &remote_candidates,
                                &excluded,
                            )
                        {
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(30),
                                self.slot_released.notified(),
                            )
                            .await;
                            waited_for_busy_remote = true;
                            break;
                        }
                        if excluded.is_empty() && !remote_candidates.is_empty() {
                            for note in self
                                .describe_ineligible_remote_workers(&remote_candidates, &excluded)
                            {
                                if !routing_notes.contains(&note) {
                                    routing_notes.push(note);
                                }
                            }
                        }
                        break;
                    };

                    let selected_cand = remote_candidates
                        .iter()
                        .find(|c| c.manifest.node_id == worker_id);
                    let worker_name = selected_cand
                        .map(|c| c.manifest.display_name.clone())
                        .unwrap_or_else(|| worker_id.to_string());
                    let worker_model =
                        selected_cand.and_then(|c| c.manifest.compute.loaded_model.clone());
                    let worker_ctx = selected_cand
                        .map(|c| c.manifest.compute.context_length)
                        .filter(|&ctx| ctx > 0);
                    if let Some(p) = progress {
                        p.emit_running(
                            &worker_name,
                            worker_model.clone(),
                            turn_num,
                            max_turns,
                            (prior_tokens > 0).then_some(prior_tokens),
                        );
                    }

                    let (mut dispatch_msgs, rendered_user_prompt) =
                        build_turn_messages_for_worker_ctx(messages, turn0_attachments, worker_ctx);
                    if let Some(ref checkpoint) = yield_handoff_checkpoint {
                        append_handoff_checkpoint(&mut dispatch_msgs, checkpoint);
                    }

                    // For read-only Researcher subtasks on small/edge peers whose attached target
                    // files fit completely without truncation (or when `single_shot: true` is
                    // explicitly requested), omit the 5 workspace tool schemas and use an
                    // invariant single-shot system prompt to save ~500-700 prefill tokens and
                    // preserve 100% KV-cache prefix reuse across sibling chunks.
                    let all_complete = rendered_user_prompt
                        .as_ref()
                        .is_some_and(|r| r.all_attachments_complete);
                    let is_small_edge = selected_cand.is_some_and(is_small_edge_candidate);
                    let omit_tools_single_shot = role == AgentRole::Researcher
                        && turn_index == 0
                        && (single_shot == Some(true)
                            || (single_shot.is_none() && is_small_edge && all_complete));
                    let dispatch_tools = if omit_tools_single_shot {
                        if let Some(sys_msg) =
                            dispatch_msgs.first_mut().filter(|m| m.role == "system")
                        {
                            sys_msg.content =
                                Some(SINGLE_SHOT_RESEARCHER_SYSTEM_PROMPT.to_string());
                        }
                        Vec::new()
                    } else {
                        openai_tools.clone()
                    };

                    let token_progress_cb: Option<Arc<dyn Fn(u32) + Send + Sync>> =
                        progress.map(|p| {
                            let ctx = p.clone();
                            let w_name = worker_name.clone();
                            let w_model = worker_model.clone();
                            Arc::new(move |turn_toks: u32| {
                                ctx.emit_token_progress(
                                    &w_name,
                                    w_model.clone(),
                                    turn_num,
                                    max_turns,
                                    prior_tokens.saturating_add(turn_toks),
                                );
                            }) as Arc<dyn Fn(u32) + Send + Sync>
                        });

                    let lease_id = Uuid::new_v4();
                    let step_res = if use_structured && !omit_tools_single_shot {
                        self.mesh_port
                            .execute_on_remote_worker_with_tools_streaming(
                                worker_id.clone(),
                                task_id,
                                lease_id,
                                dispatch_msgs,
                                dispatch_tools,
                                token_progress_cb,
                            )
                            .await
                    } else if omit_tools_single_shot {
                        self.mesh_port
                            .execute_on_remote_worker_with_tools_streaming(
                                worker_id.clone(),
                                task_id,
                                lease_id,
                                dispatch_msgs,
                                Vec::new(),
                                token_progress_cb,
                            )
                            .await
                    } else {
                        let (flat_sys, flat_user) = flatten_agent_messages(&dispatch_msgs);
                        self.mesh_port
                            .execute_on_remote_worker(
                                worker_id.clone(),
                                task_id,
                                lease_id,
                                flat_sys,
                                flat_user,
                            )
                            .await
                    };

                    match step_res {
                        Ok(WorkerSubtaskStep::Completed(done))
                            if is_empty_worker_completion(&done) =>
                        {
                            warn!(
                                task = %title,
                                worker = %worker_id,
                                allow_failover,
                                "ad-hoc tool subagent returned empty output"
                            );
                            let note = format!("{worker_name} returned empty output");
                            if !routing_notes.contains(&note) {
                                routing_notes.push(note);
                            }
                            turn_history.push(format!(
                                "Turn {turn_num}: {worker_name} returned empty output"
                            ));
                            if let Some(p) = progress {
                                p.emit_failover(
                                    &worker_name,
                                    "returned empty output".into(),
                                    turn_num,
                                    max_turns,
                                );
                            }
                            if let Ok(mut aff) = self.task_worker_affinity.write() {
                                aff.remove(&task_id);
                            }
                            if !allow_failover {
                                return Err(SymphonyError::Inference(format!(
                                    "worker '{}' returned empty output after modifying files; halting failover to avoid duplicate edits",
                                    worker_name
                                )));
                            }
                            excluded.push(worker_id);
                        }
                        Ok(WorkerSubtaskStep::Completed(done)) => {
                            if let Some(rendered) = rendered_user_prompt {
                                if let Some(user_msg) = messages.get_mut(1) {
                                    user_msg.content = Some(rendered.prompt);
                                }
                                *attachment_summary = rendered.attachment_summaries;
                            }
                            if let Ok(mut aff) = self.task_worker_affinity.write() {
                                aff.insert(task_id, worker_id);
                            }
                            return Ok(done);
                        }
                        Ok(WorkerSubtaskStep::Yielded(ev)) => {
                            info!(
                                task = %title,
                                worker = %worker_id,
                                reason = ?ev.reason,
                                generated_tokens = ev.generated_tokens,
                                has_partial_output = ev.partial_output.as_ref().is_some_and(|s| !s.trim().is_empty()),
                                turn = turn_num,
                                allow_failover,
                                "ad-hoc tool subagent yielded"
                            );
                            let reason_detail = if ev.generated_tokens > 0 {
                                format!(
                                    "{:?}, {} tok on turn {turn_num}/{max_turns}",
                                    ev.reason, ev.generated_tokens
                                )
                            } else {
                                format!("{:?} on turn {turn_num}/{max_turns}", ev.reason)
                            };
                            let note = format!("{worker_name} yielded ({reason_detail})");
                            if !routing_notes.contains(&note) {
                                routing_notes.push(note);
                            }
                            turn_history.push(format!(
                                "Turn {turn_num}: {worker_name} yielded ({:?}, {} tok)",
                                ev.reason, ev.generated_tokens
                            ));
                            if let Some(excerpt) = ev
                                .partial_output
                                .as_deref()
                                .and_then(|s| clean_yield_partial_excerpt(s, 1_200))
                            {
                                *yielded_partial_output = Some(format!(
                                    "{worker_name} (turn {turn_num}/{max_turns}, {:?}, {} tok): {excerpt}",
                                    ev.reason, ev.generated_tokens
                                ));
                                yield_handoff_checkpoint = Some(format!(
                                    "[Handoff Context: Prior worker '{worker_name}' yielded ({:?}) after {} tok on turn {turn_num}/{max_turns}. Partial draft before yield (verify and complete rather than restarting blind):\n{excerpt}]",
                                    ev.reason, ev.generated_tokens
                                ));
                            }
                            if let Some(p) = progress {
                                p.emit_yielded(
                                    &worker_name,
                                    reason_detail,
                                    turn_num,
                                    max_turns,
                                    Some(prior_tokens.saturating_add(ev.generated_tokens)),
                                );
                            }
                            if !allow_failover {
                                return Err(SymphonyError::Orchestration(format!(
                                    "worker '{}' yielded ({:?}) after modifying files; halting failover to avoid duplicate edits",
                                    worker_name, ev.reason
                                )));
                            }
                            excluded.push(worker_id);
                        }
                        Err(err) => {
                            warn!(
                                task = %title,
                                worker = %worker_id,
                                error = %err,
                                allow_failover,
                                "ad-hoc tool subagent failed"
                            );
                            let note = format!("{worker_name} failed ({err})");
                            if !routing_notes.contains(&note) {
                                routing_notes.push(note);
                            }
                            turn_history
                                .push(format!("Turn {turn_num}: {worker_name} failed ({err})"));
                            if let Some(p) = progress {
                                p.emit_failover(&worker_name, err.to_string(), turn_num, max_turns);
                            }
                            if !allow_failover {
                                return Err(err);
                            }
                            excluded.push(worker_id);
                        }
                    }
                }
            }
            if waited_for_busy_remote {
                continue;
            }

            if let Some(p) = progress {
                p.emit_running(
                    &local_conductor_name,
                    None,
                    turn_num,
                    max_turns,
                    (prior_tokens > 0).then_some(prior_tokens),
                );
            }
            let (mut local_dispatch_msgs, rendered_local_prompt) =
                build_turn_messages_for_worker_ctx(
                    messages,
                    turn0_attachments,
                    local_context_length,
                );
            if let Some(ref checkpoint) = yield_handoff_checkpoint {
                append_handoff_checkpoint(&mut local_dispatch_msgs, checkpoint);
            }
            let local_res = if use_structured {
                self.mesh_port
                    .execute_on_local_conductor_with_tools(
                        local_dispatch_msgs,
                        openai_tools.clone(),
                    )
                    .await
            } else {
                let (flat_sys, flat_user) = flatten_agent_messages(&local_dispatch_msgs);
                self.mesh_port
                    .execute_on_local_conductor(flat_sys, flat_user)
                    .await
            };

            match local_res {
                Ok(done) => {
                    if let Some(rendered) = rendered_local_prompt {
                        if let Some(user_msg) = messages.get_mut(1) {
                            user_msg.content = Some(rendered.prompt);
                        }
                        *attachment_summary = rendered.attachment_summaries;
                    }
                    if let Ok(mut aff) = self.task_worker_affinity.write() {
                        aff.insert(task_id, local_conductor_id.clone());
                    }
                    return Ok(done);
                }
                Err(local_err) => {
                    if !allow_failover {
                        return Err(local_err);
                    }
                    if pinned_to_local {
                        if let Ok(mut aff) = self.task_worker_affinity.write() {
                            aff.remove(&task_id);
                        }
                    }
                    let candidates = self
                        .mesh_port
                        .list_worker_candidates()
                        .await
                        .unwrap_or_default();
                    let remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| {
                            if c.manifest.node_id == local_conductor_id {
                                return false;
                            }
                            let cand_est_tokens = estimated_prompt_tokens_for_candidate(
                                messages,
                                &openai_tools,
                                turn0_attachments,
                                estimated_prompt_tokens,
                                c,
                                role,
                                single_shot,
                            );
                            remote_candidate_fits_prompt(c, cand_est_tokens)
                        })
                        .collect();
                    if role != AgentRole::Conductor
                        && self.has_busy_eligible_remote_worker(role, &remote_candidates, &excluded)
                    {
                        info!(
                            task = %title,
                            error = %local_err,
                            "local conductor fallback unavailable while sibling workers are busy; waiting for next free worker slot"
                        );
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(30),
                            self.slot_released.notified(),
                        )
                        .await;
                        continue;
                    }
                    return Err(local_err);
                }
            }
        }

        let (mut final_dispatch_msgs, rendered_final_prompt) =
            build_turn_messages_for_worker_ctx(messages, turn0_attachments, local_context_length);
        if let Some(ref checkpoint) = yield_handoff_checkpoint {
            append_handoff_checkpoint(&mut final_dispatch_msgs, checkpoint);
        }
        let final_res = if use_structured {
            self.mesh_port
                .execute_on_local_conductor_with_tools(final_dispatch_msgs, openai_tools)
                .await
        } else {
            let (flat_sys, flat_user) = flatten_agent_messages(&final_dispatch_msgs);
            self.mesh_port
                .execute_on_local_conductor(flat_sys, flat_user)
                .await
        };
        if final_res.is_ok() {
            if let Some(rendered) = rendered_final_prompt {
                if let Some(user_msg) = messages.get_mut(1) {
                    user_msg.content = Some(rendered.prompt);
                }
                *attachment_summary = rendered.attachment_summaries;
            }
        }
        final_res
    }

    /// Executes an ad-hoc delegated subagent with a bounded workspace tool loop:
    /// - Always exposes read-only tools (`read_file`, `grep_search`, `list_dir`, `find_files`, `symbol_outline`).
    /// - When `allow_writes` is true and `role == AgentRole::Coder` with non-empty `owned_target_files`,
    ///   also exposes `edit_file` and `write_file` strictly confined to `owned_target_files`,
    ///   serialized via `exec_port` (wrapped in `WorktreeWriteLockExecPort`), and halts blind
    ///   preemption failover after any write occurs.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn execute_ad_hoc_subtask_with_tools(
        &self,
        role: AgentRole,
        title: &str,
        system_prompt: String,
        user_prompt: String,
        base_user_prompt: Option<String>,
        attached_files: Vec<SubagentAttachedFile>,
        local_context_length: Option<u32>,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        exec_port: Arc<dyn WorkspaceExecPort>,
        allow_writes: bool,
        owned_target_files: Vec<String>,
        prefer_remote_workers: bool,
        single_shot: Option<bool>,
        progress: Option<&SubagentProgressCtx>,
    ) -> Result<AdHocSubtaskOutcome> {
        let task_id = Uuid::new_v4();
        let owned_set: HashSet<String> = owned_target_files
            .iter()
            .filter_map(|p| normalize_rel_path(p))
            .collect();
        let writes_enabled = allow_writes && role == AgentRole::Coder && !owned_set.is_empty();

        let registry = ToolRegistry::with_builtins();
        let tool_defs: Vec<_> = registry
            .tools_for_filter(&symphony_skills::ToolFilter {
                role: Some(if writes_enabled {
                    AgentRole::Coder
                } else {
                    AgentRole::Researcher
                }),
                read_only: !writes_enabled,
                allow_web_tools: false,
                allow_git_push: false,
                allow_delegation: false,
                allowed_permissions: None,
                preferred_tools: None,
            })
            .into_iter()
            .filter(|t| {
                SUBAGENT_READ_ONLY_TOOLS.contains(&t.name.as_str())
                    || (writes_enabled && SUBAGENT_SCOPED_WRITE_TOOLS.contains(&t.name.as_str()))
            })
            .collect();
        let openai_tools = ToolRegistry::to_openai_tools_json(&tool_defs);

        let mut messages = vec![
            AgentChatMessage::system(system_prompt),
            AgentChatMessage::user(user_prompt),
        ];

        let mut total_tokens: u32 = 0;
        let mut last_payload: Option<WorkerCompletionPayload> = None;
        let mut mutated_files: Vec<String> = Vec::new();
        let mut routing_notes: Vec<String> = Vec::new();
        let mut turn_history: Vec<String> = Vec::new();
        let mut attachment_summary: Vec<String> = Vec::new();
        let mut yielded_partial_output: Option<String> = None;

        let max_turns = if single_shot == Some(true) && role == AgentRole::Researcher {
            1
        } else {
            MAX_SUBAGENT_TOOL_TURNS
        };
        for turn in 0..max_turns {
            let turn_num = turn + 1;
            let is_final_turn = turn_num >= max_turns;
            let turn_tools =
                if is_final_turn || (single_shot == Some(true) && role == AgentRole::Researcher) {
                    Vec::new()
                } else {
                    openai_tools.clone()
                };
            let turn0_attachments = if turn == 0 && !attached_files.is_empty() {
                base_user_prompt
                    .as_deref()
                    .map(|base| (base, attached_files.as_slice()))
            } else {
                None
            };

            let allow_failover = mutated_files.is_empty();
            let completion = self
                .execute_ad_hoc_turn(
                    task_id,
                    role,
                    title,
                    turn,
                    max_turns,
                    total_tokens,
                    &mut messages,
                    turn_tools,
                    turn0_attachments,
                    local_context_length,
                    allow_failover,
                    prefer_remote_workers,
                    single_shot,
                    progress,
                    &mut routing_notes,
                    &mut turn_history,
                    &mut attachment_summary,
                    &mut yielded_partial_output,
                )
                .await;

            let completion = match completion {
                Ok(c) => c,
                Err(err) => {
                    if let Ok(mut aff) = self.task_worker_affinity.write() {
                        aff.remove(&task_id);
                    }
                    if !mutated_files.is_empty() {
                        let base = last_payload.unwrap_or_else(|| WorkerCompletionPayload {
                            content: String::new(),
                            tokens_generated: total_tokens,
                            tok_per_sec: 0.0,
                            model_id: "unknown".into(),
                            responder_node_id: NodeId::new("node_unknown")
                                .unwrap_or_else(|_| NodeId::new("node_fallback").unwrap()),
                            responder_display_name: "interrupted".into(),
                            tool_calls: Vec::new(),
                            prompt_tokens: None,
                            prefill_ms: None,
                            truncated: false,
                        });
                        return Ok(AdHocSubtaskOutcome {
                            payload: WorkerCompletionPayload {
                                content: format!(
                                    "[Subagent interrupted after modifying: {}. Failover was halted to avoid duplicate writes: {err}]",
                                    mutated_files.join(", ")
                                ),
                                tokens_generated: total_tokens,
                                ..base
                            },
                            modified_files: mutated_files,
                            routing_notes,
                            turn_history,
                            attachment_summary,
                            yielded_partial_output,
                        });
                    }
                    return Err(err);
                }
            };

            total_tokens = total_tokens.saturating_add(completion.tokens_generated);
            let mut tool_calls = completion.tool_calls.clone();
            if tool_calls.is_empty() && !is_final_turn {
                tool_calls = parse_xml_tool_calls(&completion.content);
            }

            if tool_calls.is_empty() || is_final_turn {
                turn_history.push(format!(
                    "Turn {turn_num}: {} ({}, {}) -> final response",
                    completion.responder_display_name,
                    completion.model_id,
                    format_turn_trace_metrics(&completion),
                ));
                if let Ok(mut aff) = self.task_worker_affinity.write() {
                    aff.remove(&task_id);
                }
                return Ok(AdHocSubtaskOutcome {
                    payload: WorkerCompletionPayload {
                        tokens_generated: total_tokens,
                        ..completion
                    },
                    modified_files: mutated_files,
                    routing_notes,
                    turn_history,
                    attachment_summary,
                    yielded_partial_output,
                });
            }

            let capped_calls: Vec<ToolCallRequest> = tool_calls
                .into_iter()
                .take(MAX_SUBAGENT_TOOL_CALLS_PER_TURN)
                .collect();
            let assistant_text =
                (!completion.content.trim().is_empty()).then_some(completion.content.clone());
            let assistant_msg_idx = messages.len();
            messages.push(AgentChatMessage::assistant_with_tool_calls(
                assistant_text,
                &capped_calls,
            ));

            let worker_ctx = self
                .mesh_port
                .list_worker_candidates()
                .await
                .ok()
                .and_then(|cands| {
                    cands
                        .into_iter()
                        .find(|c| c.manifest.node_id == completion.responder_node_id)
                        .map(|c| c.manifest.compute.context_length)
                })
                .filter(|&c| c > 0);
            let base_per_call_cap = match worker_ctx {
                Some(ctx) if ctx <= 8_192 => 4_000,
                Some(ctx) if ctx <= 16_384 => 8_000,
                _ => SUBAGENT_TOOL_RESULT_MAX_CHARS,
            };
            // Compact prior turns' tool outputs (and, on Turn 2+ if still tight, Turn-0 inline
            // attachments) BEFORE sizing the new turn's tool-result budget so paging through a
            // file on an 8K worker doesn't collapse to the 800-char floor.
            if let Some(ctx) = worker_ctx {
                let reserve =
                    ((base_per_call_cap / 3).min(1_000)).saturating_mul(capped_calls.len().min(2));
                trim_subagent_messages_to_budget(
                    &mut messages,
                    &openai_tools,
                    ctx,
                    base_user_prompt.as_deref(),
                    &attachment_summary,
                    reserve,
                );
            }
            let tool_result_max_chars = if let Some(ctx) = worker_ctx {
                let target_prompt_tokens = ((ctx as usize) * 65 / 100)
                    .min((ctx as usize).saturating_sub(1_024))
                    .max((ctx as usize) / 2);
                let used_tokens = estimate_messages_tokens(&messages, &openai_tools);
                let remaining_tokens = target_prompt_tokens.saturating_sub(used_tokens);
                let per_call_budget_chars = (remaining_tokens.saturating_mul(3))
                    .checked_div(capped_calls.len().max(1))
                    .unwrap_or(base_per_call_cap);
                per_call_budget_chars.clamp(800, base_per_call_cap)
            } else {
                base_per_call_cap
            };

            let mut turn_tool_summaries: Vec<String> = Vec::with_capacity(capped_calls.len());
            let mut succeeded_call_ids: HashSet<String> = HashSet::new();
            for call in &capped_calls {
                if let Some(p) = progress {
                    let detail = summarize_subagent_tool_args(&call.name, &call.arguments);
                    p.emit_tool_call(
                        &completion.responder_display_name,
                        Some(completion.model_id.clone()),
                        &call.name,
                        detail,
                        turn_num,
                        MAX_SUBAGENT_TOOL_TURNS,
                        Some(total_tokens),
                    );
                }

                let (canon_name, canon_args) =
                    symphony_skills::normalize_legacy_tool_call(&call.name, &call.arguments);
                let is_file_read = canon_name == "file"
                    && canon_args.get("action").and_then(|v| v.as_str()) == Some("read");
                let is_file_write = canon_name == "file"
                    && matches!(
                        canon_args.get("action").and_then(|v| v.as_str()),
                        Some("edit" | "write")
                    );
                let is_git_read = canon_name == "git"
                    && matches!(
                        canon_args.get("action").and_then(|v| v.as_str()),
                        Some("status" | "diff" | "show" | "log" | "blame")
                    );
                let is_read_only = is_file_read
                    || is_git_read
                    || matches!(
                        canon_name.as_str(),
                        "grep_search" | "list_dir" | "find_files"
                    );
                let is_scoped_write = writes_enabled && is_file_write;

                let mut clipped_by_ctx = false;
                let mut tool_errored = false;
                let tool_output = if let Some(err_msg) = call.malformed_args_error() {
                    tool_errored = true;
                    format!("ERROR: {err_msg}")
                } else if is_read_only {
                    match exec_port
                        .execute_tool(
                            workspace.clone(),
                            worktree_path.clone(),
                            canon_name.clone(),
                            canon_args.clone(),
                        )
                        .await
                    {
                        Ok(out) if out.success => {
                            if out.output.chars().count() > tool_result_max_chars {
                                clipped_by_ctx = true;
                                let (clipped, _) =
                                    clip_chars_at_line_boundary(&out.output, tool_result_max_chars);
                                if is_file_read {
                                    if let Some((_, delivered_end, total)) =
                                        parse_read_file_delivered_range(&clipped)
                                    {
                                        if delivered_end < total {
                                            let chunk =
                                                suggested_read_chunk_lines_for_ctx(worker_ctx);
                                            let next_start = delivered_end.saturating_add(1);
                                            let next_end = next_start
                                                .saturating_add(chunk.saturating_sub(1))
                                                .min(total);
                                            format!(
                                                "{clipped}\n...[truncated at line {delivered_end} of {total} to fit subagent context; call `file` with `action=\"read\"`, `start_line={next_start}`, `end_line={next_end}` to continue]"
                                            )
                                        } else {
                                            format!(
                                                "{clipped}\n...[truncated to fit subagent context]"
                                            )
                                        }
                                    } else {
                                        format!("{clipped}\n...[truncated to fit subagent context]")
                                    }
                                } else {
                                    format!("{clipped}\n...[truncated to fit subagent context]")
                                }
                            } else {
                                out.output
                            }
                        }
                        Ok(out) => {
                            tool_errored = true;
                            format!("ERROR: {}", out.output)
                        }
                        Err(err) => {
                            tool_errored = true;
                            format!("ERROR: {err}")
                        }
                    }
                } else if is_scoped_write {
                    let raw_path = canon_args
                        .get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    match normalize_rel_path(raw_path) {
                        Some(norm_path) if owned_set.contains(&norm_path) => {
                            match exec_port
                                .execute_tool(
                                    workspace.clone(),
                                    worktree_path.clone(),
                                    canon_name.clone(),
                                    canon_args.clone(),
                                )
                                .await
                            {
                                Ok(out) if out.success => {
                                    if out.modified_files.is_empty() {
                                        if !mutated_files.contains(&norm_path) {
                                            mutated_files.push(norm_path);
                                        }
                                    } else {
                                        for f in &out.modified_files {
                                            if !mutated_files.contains(f) {
                                                mutated_files.push(f.clone());
                                            }
                                        }
                                    }
                                    out.output
                                }
                                Ok(out) => {
                                    tool_errored = true;
                                    format!("ERROR: {}", out.output)
                                }
                                Err(err) => {
                                    tool_errored = true;
                                    format!("ERROR: {err}")
                                }
                            }
                        }
                        _ => {
                            tool_errored = true;
                            format!(
                                "ERROR: write tool '{}' on '{}' is outside this subagent's owned target_files: [{}].",
                                call.name,
                                raw_path,
                                owned_target_files.join(", ")
                            )
                        }
                    }
                } else {
                    tool_errored = true;
                    format!(
                        "ERROR: tool '{}' is not permitted for delegated {} subagents.",
                        call.name,
                        if writes_enabled { "coder" } else { "read-only" }
                    )
                };

                let call_trace = if is_file_read && !tool_errored {
                    let path_arg = canon_args
                        .get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if let Some((start, delivered_end, total)) =
                        parse_read_file_delivered_range(&tool_output)
                    {
                        let suffix = if clipped_by_ctx { " [truncated]" } else { "" };
                        format!("file(read {path_arg}:{start}-{delivered_end}/{total}{suffix})")
                    } else {
                        let d = summarize_subagent_tool_args(&call.name, &call.arguments);
                        let suffix = if clipped_by_ctx { " [truncated]" } else { "" };
                        format!("file(read {d}{suffix})")
                    }
                } else {
                    let d = summarize_subagent_tool_args(&call.name, &call.arguments);
                    let suffix = if tool_errored {
                        " [error]"
                    } else if clipped_by_ctx {
                        " [truncated]"
                    } else {
                        ""
                    };
                    if d.is_empty() {
                        format!("{}{suffix}", call.name)
                    } else {
                        format!("{}({d}){suffix}", call.name)
                    }
                };
                turn_tool_summaries.push(call_trace);

                if !tool_errored {
                    succeeded_call_ids.insert(call.id.clone());
                }
                messages.push(AgentChatMessage::tool_result(call.id.clone(), tool_output));
            }

            if let Some(assistant_msg) = messages.get_mut(assistant_msg_idx) {
                precompact_succeeded_tool_call_arguments(assistant_msg, &succeeded_call_ids);
            }

            turn_history.push(format!(
                "Turn {turn_num}: {} ({}, {}) -> {}",
                completion.responder_display_name,
                completion.model_id,
                format_turn_trace_metrics(&completion),
                turn_tool_summaries.join(", "),
            ));

            if let Some(ctx) = worker_ctx {
                trim_subagent_messages_to_budget(
                    &mut messages,
                    &openai_tools,
                    ctx,
                    base_user_prompt.as_deref(),
                    &attachment_summary,
                    0,
                );
            }

            if turn + 2 >= MAX_SUBAGENT_TOOL_TURNS {
                messages.push(AgentChatMessage::user(
                    "Tool budget reached. Provide your concise final answer now summarizing everything you inspected and modified.",
                ));
            }

            last_payload = Some(completion);
        }

        if let Ok(mut aff) = self.task_worker_affinity.write() {
            aff.remove(&task_id);
        }

        last_payload
            .map(|payload| AdHocSubtaskOutcome {
                payload,
                modified_files: mutated_files,
                routing_notes,
                turn_history,
                attachment_summary,
                yielded_partial_output,
            })
            .ok_or_else(|| {
                SymphonyError::Orchestration(format!(
                    "delegated subagent '{title}' completed without producing a response"
                ))
            })
    }

    /// Schedules a single-turn inference `TaskNode` across eligible idle LAN workers.
    pub(super) async fn execute_scheduled_inference_task(
        &self,
        goal: &Goal,
        task: &TaskNode,
        system_prompt: String,
        user_prompt: String,
    ) -> Result<WorkerCompletionPayload> {
        let messages = vec![
            AgentChatMessage::system(system_prompt),
            AgentChatMessage::user(user_prompt),
        ];
        self.execute_scheduled_inference_turn(goal, task, messages, Vec::new())
            .await
    }

    /// Schedules a structured multi-turn, tool-aware inference turn for `task` across eligible idle
    /// LAN workers with per-worker slot reservation, sticky KV-cache affinity, SQLite `TaskLease` +
    /// `TaskRun` tracking, and `<500ms` fast-yield preemption handoff (`PLAN.md` §5 & §6.2).
    pub(super) async fn execute_scheduled_inference_turn(
        &self,
        goal: &Goal,
        task: &TaskNode,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<serde_json::Value>,
    ) -> Result<WorkerCompletionPayload> {
        let (local_conductor_id, local_conductor_name) = self.mesh_port.local_node_identity()?;
        let mut excluded: Vec<NodeId> = Vec::new();
        let mut yield_handoffs = 0u32;
        let use_structured = !openai_tools.is_empty() || messages.len() > 2;
        let (flat_sys, flat_user) = flatten_agent_messages(&messages);
        let estimated_prompt_tokens = estimate_messages_tokens(&messages, &openai_tools);

        for _wait_round in 0..=MAX_WORKER_HANDOFFS_PER_TASK {
            let preferred_worker = self
                .task_worker_affinity
                .read()
                .ok()
                .and_then(|m| m.get(&task.id).cloned());
            let pinned_to_local =
                preferred_worker.as_ref() == Some(&local_conductor_id) && messages.len() > 2;

            // Conductor planning tasks prefer running directly on the Conductor; Coder & Researcher tasks offload to idle workers first!
            if task.role != AgentRole::Conductor && !pinned_to_local {
                for _attempt in 0..MAX_WORKER_HANDOFFS_PER_TASK {
                    let candidates = self
                        .mesh_port
                        .list_worker_candidates()
                        .await
                        .unwrap_or_default();
                    let remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| {
                            c.manifest.node_id != local_conductor_id
                                && remote_candidate_fits_prompt(c, estimated_prompt_tokens)
                        })
                        .collect();

                    let preferred_worker = self
                        .task_worker_affinity
                        .read()
                        .ok()
                        .and_then(|m| m.get(&task.id).cloned());

                    let Some((worker_id, _slot_guard)) = self.try_reserve_best_worker(
                        task.role,
                        &remote_candidates,
                        &excluded,
                        preferred_worker.as_ref(),
                    ) else {
                        break;
                    };

                    let worker_name = remote_candidates
                        .iter()
                        .find(|c| c.manifest.node_id == worker_id)
                        .map(|c| c.manifest.display_name.clone())
                        .unwrap_or_else(|| worker_id.to_string());
                    let worker_model = remote_candidates
                        .iter()
                        .find(|c| c.manifest.node_id == worker_id)
                        .and_then(|c| c.manifest.compute.loaded_model.clone())
                        .unwrap_or_else(|| "remote-gguf".to_string());

                    let lease = self.store.acquire_task_lease(
                        task.id,
                        &worker_id,
                        DEFAULT_LEASE_TTL_SECS,
                    )?;
                    let run = self.store.record_run_start(
                        task.id,
                        lease.id,
                        &worker_id,
                        &worker_model,
                    )?;

                    self.register_active_delegation(ActiveDelegationView {
                        goal_id: goal.id,
                        goal_title: goal.title.clone(),
                        task_id: task.id,
                        task_title: task.title.clone(),
                        role: task.role,
                        worker_node_id: worker_id.to_string(),
                        worker_display_name: worker_name.clone(),
                        is_remote_worker: true,
                        yield_handoffs,
                        started_at: Utc::now(),
                    });
                    self.publish_bundle(goal.id).await;

                    let step_res = if use_structured {
                        self.mesh_port
                            .execute_on_remote_worker_with_tools(
                                worker_id.clone(),
                                task.id,
                                lease.id,
                                messages.clone(),
                                openai_tools.clone(),
                            )
                            .await
                    } else {
                        self.mesh_port
                            .execute_on_remote_worker(
                                worker_id.clone(),
                                task.id,
                                lease.id,
                                flat_sys.clone(),
                                flat_user.clone(),
                            )
                            .await
                    };

                    self.clear_active_delegation(task.id);

                    match step_res {
                        Ok(WorkerSubtaskStep::Completed(done))
                            if is_empty_worker_completion(&done) =>
                        {
                            if let Ok(mut aff) = self.task_worker_affinity.write() {
                                aff.remove(&task.id);
                            }
                            warn!(
                                goal_id = %goal.id,
                                task_id = %task.id,
                                worker = %worker_id,
                                "remote worker returned empty output; failing over"
                            );
                            let _ = self.store.fail_task_lease(
                                lease.id,
                                Some(run.id),
                                "remote worker returned empty output",
                                true,
                            );
                            excluded.push(worker_id);
                            self.publish_bundle(goal.id).await;
                        }
                        Ok(WorkerSubtaskStep::Completed(done)) => {
                            if let Ok(mut aff) = self.task_worker_affinity.write() {
                                aff.insert(task.id, worker_id.clone());
                            }
                            let has_more_turns = !openai_tools.is_empty()
                                && (!done.tool_calls.is_empty()
                                    || !parse_xml_tool_calls(&done.content).is_empty());
                            if has_more_turns {
                                let _ = self.store.complete_turn_lease_keep_ready(
                                    lease.id,
                                    run.id,
                                    done.tokens_generated,
                                    done.tok_per_sec,
                                    &done.content,
                                )?;
                            } else {
                                let _ = self.store.complete_task_lease(
                                    lease.id,
                                    run.id,
                                    done.tokens_generated,
                                    done.tok_per_sec,
                                    &done.content,
                                )?;
                            }
                            self.store.append_message(
                                goal.id,
                                Some(task.id),
                                MessageRole::Worker,
                                Some(worker_id),
                                format!(
                                    "[{:?}] `{}` completed on **{}** (`{}`, {:.1} tok/s).",
                                    task.role,
                                    task.title,
                                    done.responder_display_name,
                                    done.model_id,
                                    done.tok_per_sec
                                ),
                            )?;
                            self.publish_bundle(goal.id).await;
                            return Ok(done);
                        }
                        Ok(WorkerSubtaskStep::Yielded(ev)) => {
                            yield_handoffs += 1;
                            if let Ok(mut aff) = self.task_worker_affinity.write() {
                                aff.remove(&task.id);
                            }
                            info!(
                                goal_id = %goal.id,
                                task_id = %task.id,
                                worker = %worker_id,
                                reason = ?ev.reason,
                                abort_latency_ms = ev.abort_latency_ms,
                                "worker preempted active DAG task; re-queuing to next eligible node"
                            );
                            let _ = self.store.record_run_yield(
                                run.id,
                                ev.generated_tokens,
                                ev.partial_output.as_deref(),
                                ev.reason,
                            );
                            let _ = self.store.yield_task_lease(lease.id, ev.reason);
                            self.store.append_message(
                                goal.id,
                                Some(task.id),
                                MessageRole::System,
                                Some(worker_id.clone()),
                                format!(
                                    "Worker **{worker_name}** yielded `{}` in {}ms (`{:?}`). Seamlessly re-queuing subtask...",
                                    task.title, ev.abort_latency_ms, ev.reason
                                ),
                            )?;
                            excluded.push(worker_id);
                            self.publish_bundle(goal.id).await;
                        }
                        Err(err) => {
                            if let Ok(mut aff) = self.task_worker_affinity.write() {
                                aff.remove(&task.id);
                            }
                            warn!(
                                goal_id = %goal.id,
                                task_id = %task.id,
                                worker = %worker_id,
                                error = %err,
                                "remote worker task attempt failed; failing over"
                            );
                            let _ = self.store.fail_task_lease(
                                lease.id,
                                Some(run.id),
                                &err.to_string(),
                                true,
                            );
                            excluded.push(worker_id);
                            self.publish_bundle(goal.id).await;
                        }
                    }
                }
            }

            // Fallback (or primary for Conductor role): execute on the Conductor node!
            let lease = self.store.acquire_task_lease(
                task.id,
                &local_conductor_id,
                DEFAULT_LEASE_TTL_SECS,
            )?;
            let run = self.store.record_run_start(
                task.id,
                lease.id,
                &local_conductor_id,
                "conductor-gguf",
            )?;

            self.register_active_delegation(ActiveDelegationView {
                goal_id: goal.id,
                goal_title: goal.title.clone(),
                task_id: task.id,
                task_title: task.title.clone(),
                role: task.role,
                worker_node_id: local_conductor_id.to_string(),
                worker_display_name: local_conductor_name.clone(),
                is_remote_worker: false,
                yield_handoffs,
                started_at: Utc::now(),
            });
            self.publish_bundle(goal.id).await;

            let local_res = if use_structured {
                self.mesh_port
                    .execute_on_local_conductor_with_tools(messages.clone(), openai_tools.clone())
                    .await
            } else {
                self.mesh_port
                    .execute_on_local_conductor(flat_sys.clone(), flat_user.clone())
                    .await
            };

            self.clear_active_delegation(task.id);

            match local_res {
                Ok(done) => {
                    if let Ok(mut aff) = self.task_worker_affinity.write() {
                        aff.insert(task.id, local_conductor_id.clone());
                    }
                    let has_more_turns = !openai_tools.is_empty()
                        && (!done.tool_calls.is_empty()
                            || !parse_xml_tool_calls(&done.content).is_empty());
                    if has_more_turns {
                        let _ = self.store.complete_turn_lease_keep_ready(
                            lease.id,
                            run.id,
                            done.tokens_generated,
                            done.tok_per_sec,
                            &done.content,
                        )?;
                    } else {
                        let _ = self.store.complete_task_lease(
                            lease.id,
                            run.id,
                            done.tokens_generated,
                            done.tok_per_sec,
                            &done.content,
                        )?;
                    }
                    self.store.append_message(
                        goal.id,
                        Some(task.id),
                        if task.role == AgentRole::Conductor {
                            MessageRole::Conductor
                        } else {
                            MessageRole::Worker
                        },
                        Some(local_conductor_id),
                        format!(
                            "[{:?}] `{}` completed on **{}** (`{}`, {:.1} tok/s).",
                            task.role,
                            task.title,
                            done.responder_display_name,
                            done.model_id,
                            done.tok_per_sec
                        ),
                    )?;
                    self.publish_bundle(goal.id).await;
                    return Ok(done);
                }
                Err(err) => {
                    // If sibling compute devices are currently busy on other wave subtasks, requeue
                    // and wait for one of them to release a slot instead of failing the whole goal!
                    let candidates = self
                        .mesh_port
                        .list_worker_candidates()
                        .await
                        .unwrap_or_default();
                    let remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| c.manifest.node_id != local_conductor_id)
                        .collect();
                    if task.role != AgentRole::Conductor
                        && self.has_busy_eligible_remote_worker(
                            task.role,
                            &remote_candidates,
                            &excluded,
                        )
                    {
                        info!(
                            goal_id = %goal.id,
                            task_id = %task.id,
                            error = %err,
                            "local conductor fallback unavailable while sibling workers are busy; waiting for next free worker slot"
                        );
                        let _ = self.store.fail_task_lease(
                            lease.id,
                            Some(run.id),
                            &err.to_string(),
                            true,
                        );
                        self.publish_bundle(goal.id).await;
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(30),
                            self.slot_released.notified(),
                        )
                        .await;
                        continue;
                    }

                    let _ =
                        self.store
                            .fail_task_lease(lease.id, Some(run.id), &err.to_string(), false);
                    self.publish_bundle(goal.id).await;
                    return Err(err);
                }
            }
        }

        Err(SymphonyError::Orchestration(format!(
            "subtask '{}' exhausted all worker handoff retries",
            task.title
        )))
    }
}
