use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use symphony_core::SymphonyStore;
use symphony_exec::ToolExecutionOutput;
use symphony_inference::{AgentChatMessage, ToolCallRequest};
use symphony_skills::McpClientManager;
use tokio::sync::{mpsc, oneshot};

use crate::engine::WorkspaceExecPort;

use super::context::{
    build_tool_output_preview, cap_tool_output_for_context_named, push_user_notice,
    TOOL_OUTPUT_PREVIEW_MAX_CHARS,
};
use super::tool_dispatch::execute_delegate_subtasks;
use super::{AgentLoopConfig, AgentLoopEvent, SubagentDelegationPort, SubagentProgressUpdate};

/// Returns `true` if the tool is read-only / side-effect-free and safe to execute concurrently
/// alongside other concurrent-safe tool calls emitted in the same LLM turn.
pub(super) fn is_concurrent_safe_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "list_dir"
            | "find_files"
            | "read_file"
            | "grep_search"
            | "symbol_outline"
            | "git_status"
            | "git_diff"
            | "git_show"
            | "git_log"
            | "git_blame"
            | "web_search"
            | "fetch_url"
            | "lookup_package_docs"
            | "recall_memory"
            | "get_mesh_status"
            | "get_goal_status"
            | "get_workspace_context"
            | "delegate_subtasks"
    )
}

/// Returns `true` if this tool is allowed to detach into a cross-turn background job.
pub(super) fn is_background_eligible(
    tool_name: &str,
    explicit_background: bool,
    grace_ms: u64,
) -> bool {
    if !explicit_background && grace_ms == 0 {
        return false;
    }
    matches!(
        tool_name,
        "run_shell"
            | "run_tests"
            | "run_linter"
            | "delegate_subtasks"
            | "web_search"
            | "fetch_url"
            | "lookup_package_docs"
            | "git_push"
            | "create_pull_request"
    ) || tool_name.starts_with("mcp__")
}

pub(super) fn extract_background_flag(arguments: &Value) -> bool {
    arguments
        .get("background")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub(super) fn strip_background_arg(arguments: &Value) -> Value {
    if let Some(obj) = arguments.as_object() {
        if obj.contains_key("background") {
            let mut cloned = obj.clone();
            cloned.remove("background");
            return Value::Object(cloned);
        }
    }
    arguments.clone()
}

pub(super) struct ToolBatch<'a> {
    pub(super) concurrent: bool,
    pub(super) calls: Vec<&'a ToolCallRequest>,
}

/// Partitions a turn's tool calls into runs of consecutive concurrent-safe calls and serial calls,
/// preserving exact relative ordering around any mutating or stateful tool.
pub(super) fn partition_tool_batches(calls: &[ToolCallRequest]) -> Vec<ToolBatch<'_>> {
    let mut batches: Vec<ToolBatch<'_>> = Vec::new();
    for call in calls {
        let concurrent = is_concurrent_safe_tool(&call.name);
        if concurrent {
            if let Some(last) = batches.last_mut().filter(|b| b.concurrent) {
                last.calls.push(call);
                continue;
            }
        }
        batches.push(ToolBatch {
            concurrent,
            calls: vec![call],
        });
    }
    batches
}

pub(super) struct CompletedBackgroundJob {
    pub(super) job_id: String,
    pub(super) tool_name: String,
    pub(super) args_json: String,
    pub(super) output: ToolExecutionOutput,
}

pub(super) struct DetachedJob {
    job_id: String,
    call_id: String,
    tool_name: String,
    args_json: String,
    started_at: Instant,
    handle: tokio::task::JoinHandle<()>,
}

pub(super) enum PendingResolution {
    Finished(ToolExecutionOutput),
    Detached(DetachedJob),
}

pub(super) enum BatchCallOutcome {
    Finished(ToolExecutionOutput),
    Detached(DetachedJob),
}

pub(super) struct PendingJobHandle {
    job_id: String,
    call_id: String,
    tool_name: String,
    args_json: String,
    started_at: Instant,
    handle: Option<tokio::task::JoinHandle<()>>,
    inline_rx: oneshot::Receiver<ToolExecutionOutput>,
}

impl PendingJobHandle {
    pub(super) async fn await_with_grace(
        mut self,
        explicit_background: bool,
        grace_ms: u64,
    ) -> PendingResolution {
        if explicit_background {
            self.inline_rx.close();
            if let Ok(output) = self.inline_rx.try_recv() {
                return PendingResolution::Finished(output);
            }
            let handle = self.handle.take().expect("pending handle present");
            return PendingResolution::Detached(DetachedJob {
                job_id: self.job_id.clone(),
                call_id: self.call_id.clone(),
                tool_name: self.tool_name.clone(),
                args_json: self.args_json.clone(),
                started_at: self.started_at,
                handle,
            });
        }

        match tokio::time::timeout(Duration::from_millis(grace_ms), &mut self.inline_rx).await {
            Ok(Ok(output)) => PendingResolution::Finished(output),
            Ok(Err(_)) => PendingResolution::Finished(ToolExecutionOutput::err(
                &self.tool_name,
                "background tool task terminated unexpectedly",
                self.started_at.elapsed().as_millis() as u64,
            )),
            Err(_) => {
                // Close the oneshot receiver before checking `try_recv()` so the spawned task
                // is guaranteed to forward its output to `completed_tx` if not already buffered.
                self.inline_rx.close();
                if let Ok(output) = self.inline_rx.try_recv() {
                    return PendingResolution::Finished(output);
                }
                let handle = self.handle.take().expect("pending handle present");
                PendingResolution::Detached(DetachedJob {
                    job_id: self.job_id.clone(),
                    call_id: self.call_id.clone(),
                    tool_name: self.tool_name.clone(),
                    args_json: self.args_json.clone(),
                    started_at: self.started_at,
                    handle,
                })
            }
        }
    }
}

