use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use symphony_core::domain::{NodeId, RegisteredWorkspace};
use symphony_core::{Result, SymphonyError};
use symphony_inference::{parse_xml_tool_calls, AgentChatMessage, ToolCallRequest};
use symphony_skills::{load_disabled_tools, ToolRegistry};
use tracing::{info, warn};
use uuid::Uuid;

use crate::agent_loop::{
    clip_chars_at_line_boundary, estimate_messages_tokens, normalize_rel_path,
    parse_read_file_delivered_range, render_subagent_user_prompt_with_summary, strip_think_blocks,
    suggested_read_chunk_lines_for_ctx, SubagentAttachedFile,
};
use crate::{rank_workers_for_subtask_with_load, ElectionCandidate};

use super::{
    delegation::summarize_subagent_tool_args, flatten_agent_messages, OrchestratorEngine,
    SubagentProgressCtx, WorkerCompletionPayload, WorkerSlotGuard, WorkerSubtaskStep,
    WorkspaceExecPort, MAX_SUBAGENT_TOOL_CALLS_PER_TURN, MAX_WORKER_HANDOFFS_PER_TASK,
    SUBAGENT_FALLBACK_PROMPT_TOKEN_CEILING, SUBAGENT_MAX_BACKSTOP_TURNS,
    SUBAGENT_MAX_CONSECUTIVE_DUPLICATE_TURNS, SUBAGENT_MAX_CONSECUTIVE_ERROR_TURNS,
    SUBAGENT_READ_ONLY_TOOLS, SUBAGENT_SCOPED_WRITE_TOOLS, SUBAGENT_TOOL_RESULT_MAX_CHARS,
};

fn format_turn_label(turn_num: usize, max_turns: Option<usize>) -> String {
    match max_turns {
        Some(limit) => format!("turn {turn_num}/{limit}"),
        None => format!("turn {turn_num}"),
    }
}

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

/// Conservative effective context window for a candidate. When `context_length == 0`
/// (unreported/cold peer), edge/low-RAM/small-model peers default to an 8K ceiling rather than
/// unlimited so oversized jobs don't silently land on them.
fn effective_worker_context_length(candidate: &ElectionCandidate) -> u32 {
    let ctx = candidate.manifest.compute.context_length;
    if ctx > 0 {
        return ctx;
    }
    let low_ram = candidate.manifest.compute.free_mem_mb > 0
        && candidate.manifest.compute.free_mem_mb <= 6_144;
    let small_model = candidate.manifest.compute.param_billions > 0
        && candidate.manifest.compute.param_billions <= 7;
    if candidate.platform == symphony_core::domain::PlatformTarget::Android
        || low_ram
        || small_model
    {
        8_192
    } else {
        0
    }
}

/// Estimates the unclipped token size of a subtask (system prompt + base prompt + full raw
/// attached files + tool schemas) before any per-worker attachment clipping.
fn raw_subtask_prompt_tokens(
    messages: &[AgentChatMessage],
    openai_tools: &[serde_json::Value],
    turn0_attachments: Option<(&str, &[SubagentAttachedFile])>,
    default_estimated_tokens: usize,
) -> usize {
    if let Some((base_prompt, files)) = turn0_attachments {
        if !files.is_empty() && messages.len() == 2 {
            let sys_chars = messages[0].content.as_deref().map_or(0, str::len);
            let files_chars: usize = files
                .iter()
                .map(|f| {
                    f.path.len()
                        + f.content.as_deref().map_or(0, str::len)
                        + f.status_note.as_deref().map_or(0, str::len)
                        + 32
                })
                .sum();
            let tool_tokens = if openai_tools.is_empty() {
                0
            } else {
                estimate_messages_tokens(&[], openai_tools)
            };
            let raw_text_tokens = (sys_chars + base_prompt.len() + files_chars) / 4;
            return raw_text_tokens
                .saturating_add(tool_tokens)
                .max(default_estimated_tokens);
        }
    }
    default_estimated_tokens
}

