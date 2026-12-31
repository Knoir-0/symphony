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
use tokio_util::sync::CancellationToken;

use crate::engine::WorkspaceExecPort;

use super::context::{
    build_tool_output_preview, cap_tool_output_for_context_named,
    dedup_redundant_file_read_for_context, push_user_notice, TOOL_OUTPUT_PREVIEW_MAX_CHARS,
};
use super::{AgentLoopConfig, AgentLoopEvent};

/// Returns `true` if the tool call is read-only / side-effect-free and safe to execute concurrently
/// alongside other concurrent-safe tool calls emitted in the same LLM turn.
pub(super) fn is_concurrent_safe_tool(tool_name: &str, arguments: &Value) -> bool {
    let (canon_name, canon_args) =
        symphony_skills::normalize_legacy_tool_call(tool_name, arguments);
    match canon_name.as_str() {
        "files" | "memories" | "web" | "symphony_status" | "subagent" => true,
        "file" | "memory" => matches!(
            canon_args.get("action").and_then(Value::as_str),
            Some("read")
        ),
        _ => false,
    }
}

/// Returns `true` if this tool is allowed to detach into a cross-turn background job.
pub(super) fn is_background_eligible(
    tool_name: &str,
    arguments: &Value,
    explicit_background: bool,
    grace_ms: u64,
) -> bool {
    if !explicit_background && grace_ms == 0 {
        return false;
    }
    let (canon_name, _) = symphony_skills::normalize_legacy_tool_call(tool_name, arguments);
    matches!(canon_name.as_str(), "run_command" | "web") || canon_name.starts_with("mcp__")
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
        let concurrent = is_concurrent_safe_tool(&call.name, &call.arguments);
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
        tool_name: String,
        args_json: String,
        started_at: Instant,
        handle: tokio::task::JoinHandle<()>,
        cancel_token: Option<CancellationToken>,
    },
    Completed,
    Cancelled,
}

/// Manages detached background tool jobs for a single ReAct agent loop session.
/// Aborts any still-running jobs automatically on `Drop` so child processes never leak.
pub(super) struct BackgroundJobManager {
    next_id: usize,
    jobs: BTreeMap<String, ManagedJob>,
    completed_tx: mpsc::UnboundedSender<CompletedBackgroundJob>,
    completed_rx: mpsc::UnboundedReceiver<CompletedBackgroundJob>,
}

impl BackgroundJobManager {
    pub(super) fn new() -> Self {
        let (completed_tx, completed_rx) = mpsc::unbounded_channel();
        Self {
            next_id: 1,
            jobs: BTreeMap::new(),
            completed_tx,
            completed_rx,
        }
    }

    pub(super) fn has_running_jobs(&self) -> bool {
        self.jobs
            .values()
            .any(|j| matches!(j, ManagedJob::Running { .. }))
    }