impl Drop for PendingJobHandle {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

pub(super) enum ManagedJob {
    Running {
        call_id: String,
        tool_name: String,
        args_json: String,
        started_at: Instant,
        handle: tokio::task::JoinHandle<()>,
    },
    Completed {
        tool_name: String,
        output: ToolExecutionOutput,
    },
    Cancelled {
        tool_name: String,
        elapsed_ms: u64,
    },
}

struct SubagentProgressRecord {
    latest: SubagentProgressUpdate,
    turn: Option<usize>,
    max_turns: Option<usize>,
    tokens_generated: u32,
    tool_calls_count: usize,
    last_tool_label: Option<String>,
    last_handoff_note: Option<String>,
}

impl SubagentProgressRecord {
    fn from_update(update: SubagentProgressUpdate) -> Self {
        let mut rec = Self {
            turn: update.turn,
            max_turns: update.max_turns,
            tokens_generated: update.tokens_generated.unwrap_or(0),
            tool_calls_count: 0,
            last_tool_label: None,
            last_handoff_note: None,
            latest: update,
        };
        rec.record_derived_fields();
        rec
    }

    fn apply_update(&mut self, update: SubagentProgressUpdate) {
        if let Some(t) = update.turn {
            self.turn = Some(t);
        }
        if let Some(mt) = update.max_turns {
            self.max_turns = Some(mt);
        }
        if let Some(toks) = update.tokens_generated {
            self.tokens_generated = self.tokens_generated.max(toks);
        }
        self.latest = update;
        self.record_derived_fields();
    }

    fn record_derived_fields(&mut self) {
        if let Some(ref tool) = self.latest.tool_name {
            self.tool_calls_count = self.tool_calls_count.saturating_add(1);
            let label = match self.latest.tool_detail.as_deref().filter(|s| !s.is_empty()) {
                Some(d) => format!("{tool}: {d}"),
                None => tool.clone(),
            };
            self.last_tool_label = Some(label);
        }
        if let Some(ref note) = self.latest.handoff_note {
            self.last_handoff_note = Some(note.clone());
        }
    }
}

/// Manages detached background tool jobs for a single ReAct agent loop session.
/// Aborts any still-running jobs automatically on `Drop` so child processes never leak.
pub(super) struct BackgroundJobManager {
    next_id: usize,
    jobs: BTreeMap<String, ManagedJob>,
    completed_tx: mpsc::UnboundedSender<CompletedBackgroundJob>,
    completed_rx: mpsc::UnboundedReceiver<CompletedBackgroundJob>,
    /// Completed job notices drained during `manage_job` that haven't been delivered to the
    /// model yet (keyed by `job_id` so returning a job's output inline won't duplicate it).
    pending_notices: Vec<(String, String)>,
    /// Accumulated per-subagent lifecycle & progress records keyed by parent tool `call_id` -> `subagent_index`.
    subagent_progress: BTreeMap<String, BTreeMap<usize, SubagentProgressRecord>>,
}

impl BackgroundJobManager {
    pub(super) fn new() -> Self {
        let (completed_tx, completed_rx) = mpsc::unbounded_channel();
        Self {
            next_id: 1,
            jobs: BTreeMap::new(),
            completed_tx,
            completed_rx,
            pending_notices: Vec::new(),
            subagent_progress: BTreeMap::new(),
        }
    }

    pub(super) fn observe_subagent_progress(&mut self, update: &SubagentProgressUpdate) {
        if update.call_id.is_empty() {
            return;
        }
        let by_idx = self
            .subagent_progress
            .entry(update.call_id.clone())
            .or_default();
        if let Some(existing) = by_idx.get_mut(&update.subagent_index) {
            existing.apply_update(update.clone());
        } else {
            by_idx.insert(
                update.subagent_index,
                SubagentProgressRecord::from_update(update.clone()),
            );
        }
    }