/// Safety gate verifying a remote peer has sufficient context window, RAM headroom, and model
/// tier to run a subtask without destructive clipping or severe throttling.
fn remote_candidate_can_handle_subtask(
    candidate: &ElectionCandidate,
    clipped_prompt_tokens: usize,
    raw_job_tokens: usize,
    allow_writes: bool,
    owned_target_file_count: usize,
) -> std::result::Result<(), String> {
    let effective_ctx = effective_worker_context_length(candidate);
    if effective_ctx > 0 && clipped_prompt_tokens > worker_prompt_token_ceiling(effective_ctx) {
        return Err(format!(
            "{} skipped (prompt ~{} tok exceeds {} ctx)",
            candidate.manifest.display_name, clipped_prompt_tokens, effective_ctx
        ));
    }

    let is_edge = is_small_edge_candidate(candidate);
    if is_edge && effective_ctx > 0 && raw_job_tokens > (effective_ctx as usize).saturating_mul(2) {
        return Err(format!(
            "{} skipped (raw job ~{} tok too large for {} ctx edge worker)",
            candidate.manifest.display_name, raw_job_tokens, effective_ctx
        ));
    }

    let free_mem = candidate.manifest.compute.free_mem_mb;
    if free_mem > 0 {
        let is_cold = candidate.manifest.compute.loaded_model.is_none();
        if is_cold {
            let estimated_model_mb = (candidate.manifest.compute.param_billions as u64)
                .saturating_mul(700)
                .max(2_048);
            if free_mem < estimated_model_mb {
                return Err(format!(
                    "{} skipped (cold peer free RAM {} MB < estimated {} MB required)",
                    candidate.manifest.display_name, free_mem, estimated_model_mb
                ));
            }
        } else if (allow_writes || raw_job_tokens > 12_288) && free_mem < 512 {
            return Err(format!(
                "{} skipped (warm peer free RAM {} MB < 512 MB safety floor)",
                candidate.manifest.display_name, free_mem
            ));
        }
    }

    let tiny_model = candidate.manifest.compute.param_billions > 0
        && candidate.manifest.compute.param_billions < 8;
    if allow_writes
        && (is_edge || tiny_model)
        && (raw_job_tokens > 4_096 || owned_target_file_count > 1)
    {
        return Err(format!(
            "{} skipped (write subtask too heavy for edge/small worker: ~{} tok, {} files)",
            candidate.manifest.display_name, raw_job_tokens, owned_target_file_count
        ));
    }

    Ok(())
}

const SINGLE_SHOT_READ_ONLY_SYSTEM_PROMPT: &str = "You are a Symphony read-only subagent. All required source excerpts are attached directly in the user message; answer in a single concise response without requesting external tools. For every bug, defect, or code claim you report, quote the exact verbatim source line(s) you observed. Never speculate beyond the attached lines. If no genuine defects are found, briefly state the specific checks you verified rather than guessing.";

fn is_small_edge_candidate(candidate: &ElectionCandidate) -> bool {
    let ctx = candidate.manifest.compute.context_length;
    (candidate.platform == symphony_core::domain::PlatformTarget::Android && ctx == 0)
        || (ctx > 0 && ctx <= 12_288)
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
    allow_writes: bool,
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
        let omit_tools = !allow_writes
            && (single_shot == Some(true)
                || (single_shot.is_none() && is_small_edge_candidate(candidate) && all_complete));
        let tools_slice = if omit_tools { &[][..] } else { openai_tools };
        estimate_messages_tokens(&tailored, tools_slice)
    } else {
        default_estimated_tokens
    }
}