    pub(super) fn start_task(
        &mut self,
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
                tool_name: detached.tool_name,
                args_json: detached.args_json,
                started_at: detached.started_at,
                handle: detached.handle,
                cancel_token: None,
            },
        );
        job_id
    }

    /// Launches an always-asynchronous subagent task immediately (no synchronous grace wait)
    /// and registers its child [`CancellationToken`] for individual or cascaded cancellation.
    pub(super) fn start_subagent_task(
        &mut self,
        subagent_id: String,
        args_json: String,
        cancel_token: CancellationToken,
        fut: Pin<Box<dyn Future<Output = ToolExecutionOutput> + Send + 'static>>,
    ) {
        let completed_tx = self.completed_tx.clone();
        let job_id_clone = subagent_id.clone();
        let args_json_for_task = args_json.clone();
        let handle = tokio::spawn(async move {
            let output = fut.await;
            let _ = completed_tx.send(CompletedBackgroundJob {
                job_id: job_id_clone,
                tool_name: "subagent".to_string(),
                args_json: args_json_for_task,
                output,
            });
        });
        self.jobs.insert(
            subagent_id,
            ManagedJob::Running {
                tool_name: "subagent".to_string(),
                args_json,
                started_at: Instant::now(),
                handle,
                cancel_token: Some(cancel_token),
            },
        );
    }

    /// Returns the number of currently running subagent tasks.
    pub(super) fn active_subagent_count(&self) -> usize {
        self.jobs
            .values()
            .filter(|j| matches!(j, ManagedJob::Running { tool_name, .. } if tool_name == "subagent"))
            .count()
    }

    /// Cancels a single running background job/subagent by ID. Returns `true` if it was active.
    pub(super) fn cancel_job(&mut self, job_id: &str) -> bool {
        if let Some(ManagedJob::Running {
            cancel_token,
            handle,
            ..
        }) = self.jobs.remove(job_id)
        {
            if let Some(tok) = cancel_token {
                tok.cancel();
            }
            handle.abort();
            self.jobs.insert(job_id.to_string(), ManagedJob::Cancelled);
            true
        } else {
            false
        }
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
            .filter(|(_, job)| matches!(job, ManagedJob::Running { .. }))
            .map(|(id, _)| id.clone())
            .collect();

        for job_id in running_ids {
            if let Some(ManagedJob::Running {
                tool_name,
                args_json,
                started_at,
                handle,
                cancel_token,
            }) = self.jobs.remove(&job_id)
            {
                if let Some(tok) = cancel_token {
                    tok.cancel();
                }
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
                self.jobs.insert(job_id, ManagedJob::Cancelled);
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
            Some(ManagedJob::Cancelled)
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

        self.jobs
            .insert(completed.job_id.clone(), ManagedJob::Completed);

        Some((completed.job_id, completed.tool_name, completed.output))
    }

    pub(super) fn format_completed_notice(
        job_id: &str,
        tool_name: &str,
        output: &ToolExecutionOutput,
    ) -> String {
        let status = if output.success { "ok" } else { "error" };
        if tool_name == "subagent" {
            format!(
                "[Subagent Completed: {job_id} ({status}, {}ms)]\n{}",
                output.duration_ms, output.output
            )
        } else {
            format!(
                "[Background Job Completed: {job_id} (`{tool_name}`, {status}, {}ms)]\n{}",
                output.duration_ms, output.output
            )
        }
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
        let mut notices = Vec::new();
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

    /// Waits for at least one running background job to complete, returning any newly completed
    /// job notices. While `should_drain_all()` returns `true` (e.g. multiple subagents queued on
    /// the parent's own single-slot inference node), keeps waiting until all such jobs complete
    /// so the parent wakes once with the full batch instead of thrashing the KV cache between runs.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn wait_for_any_completion<F, D>(
        &mut self,
        config: &AgentLoopConfig,
        store: &SymphonyStore,
        modified_files: &mut Vec<String>,
        tool_calls_executed: &mut usize,
        subagent_ev_rx: &mut mpsc::UnboundedReceiver<AgentLoopEvent>,
        should_drain_all: D,
        on_event: &mut F,
    ) -> Vec<String>
    where
        F: FnMut(AgentLoopEvent) + Send,
        D: Fn() -> bool,
    {
        while let Ok(ev) = subagent_ev_rx.try_recv() {
            on_event(ev);
        }
        let mut notices = Vec::new();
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
        if (!notices.is_empty() && !should_drain_all()) || !self.has_running_jobs() {
            return notices;
        }
        loop {
            if !self.has_running_jobs() {
                break;
            }
            tokio::select! {
                ev = subagent_ev_rx.recv() => {
                    if let Some(ev) = ev {
                        on_event(ev);
                    }
                }
                res = self.completed_rx.recv() => match res {
                    Some(completed) => {
                        while let Ok(ev) = subagent_ev_rx.try_recv() {
                            on_event(ev);
                        }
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
                            if !should_drain_all() {
                                break;
                            }
                        }
                    }
                    None => break,
                }
            }
        }
        while let Ok(ev) = subagent_ev_rx.try_recv() {
            on_event(ev);
        }
        notices
    }
}

impl Drop for BackgroundJobManager {
    fn drop(&mut self) {
        for job in self.jobs.values() {
            if let ManagedJob::Running {
                handle,
                cancel_token,
                ..
            } = job
            {
                if let Some(tok) = cancel_token {
                    tok.cancel();
                }
                handle.abort();
            }
        }
    }
}

/// Builds a `'static` future for any background-eligible tool (`run_command`, `web`, `mcp__*`).
pub(super) fn build_backgroundable_tool_future(
    config: &AgentLoopConfig,
    call: &ToolCallRequest,
    exec_port: &Arc<dyn WorkspaceExecPort>,
    mcp_manager: Option<&McpClientManager>,
) -> Option<Pin<Box<dyn Future<Output = ToolExecutionOutput> + Send + 'static>>> {
    let clean_args = strip_background_arg(&call.arguments);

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

    // Built-in exec_port backgroundable tools (`run_command`, `web`).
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
            let capped_tool_msg = cap_tool_output_for_context_named(
                &call.name,
                exec_out.success,
                &raw_tool_msg,
                config.context_length,
            );
            let tool_msg = dedup_redundant_file_read_for_context(
                messages,
                &call.name,
                &call.arguments,
                exec_out.success,
                &capped_tool_msg,
            )
            .unwrap_or(capped_tool_msg);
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
                "message": "Tool is continuing in the background. You may proceed with other work, or end your turn without tool calls to wait — its result will be delivered automatically as soon as it finishes."
            })
            .to_string();
            messages.push(AgentChatMessage::tool_result(call.id.clone(), tool_msg));
        }
    }
}