    fn format_subagent_progress_summary(&self, call_id: &str) -> Option<String> {
        let by_idx = self.subagent_progress.get(call_id)?;
        if by_idx.is_empty() {
            return None;
        }
        let total = by_idx
            .values()
            .map(|r| r.latest.total_subagents)
            .max()
            .unwrap_or(by_idx.len())
            .max(by_idx.len());
        let mut completed: Vec<&SubagentProgressRecord> = Vec::new();
        let mut failed: Vec<&SubagentProgressRecord> = Vec::new();
        let mut active: Vec<&SubagentProgressRecord> = Vec::new();
        let mut queued = 0usize;

        for r in by_idx.values() {
            match r.latest.status.as_str() {
                "completed" => completed.push(r),
                "failed" => failed.push(r),
                "queued" => queued += 1,
                _ => active.push(r),
            }
        }

        let mut lines = Vec::new();
        let failed_part = if failed.is_empty() {
            String::new()
        } else {
            format!(", {} failed", failed.len())
        };
        lines.push(format!(
            "Subagents: {}/{total} completed, {} active, {queued} queued{failed_part}",
            completed.len(),
            active.len(),
        ));

        for r in active.iter().take(6) {
            let u = &r.latest;
            let worker = u
                .worker_display_name
                .as_deref()
                .unwrap_or("assigning worker");
            let mut meta_parts: Vec<String> = Vec::new();
            if let (Some(t), Some(mt)) = (r.turn, r.max_turns) {
                meta_parts.push(format!("turn {t}/{mt}"));
            } else if let Some(t) = r.turn {
                meta_parts.push(format!("turn {t}"));
            }
            if r.tokens_generated > 0 {
                meta_parts.push(format!("{} tok", r.tokens_generated));
            }
            if let Some(ref tool_label) = r.last_tool_label {
                if r.tool_calls_count > 1 {
                    meta_parts.push(format!("{} tools, last: {tool_label}", r.tool_calls_count));
                } else {
                    meta_parts.push(tool_label.clone());
                }
            }
            let handoff_part = r
                .last_handoff_note
                .as_deref()
                .map(|note| format!(" [{note}]"))
                .unwrap_or_default();
            let detail_part = if meta_parts.is_empty() {
                String::new()
            } else {
                format!(" ({})", meta_parts.join(" · "))
            };
            lines.push(format!(
                "  - Active #{}: `{}` on {worker}{handoff_part}{detail_part}",
                u.subagent_index + 1,
                u.title
            ));
        }

        if !completed.is_empty() {
            let mut items: Vec<String> = completed
                .iter()
                .take(8)
                .map(|r| {
                    let u = &r.latest;
                    let worker = u.worker_display_name.as_deref().unwrap_or("worker");
                    match u.tok_per_sec.filter(|&t| t > 0.0) {
                        Some(tps) => format!("{} ({worker}, {tps:.1} tok/s)", u.title),
                        None => format!("{} ({worker})", u.title),
                    }
                })
                .collect();
            if completed.len() > 8 {
                items.push(format!("+{} more", completed.len() - 8));
            }
            lines.push(format!("  - Completed: {}", items.join(", ")));
        }

        if !failed.is_empty() {
            let items: Vec<String> = failed
                .iter()
                .take(4)
                .map(|r| format!("`{}`", r.latest.title))
                .collect();
            lines.push(format!("  - Failed: {}", items.join(", ")));
        }

        Some(lines.join("\n"))
    }

    fn running_job_progress_block(&self, target_job_id: Option<&str>) -> String {
        if let Some(id) = target_job_id {
            if let Some(ManagedJob::Running { call_id, .. }) = self.jobs.get(id) {
                if let Some(summary) = self.format_subagent_progress_summary(call_id) {
                    return format!("\n{summary}");
                }
            }
            return String::new();
        }
        let mut blocks = Vec::new();
        for (id, job) in &self.jobs {
            if let ManagedJob::Running {
                call_id, tool_name, ..
            } = job
            {
                if let Some(summary) = self.format_subagent_progress_summary(call_id) {
                    blocks.push(format!("\n{id} (`{tool_name}`):\n{summary}"));
                }
            }
        }
        blocks.join("")
    }

    pub(super) fn has_running_jobs(&self) -> bool {
        self.jobs
            .values()
            .any(|j| matches!(j, ManagedJob::Running { .. }))
    }

    pub(super) fn running_job_summaries(&self) -> Vec<String> {
        self.jobs
            .iter()
            .filter_map(|(id, job)| match job {
                ManagedJob::Running {
                    tool_name,
                    started_at,
                    ..
                } => Some(format!(
                    "{id} (`{tool_name}`, running {}ms)",
                    started_at.elapsed().as_millis()
                )),
                _ => None,
            })
            .collect()
    }

    pub(super) fn start_task(
        &mut self,
        call_id: String,
        tool_name: String,
        args_json: String,
        fut: Pin<Box<dyn Future<Output = ToolExecutionOutput> + Send + 'static>>,
    ) -> PendingJobHandle {
        let job_id = format!("job-{}", self.next_id);
        self.next_id += 1;

        let (inline_tx, inline_rx) = oneshot::channel();
        let completed_tx = self.completed_tx.clone();
        let job_id_clone = job_id.clone();
        let tool_name_clone = tool_name.clone();
        let args_json_for_task = args_json.clone();

        let handle = tokio::spawn(async move {
            let output = fut.await;
            if let Err(output) = inline_tx.send(output) {
                let _ = completed_tx.send(CompletedBackgroundJob {
                    job_id: job_id_clone,
                    tool_name: tool_name_clone,
                    args_json: args_json_for_task,
                    output,
                });
            }
        });

        PendingJobHandle {
            job_id,
            call_id,
            tool_name,
            args_json,
            started_at: Instant::now(),
            handle: Some(handle),
            inline_rx,
        }
    }