impl OrchestratorEngine {
    /// Atomically selects the highest-ranked available remote worker for a subtask that still has
    /// free concurrency capacity (`< max_slots_per_worker`) and reserves a slot via an RAII `WorkerSlotGuard`.
    fn try_reserve_best_worker(
        &self,
        allow_writes: bool,
        remote_candidates: &[ElectionCandidate],
        excluded: &[NodeId],
        preferred_worker: Option<&NodeId>,
        estimated_job_tokens: usize,
    ) -> Option<(NodeId, WorkerSlotGuard)> {
        let mut slots = self.in_flight_slots.lock().ok()?;
        let ranked = crate::rank_workers_for_subtask_with_size(
            allow_writes,
            remote_candidates,
            excluded,
            &slots,
            self.max_slots_per_worker,
            preferred_worker,
            estimated_job_tokens,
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
        allow_writes: bool,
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
        let all_eligible = rank_workers_for_subtask_with_load(
            allow_writes,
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
    /// tool) across idle connected devices using the same per-worker slot reservation, subtask-aware
    /// ranking, and `<500ms` preemption handoff.
    pub async fn execute_ad_hoc_subtask(
        &self,
        allow_writes: bool,
        title: &str,
        system_prompt: String,
        user_prompt: String,
    ) -> Result<WorkerCompletionPayload> {
        self.execute_ad_hoc_subtask_with_preference(
            allow_writes,
            title,
            system_prompt,
            user_prompt,
            false,
            None,
        )
        .await
    }

    pub(super) async fn execute_ad_hoc_subtask_with_preference(
        &self,
        allow_writes: bool,
        title: &str,
        system_prompt: String,
        user_prompt: String,
        prefer_remote_workers: bool,
        thinking_level: Option<symphony_core::domain::ThinkingLevel>,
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
            for _attempt in 0..MAX_WORKER_HANDOFFS_PER_TASK {
                let candidates = self
                    .mesh_port
                    .list_worker_candidates()
                    .await
                    .unwrap_or_default();
                let raw_job_tokens = (system_prompt.len() + user_prompt.len()) / 4;
                let remote_candidates: Vec<ElectionCandidate> = candidates
                    .into_iter()
                    .filter(|c| {
                        c.manifest.node_id != local_conductor_id
                            && remote_candidate_can_handle_subtask(
                                c,
                                raw_job_tokens,
                                raw_job_tokens,
                                allow_writes,
                                0,
                            )
                            .is_ok()
                    })
                    .collect();

                let Some((worker_id, _slot_guard)) = self.try_reserve_best_worker(
                    allow_writes,
                    &remote_candidates,
                    &excluded,
                    None,
                    raw_job_tokens,
                ) else {
                    if prefer_remote_workers
                        && self.has_busy_eligible_remote_worker(
                            allow_writes,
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
                    .execute_on_remote_worker_with_thinking(
                        worker_id.clone(),
                        task_id,
                        lease_id,
                        system_prompt.clone(),
                        user_prompt.clone(),
                        thinking_level,
                    )
                    .await;

                match step_res {
                    Ok(WorkerSubtaskStep::Completed(done)) if is_empty_worker_completion(&done) => {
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
            if waited_for_busy_remote {
                continue;
            }

            match self
                .mesh_port
                .execute_on_local_conductor_with_thinking(
                    system_prompt.clone(),
                    user_prompt.clone(),
                    thinking_level,
                )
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
                    if self.has_busy_eligible_remote_worker(
                        allow_writes,
                        &remote_candidates,
                        &excluded,
                    ) {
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
            .execute_on_local_conductor_with_thinking(system_prompt, user_prompt, thinking_level)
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
        allow_writes: bool,
        owned_target_file_count: usize,
        title: &str,
        turn_index: usize,
        max_turns: Option<usize>,
        prior_tokens: u32,
        messages: &mut [AgentChatMessage],
        openai_tools: Vec<serde_json::Value>,
        turn0_attachments: Option<(&str, &[SubagentAttachedFile])>,
        local_context_length: Option<u32>,
        allow_failover: bool,
        prefer_remote_workers: bool,
        single_shot: Option<bool>,
        thinking_level: Option<symphony_core::domain::ThinkingLevel>,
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
        let raw_job_tokens = raw_subtask_prompt_tokens(
            messages,
            &openai_tools,
            turn0_attachments,
            estimated_prompt_tokens,
        );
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

            if !pinned_to_local {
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
                            allow_writes,
                            single_shot,
                        );
                        match remote_candidate_can_handle_subtask(
                            &c,
                            cand_est_tokens,
                            raw_job_tokens,
                            allow_writes,
                            owned_target_file_count,
                        ) {
                            Ok(()) => remote_candidates.push(c),
                            Err(note) => {
                                if !excluded.contains(&c.manifest.node_id)
                                    && !routing_notes.contains(&note)
                                {
                                    routing_notes.push(note);
                                }
                            }
                        }
                    }

                    let preferred_worker = self
                        .task_worker_affinity
                        .read()
                        .ok()
                        .and_then(|m| m.get(&task_id).cloned());

                    let Some((worker_id, _slot_guard)) = self.try_reserve_best_worker(
                        allow_writes,
                        &remote_candidates,
                        &excluded,
                        preferred_worker.as_ref(),
                        raw_job_tokens,
                    ) else {
                        if prefer_remote_workers
                            && allow_failover
                            && self.has_busy_eligible_remote_worker(
                                allow_writes,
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
                    let omit_tools_single_shot = !allow_writes
                        && turn_index == 0
                        && (single_shot == Some(true)
                            || (single_shot.is_none() && is_small_edge && all_complete));
                    let dispatch_tools = if omit_tools_single_shot {
                        if let Some(sys_msg) =
                            dispatch_msgs.first_mut().filter(|m| m.role == "system")
                        {
                            sys_msg.content = Some(SINGLE_SHOT_READ_ONLY_SYSTEM_PROMPT.to_string());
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
                            .execute_on_remote_worker_with_tools_streaming_with_thinking(
                                worker_id.clone(),
                                task_id,
                                lease_id,
                                dispatch_msgs,
                                dispatch_tools,
                                token_progress_cb,
                                thinking_level,
                            )
                            .await
                    } else if omit_tools_single_shot {
                        self.mesh_port
                            .execute_on_remote_worker_with_tools_streaming_with_thinking(
                                worker_id.clone(),
                                task_id,
                                lease_id,
                                dispatch_msgs,
                                Vec::new(),
                                token_progress_cb,
                                thinking_level,
                            )
                            .await
                    } else {
                        let (flat_sys, flat_user) = flatten_agent_messages(&dispatch_msgs);
                        self.mesh_port
                            .execute_on_remote_worker_with_thinking(
                                worker_id.clone(),
                                task_id,
                                lease_id,
                                flat_sys,
                                flat_user,
                                thinking_level,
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
                            let turn_label = format_turn_label(turn_num, max_turns);
                            let reason_detail = if ev.generated_tokens > 0 {
                                format!(
                                    "{:?}, {} tok on {turn_label}",
                                    ev.reason, ev.generated_tokens
                                )
                            } else {
                                format!("{:?} on {turn_label}", ev.reason)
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
                                    "{worker_name} ({turn_label}, {:?}, {} tok): {excerpt}",
                                    ev.reason, ev.generated_tokens
                                ));
                                yield_handoff_checkpoint = Some(format!(
                                    "[Handoff Context: Prior worker '{worker_name}' yielded ({:?}) after {} tok on {turn_label}. Partial draft before yield (verify and complete rather than restarting blind):\n{excerpt}]",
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
                    .execute_on_local_conductor_with_tools_and_thinking(
                        local_dispatch_msgs,
                        openai_tools.clone(),
                        thinking_level,
                    )
                    .await
            } else {
                let (flat_sys, flat_user) = flatten_agent_messages(&local_dispatch_msgs);
                self.mesh_port
                    .execute_on_local_conductor_with_thinking(flat_sys, flat_user, thinking_level)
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
                                allow_writes,
                                single_shot,
                            );
                            remote_candidate_can_handle_subtask(
                                c,
                                cand_est_tokens,
                                raw_job_tokens,
                                allow_writes,
                                owned_target_file_count,
                            )
                            .is_ok()
                        })
                        .collect();
                    if self.has_busy_eligible_remote_worker(
                        allow_writes,
                        &remote_candidates,
                        &excluded,
                    ) {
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
                .execute_on_local_conductor_with_tools_and_thinking(
                    final_dispatch_msgs,
                    openai_tools,
                    thinking_level,
                )
                .await
        } else {
            let (flat_sys, flat_user) = flatten_agent_messages(&final_dispatch_msgs);
            self.mesh_port
                .execute_on_local_conductor_with_thinking(flat_sys, flat_user, thinking_level)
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
    /// - Always exposes read-only tools (`file`, `files`, `git`).
    /// - When `allow_writes` is true with non-empty `owned_target_files`,
    ///   also exposes `edit_file` and `write_file` strictly confined to `owned_target_files`,
    ///   serialized via `exec_port` (wrapped in `WorktreeWriteLockExecPort`), and halts blind
    ///   preemption failover after any write occurs.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn execute_ad_hoc_subtask_with_tools(
        &self,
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
        thinking_level: Option<symphony_core::domain::ThinkingLevel>,
        progress: Option<&SubagentProgressCtx>,
    ) -> Result<AdHocSubtaskOutcome> {
        let task_id = Uuid::new_v4();
        let owned_set: HashSet<String> = owned_target_files
            .iter()
            .filter_map(|p| normalize_rel_path(p))
            .collect();
        let writes_enabled = allow_writes && !owned_set.is_empty();

        let disabled_tools = self
            .global_skills_dir
            .as_deref()
            .map(load_disabled_tools)
            .unwrap_or_default();
        let mut registry = ToolRegistry::with_builtins_and_disabled(&disabled_tools);
        if let Some(tools_dir) = self
            .global_skills_dir
            .as_deref()
            .and_then(|d| d.parent())
            .map(|p| p.join("tools"))
        {
            let custom_catalog =
                symphony_skills::CustomToolCatalog::discover(&tools_dir, &disabled_tools);
            custom_catalog.sync_into_registry(&mut registry);
        }
        let tool_defs: Vec<_> = registry
            .tools_for_filter(&symphony_skills::ToolFilter {
                read_only: !writes_enabled,
                allow_web_tools: false,
                allow_git_push: false,
                allow_delegation: false,
                allowed_permissions: None,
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

        let max_turns = if single_shot == Some(true) && !writes_enabled {
            Some(1)
        } else {
            None
        };
        let mut turn: usize = 0;
        let mut wrap_up_pending = false;
        let mut recent_call_signatures: HashSet<String> = HashSet::new();
        let mut consecutive_duplicate_turns: usize = 0;
        let mut consecutive_error_turns: usize = 0;

        loop {
            let turn_num = turn + 1;
            let is_final_turn = wrap_up_pending
                || max_turns == Some(turn_num)
                || turn_num >= SUBAGENT_MAX_BACKSTOP_TURNS;
            let turn_tools = if is_final_turn || (single_shot == Some(true) && !writes_enabled) {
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
                    writes_enabled,
                    owned_target_files.len(),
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
                    thinking_level,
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
                .filter(|&c| c > 0)
                .or(local_context_length.filter(|&c| c > 0));
            let base_per_call_cap = match worker_ctx {
                Some(ctx) if ctx <= 8_192 => 4_000,
                Some(ctx) if ctx <= 16_384 => 8_000,
                _ => SUBAGENT_TOOL_RESULT_MAX_CHARS,
            };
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
            let mut all_duplicates = true;
            let mut all_errored = true;
            let mut any_mutated = false;
            let mut added_tool_chars: usize = 0;

            for call in &capped_calls {
                if let Some(p) = progress {
                    let detail = summarize_subagent_tool_args(&call.name, &call.arguments);
                    p.emit_tool_call(
                        &completion.responder_display_name,
                        Some(completion.model_id.clone()),
                        &call.name,
                        detail,
                        turn_num,
                        max_turns,
                        Some(total_tokens),
                    );
                }

                let (canon_name, canon_args) =
                    symphony_skills::normalize_legacy_tool_call(&call.name, &call.arguments);
                let sig = format!(
                    "{canon_name}:{}",
                    serde_json::to_string(&canon_args).unwrap_or_default()
                );
                if !recent_call_signatures.contains(&sig) {
                    all_duplicates = false;
                }
                let is_file_read = canon_name == "file"
                    && canon_args.get("action").and_then(|v| v.as_str()) == Some("read");
                let is_file_write = canon_name == "file"
                    && matches!(
                        canon_args.get("action").and_then(|v| v.as_str()),
                        Some("edit" | "write")
                    );
                let is_read_only = is_file_read || canon_name == "files";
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
                                    any_mutated = true;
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

                if !tool_errored {
                    all_errored = false;
                }
                recent_call_signatures.insert(sig);
                added_tool_chars = added_tool_chars.saturating_add(tool_output.len());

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

                messages.push(AgentChatMessage::tool_result(call.id.clone(), tool_output));
            }

            turn_history.push(format!(
                "Turn {turn_num}: {} ({}, {}) -> {}",
                completion.responder_display_name,
                completion.model_id,
                format_turn_trace_metrics(&completion),
                turn_tool_summaries.join(", "),
            ));

            if any_mutated {
                recent_call_signatures.clear();
                consecutive_duplicate_turns = 0;
            } else if all_duplicates {
                consecutive_duplicate_turns += 1;
            } else {
                consecutive_duplicate_turns = 0;
            }
            if all_errored {
                consecutive_error_turns += 1;
            } else {
                consecutive_error_turns = 0;
            }

            let wrap_up_ceiling = worker_ctx
                .map(worker_prompt_token_ceiling)
                .unwrap_or(SUBAGENT_FALLBACK_PROMPT_TOKEN_CEILING);
            let estimated_tokens = estimate_messages_tokens(&messages, &openai_tools);
            let reported_plus_new = completion
                .prompt_tokens
                .map(|pt| {
                    (pt as usize)
                        .saturating_add(completion.tokens_generated as usize)
                        .saturating_add(added_tool_chars / 3)
                })
                .unwrap_or(0);
            let used_tokens = estimated_tokens.max(reported_plus_new);

            let wrap_up_reason = if completion.truncated {
                Some("The previous model response hit its token limit.")
            } else if consecutive_duplicate_turns >= SUBAGENT_MAX_CONSECUTIVE_DUPLICATE_TURNS {
                Some("Detected repeated identical tool calls across consecutive turns.")
            } else if consecutive_error_turns >= SUBAGENT_MAX_CONSECUTIVE_ERROR_TURNS {
                Some("Tool calls failed across consecutive turns.")
            } else if used_tokens >= wrap_up_ceiling {
                Some("Context budget reached for this subagent.")
            } else if turn_num + 1 >= SUBAGENT_MAX_BACKSTOP_TURNS {
                Some("Subagent safety turn ceiling reached.")
            } else {
                None
            };

            if let Some(reason) = wrap_up_reason {
                wrap_up_pending = true;
                messages.push(AgentChatMessage::user(format!(
                    "[System Notice] {reason} Tools are now disabled for this final turn. Provide your concise final answer now summarizing everything you inspected and modified."
                )));
            }

            last_payload = Some(completion);
            turn += 1;
        }
    }
}