    pub(super) fn register_detached(&mut self, detached: DetachedJob) -> String {
        let job_id = detached.job_id.clone();
        self.jobs.insert(
            job_id.clone(),
            ManagedJob::Running {
                call_id: detached.call_id,
                tool_name: detached.tool_name,
                args_json: detached.args_json,
                started_at: detached.started_at,
                handle: detached.handle,
            },
        );
        job_id
    }

    /// Aborts any still-running background jobs and records a terminal `tool_invocations` row and
    /// `BackgroundJobCompleted` event for each so failures/cancellations never vanish silently.
    pub(super) fn abort_all_and_record<F>(
        &mut self,
        reason: &str,
        config: &AgentLoopConfig,
        store: &SymphonyStore,
        on_event: &mut F,
    ) where
        F: FnMut(AgentLoopEvent) + Send,
    {
        let running_ids: Vec<String> = self
            .jobs
            .iter()
            .filter_map(|(id, job)| matches!(job, ManagedJob::Running { .. }).then(|| id.clone()))
            .collect();

        for job_id in running_ids {
            if let Some(ManagedJob::Running {
                call_id: _,
                tool_name,
                args_json,
                started_at,
                handle,
            }) = self.jobs.remove(&job_id)
            {
                handle.abort();
                let elapsed_ms = started_at.elapsed().as_millis() as u64;
                let _ = store.record_tool_invocation(
                    config.goal_id,
                    config.task_id,
                    &tool_name,
                    &args_json,
                    reason,
                    false,
                    elapsed_ms,
                );
                on_event(AgentLoopEvent::BackgroundJobCompleted {
                    job_id: job_id.clone(),
                    tool_name: tool_name.clone(),
                    success: false,
                    duration_ms: elapsed_ms,
                    output_preview: build_tool_output_preview(
                        reason,
                        TOOL_OUTPUT_PREVIEW_MAX_CHARS,
                    ),
                    modified_files: Vec::new(),
                });
                self.jobs.insert(
                    job_id,
                    ManagedJob::Cancelled {
                        tool_name,
                        elapsed_ms,
                    },
                );
            }
        }
    }

    pub(super) fn apply_completed<F>(
        &mut self,
        completed: CompletedBackgroundJob,
        config: &AgentLoopConfig,
        store: &SymphonyStore,
        modified_files: &mut Vec<String>,
        tool_calls_executed: &mut usize,
        on_event: &mut F,
    ) -> Option<(String, String, ToolExecutionOutput)>
    where
        F: FnMut(AgentLoopEvent) + Send,
    {
        if matches!(
            self.jobs.get(&completed.job_id),
            Some(ManagedJob::Cancelled { .. })
        ) {
            return None;
        }

        *tool_calls_executed += 1;
        for f in &completed.output.modified_files {
            if !modified_files.contains(f) {
                modified_files.push(f.clone());
            }
        }

        let _ = store.record_tool_invocation(
            config.goal_id,
            config.task_id,
            &completed.tool_name,
            &completed.args_json,
            &completed.output.output,
            completed.output.success,
            completed.output.duration_ms,
        );

        let preview =
            build_tool_output_preview(&completed.output.output, TOOL_OUTPUT_PREVIEW_MAX_CHARS);
        if !completed.output.success {
            tracing::warn!(
                goal_id = %config.goal_id,
                job_id = %completed.job_id,
                tool = %completed.tool_name,
                duration_ms = completed.output.duration_ms,
                "Background tool `{}` failed: {}",
                completed.tool_name,
                preview
            );
        }

        on_event(AgentLoopEvent::BackgroundJobCompleted {
            job_id: completed.job_id.clone(),
            tool_name: completed.tool_name.clone(),
            success: completed.output.success,
            duration_ms: completed.output.duration_ms,
            output_preview: preview,
            modified_files: completed.output.modified_files.clone(),
        });

        let out_clone = completed.output.clone();
        self.jobs.insert(
            completed.job_id.clone(),
            ManagedJob::Completed {
                tool_name: completed.tool_name.clone(),
                output: completed.output,
            },
        );

        Some((completed.job_id, completed.tool_name, out_clone))
    }

    pub(super) fn format_completed_notice(
        job_id: &str,
        tool_name: &str,
        output: &ToolExecutionOutput,
    ) -> String {
        let status = if output.success { "ok" } else { "error" };
        format!(
            "[Background Job Completed: {job_id} (`{tool_name}`, {status}, {}ms)]\n{}",
            output.duration_ms, output.output
        )
    }

    pub(super) fn drain_completed_into_messages<F>(
        &mut self,
        config: &AgentLoopConfig,
        store: &SymphonyStore,
        messages: &mut Vec<AgentChatMessage>,
        modified_files: &mut Vec<String>,
        tool_calls_executed: &mut usize,
        on_event: &mut F,
    ) where
        F: FnMut(AgentLoopEvent) + Send,
    {
        let mut notices: Vec<String> = self
            .pending_notices
            .drain(..)
            .map(|(_, notice)| notice)
            .collect();
        while let Ok(completed) = self.completed_rx.try_recv() {
            if let Some((job_id, tool_name, output)) = self.apply_completed(
                completed,
                config,
                store,
                modified_files,
                tool_calls_executed,
                on_event,
            ) {
                notices.push(Self::format_completed_notice(&job_id, &tool_name, &output));
            }
        }
        if !notices.is_empty() {
            push_user_notice(messages, notices.join("\n\n"));
        }
    }

    /// Drains any buffered [`SubagentProgressUpdate`] events into `on_event` and updates the
    /// manager's live subagent status map.
    pub(super) fn drain_subagent_progress<F>(
        &mut self,
        progress_rx: &mut mpsc::UnboundedReceiver<SubagentProgressUpdate>,
        on_event: &mut F,
    ) where
        F: FnMut(AgentLoopEvent),
    {
        while let Ok(update) = progress_rx.try_recv() {
            self.observe_subagent_progress(&update);
            on_event(AgentLoopEvent::SubagentProgress(update));
        }
    }

    /// Waits up to `timeout` for at least one running background job to complete, returning any
    /// newly completed job notices while continuously forwarding live subagent progress updates.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn wait_for_any_completion<F>(
        &mut self,
        timeout: Duration,
        config: &AgentLoopConfig,
        store: &SymphonyStore,
        modified_files: &mut Vec<String>,
        tool_calls_executed: &mut usize,
        progress_rx: &mut mpsc::UnboundedReceiver<SubagentProgressUpdate>,
        on_event: &mut F,
    ) -> Vec<String>
    where
        F: FnMut(AgentLoopEvent) + Send,
    {
        self.drain_subagent_progress(progress_rx, on_event);
        let mut notices: Vec<String> = self
            .pending_notices
            .drain(..)
            .map(|(_, notice)| notice)
            .collect();
        while let Ok(completed) = self.completed_rx.try_recv() {
            if let Some((job_id, tool_name, output)) = self.apply_completed(
                completed,
                config,
                store,
                modified_files,
                tool_calls_executed,
                on_event,
            ) {
                notices.push(Self::format_completed_notice(&job_id, &tool_name, &output));
            }
        }
        self.drain_subagent_progress(progress_rx, on_event);
        if !notices.is_empty() || !self.has_running_jobs() {
            return notices;
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || !self.has_running_jobs() {
                break;
            }
            tokio::select! {
                biased;
                Some(update) = progress_rx.recv() => {
                    self.observe_subagent_progress(&update);
                    on_event(AgentLoopEvent::SubagentProgress(update));
                }
                res = tokio::time::timeout(remaining, self.completed_rx.recv()) => {
                    match res {
                        Ok(Some(completed)) => {
                            self.drain_subagent_progress(progress_rx, on_event);
                            if let Some((job_id, tool_name, output)) = self.apply_completed(
                                completed,
                                config,
                                store,
                                modified_files,
                                tool_calls_executed,
                                on_event,
                            ) {
                                notices.push(Self::format_completed_notice(&job_id, &tool_name, &output));
                                // Drain any other jobs that completed around the same instant.
                                while let Ok(more) = self.completed_rx.try_recv() {
                                    if let Some((id2, name2, out2)) = self.apply_completed(
                                        more,
                                        config,
                                        store,
                                        modified_files,
                                        tool_calls_executed,
                                        on_event,
                                    ) {
                                        notices.push(Self::format_completed_notice(&id2, &name2, &out2));
                                    }
                                }
                                self.drain_subagent_progress(progress_rx, on_event);
                                break;
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
            }
        }
        self.drain_subagent_progress(progress_rx, on_event);
        notices
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_manage_job<F>(
        &mut self,
        arguments: &Value,
        config: &AgentLoopConfig,
        store: &SymphonyStore,
        modified_files: &mut Vec<String>,
        tool_calls_executed: &mut usize,
        progress_rx: &mut mpsc::UnboundedReceiver<SubagentProgressUpdate>,
        on_event: &mut F,
    ) -> ToolExecutionOutput
    where
        F: FnMut(AgentLoopEvent) + Send,
    {
        let started = Instant::now();
        self.drain_subagent_progress(progress_rx, on_event);

        // Drain any already-finished jobs first so list/status/wait reflect fresh state,
        // buffering their notices so unrelated completed jobs are never silently dropped.
        while let Ok(completed) = self.completed_rx.try_recv() {
            if let Some((done_id, tool_name, output)) = self.apply_completed(
                completed,
                config,
                store,
                modified_files,
                tool_calls_executed,
                on_event,
            ) {
                let notice = Self::format_completed_notice(&done_id, &tool_name, &output);
                self.pending_notices.push((done_id, notice));
            }
        }

        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let job_id = arguments
            .get("job_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match action.as_str() {
            "list" => {
                if self.jobs.is_empty() {
                    return ToolExecutionOutput::ok(
                        "manage_job",
                        "No background jobs in this session.",
                        started.elapsed().as_millis() as u64,
                    );
                }
                let lines: Vec<String> = self
                    .jobs
                    .iter()
                    .map(|(id, job)| match job {
                        ManagedJob::Running {
                            call_id,
                            tool_name,
                            started_at,
                            ..
                        } => {
                            let base = format!(
                                "- {id}: `{tool_name}` [running, {}ms elapsed]",
                                started_at.elapsed().as_millis()
                            );
                            if let Some(summary) = self.format_subagent_progress_summary(call_id) {
                                let indented = summary
                                    .lines()
                                    .map(|l| format!("  {l}"))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                format!("{base}\n{indented}")
                            } else {
                                base
                            }
                        }
                        ManagedJob::Completed { tool_name, output } => format!(
                            "- {id}: `{tool_name}` [completed, {}, {}ms]",
                            if output.success { "ok" } else { "error" },
                            output.duration_ms
                        ),
                        ManagedJob::Cancelled {
                            tool_name,
                            elapsed_ms,
                        } => format!("- {id}: `{tool_name}` [cancelled after {elapsed_ms}ms]"),
                    })
                    .collect();
                ToolExecutionOutput::ok(
                    "manage_job",
                    lines.join("\n"),
                    started.elapsed().as_millis() as u64,
                )
            }
            "status" => {
                let Some(id) = job_id else {
                    return ToolExecutionOutput::err(
                        "manage_job",
                        "manage_job 'status' requires 'job_id'",
                        started.elapsed().as_millis() as u64,
                    );
                };
                match self.jobs.get(id) {
                    Some(ManagedJob::Running {
                        call_id,
                        tool_name,
                        started_at,
                        ..
                    }) => {
                        let progress_suffix = self
                            .format_subagent_progress_summary(call_id)
                            .map(|s| format!("\n{s}"))
                            .unwrap_or_default();
                        ToolExecutionOutput::ok(
                            "manage_job",
                            format!(
                                "Job `{id}` (`{tool_name}`) is still running ({}ms elapsed).{progress_suffix}",
                                started_at.elapsed().as_millis()
                            ),
                            started.elapsed().as_millis() as u64,
                        )
                    }
                    Some(ManagedJob::Completed { tool_name, output }) => {
                        let status = if output.success { "ok" } else { "error" };
                        let formatted = format!(
                            "Job `{id}` (`{tool_name}`) completed ({status}, {}ms):\n{}",
                            output.duration_ms, output.output
                        );
                        self.pending_notices.retain(|(jid, _)| jid != id);
                        ToolExecutionOutput::ok(
                            "manage_job",
                            formatted,
                            started.elapsed().as_millis() as u64,
                        )
                    }
                    Some(ManagedJob::Cancelled {
                        tool_name,
                        elapsed_ms,
                    }) => ToolExecutionOutput::ok(
                        "manage_job",
                        format!("Job `{id}` (`{tool_name}`) was cancelled after {elapsed_ms}ms."),
                        started.elapsed().as_millis() as u64,
                    ),
                    None => ToolExecutionOutput::err(
                        "manage_job",
                        format!("unknown job_id '{id}'"),
                        started.elapsed().as_millis() as u64,
                    ),
                }
            }
            "cancel" => {
                let Some(id) = job_id else {
                    return ToolExecutionOutput::err(
                        "manage_job",
                        "manage_job 'cancel' requires 'job_id'",
                        started.elapsed().as_millis() as u64,
                    );
                };
                match self.jobs.remove(id) {
                    Some(ManagedJob::Running {
                        call_id: _,
                        tool_name,
                        args_json: _,
                        started_at,
                        handle,
                    }) => {
                        handle.abort();
                        let elapsed_ms = started_at.elapsed().as_millis() as u64;
                        self.jobs.insert(
                            id.to_string(),
                            ManagedJob::Cancelled {
                                tool_name: tool_name.clone(),
                                elapsed_ms,
                            },
                        );
                        ToolExecutionOutput::ok(
                            "manage_job",
                            format!("Cancelled job `{id}` (`{tool_name}`) after {elapsed_ms}ms."),
                            started.elapsed().as_millis() as u64,
                        )
                    }
                    Some(other) => {
                        self.jobs.insert(id.to_string(), other);
                        ToolExecutionOutput::ok(
                            "manage_job",
                            format!("Job `{id}` is not running (already finished or cancelled)."),
                            started.elapsed().as_millis() as u64,
                        )
                    }
                    None => ToolExecutionOutput::err(
                        "manage_job",
                        format!("unknown job_id '{id}'"),
                        started.elapsed().as_millis() as u64,
                    ),
                }
            }
            "wait" => {
                let timeout_secs = arguments
                    .get("timeout_secs")
                    .and_then(Value::as_u64)
                    .unwrap_or(30)
                    .clamp(1, 600);
                let deadline = Instant::now() + Duration::from_secs(timeout_secs);

                if let Some(target_id) = job_id {
                    match self.jobs.get(target_id) {
                        Some(ManagedJob::Completed { tool_name, output }) => {
                            let status = if output.success { "ok" } else { "error" };
                            let formatted = format!(
                                "Job `{target_id}` (`{tool_name}`) completed ({status}, {}ms):\n{}",
                                output.duration_ms, output.output
                            );
                            self.pending_notices.retain(|(jid, _)| jid != target_id);
                            return ToolExecutionOutput::ok(
                                "manage_job",
                                formatted,
                                started.elapsed().as_millis() as u64,
                            );
                        }
                        Some(ManagedJob::Cancelled {
                            tool_name,
                            elapsed_ms,
                        }) => {
                            return ToolExecutionOutput::ok(
                                "manage_job",
                                format!(
                                    "Job `{target_id}` (`{tool_name}`) was cancelled after {elapsed_ms}ms."
                                ),
                                started.elapsed().as_millis() as u64,
                            );
                        }
                        Some(ManagedJob::Running { .. }) => {}
                        None => {
                            return ToolExecutionOutput::err(
                                "manage_job",
                                format!("unknown job_id '{target_id}'"),
                                started.elapsed().as_millis() as u64,
                            );
                        }
                    }
                } else if !self.has_running_jobs() {
                    return ToolExecutionOutput::ok(
                        "manage_job",
                        "No background jobs are currently running.",
                        started.elapsed().as_millis() as u64,
                    );
                }

                loop {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        self.drain_subagent_progress(progress_rx, on_event);
                        let progress_suffix = self.running_job_progress_block(job_id);
                        let msg = match job_id {
                            Some(id) => format!(
                                "Job `{id}` is still running after waiting {timeout_secs}s.{progress_suffix}"
                            ),
                            None => format!(
                                "No background job finished within {timeout_secs}s; jobs still running.{progress_suffix}"
                            ),
                        };
                        return ToolExecutionOutput::ok(
                            "manage_job",
                            msg,
                            started.elapsed().as_millis() as u64,
                        );
                    }

                    tokio::select! {
                        biased;
                        Some(update) = progress_rx.recv() => {
                            self.observe_subagent_progress(&update);
                            on_event(AgentLoopEvent::SubagentProgress(update));
                        }
                        res = tokio::time::timeout(remaining, self.completed_rx.recv()) => {
                            match res {
                                Ok(Some(completed)) => {
                                    self.drain_subagent_progress(progress_rx, on_event);
                                    if let Some((done_id, tool_name, output)) = self.apply_completed(
                                        completed,
                                        config,
                                        store,
                                        modified_files,
                                        tool_calls_executed,
                                        on_event,
                                    ) {
                                        if job_id.is_none() || job_id == Some(done_id.as_str()) {
                                            let status = if output.success { "ok" } else { "error" };
                                            return ToolExecutionOutput::ok(
                                                "manage_job",
                                                format!(
                                                    "Job `{done_id}` (`{tool_name}`) completed ({status}, {}ms):\n{}",
                                                    output.duration_ms, output.output
                                                ),
                                                started.elapsed().as_millis() as u64,
                                            );
                                        } else {
                                            let notice = Self::format_completed_notice(
                                                &done_id, &tool_name, &output,
                                            );
                                            self.pending_notices.push((done_id, notice));
                                        }
                                    }
                                }
                                Ok(None) | Err(_) => {
                                    self.drain_subagent_progress(progress_rx, on_event);
                                    let progress_suffix = self.running_job_progress_block(job_id);
                                    let msg = match job_id {
                                        Some(id) => format!(
                                            "Job `{id}` is still running after waiting {timeout_secs}s.{progress_suffix}"
                                        ),
                                        None => format!(
                                            "No background job finished within {timeout_secs}s; jobs still running.{progress_suffix}"
                                        ),
                                    };
                                    return ToolExecutionOutput::ok(
                                        "manage_job",
                                        msg,
                                        started.elapsed().as_millis() as u64,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            _ => ToolExecutionOutput::err(
                "manage_job",
                "manage_job requires 'action' to be one of: list, status, wait, cancel",
                started.elapsed().as_millis() as u64,
            ),
        }
    }
}

impl Drop for BackgroundJobManager {
    fn drop(&mut self) {
        for job in self.jobs.values() {
            if let ManagedJob::Running { handle, .. } = job {
                handle.abort();
            }
        }
    }
}

/// Builds a `'static` future for any background-eligible tool (`run_shell`, `run_tests`,
/// `run_linter`, `delegate_subtasks`, `mcp__*`, web/remote git tools).
pub(super) fn build_backgroundable_tool_future(
    config: &AgentLoopConfig,
    call: &ToolCallRequest,
    exec_port: &Arc<dyn WorkspaceExecPort>,
    mcp_manager: Option<&McpClientManager>,
    delegation_port: Option<&Arc<dyn SubagentDelegationPort>>,
    progress_tx: Option<tokio::sync::mpsc::UnboundedSender<SubagentProgressUpdate>>,
) -> Option<Pin<Box<dyn Future<Output = ToolExecutionOutput> + Send + 'static>>> {
    let clean_args = strip_background_arg(&call.arguments);

    if call.name == "delegate_subtasks" {
        let explicit_bg = extract_background_flag(&call.arguments);
        let port = Arc::clone(delegation_port?);
        let exec_clone = Arc::clone(exec_port);
        let workspace = config.workspace.clone();
        let worktree_path = config.worktree_path.clone();
        let parent_context_length = config.context_length;
        let session_read_only = config.read_only;
        let call_id = call.id.clone();
        return Some(Box::pin(execute_delegate_subtasks(
            port,
            exec_clone,
            workspace,
            worktree_path,
            clean_args,
            parent_context_length,
            session_read_only,
            explicit_bg,
            call_id,
            progress_tx,
        )));
    }

    if let Some(rest) = call.name.strip_prefix("mcp__") {
        let mgr = mcp_manager?.clone();
        let mcp_name = call.name.clone();
        let rest_owned = rest.to_string();
        return Some(Box::pin(async move {
            let started = Instant::now();
            let Some((server, tool)) = rest_owned.split_once("__") else {
                return ToolExecutionOutput::err(
                    mcp_name,
                    "invalid MCP tool name; expected mcp__<server>__<tool>",
                    0,
                );
            };
            match mgr.call_tool(server, tool, &clean_args).await {
                Ok(out) => {
                    ToolExecutionOutput::ok(mcp_name, out, started.elapsed().as_millis() as u64)
                }
                Err(e) => ToolExecutionOutput::err(
                    mcp_name,
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }));
    }

    // Built-in exec_port backgroundable tools (`run_shell`, `run_tests`, `run_linter`, web, git_push, PR).
    let exec_clone = Arc::clone(exec_port);
    let workspace = config.workspace.clone();
    let worktree_path = config.worktree_path.clone();
    let tool_name = call.name.clone();
    let tool_args = if clean_args.is_null() {
        json!({})
    } else {
        clean_args
    };
    Some(Box::pin(async move {
        let started = Instant::now();
        match exec_clone
            .execute_tool(workspace, worktree_path, tool_name.clone(), tool_args)
            .await
        {
            Ok(out) => out,
            Err(e) => ToolExecutionOutput::err(
                &tool_name,
                e.to_string(),
                started.elapsed().as_millis() as u64,
            ),
        }
    }))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_call_outcome<F>(
    turn: usize,
    call: &ToolCallRequest,
    outcome: BatchCallOutcome,
    config: &AgentLoopConfig,
    store: &SymphonyStore,
    job_manager: &mut BackgroundJobManager,
    messages: &mut Vec<AgentChatMessage>,
    modified_files: &mut Vec<String>,
    tool_calls_executed: &mut usize,
    on_event: &mut F,
) where
    F: FnMut(AgentLoopEvent) + Send,
{
    match outcome {
        BatchCallOutcome::Finished(exec_out) => {
            *tool_calls_executed += 1;
            for f in &exec_out.modified_files {
                if !modified_files.contains(f) {
                    modified_files.push(f.clone());
                }
            }

            let args_json = serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".into());
            let _ = store.record_tool_invocation(
                config.goal_id,
                config.task_id,
                &call.name,
                &args_json,
                &exec_out.output,
                exec_out.success,
                exec_out.duration_ms,
            );

            let preview =
                build_tool_output_preview(&exec_out.output, TOOL_OUTPUT_PREVIEW_MAX_CHARS);
            if !exec_out.success {
                tracing::warn!(
                    goal_id = %config.goal_id,
                    turn,
                    tool = %call.name,
                    duration_ms = exec_out.duration_ms,
                    "Agent tool `{}` failed: {}",
                    call.name,
                    preview
                );
            }

            on_event(AgentLoopEvent::ToolEnd {
                turn,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                success: exec_out.success,
                duration_ms: exec_out.duration_ms,
                output_preview: preview,
                modified_files: exec_out.modified_files.clone(),
            });

            let raw_tool_msg = if exec_out.success {
                exec_out.output
            } else {
                format!("ERROR: {}", exec_out.output)
            };
            let tool_msg = cap_tool_output_for_context_named(
                &call.name,
                exec_out.success,
                &raw_tool_msg,
                config.context_length,
            );
            messages.push(AgentChatMessage::tool_result(call.id.clone(), tool_msg));
        }
        BatchCallOutcome::Detached(detached) => {
            let tool_name = detached.tool_name.clone();
            let job_id = job_manager.register_detached(detached);

            on_event(AgentLoopEvent::ToolBackgrounded {
                turn,
                call_id: call.id.clone(),
                job_id: job_id.clone(),
                tool_name: tool_name.clone(),
            });

            let tool_msg = json!({
                "status": "running",
                "job_id": job_id,
                "tool_name": tool_name,
                "message": "Tool is continuing in the background. You may proceed with other work; its result will be delivered automatically when finished, or call manage_job(action='wait', job_id=...) when you need it."
            })
            .to_string();
            messages.push(AgentChatMessage::tool_result(call.id.clone(), tool_msg));
        }
    }
}
