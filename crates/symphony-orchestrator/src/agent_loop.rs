use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use symphony_core::domain::{
    AgentRole, GoalDetailBundle, NodeCapability, NodeLifecycleState, PlatformTarget,
    RegisteredWorkspace, ThermalStatus,
};
use symphony_core::{Result, SymphonyError, SymphonyStore};
use symphony_exec::ToolExecutionOutput;
use symphony_inference::{
    strip_xml_tool_calls, AgentChatMessage, ToolCallRequest, ToolChatCompletionOutput,
};
use symphony_skills::{McpClientManager, SkillCatalog, ToolFilter, ToolRegistry};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::engine::{
    ActiveDelegationView, BoxFuture, RequestGoalRevision, SubmitCodingGoalRequest,
    WorkspaceExecPort,
};

/// Live lifecycle & read-only tool activity update for an individual subagent inside a
/// `delegate_subtasks` fan-out batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentProgressUpdate {
    /// Parent `delegate_subtasks` tool `call_id`.
    pub call_id: String,
    /// 0-based index of this subagent in the batch.
    pub subagent_index: usize,
    /// Total number of subagents in this batch.
    pub total_subagents: usize,
    pub title: String,
    pub role: AgentRole,
    /// Lifecycle state: `"queued" | "running" | "tool_call" | "yielded" | "completed" | "failed"`.
    pub status: String,
    #[serde(default)]
    pub worker_display_name: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub tok_per_sec: Option<f32>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub tool_detail: Option<String>,
    #[serde(default)]
    pub handoff_note: Option<String>,
    #[serde(default)]
    pub output_preview: Option<String>,
}

/// Live event emitted by the multi-turn ReAct agent loop for SSE streaming & UI traces.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AgentLoopEvent {
    TextDelta {
        delta: String,
    },
    SkillLoaded {
        skill_name: String,
        scope: String,
    },
    ToolStart {
        turn: usize,
        call_id: String,
        tool_name: String,
        arguments: Value,
    },
    ToolEnd {
        turn: usize,
        call_id: String,
        tool_name: String,
        success: bool,
        duration_ms: u64,
        output_preview: String,
        #[serde(default)]
        modified_files: Vec<String>,
    },
    ToolBackgrounded {
        turn: usize,
        call_id: String,
        job_id: String,
        tool_name: String,
    },
    BackgroundJobCompleted {
        job_id: String,
        tool_name: String,
        success: bool,
        duration_ms: u64,
        output_preview: String,
        #[serde(default)]
        modified_files: Vec<String>,
    },
    SubagentProgress(SubagentProgressUpdate),
}

/// Configuration for a multi-turn ReAct agent loop execution.
#[derive(Debug, Clone)]
pub struct AgentLoopConfig {
    pub role: AgentRole,
    /// Optional upper bound on ReAct turns. `None` runs uncapped (bounded instead by model
    /// completion, duplicate-call loop detection, and context-window wrap-up).
    pub max_turns: Option<usize>,
    /// Active model's context window size in tokens. When set, the loop tracks estimated token
    /// usage, nudges the model to call `compact_context` when context fills up, and runs a
    /// graceful wrap-up summary turn before overflowing the window.
    pub context_length: Option<u32>,
    pub read_only: bool,
    pub goal_id: Uuid,
    pub task_id: Option<Uuid>,
    pub workspace: RegisteredWorkspace,
    pub worktree_path: String,
    /// When `true`, injects XML `<tool_call>` instructions into the system prompt alongside
    /// OpenAI `tools` JSON so both 14B–70B `--jinja` models and 3B–8B local models can invoke tools.
    pub include_xml_tool_guide: bool,
    /// Opt-in flag to expose outbound web tools (`web_search`, `fetch_url`, `lookup_package_docs`).
    pub allow_web_tools: bool,
    /// Opt-in flag to expose `git_push` and `create_pull_request`.
    pub allow_git_push: bool,
    /// When `true` and auto-matched skills declare `recommended_tools`, trim non-essential tools
    /// to reduce prompt tokens for smaller local GGUFs.
    pub trim_tools_to_skills: bool,
    /// Grace period (in milliseconds) before eligible long-running tools (`run_tests`,
    /// `run_linter`, `run_shell`, `delegate_subtasks`, `mcp__*`, and slow web/remote git calls)
    /// automatically detach into a background job and return a `job_id`.
    /// `None` uses [`DEFAULT_BACKGROUND_TOOL_GRACE_MS`] (4000ms); `Some(0)` disables
    /// auto-detaching (only explicit `background: true` detaches).
    pub background_tool_grace_ms: Option<u64>,
}

/// Default grace period before long-running tools detach to a background job.
pub const DEFAULT_BACKGROUND_TOOL_GRACE_MS: u64 = 4_000;

/// Maximum number of subtasks accepted in a single `delegate_subtasks` invocation.
pub const MAX_DELEGATED_SUBTASKS: usize = 24;

const CONTEXT_WARN_RATIO: f64 = 0.78;
const CONTEXT_HARD_WRAP_UP_RATIO: f64 = 0.90;
const WRAP_UP_TRIM_RATIO: f64 = 0.78;
const MAX_CONSECUTIVE_DUPLICATE_TURNS: usize = 3;

/// Final summary returned when the multi-turn ReAct agent loop completes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentLoopResult {
    pub final_content: String,
    pub turns_used: usize,
    pub tokens_generated: u32,
    pub tok_per_sec: f32,
    pub model_id: String,
    pub tool_calls_executed: usize,
    pub loaded_skills: Vec<String>,
    pub modified_files: Vec<String>,
}

/// Abstraction over a single LLM inference turn (implemented by local `LocalInferenceRuntime`
/// for Workspace Chat or by `OrchestratorEngine` / `InferenceMeshPort` for Autonomous Goals).
pub trait AgentLlmPort: Send + Sync {
    fn complete_turn<'a>(
        &'a self,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<Value>,
    ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>>;
}

/// Specification for a single subagent task fanned out by the `delegate_subtasks` tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentTaskSpec {
    pub title: String,
    pub role: AgentRole,
    pub system_prompt: String,
    pub user_prompt: String,
    /// Optional workspace + worktree context enabling bounded tool calls inside the subagent.
    #[serde(default)]
    pub workspace: Option<RegisteredWorkspace>,
    #[serde(default)]
    pub worktree_path: Option<String>,
    /// Opt-in flag enabling scoped `edit_file`/`write_file` tools for `AgentRole::Coder` subagents.
    #[serde(default)]
    pub allow_writes: bool,
    /// Normalized workspace-relative file paths this write-enabled Coder subagent exclusively owns.
    #[serde(default)]
    pub owned_target_files: Vec<String>,
}

/// Completed result returned by a subagent worker for `delegate_subtasks`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentTaskResult {
    pub title: String,
    pub role: AgentRole,
    pub content: String,
    pub responder_display_name: String,
    pub model_id: String,
    pub tok_per_sec: f32,
    #[serde(default)]
    pub modified_files: Vec<String>,
    #[serde(default)]
    pub routing_notes: Vec<String>,
}

/// Snapshot of a single paired or online device in the Symphony LAN mesh.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeshDeviceStatus {
    pub node_id: String,
    pub display_name: String,
    pub online: bool,
    pub platform: Option<PlatformTarget>,
    pub state: Option<NodeLifecycleState>,
    pub share_enabled: bool,
    pub available_for_work: bool,
    pub capabilities: Vec<NodeCapability>,
    pub loaded_model: Option<String>,
    pub has_cached_models: bool,
    pub param_billions: u16,
    pub context_length: u32,
    pub bench_tok_per_sec: f32,
    pub free_mem_mb: u64,
    pub on_ac: Option<bool>,
    pub battery_pct: Option<u8>,
    pub thermal: Option<ThermalStatus>,
    pub peak_silicon_temp_c: Option<f32>,
    pub in_flight_slots: usize,
    pub max_slots: usize,
}

/// Live snapshot of the Symphony LAN mesh returned by `SubagentDelegationPort::mesh_status`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeshStatusReport {
    pub local_node_id: String,
    pub local_display_name: String,
    pub devices: Vec<MeshDeviceStatus>,
    pub active_delegations: Vec<ActiveDelegationView>,
}

/// Port enabling any ReAct agent loop (such as Workspace Chat) to inspect mesh fleet status,
/// fan out parallel subagents across connected LAN devices, or manage Autonomous Coding Goals.
pub trait SubagentDelegationPort: Send + Sync {
    fn delegate_subtasks(
        &self,
        subtasks: Vec<SubagentTaskSpec>,
    ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>>;

    /// Variant of [`delegate_subtasks`] that streams live per-subagent lifecycle, tool-call, and
    /// preemption-handoff updates over `progress_tx`.
    fn delegate_subtasks_with_progress(
        &self,
        subtasks: Vec<SubagentTaskSpec>,
        call_id: String,
        progress_tx: Option<tokio::sync::mpsc::UnboundedSender<SubagentProgressUpdate>>,
    ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
        let _ = (call_id, progress_tx);
        self.delegate_subtasks(subtasks)
    }

    fn escalate_to_coding_goal(
        &self,
        req: SubmitCodingGoalRequest,
    ) -> BoxFuture<'_, Result<GoalDetailBundle>>;

    /// Returns a live snapshot of connected/paired mesh devices, telemetry, slot load, and active delegations.
    fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
        Box::pin(async {
            Err(SymphonyError::Orchestration(
                "mesh_status is not implemented on this SubagentDelegationPort".into(),
            ))
        })
    }

    /// Returns currently executing subtask delegations across active goals.
    fn active_delegations(&self) -> Vec<ActiveDelegationView> {
        Vec::new()
    }

    /// Returns the local node identity `(node_id, display_name)` if available.
    fn local_node_identity(&self) -> Option<(String, String)> {
        None
    }

    /// Requests an iterative revision cycle inside an existing coding goal's isolated git worktree.
    fn revise_coding_goal(
        &self,
        _req: RequestGoalRevision,
    ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
        Box::pin(async {
            Err(SymphonyError::Orchestration(
                "revise_coding_goal is not implemented on this SubagentDelegationPort".into(),
            ))
        })
    }

    /// Starts executing any coding goals currently in `Queued` status, returning the number launched.
    fn run_queued_goals(&self) -> BoxFuture<'_, Result<usize>> {
        Box::pin(async {
            Err(SymphonyError::Orchestration(
                "run_queued_goals is not implemented on this SubagentDelegationPort".into(),
            ))
        })
    }
}

/// Executes a bounded multi-turn **Think → Tool Call → Observe → Repeat** agent loop.
///
/// - Injects progressive-disclosure `SKILL.md` index + auto-matched skills + workspace memories.
/// - Dispatches `load_skill`, `save_memory`, `recall_memory`, `mcp__*`, and built-in `symphony-exec` tools.
/// - Persists every tool invocation in SQLite (`tool_invocations`) and emits `AgentLoopEvent`s for live UI traces.
/// - Guards against infinite duplicate tool-call loops and enforces `max_turns`.
#[allow(clippy::too_many_arguments)]
pub async fn run_agent_loop<F>(
    config: &AgentLoopConfig,
    base_system_prompt: &str,
    initial_user_prompt: &str,
    history_messages: Vec<AgentChatMessage>,
    store: &SymphonyStore,
    exec_port: &Arc<dyn WorkspaceExecPort>,
    llm_port: &dyn AgentLlmPort,
    tool_registry: &ToolRegistry,
    skill_catalog: &SkillCatalog,
    mcp_manager: Option<&McpClientManager>,
    on_event: F,
) -> Result<AgentLoopResult>
where
    F: FnMut(AgentLoopEvent) + Send,
{
    run_agent_loop_with_delegation(
        config,
        base_system_prompt,
        initial_user_prompt,
        history_messages,
        store,
        exec_port,
        llm_port,
        tool_registry,
        skill_catalog,
        mcp_manager,
        None,
        on_event,
    )
    .await
}

/// Variant of [`run_agent_loop`] that also wires an optional [`SubagentDelegationPort`] so
/// `delegate_subtasks` and `escalate_to_coding_goal` can distribute work across connected devices.
#[allow(clippy::too_many_arguments)]
pub async fn run_agent_loop_with_delegation<F>(
    config: &AgentLoopConfig,
    base_system_prompt: &str,
    initial_user_prompt: &str,
    history_messages: Vec<AgentChatMessage>,
    store: &SymphonyStore,
    exec_port: &Arc<dyn WorkspaceExecPort>,
    llm_port: &dyn AgentLlmPort,
    tool_registry: &ToolRegistry,
    skill_catalog: &SkillCatalog,
    mcp_manager: Option<&McpClientManager>,
    delegation_port: Option<Arc<dyn SubagentDelegationPort>>,
    on_event: F,
) -> Result<AgentLoopResult>
where
    F: FnMut(AgentLoopEvent) + Send,
{
    run_agent_loop_with_delegation_and_cancel(
        config,
        base_system_prompt,
        initial_user_prompt,
        history_messages,
        store,
        exec_port,
        llm_port,
        tool_registry,
        skill_catalog,
        mcp_manager,
        delegation_port,
        None,
        on_event,
    )
    .await
}

/// Variant of [`run_agent_loop_with_delegation`] that also accepts a [`CancellationToken`] to
/// immediately abort in-flight LLM turns, tool executions, and background job waits.
#[allow(clippy::too_many_arguments)]
pub async fn run_agent_loop_with_delegation_and_cancel<F>(
    config: &AgentLoopConfig,
    base_system_prompt: &str,
    initial_user_prompt: &str,
    history_messages: Vec<AgentChatMessage>,
    store: &SymphonyStore,
    exec_port: &Arc<dyn WorkspaceExecPort>,
    llm_port: &dyn AgentLlmPort,
    tool_registry: &ToolRegistry,
    skill_catalog: &SkillCatalog,
    mcp_manager: Option<&McpClientManager>,
    delegation_port: Option<Arc<dyn SubagentDelegationPort>>,
    cancel_token: Option<CancellationToken>,
    mut on_event: F,
) -> Result<AgentLoopResult>
where
    F: FnMut(AgentLoopEvent) + Send,
{
    let cancel_token = cancel_token.unwrap_or_default();
    // Progressive disclosure: compact skill index + auto-matched skills + recalled workspace memories.
    let mut enriched_system = base_system_prompt.to_string();

    let skill_index = skill_catalog.format_skill_index_for_role(config.role);
    if !skill_index.is_empty() {
        enriched_system.push_str("\n\n");
        enriched_system.push_str(&skill_index);
    }

    let auto_skills = skill_catalog.auto_match(initial_user_prompt, config.role, 2);
    let mut loaded_skills = Vec::new();
    let mut preferred_tools: Vec<String> = Vec::new();
    for sk in &auto_skills {
        loaded_skills.push(sk.name.clone());
        for t in &sk.recommended_tools {
            if !preferred_tools.contains(t) {
                preferred_tools.push(t.clone());
            }
        }
        on_event(AgentLoopEvent::SkillLoaded {
            skill_name: sk.name.clone(),
            scope: format!("{:?}", sk.scope).to_lowercase(),
        });
        enriched_system.push_str(&format!(
            "\n\n### Active Skill: `{}`\n{}\n",
            sk.name, sk.instructions
        ));
    }

    let role_tools = tool_registry.tools_for_filter(&ToolFilter {
        role: Some(config.role),
        read_only: config.read_only,
        allow_web_tools: config.allow_web_tools,
        allow_git_push: config.allow_git_push,
        allow_delegation: delegation_port.is_some(),
        preferred_tools: if config.trim_tools_to_skills && !preferred_tools.is_empty() {
            Some(preferred_tools)
        } else {
            None
        },
    });
    let openai_tools = ToolRegistry::to_openai_tools_json(&role_tools);
    let allowed_tool_names: HashSet<String> = role_tools.iter().map(|t| t.name.clone()).collect();

    if let Ok(memories) = store.list_workspace_memories(config.workspace.id, None) {
        if !memories.is_empty() {
            enriched_system.push_str("\n\nWorkspace Memory Notes:\n");
            for m in memories.iter().take(6) {
                enriched_system.push_str(&format!("- `{}`: {}\n", m.key, m.content));
            }
        }
    }

    if config.include_xml_tool_guide && !role_tools.is_empty() {
        enriched_system.push_str("\n\n");
        enriched_system.push_str(&ToolRegistry::to_xml_tool_instructions(&role_tools));
    }

    if let Some(ctx_len) = config.context_length.filter(|&c| c > 0) {
        if allowed_tool_names.contains("compact_context") {
            enriched_system.push_str(&format!(
                "\n\nContext Window Management: The active model has a {ctx_len}-token context window. During long multi-step tasks, call `compact_context` with a concise working summary whenever older tool outputs accumulate so you can free context space and continue without hitting the limit."
            ));
        }
    }

    if allowed_tool_names.contains("manage_job") {
        enriched_system.push_str(
            "\n\nBackground Tool Execution: Long-running tools (`run_tests`, `run_linter`, `run_shell`, `delegate_subtasks`, `mcp__*`) may return a `job_id` and continue running in the background while you work on other steps (or pass `\"background\": true` to detach immediately). Completed job results are automatically delivered on subsequent turns, or call `manage_job` (`list`, `status`, `wait`, `cancel`) when you need a result before continuing. Avoid editing files in the workspace while a background `run_tests` or `run_linter` job is still running.",
        );
    }

    if let Some(port) = delegation_port.as_deref() {
        if let Some(orch_guidance) =
            build_orchestration_guidance(port, &allowed_tool_names, config.read_only).await
        {
            enriched_system.push_str("\n\n");
            enriched_system.push_str(&orch_guidance);
        }
    }

    let mut messages = Vec::with_capacity(history_messages.len() + 2);
    messages.push(AgentChatMessage::system(enriched_system));
    for h in history_messages {
        if h.role == "system" {
            if let Some(content) = h.content.filter(|s| !s.trim().is_empty()) {
                push_user_notice(&mut messages, format!("[System Notice] {content}"));
            }
        } else if h.role == "user" && h.tool_calls.is_none() && h.content_parts.is_none() {
            if let Some(content) = h.content {
                push_user_notice(&mut messages, content);
            }
        } else {
            messages.push(h);
        }
    }
    if !initial_user_prompt.trim().is_empty()
        || !matches!(messages.last(), Some(last) if last.role == "user" && last.content_parts.is_some())
    {
        push_user_notice(&mut messages, initial_user_prompt.to_string());
    }

    // Pre-turn-1 context guard: if long chat history already exceeds the active model's context
    // budget, trim the oldest history turns before sending Turn 1 so inference doesn't HTTP-400.
    if let Some(ctx_len) = config.context_length.filter(|&c| c > 0) {
        let target_tokens = ((ctx_len as f64) * WRAP_UP_TRIM_RATIO) as usize;
        if estimate_messages_tokens(&messages, &openai_tools) > target_tokens && messages.len() > 2
        {
            let tool_tokens = estimate_messages_tokens(&[], &openai_tools);
            let msg_budget = target_tokens.saturating_sub(tool_tokens);
            trim_messages_for_wrap_up(&mut messages, initial_user_prompt, msg_budget);
        }
    }

    let max_turns = config.max_turns.map(|m| m.max(1));
    let grace_ms = config
        .background_tool_grace_ms
        .unwrap_or(DEFAULT_BACKGROUND_TOOL_GRACE_MS);
    let mut job_manager = BackgroundJobManager::new();
    let (subagent_progress_tx, mut subagent_progress_rx) =
        tokio::sync::mpsc::unbounded_channel::<SubagentProgressUpdate>();
    let mut total_tokens = 0u32;
    let mut last_tps = 0.0f32;
    let mut last_model_id = "local-model".to_string();
    let mut tool_calls_executed = 0usize;
    let mut turns_used = 0usize;
    let mut modified_files: Vec<String> = Vec::new();
    let mut recent_call_signatures: HashSet<String> = HashSet::new();
    let mut consecutive_duplicate_turns = 0usize;
    let mut context_warned = false;
    let mut bg_exit_waited = false;
    let final_content;

    loop {
        if cancel_token.is_cancelled() {
            final_content = String::new();
            break;
        }

        // Deliver any background jobs that finished before the next LLM turn.
        job_manager.drain_completed_into_messages(
            config,
            store,
            &mut messages,
            &mut modified_files,
            &mut tool_calls_executed,
            &mut on_event,
        );

        turns_used += 1;
        let turn = turns_used;
        let out = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                final_content = String::new();
                break;
            }
            res = llm_port.complete_turn(messages.clone(), openai_tools.clone()) => res?,
        };

        total_tokens = total_tokens.saturating_add(out.tokens_generated);
        if out.tok_per_sec > 0.0 {
            last_tps = out.tok_per_sec;
        }
        if !out.model_id.is_empty() {
            last_model_id = out.model_id.clone();
        }

        if cancel_token.is_cancelled() {
            final_content = out.content;
            break;
        }

        // If the model emitted no tool calls, check whether background jobs are still running
        // before exiting so we don't silently abort in-flight work.
        if out.tool_calls.is_empty() {
            let can_continue = max_turns.map(|limit| turn < limit).unwrap_or(true);
            if job_manager.has_running_jobs() && can_continue && !bg_exit_waited {
                bg_exit_waited = true;
                let prose = strip_xml_tool_calls(&out.content);
                if !prose.is_empty() {
                    on_event(AgentLoopEvent::TextDelta {
                        delta: format!("{prose}\n"),
                    });
                    messages.push(AgentChatMessage::assistant(prose));
                } else {
                    messages.push(AgentChatMessage::assistant(out.content.clone()));
                }

                let completed_notices = tokio::select! {
                    biased;
                    _ = cancel_token.cancelled() => {
                        final_content = out.content;
                        break;
                    }
                    notices = job_manager.wait_for_any_completion(
                        Duration::from_secs(30),
                        config,
                        store,
                        &mut modified_files,
                        &mut tool_calls_executed,
                        &mut on_event,
                    ) => notices,
                };
                if !completed_notices.is_empty() {
                    push_user_notice(&mut messages, completed_notices.join("\n\n"));
                } else {
                    let still_running = job_manager.running_job_summaries().join(", ");
                    push_user_notice(
                        &mut messages,
                        format!(
                            "[System Notice] Background job(s) are still running: {still_running}. Call `manage_job` (`wait` or `cancel`) if you need their result, or provide your final answer now (remaining background jobs will be cancelled on exit)."
                        ),
                    );
                }
                continue;
            }
            final_content = out.content;
            break;
        }

        bg_exit_waited = false;
        let prose = strip_xml_tool_calls(&out.content);
        if !prose.is_empty() {
            on_event(AgentLoopEvent::TextDelta {
                delta: format!("{prose}\n"),
            });
        }

        messages.push(AgentChatMessage::assistant_with_tool_calls(
            if prose.is_empty() { None } else { Some(prose) },
            &out.tool_calls,
        ));

        let mut all_duplicates = true;
        let mut pending_compaction: Option<(String, usize)> = None;
        let mut same_turn_tool_summaries: Vec<String> = Vec::new();

        // Partition tool calls into consecutive concurrent-safe batches and serial steps.
        let batches = partition_tool_batches(&out.tool_calls);
        let mut cancelled_in_tools = false;

        for batch in batches {
            if cancel_token.is_cancelled() {
                cancelled_in_tools = true;
                break;
            }
            if batch.concurrent && batch.calls.len() > 1 {
                // Emit ToolStart for every call in the parallel batch first.
                for call in &batch.calls {
                    let sig = format!(
                        "{}:{}",
                        call.name,
                        serde_json::to_string(&call.arguments).unwrap_or_default()
                    );
                    if recent_call_signatures.insert(sig) {
                        all_duplicates = false;
                    }
                    on_event(AgentLoopEvent::ToolStart {
                        turn,
                        call_id: call.id.clone(),
                        tool_name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    });
                }

                // Launch all calls in this read-only batch concurrently.
                let mut batch_futs: Vec<Pin<Box<dyn Future<Output = BatchCallOutcome> + Send>>> =
                    Vec::with_capacity(batch.calls.len());

                for call in &batch.calls {
                    let explicit_bg = extract_background_flag(&call.arguments);
                    let args_json =
                        serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".into());

                    if !allowed_tool_names.contains(&call.name) {
                        let out = ToolExecutionOutput::err(
                            &call.name,
                            format!(
                                "tool '{}' is not permitted for role {:?} (read_only={})",
                                call.name, config.role, config.read_only
                            ),
                            0,
                        );
                        batch_futs.push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                        continue;
                    }

                    if is_background_eligible(&call.name, explicit_bg, grace_ms) {
                        if let Some(bg_fut) = build_backgroundable_tool_future(
                            config,
                            call,
                            exec_port,
                            mcp_manager,
                            delegation_port.as_ref(),
                            Some(subagent_progress_tx.clone()),
                        ) {
                            let pending =
                                job_manager.start_task(call.name.clone(), args_json, bg_fut);
                            batch_futs.push(Box::pin(async move {
                                match pending.await_with_grace(explicit_bg, grace_ms).await {
                                    PendingResolution::Finished(out) => {
                                        BatchCallOutcome::Finished(out)
                                    }
                                    PendingResolution::Detached(detached) => {
                                        BatchCallOutcome::Detached(detached)
                                    }
                                }
                            }));
                            continue;
                        }
                    }

                    // Non-backgroundable concurrent-safe read tool (recall_memory, orchestration status tools, delegate_subtasks, or exec_port read).
                    if call.name == "recall_memory" {
                        let out = execute_recall_memory(store, config.workspace.id, &call.arguments);
                        batch_futs.push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                    } else if call.name == "get_mesh_status" {
                        if let Some(port) = delegation_port.as_ref() {
                            let port = Arc::clone(port);
                            let args = call.arguments.clone();
                            batch_futs.push(Box::pin(async move {
                                let out = execute_get_mesh_status(port, &args).await;
                                BatchCallOutcome::Finished(out)
                            }));
                        } else {
                            batch_futs.push(Box::pin(async move {
                                BatchCallOutcome::Finished(ToolExecutionOutput::err(
                                    "get_mesh_status",
                                    "mesh status inspection is not enabled in this session",
                                    0,
                                ))
                            }));
                        }
                    } else if call.name == "get_goal_status" {
                        let out = execute_get_goal_status(
                            store,
                            config,
                            delegation_port.as_deref(),
                            &call.arguments,
                        );
                        batch_futs.push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                    } else if call.name == "get_workspace_context" {
                        let out = execute_get_workspace_context(
                            store,
                            config,
                            delegation_port.as_deref(),
                            &call.arguments,
                        );
                        batch_futs.push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                    } else if call.name == "delegate_subtasks" {
                        let clean_args = strip_background_arg(&call.arguments);
                        if let Some(port) = delegation_port.as_ref() {
                            let port = Arc::clone(port);
                            let exec_clone = Arc::clone(exec_port);
                            let workspace = config.workspace.clone();
                            let worktree_path = config.worktree_path.clone();
                            let parent_context_length = config.context_length;
                            let session_read_only = config.read_only;
                            let call_id = call.id.clone();
                            let progress_tx = Some(subagent_progress_tx.clone());
                            batch_futs.push(Box::pin(async move {
                                let out = execute_delegate_subtasks(
                                    port,
                                    exec_clone,
                                    workspace,
                                    worktree_path,
                                    clean_args,
                                    parent_context_length,
                                    session_read_only,
                                    call_id,
                                    progress_tx,
                                )
                                .await;
                                BatchCallOutcome::Finished(out)
                            }));
                        } else {
                            batch_futs.push(Box::pin(async move {
                                BatchCallOutcome::Finished(ToolExecutionOutput::err(
                                    "delegate_subtasks",
                                    "mesh subagent delegation is not enabled in this session",
                                    0,
                                ))
                            }));
                        }
                    } else {
                        let exec_clone = Arc::clone(exec_port);
                        let workspace = config.workspace.clone();
                        let worktree_path = config.worktree_path.clone();
                        let tool_name = call.name.clone();
                        let tool_args = if call.arguments.is_null() {
                            json!({})
                        } else {
                            strip_background_arg(&call.arguments)
                        };
                        batch_futs.push(Box::pin(async move {
                            let started = Instant::now();
                            let out = match exec_clone
                                .execute_tool(workspace, worktree_path, tool_name.clone(), tool_args)
                                .await
                            {
                                Ok(o) => o,
                                Err(e) => ToolExecutionOutput::err(
                                    &tool_name,
                                    e.to_string(),
                                    started.elapsed().as_millis() as u64,
                                ),
                            };
                            BatchCallOutcome::Finished(out)
                        }));
                    }
                }

                let outcomes = tokio::select! {
                    biased;
                    _ = cancel_token.cancelled() => {
                        for call in &batch.calls {
                            on_event(AgentLoopEvent::ToolEnd {
                                turn,
                                call_id: call.id.clone(),
                                tool_name: call.name.clone(),
                                success: false,
                                duration_ms: 0,
                                output_preview: "Cancelled by user.".to_string(),
                                modified_files: Vec::new(),
                            });
                        }
                        cancelled_in_tools = true;
                        break;
                    }
                    res = await_with_subagent_progress(
                        join_all(batch_futs),
                        &mut subagent_progress_rx,
                        &mut on_event,
                    ) => res,
                };
                for (call, outcome) in batch.calls.iter().zip(outcomes) {
                    if let BatchCallOutcome::Finished(ref exec_out) = outcome {
                        let status = if exec_out.success { "ok" } else { "error" };
                        let preview: String = exec_out.output.chars().take(600).collect();
                        same_turn_tool_summaries.push(format!(
                            "- `{}` ({status}): {preview}",
                            call.name
                        ));
                    }
                    record_call_outcome(
                        turn,
                        call,
                        outcome,
                        config,
                        store,
                        &mut job_manager,
                        &mut messages,
                        &mut modified_files,
                        &mut tool_calls_executed,
                        &mut on_event,
                    );
                }
            } else {
                for call in batch.calls {
                    if cancel_token.is_cancelled() {
                        cancelled_in_tools = true;
                        break;
                    }
                    let is_manage_job = call.name == "manage_job";
                    let sig = format!(
                        "{}:{}",
                        call.name,
                        serde_json::to_string(&call.arguments).unwrap_or_default()
                    );
                    if (is_manage_job && job_manager.has_running_jobs())
                        || recent_call_signatures.insert(sig.clone())
                    {
                        all_duplicates = false;
                    }

                    on_event(AgentLoopEvent::ToolStart {
                        turn,
                        call_id: call.id.clone(),
                        tool_name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    });

                    let outcome = if call.name == "compact_context" {
                        let started = Instant::now();
                        let out = if !allowed_tool_names.contains("compact_context") {
                            ToolExecutionOutput::err(
                                "compact_context",
                                "tool 'compact_context' is not permitted in this session",
                                0,
                            )
                        } else {
                            let summary = call
                                .arguments
                                .get("summary")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim();
                            if summary.is_empty() {
                                ToolExecutionOutput::err(
                                    "compact_context",
                                    "compact_context requires a non-empty 'summary'",
                                    0,
                                )
                            } else {
                                let keep_recent = call
                                    .arguments
                                    .get("keep_recent_messages")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0)
                                    .min(4) as usize;
                                pending_compaction = Some((summary.to_string(), keep_recent));
                                ToolExecutionOutput::ok(
                                    "compact_context",
                                    "Context compaction accepted; older turns will be replaced with your working summary.",
                                    started.elapsed().as_millis() as u64,
                                )
                            }
                        };
                        BatchCallOutcome::Finished(out)
                    } else if is_manage_job {
                        let out = if !allowed_tool_names.contains("manage_job") {
                            ToolExecutionOutput::err(
                                "manage_job",
                                "tool 'manage_job' is not permitted in this session",
                                0,
                            )
                        } else {
                            tokio::select! {
                                biased;
                                _ = cancel_token.cancelled() => {
                                    on_event(AgentLoopEvent::ToolEnd {
                                        turn,
                                        call_id: call.id.clone(),
                                        tool_name: call.name.clone(),
                                        success: false,
                                        duration_ms: 0,
                                        output_preview: "Cancelled by user.".to_string(),
                                        modified_files: Vec::new(),
                                    });
                                    cancelled_in_tools = true;
                                    break;
                                }
                                res = job_manager.handle_manage_job(
                                    &call.arguments,
                                    config,
                                    store,
                                    &mut modified_files,
                                    &mut tool_calls_executed,
                                    &mut on_event,
                                ) => res,
                            }
                        };
                        BatchCallOutcome::Finished(out)
                    } else {
                        let explicit_bg = extract_background_flag(&call.arguments);
                        if allowed_tool_names.contains(&call.name)
                            && is_background_eligible(&call.name, explicit_bg, grace_ms)
                        {
                            if let Some(bg_fut) = build_backgroundable_tool_future(
                                config,
                                call,
                                exec_port,
                                mcp_manager,
                                delegation_port.as_ref(),
                                Some(subagent_progress_tx.clone()),
                            ) {
                                let args_json = serde_json::to_string(&call.arguments)
                                    .unwrap_or_else(|_| "{}".into());
                                let pending =
                                    job_manager.start_task(call.name.clone(), args_json, bg_fut);
                                let resolution = tokio::select! {
                                    biased;
                                    _ = cancel_token.cancelled() => {
                                        on_event(AgentLoopEvent::ToolEnd {
                                            turn,
                                            call_id: call.id.clone(),
                                            tool_name: call.name.clone(),
                                            success: false,
                                            duration_ms: 0,
                                            output_preview: "Cancelled by user.".to_string(),
                                            modified_files: Vec::new(),
                                        });
                                        cancelled_in_tools = true;
                                        break;
                                    }
                                    res = await_with_subagent_progress(
                                        pending.await_with_grace(explicit_bg, grace_ms),
                                        &mut subagent_progress_rx,
                                        &mut on_event,
                                    ) => res,
                                };
                                match resolution {
                                    PendingResolution::Finished(out) => {
                                        BatchCallOutcome::Finished(out)
                                    }
                                    PendingResolution::Detached(detached) => {
                                        BatchCallOutcome::Detached(detached)
                                    }
                                }
                            } else {
                                let out = tokio::select! {
                                    biased;
                                    _ = cancel_token.cancelled() => {
                                        on_event(AgentLoopEvent::ToolEnd {
                                            turn,
                                            call_id: call.id.clone(),
                                            tool_name: call.name.clone(),
                                            success: false,
                                            duration_ms: 0,
                                            output_preview: "Cancelled by user.".to_string(),
                                            modified_files: Vec::new(),
                                        });
                                        cancelled_in_tools = true;
                                        break;
                                    }
                                    res = dispatch_single_tool(
                                        config,
                                        call,
                                        &allowed_tool_names,
                                        store,
                                        exec_port,
                                        skill_catalog,
                                        mcp_manager,
                                        delegation_port.as_ref(),
                                        &mut loaded_skills,
                                        &mut on_event,
                                    ) => res,
                                };
                                BatchCallOutcome::Finished(out)
                            }
                        } else {
                            let out = tokio::select! {
                                biased;
                                _ = cancel_token.cancelled() => {
                                    on_event(AgentLoopEvent::ToolEnd {
                                        turn,
                                        call_id: call.id.clone(),
                                        tool_name: call.name.clone(),
                                        success: false,
                                        duration_ms: 0,
                                        output_preview: "Cancelled by user.".to_string(),
                                        modified_files: Vec::new(),
                                    });
                                    cancelled_in_tools = true;
                                    break;
                                }
                                res = dispatch_single_tool(
                                    config,
                                    call,
                                    &allowed_tool_names,
                                    store,
                                    exec_port,
                                    skill_catalog,
                                    mcp_manager,
                                    delegation_port.as_ref(),
                                    &mut loaded_skills,
                                    &mut on_event,
                                ) => res,
                            };
                            BatchCallOutcome::Finished(out)
                        }
                    };

                    // If a mutating tool succeeded, invalidate prior read/test call signatures so
                    // legitimate re-checks (e.g. `run_tests` -> `edit_file` -> `run_tests`) are
                    // not misclassified as duplicate loops. Keep this call's own signature so
                    // repeating the exact same mutating call back-to-back is still caught.
                    if let BatchCallOutcome::Finished(ref exec_out) = outcome {
                        let is_mutating_success = exec_out.success
                            && ((!is_concurrent_safe_tool(&call.name)
                                && !matches!(
                                    call.name.as_str(),
                                    "manage_job" | "compact_context" | "load_skill"
                                ))
                                || !exec_out.modified_files.is_empty());
                        if is_mutating_success {
                            recent_call_signatures.clear();
                            recent_call_signatures.insert(sig);
                        }
                        if call.name != "compact_context" {
                            let status = if exec_out.success { "ok" } else { "error" };
                            let preview: String = exec_out.output.chars().take(600).collect();
                            same_turn_tool_summaries.push(format!(
                                "- `{}` ({status}): {preview}",
                                call.name
                            ));
                        }
                    }

                    record_call_outcome(
                        turn,
                        call,
                        outcome,
                        config,
                        store,
                        &mut job_manager,
                        &mut messages,
                        &mut modified_files,
                        &mut tool_calls_executed,
                        &mut on_event,
                    );
                }
            }
            if cancelled_in_tools {
                break;
            }
        }

        if cancelled_in_tools || cancel_token.is_cancelled() {
            final_content = String::new();
            break;
        }

        let compacted_this_turn = if let Some((summary, keep_recent)) = pending_compaction.take() {
            let before_tokens = estimate_messages_tokens(&messages, &openai_tools);
            let running_jobs = job_manager.running_job_summaries();
            compact_conversation_messages(
                &mut messages,
                initial_user_prompt,
                &summary,
                keep_recent,
                &modified_files,
                &running_jobs,
                &same_turn_tool_summaries,
                before_tokens,
                &openai_tools,
            );
            recent_call_signatures.clear();
            consecutive_duplicate_turns = 0;
            context_warned = false;
            true
        } else {
            false
        };

        if !compacted_this_turn {
            if all_duplicates {
                consecutive_duplicate_turns += 1;
            } else {
                consecutive_duplicate_turns = 0;
            }
        }

        // Check whether we should run a graceful wrap-up summary turn (with tools disabled).
        let mut wrap_up_reason: Option<String> = None;

        if let Some(ctx_len) = config.context_length.filter(|&c| c > 0) {
            let est_tokens = estimate_messages_tokens(&messages, &openai_tools);
            let ratio = est_tokens as f64 / ctx_len as f64;
            let pct = (ratio * 100.0).round() as u32;
            if ratio >= CONTEXT_HARD_WRAP_UP_RATIO {
                wrap_up_reason = Some(format!(
                    "The model's context window is critically full (~{pct}%, ~{est_tokens}/{ctx_len} estimated tokens)."
                ));
            } else if ratio >= CONTEXT_WARN_RATIO && !context_warned {
                context_warned = true;
                push_user_notice(
                    &mut messages,
                    format!(
                        "[System Notice] Context usage is nearing the model's limit (~{pct}%, ~{est_tokens}/{ctx_len} estimated tokens). On your next turn, choose one of two options:\n1. Call `compact_context` with a thorough working summary to free space and continue working, OR\n2. Stop calling tools and provide a clear wrap-up summary of what you completed, key findings, and any remaining steps."
                    ),
                );
            }
        }

        if wrap_up_reason.is_none() {
            if let Some(limit) = max_turns {
                if turn >= limit {
                    wrap_up_reason = Some(format!("Reached configured turn limit ({limit})."));
                }
            }
        }

        if wrap_up_reason.is_none() && consecutive_duplicate_turns >= MAX_CONSECUTIVE_DUPLICATE_TURNS
        {
            wrap_up_reason = Some(
                "Detected repeated identical tool calls across consecutive turns.".to_string(),
            );
        }

        if let Some(reason) = wrap_up_reason {
            if let Some(ctx_len) = config.context_length.filter(|&c| c > 0) {
                let target_tokens = ((ctx_len as f64) * WRAP_UP_TRIM_RATIO) as usize;
                trim_messages_for_wrap_up(&mut messages, initial_user_prompt, target_tokens);
            }
            push_user_notice(
                &mut messages,
                format!(
                    "[System Notice] {reason} Tools are now disabled for this final wrap-up turn. Provide a clear, concise summary of: (1) what you completed and any files modified, (2) key findings so far, and (3) any remaining steps to continue in a follow-up."
                ),
            );

            let wrap_out = tokio::select! {
                biased;
                _ = cancel_token.cancelled() => {
                    final_content = String::new();
                    break;
                }
                res = llm_port.complete_turn(messages.clone(), vec![]) => res?,
            };
            turns_used += 1;
            total_tokens = total_tokens.saturating_add(wrap_out.tokens_generated);
            if wrap_out.tok_per_sec > 0.0 {
                last_tps = wrap_out.tok_per_sec;
            }
            if !wrap_out.model_id.is_empty() {
                last_model_id = wrap_out.model_id.clone();
            }

            let cleaned = strip_xml_tool_calls(&wrap_out.content);
            final_content = if !cleaned.trim().is_empty() {
                cleaned
            } else if !wrap_out.content.trim().is_empty() {
                wrap_out.content
            } else {
                format!(
                    "Completed {} tool call(s) across {} turn(s). {}",
                    tool_calls_executed, turns_used, reason
                )
            };
            break;
        }

        if !compacted_this_turn && all_duplicates {
            push_user_notice(
                &mut messages,
                "You repeated identical tool calls. Stop repeating and summarize your final answer or changes now.".to_string(),
            );
        }
    }

    Ok(AgentLoopResult {
        final_content,
        turns_used,
        tokens_generated: total_tokens,
        tok_per_sec: last_tps,
        model_id: last_model_id,
        tool_calls_executed,
        loaded_skills,
        modified_files,
    })
}

/// Conservative character-to-token estimate (~3.5 chars/token for code + JSON).
fn estimate_text_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let chars = text.chars().count();
    (chars * 2 + 6) / 7
}

/// Estimates total prompt tokens across all messages and OpenAI tool definitions.
pub(crate) fn estimate_messages_tokens(
    messages: &[AgentChatMessage],
    openai_tools: &[Value],
) -> usize {
    let mut total = 0usize;
    for msg in messages {
        total += 6; // role + framing overhead
        if let Some(ref c) = msg.content {
            total += estimate_text_tokens(c);
        }
        if let Some(ref id) = msg.tool_call_id {
            total += estimate_text_tokens(id);
        }
        if let Some(ref calls) = msg.tool_calls {
            if let Ok(raw) = serde_json::to_string(calls) {
                total += estimate_text_tokens(&raw);
            }
        }
    }
    if !openai_tools.is_empty() {
        if let Ok(raw) = serde_json::to_string(openai_tools) {
            total += estimate_text_tokens(&raw);
        }
    }
    total
}

/// Caps a single tool result pushed into LLM `messages` proportionally to the active model's
/// `context_length` (~35% of window, clamped to `[2_000, 24_000]` chars) so one huge `read_file`
/// or `run_tests` output cannot instantly overflow an 8K context model in a single turn.
fn cap_tool_output_for_context(text: &str, context_length: Option<u32>) -> String {
    let Some(ctx_len) = context_length.filter(|&c| c > 0) else {
        return text.to_string();
    };
    let max_chars = ((ctx_len as usize) * 35 / 100 * 3).clamp(2_000, 24_000);
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str(&format!(
        "\n...[truncated to {max_chars} chars to fit {ctx_len}-token context window]..."
    ));
    out
}

/// Appends a user-role notice while preventing consecutive `user` messages, which strict
/// Jinja chat templates (Mistral, Gemma, Llama-3) reject with HTTP 400.
fn push_user_notice(messages: &mut Vec<AgentChatMessage>, notice: String) {
    if let Some(last) = messages.last_mut() {
        if last.role == "user" && last.tool_calls.is_none() {
            if let Some(ref mut content) = last.content {
                if !content.is_empty() {
                    content.push_str("\n\n");
                }
                content.push_str(&notice);
            } else {
                last.content = Some(notice);
            }
            return;
        }
    }
    messages.push(AgentChatMessage::user(notice));
}

/// Replaces older conversation history with a concise compacted working summary while keeping
/// the system prompt intact and guaranteeing valid chat-template alternation.
#[allow(clippy::too_many_arguments)]
fn compact_conversation_messages(
    messages: &mut Vec<AgentChatMessage>,
    initial_user_prompt: &str,
    summary: &str,
    keep_recent_messages: usize,
    modified_files: &[String],
    running_jobs: &[String],
    same_turn_tool_summaries: &[String],
    before_tokens: usize,
    openai_tools: &[Value],
) {
    let system_msg = messages.first().cloned();

    let kept_tail: Vec<AgentChatMessage> = if keep_recent_messages > 0 && messages.len() > 1 {
        messages[1..]
            .iter()
            .rev()
            .filter(|m| {
                (m.role == "user" || m.role == "assistant")
                    && m.tool_calls.is_none()
                    && m.content.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false)
            })
            .take(keep_recent_messages.min(4))
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    } else {
        Vec::new()
    };

    let files_section = if modified_files.is_empty() {
        String::new()
    } else {
        format!("\nModified files so far: {}\n", modified_files.join(", "))
    };
    let jobs_section = if running_jobs.is_empty() {
        String::new()
    } else {
        format!("\nActive background jobs: {}\n", running_jobs.join(", "))
    };
    let same_turn_section = if same_turn_tool_summaries.is_empty() {
        String::new()
    } else {
        format!(
            "\nResults from other tools executed in the same turn:\n{}\n",
            same_turn_tool_summaries.join("\n")
        )
    };

    let mut rebuilt = Vec::with_capacity(kept_tail.len() + 3);
    if let Some(sys) = system_msg {
        rebuilt.push(sys);
    }
    let compact_idx = rebuilt.len();
    rebuilt.push(AgentChatMessage::user(format!(
        "[Context Compacted]\nOriginal task:\n{initial_user_prompt}\n{files_section}{jobs_section}{same_turn_section}\nWorking summary from previous turns:\n{summary}\n\nContinue the task from this compacted state."
    )));

    // Coalesce any adjacent same-role messages so the compacted transcript strictly alternates
    // `user` / `assistant` without violating Jinja chat templates.
    for msg in kept_tail {
        let same_role = rebuilt
            .last()
            .map(|prev| prev.role == msg.role && prev.tool_calls.is_none() && msg.tool_calls.is_none())
            .unwrap_or(false);
        if same_role {
            if let (Some(prev), Some(next_content)) = (rebuilt.last_mut(), msg.content) {
                if let Some(ref mut prev_content) = prev.content {
                    if !prev_content.is_empty() {
                        prev_content.push_str("\n\n");
                    }
                    prev_content.push_str(&next_content);
                } else {
                    prev.content = Some(next_content);
                }
            }
        } else {
            rebuilt.push(msg);
        }
    }

    if rebuilt.last().map(|m| m.role.as_str()) == Some("assistant") {
        rebuilt.push(AgentChatMessage::user(
            "Continue the task from the compacted state above.",
        ));
    }

    let after_tokens = estimate_messages_tokens(&rebuilt, openai_tools);
    if let Some(compact_msg) = rebuilt.get_mut(compact_idx) {
        if let Some(ref mut content) = compact_msg.content {
            content.push_str(&format!(
                "\n(Compacted estimated prompt size: ~{before_tokens} -> ~{after_tokens} tokens.)"
            ));
        }
    }
    *messages = rebuilt;
}

/// Trims oldest middle messages before a final wrap-up turn so the model always has headroom
/// to generate a complete wrap-up summary without overflowing `context_length`.
fn trim_messages_for_wrap_up(
    messages: &mut Vec<AgentChatMessage>,
    initial_user_prompt: &str,
    target_max_tokens: usize,
) {
    if estimate_messages_tokens(messages, &[]) <= target_max_tokens || messages.len() <= 2 {
        return;
    }

    let system_msg = messages[0].clone();
    let mut kept_tail: Vec<AgentChatMessage> = Vec::new();
    let header_msg = AgentChatMessage::user(format!(
        "[Earlier turns were trimmed to reserve space for your final wrap-up summary.]\nOriginal task:\n{initial_user_prompt}"
    ));
    let base_tokens = estimate_messages_tokens(&[system_msg.clone(), header_msg.clone()], &[]);
    let mut budget_remaining = target_max_tokens.saturating_sub(base_tokens);

    for msg in messages[1..].iter().rev() {
        let msg_tokens = estimate_messages_tokens(std::slice::from_ref(msg), &[]);
        if msg_tokens <= budget_remaining {
            budget_remaining -= msg_tokens;
            kept_tail.push(msg.clone());
        } else {
            break;
        }
    }
    kept_tail.reverse();

    // Never start the kept tail with an orphaned `tool` message whose parent `assistant` was dropped.
    while kept_tail.first().map(|m| m.role.as_str()) == Some("tool") {
        kept_tail.remove(0);
    }

    let mut rebuilt = Vec::with_capacity(kept_tail.len() + 2);
    rebuilt.push(system_msg);
    rebuilt.push(header_msg);
    for msg in kept_tail {
        if msg.role == "user" && msg.tool_calls.is_none() {
            if let Some(content) = msg.content {
                push_user_notice(&mut rebuilt, content);
            }
        } else {
            rebuilt.push(msg);
        }
    }
    *messages = rebuilt;
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_single_tool<F>(
    config: &AgentLoopConfig,
    call: &ToolCallRequest,
    allowed_tool_names: &HashSet<String>,
    store: &SymphonyStore,
    exec_port: &Arc<dyn WorkspaceExecPort>,
    skill_catalog: &SkillCatalog,
    mcp_manager: Option<&McpClientManager>,
    delegation_port: Option<&Arc<dyn SubagentDelegationPort>>,
    loaded_skills: &mut Vec<String>,
    on_event: &mut F,
) -> ToolExecutionOutput
where
    F: FnMut(AgentLoopEvent) + Send,
{
    let started = Instant::now();
    if !allowed_tool_names.contains(&call.name) {
        return ToolExecutionOutput::err(
            &call.name,
            format!(
                "tool '{}' is not permitted for role {:?} (read_only={})",
                call.name, config.role, config.read_only
            ),
            0,
        );
    }

    match call.name.as_str() {
        "load_skill" => {
            let name = call
                .arguments
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if let Some(doc) = skill_catalog.get(name) {
                if !loaded_skills.contains(&doc.name) {
                    loaded_skills.push(doc.name.clone());
                }
                on_event(AgentLoopEvent::SkillLoaded {
                    skill_name: doc.name.clone(),
                    scope: format!("{:?}", doc.scope).to_lowercase(),
                });
                ToolExecutionOutput::ok(
                    "load_skill",
                    format!("# Skill: {}\n{}\n\n{}", doc.name, doc.description, doc.instructions),
                    started.elapsed().as_millis() as u64,
                )
            } else {
                ToolExecutionOutput::err(
                    "load_skill",
                    format!("skill '{name}' not found in catalog"),
                    started.elapsed().as_millis() as u64,
                )
            }
        }
        "save_memory" => {
            let key = call
                .arguments
                .get("key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let content = call
                .arguments
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let tags: Vec<String> = call
                .arguments
                .get("tags")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if key.is_empty() || content.is_empty() {
                return ToolExecutionOutput::err(
                    "save_memory",
                    "save_memory requires non-empty 'key' and 'content'",
                    0,
                );
            }
            match store.upsert_workspace_memory(config.workspace.id, key, content, tags) {
                Ok(mem) => ToolExecutionOutput::ok(
                    "save_memory",
                    format!("Saved workspace memory `{}` ({}).", mem.key, mem.id),
                    started.elapsed().as_millis() as u64,
                ),
                Err(e) => ToolExecutionOutput::err(
                    "save_memory",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        "recall_memory" => execute_recall_memory(store, config.workspace.id, &call.arguments),
        "delete_memory" => {
            let key = call
                .arguments
                .get("key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if key.is_empty() {
                return ToolExecutionOutput::err(
                    "delete_memory",
                    "delete_memory requires a non-empty 'key'",
                    0,
                );
            }
            match store.delete_workspace_memory_by_key(config.workspace.id, key) {
                Ok(true) => ToolExecutionOutput::ok(
                    "delete_memory",
                    format!("Deleted workspace memory `{key}`."),
                    started.elapsed().as_millis() as u64,
                ),
                Ok(false) => ToolExecutionOutput::ok(
                    "delete_memory",
                    format!("No workspace memory found with key `{key}`."),
                    started.elapsed().as_millis() as u64,
                ),
                Err(e) => ToolExecutionOutput::err(
                    "delete_memory",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        "get_mesh_status" => {
            let Some(port) = delegation_port else {
                return ToolExecutionOutput::err(
                    "get_mesh_status",
                    "mesh status inspection is not enabled in this session",
                    started.elapsed().as_millis() as u64,
                );
            };
            execute_get_mesh_status(Arc::clone(port), &call.arguments).await
        }
        "get_goal_status" => {
            execute_get_goal_status(store, config, delegation_port.map(Arc::as_ref), &call.arguments)
        }
        "get_workspace_context" => execute_get_workspace_context(
            store,
            config,
            delegation_port.map(Arc::as_ref),
            &call.arguments,
        ),
        "delegate_subtasks" => {
            let Some(port) = delegation_port else {
                return ToolExecutionOutput::err(
                    "delegate_subtasks",
                    "mesh subagent delegation is not enabled in this session",
                    started.elapsed().as_millis() as u64,
                );
            };
            execute_delegate_subtasks(
                Arc::clone(port),
                Arc::clone(exec_port),
                config.workspace.clone(),
                config.worktree_path.clone(),
                strip_background_arg(&call.arguments),
                config.context_length,
                config.read_only,
                call.id.clone(),
                None,
            )
            .await
        }
        "escalate_to_coding_goal" => {
            let Some(port) = delegation_port else {
                return ToolExecutionOutput::err(
                    "escalate_to_coding_goal",
                    "autonomous goal escalation is not enabled in this session",
                    started.elapsed().as_millis() as u64,
                );
            };
            let title = call
                .arguments
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let prompt = call
                .arguments
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if title.is_empty() || prompt.is_empty() {
                return ToolExecutionOutput::err(
                    "escalate_to_coding_goal",
                    "escalate_to_coding_goal requires non-empty 'title' and 'prompt'",
                    started.elapsed().as_millis() as u64,
                );
            }
            let test_command_override = call
                .arguments
                .get("test_command_override")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let queue_only = call
                .arguments
                .get("queue_only")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            match port
                .escalate_to_coding_goal(SubmitCodingGoalRequest {
                    workspace_id: config.workspace.id,
                    title: title.clone(),
                    prompt,
                    test_command_override,
                    queue_only,
                })
                .await
            {
                Ok(bundle) => ToolExecutionOutput::ok(
                    "escalate_to_coding_goal",
                    format!(
                        "Created Autonomous Coding Goal `{}` (id: `{}`, status: `{:?}`) on workspace `{}`. The Conductor will plan the Task DAG, distribute subtasks across connected devices, verify tests in an isolated git worktree, and surface the diff in Review Queue.",
                        bundle.goal.title,
                        bundle.goal.id,
                        bundle.goal.status,
                        config.workspace.name
                    ),
                    started.elapsed().as_millis() as u64,
                ),
                Err(e) => ToolExecutionOutput::err(
                    "escalate_to_coding_goal",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        "revise_coding_goal" => {
            let Some(port) = delegation_port else {
                return ToolExecutionOutput::err(
                    "revise_coding_goal",
                    "coding goal revision is not enabled in this session",
                    started.elapsed().as_millis() as u64,
                );
            };
            let raw_id = call
                .arguments
                .get("goal_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let Ok(goal_id) = Uuid::parse_str(raw_id) else {
                return ToolExecutionOutput::err(
                    "revise_coding_goal",
                    format!("invalid or missing 'goal_id' UUID: '{raw_id}'"),
                    started.elapsed().as_millis() as u64,
                );
            };
            let revision_prompt = call
                .arguments
                .get("revision_prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if revision_prompt.is_empty() {
                return ToolExecutionOutput::err(
                    "revise_coding_goal",
                    "revise_coding_goal requires a non-empty 'revision_prompt'",
                    started.elapsed().as_millis() as u64,
                );
            }
            let test_command_override = call
                .arguments
                .get("test_command_override")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            match port
                .revise_coding_goal(RequestGoalRevision {
                    goal_id,
                    revision_prompt,
                    test_command_override,
                })
                .await
            {
                Ok(bundle) => ToolExecutionOutput::ok(
                    "revise_coding_goal",
                    format!(
                        "Started revision cycle on coding goal `{}` (id: `{}`, status: `{:?}`). The Conductor will re-run planning, edits, and verification inside the goal's existing git worktree.",
                        bundle.goal.title, bundle.goal.id, bundle.goal.status
                    ),
                    started.elapsed().as_millis() as u64,
                ),
                Err(e) => ToolExecutionOutput::err(
                    "revise_coding_goal",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        "run_queued_goals" => {
            let Some(port) = delegation_port else {
                return ToolExecutionOutput::err(
                    "run_queued_goals",
                    "queued goal execution is not enabled in this session",
                    started.elapsed().as_millis() as u64,
                );
            };
            match port.run_queued_goals().await {
                Ok(0) => ToolExecutionOutput::ok(
                    "run_queued_goals",
                    "No coding goals are currently in Queued status.",
                    started.elapsed().as_millis() as u64,
                ),
                Ok(n) => ToolExecutionOutput::ok(
                    "run_queued_goals",
                    format!("Started {n} queued coding goal(s). Use `get_goal_status` to monitor progress."),
                    started.elapsed().as_millis() as u64,
                ),
                Err(e) => ToolExecutionOutput::err(
                    "run_queued_goals",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        mcp_name if mcp_name.starts_with("mcp__") => {
            let rest = &mcp_name[5..];
            let Some((server, tool)) = rest.split_once("__") else {
                return ToolExecutionOutput::err(
                    mcp_name,
                    "invalid MCP tool name; expected mcp__<server>__<tool>",
                    0,
                );
            };
            let Some(mgr) = mcp_manager else {
                return ToolExecutionOutput::err(
                    mcp_name,
                    "MCP client manager is not enabled on this host",
                    0,
                );
            };
            match mgr.call_tool(server, tool, &call.arguments).await {
                Ok(out) => ToolExecutionOutput::ok(
                    mcp_name,
                    out,
                    started.elapsed().as_millis() as u64,
                ),
                Err(e) => ToolExecutionOutput::err(
                    mcp_name,
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        _ => {
            match exec_port
                .execute_tool(
                    config.workspace.clone(),
                    config.worktree_path.clone(),
                    call.name.clone(),
                    if call.arguments.is_null() {
                        json!({})
                    } else {
                        call.arguments.clone()
                    },
                )
                .await
            {
                Ok(out) => out,
                Err(e) => ToolExecutionOutput::err(
                    &call.name,
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
    }
}

/// Returns `true` if the tool is read-only / side-effect-free and safe to execute concurrently
/// alongside other concurrent-safe tool calls emitted in the same LLM turn.
fn is_concurrent_safe_tool(tool_name: &str) -> bool {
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
fn is_background_eligible(tool_name: &str, explicit_background: bool, grace_ms: u64) -> bool {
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

fn extract_background_flag(arguments: &Value) -> bool {
    arguments
        .get("background")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn strip_background_arg(arguments: &Value) -> Value {
    if let Some(obj) = arguments.as_object() {
        if obj.contains_key("background") {
            let mut cloned = obj.clone();
            cloned.remove("background");
            return Value::Object(cloned);
        }
    }
    arguments.clone()
}

struct ToolBatch<'a> {
    concurrent: bool,
    calls: Vec<&'a ToolCallRequest>,
}

/// Partitions a turn's tool calls into runs of consecutive concurrent-safe calls and serial calls,
/// preserving exact relative ordering around any mutating or stateful tool.
fn partition_tool_batches(calls: &[ToolCallRequest]) -> Vec<ToolBatch<'_>> {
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

fn execute_recall_memory(
    store: &SymphonyStore,
    workspace_id: Uuid,
    arguments: &Value,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let query = arguments.get("query").and_then(Value::as_str);
    match store.list_workspace_memories(workspace_id, query) {
        Ok(mems) if mems.is_empty() => ToolExecutionOutput::ok(
            "recall_memory",
            "No workspace memories found.",
            started.elapsed().as_millis() as u64,
        ),
        Ok(mems) => {
            let text = mems
                .iter()
                .map(|m| format!("- `{}`: {}", m.key, m.content))
                .collect::<Vec<_>>()
                .join("\n");
            ToolExecutionOutput::ok(
                "recall_memory",
                text,
                started.elapsed().as_millis() as u64,
            )
        }
        Err(e) => ToolExecutionOutput::err(
            "recall_memory",
            e.to_string(),
            started.elapsed().as_millis() as u64,
        ),
    }
}

struct CompletedBackgroundJob {
    job_id: String,
    tool_name: String,
    args_json: String,
    output: ToolExecutionOutput,
}

struct DetachedJob {
    job_id: String,
    tool_name: String,
    started_at: Instant,
    handle: tokio::task::JoinHandle<()>,
}

enum PendingResolution {
    Finished(ToolExecutionOutput),
    Detached(DetachedJob),
}

enum BatchCallOutcome {
    Finished(ToolExecutionOutput),
    Detached(DetachedJob),
}

struct PendingJobHandle {
    job_id: String,
    tool_name: String,
    started_at: Instant,
    handle: Option<tokio::task::JoinHandle<()>>,
    inline_rx: oneshot::Receiver<ToolExecutionOutput>,
}

impl PendingJobHandle {
    async fn await_with_grace(mut self, explicit_background: bool, grace_ms: u64) -> PendingResolution {
        if explicit_background {
            self.inline_rx.close();
            if let Ok(output) = self.inline_rx.try_recv() {
                return PendingResolution::Finished(output);
            }
            let handle = self.handle.take().expect("pending handle present");
            return PendingResolution::Detached(DetachedJob {
                job_id: self.job_id.clone(),
                tool_name: self.tool_name.clone(),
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

enum ManagedJob {
    Running {
        tool_name: String,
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

/// Manages detached background tool jobs for a single ReAct agent loop session.
/// Aborts any still-running jobs automatically on `Drop` so child processes never leak.
struct BackgroundJobManager {
    next_id: usize,
    jobs: BTreeMap<String, ManagedJob>,
    completed_tx: mpsc::UnboundedSender<CompletedBackgroundJob>,
    completed_rx: mpsc::UnboundedReceiver<CompletedBackgroundJob>,
    /// Completed job notices drained during `manage_job` that haven't been delivered to the
    /// model yet (keyed by `job_id` so returning a job's output inline won't duplicate it).
    pending_notices: Vec<(String, String)>,
}

impl BackgroundJobManager {
    fn new() -> Self {
        let (completed_tx, completed_rx) = mpsc::unbounded_channel();
        Self {
            next_id: 1,
            jobs: BTreeMap::new(),
            completed_tx,
            completed_rx,
            pending_notices: Vec::new(),
        }
    }

    fn has_running_jobs(&self) -> bool {
        self.jobs
            .values()
            .any(|j| matches!(j, ManagedJob::Running { .. }))
    }

    fn running_job_summaries(&self) -> Vec<String> {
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

    fn start_task(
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

        let handle = tokio::spawn(async move {
            let output = fut.await;
            if let Err(output) = inline_tx.send(output) {
                let _ = completed_tx.send(CompletedBackgroundJob {
                    job_id: job_id_clone,
                    tool_name: tool_name_clone,
                    args_json,
                    output,
                });
            }
        });

        PendingJobHandle {
            job_id,
            tool_name,
            started_at: Instant::now(),
            handle: Some(handle),
            inline_rx,
        }
    }

    fn register_detached(&mut self, detached: DetachedJob) -> String {
        let job_id = detached.job_id.clone();
        self.jobs.insert(
            job_id.clone(),
            ManagedJob::Running {
                tool_name: detached.tool_name,
                started_at: detached.started_at,
                handle: detached.handle,
            },
        );
        job_id
    }

    fn apply_completed<F>(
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

        on_event(AgentLoopEvent::BackgroundJobCompleted {
            job_id: completed.job_id.clone(),
            tool_name: completed.tool_name.clone(),
            success: completed.output.success,
            duration_ms: completed.output.duration_ms,
            output_preview: build_tool_output_preview(&completed.output.output, TOOL_OUTPUT_PREVIEW_MAX_CHARS),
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

    fn format_completed_notice(job_id: &str, tool_name: &str, output: &ToolExecutionOutput) -> String {
        let status = if output.success { "ok" } else { "error" };
        format!(
            "[Background Job Completed: {job_id} (`{tool_name}`, {status}, {}ms)]\n{}",
            output.duration_ms, output.output
        )
    }

    fn drain_completed_into_messages<F>(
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

    /// Waits up to `timeout` for at least one running background job to complete, returning any
    /// newly completed job notices.
    async fn wait_for_any_completion<F>(
        &mut self,
        timeout: Duration,
        config: &AgentLoopConfig,
        store: &SymphonyStore,
        modified_files: &mut Vec<String>,
        tool_calls_executed: &mut usize,
        on_event: &mut F,
    ) -> Vec<String>
    where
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
        if !notices.is_empty() || !self.has_running_jobs() {
            return notices;
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || !self.has_running_jobs() {
                break;
            }
            match tokio::time::timeout(remaining, self.completed_rx.recv()).await {
                Ok(Some(completed)) => {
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
                        break;
                    }
                }
                Ok(None) | Err(_) => break,
            }
        }
        notices
    }

    async fn handle_manage_job<F>(
        &mut self,
        arguments: &Value,
        config: &AgentLoopConfig,
        store: &SymphonyStore,
        modified_files: &mut Vec<String>,
        tool_calls_executed: &mut usize,
        on_event: &mut F,
    ) -> ToolExecutionOutput
    where
        F: FnMut(AgentLoopEvent) + Send,
    {
        let started = Instant::now();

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
                            tool_name,
                            started_at,
                            ..
                        } => format!(
                            "- {id}: `{tool_name}` [running, {}ms elapsed]",
                            started_at.elapsed().as_millis()
                        ),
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
                        tool_name,
                        started_at,
                        ..
                    }) => ToolExecutionOutput::ok(
                        "manage_job",
                        format!(
                            "Job `{id}` (`{tool_name}`) is still running ({}ms elapsed).",
                            started_at.elapsed().as_millis()
                        ),
                        started.elapsed().as_millis() as u64,
                    ),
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
                        tool_name,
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
                        let msg = match job_id {
                            Some(id) => format!(
                                "Job `{id}` is still running after waiting {timeout_secs}s."
                            ),
                            None => format!(
                                "No background job finished within {timeout_secs}s; jobs still running."
                            ),
                        };
                        return ToolExecutionOutput::ok(
                            "manage_job",
                            msg,
                            started.elapsed().as_millis() as u64,
                        );
                    }

                    match tokio::time::timeout(remaining, self.completed_rx.recv()).await {
                        Ok(Some(completed)) => {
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
                                    let notice =
                                        Self::format_completed_notice(&done_id, &tool_name, &output);
                                    self.pending_notices.push((done_id, notice));
                                }
                            }
                        }
                        Ok(None) | Err(_) => {
                            let msg = match job_id {
                                Some(id) => format!(
                                    "Job `{id}` is still running after waiting {timeout_secs}s."
                                ),
                                None => format!(
                                    "No background job finished within {timeout_secs}s; jobs still running."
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

/// Builds an always-on, fleet-aware Mesh Orchestration directive injected into the system prompt
/// whenever delegation/orchestration tools are enabled for the active agent loop.
async fn build_orchestration_guidance(
    port: &dyn SubagentDelegationPort,
    allowed_tool_names: &HashSet<String>,
    read_only: bool,
) -> Option<String> {
    let can_delegate = allowed_tool_names.contains("delegate_subtasks");
    let can_escalate = !read_only && allowed_tool_names.contains("escalate_to_coding_goal");
    if !can_delegate && !can_escalate {
        return None;
    }

    let mut lines: Vec<String> = Vec::new();
    let mut ready_remote_count: Option<usize> = None;
    let mut online_remote_count: Option<usize> = None;

    if let Ok(report) = port.mesh_status().await {
        let remote_online: Vec<&MeshDeviceStatus> = report
            .devices
            .iter()
            .filter(|d| d.node_id != report.local_node_id && d.online)
            .collect();
        let remote_ready: Vec<&MeshDeviceStatus> = remote_online
            .iter()
            .copied()
            .filter(|d| d.available_for_work && d.in_flight_slots < d.max_slots.max(1))
            .collect();

        ready_remote_count = Some(remote_ready.len());
        online_remote_count = Some(remote_online.len());

        if !remote_ready.is_empty() {
            let summary: Vec<String> = remote_ready
                .iter()
                .take(4)
                .map(|d| match d.loaded_model.as_deref() {
                    Some(m) if !m.is_empty() => format!("{} ({m})", d.display_name),
                    _ => d.display_name.clone(),
                })
                .collect();
            let more = if remote_ready.len() > 4 {
                format!(" +{} more", remote_ready.len() - 4)
            } else {
                String::new()
            };
            lines.push(format!(
                "Live Mesh Fleet: {} remote peer(s) idle and ready right now ({}{}).",
                remote_ready.len(),
                summary.join(", "),
                more
            ));
        } else if !remote_online.is_empty() {
            lines.push(format!(
                "Live Mesh Fleet: {} remote peer(s) online, currently busy or not sharing compute (call `get_mesh_status` to re-check).",
                remote_online.len()
            ));
        } else {
            lines.push(
                "Live Mesh Fleet: No remote peers are currently online (local node only)."
                    .to_string(),
            );
        }
    } else if allowed_tool_names.contains("get_mesh_status") {
        lines.push(
            "Call `get_mesh_status` when checking live LAN peer availability before fanning out parallel work."
                .to_string(),
        );
    }

    if can_delegate {
        match (ready_remote_count, online_remote_count) {
            (Some(0), Some(0)) => {
                lines.push(
                    "- Parallel Subagents (`delegate_subtasks`): Because no remote peers are online right now, handle small reads locally and avoid unnecessary `delegate_subtasks` fan-out unless you specifically need isolated subagent synthesis."
                        .to_string(),
                );
            }
            _ => {
                let write_hint = if read_only {
                    ""
                } else {
                    " For `role: \"coder\"` subtasks that should create or edit files directly on disk, pass `\"allow_writes\": true` and declare disjoint `target_files` (including new file paths to create) so the subagent receives `write_file`/`edit_file` instead of read-only tools."
                };
                lines.push(format!(
                    "- Parallel Subagents (`delegate_subtasks`): Be proactive about parallelizing work. Whenever a task spans 2+ independent files, crates, modules, or analysis angles (codebase audits, reviews, comparisons, architecture mapping, multi-area research), fan out self-contained subagents in parallel with `delegate_subtasks` (up to 24 per call, automatically paced across available peers; attach `target_files`, and pass `\"background\": true` if you want to keep inspecting locally in parallel) instead of reading everything serially yourself.{write_hint}"
                ));
            }
        }
    }

    if can_escalate {
        lines.push(
            "- Autonomous Coding Goals (`escalate_to_coding_goal` / `revise_coding_goal`): For substantial multi-file implementations, cross-module refactors, or feature builds that benefit from an isolated git worktree, parallel Task DAG execution, automated verification tests, and Review Queue diff approval, proactively escalate with `escalate_to_coding_goal` rather than performing a long risky edit chain directly in chat. For follow-up fixes to an existing goal, inspect it with `get_goal_status` and iterate via `revise_coding_goal`."
                .to_string(),
        );
    }

    lines.push(
        "- Playbook: For complex multi-step coordination, call `load_skill` with `mesh-delegation` to load the full Mesh Orchestration Playbook."
            .to_string(),
    );

    Some(format!("Mesh Orchestration:\n{}", lines.join("\n")))
}

/// Executes the `get_mesh_status` tool, formatting connected/paired LAN devices, telemetry,
/// slot utilization, and active delegations in a compact, LLM-friendly report.
async fn execute_get_mesh_status(
    port: Arc<dyn SubagentDelegationPort>,
    arguments: &Value,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let include_offline = arguments
        .get("include_offline")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    match port.mesh_status().await {
        Ok(report) => {
            let online_count = report.devices.iter().filter(|d| d.online).count();
            let available_count = report
                .devices
                .iter()
                .filter(|d| d.online && d.available_for_work)
                .count();
            let offline_count = report.devices.len().saturating_sub(online_count);

            let mut out = format!(
                "Local Node: {} (`{}`)\nConnected Mesh Devices: {} online ({} available for idle inference), {} offline paired\n",
                report.local_display_name,
                report.local_node_id,
                online_count,
                available_count,
                offline_count,
            );

            let shown: Vec<&MeshDeviceStatus> = report
                .devices
                .iter()
                .filter(|d| include_offline || d.online)
                .collect();

            if shown.is_empty() {
                out.push_str("\nNo paired mesh devices found.\n");
            } else {
                out.push_str("\nDevices:\n");
                for dev in shown {
                    let status_tag = if !dev.online {
                        "OFFLINE"
                    } else if dev.available_for_work {
                        "ONLINE · AVAILABLE"
                    } else {
                        "ONLINE · BUSY/UNAVAILABLE"
                    };
                    out.push_str(&format!(
                        "- {} (`{}`) [{}]",
                        dev.display_name, dev.node_id, status_tag
                    ));
                    if dev.online {
                        if let Some(plat) = dev.platform {
                            out.push_str(&format!(" | {}", plat.display_label()));
                        }
                        if let Some(state) = dev.state {
                            out.push_str(&format!(" | state={state:?}"));
                        }
                        let model_str = match (&dev.loaded_model, dev.has_cached_models) {
                            (Some(m), _) => {
                                if dev.param_billions > 0 {
                                    format!("{m} ({}B, {} ctx, {:.1} tok/s)", dev.param_billions, dev.context_length, dev.bench_tok_per_sec)
                                } else {
                                    format!("{m} ({} ctx, {:.1} tok/s)", dev.context_length, dev.bench_tok_per_sec)
                                }
                            }
                            (None, true) => "none loaded (cached models available)".to_string(),
                            (None, false) => "none".to_string(),
                        };
                        out.push_str(&format!("\n  model: {model_str}"));

                        let caps: Vec<&str> = dev
                            .capabilities
                            .iter()
                            .map(|c| match c {
                                NodeCapability::Inference => "inference",
                                NodeCapability::CodeExec => "code_exec",
                                NodeCapability::LanModelCache => "lan_model_cache",
                            })
                            .collect();
                        let caps_str = if caps.is_empty() {
                            "none".to_string()
                        } else {
                            caps.join(", ")
                        };

                        let power_str = match (dev.on_ac, dev.battery_pct) {
                            (Some(true), Some(pct)) => format!("AC ({pct}%)"),
                            (Some(true), None) => "AC".to_string(),
                            (Some(false), Some(pct)) => format!("Battery ({pct}%)"),
                            (Some(false), None) => "Battery".to_string(),
                            _ => "unknown".to_string(),
                        };
                        let thermal_str = match (dev.thermal, dev.peak_silicon_temp_c) {
                            (Some(t), Some(c)) => format!("{t:?} ({c:.1}°C)"),
                            (Some(t), None) => format!("{t:?}"),
                            _ => "unknown".to_string(),
                        };
                        out.push_str(&format!(
                            "\n  share_enabled={} | caps=[{}] | free_mem={} MB | power={} | thermal={} | slots={}/{}",
                            dev.share_enabled,
                            caps_str,
                            dev.free_mem_mb,
                            power_str,
                            thermal_str,
                            dev.in_flight_slots,
                            dev.max_slots,
                        ));
                    }
                    out.push('\n');
                }
            }

            if !report.active_delegations.is_empty() {
                out.push_str("\nActive Worker Delegations:\n");
                for del in &report.active_delegations {
                    out.push_str(&format!(
                        "- Goal `{}` ({}) / Task `{}` ({:?}) -> {} ({}) | handoffs={}\n",
                        del.goal_title,
                        del.goal_id,
                        del.task_title,
                        del.role,
                        del.worker_display_name,
                        if del.is_remote_worker { "remote" } else { "local" },
                        del.yield_handoffs,
                    ));
                }
            }

            ToolExecutionOutput::ok(
                "get_mesh_status",
                out,
                started.elapsed().as_millis() as u64,
            )
        }
        Err(e) => ToolExecutionOutput::err(
            "get_mesh_status",
            e.to_string(),
            started.elapsed().as_millis() as u64,
        ),
    }
}

/// Executes the `get_goal_status` tool by inspecting coding goals in SQLite and enriching with
/// live active delegations from `SubagentDelegationPort` when available.
fn execute_get_goal_status(
    store: &SymphonyStore,
    config: &AgentLoopConfig,
    delegation_port: Option<&dyn SubagentDelegationPort>,
    arguments: &Value,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let active_delegations = delegation_port
        .map(SubagentDelegationPort::active_delegations)
        .unwrap_or_default();

    if let Some(raw_id) = arguments
        .get("goal_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Ok(goal_id) = Uuid::parse_str(raw_id) else {
            return ToolExecutionOutput::err(
                "get_goal_status",
                format!("invalid 'goal_id' UUID: '{raw_id}'"),
                started.elapsed().as_millis() as u64,
            );
        };
        return match store.get_goal_bundle(goal_id) {
            Ok(Some(bundle)) => {
                let g = &bundle.goal;
                let mut out = format!(
                    "Coding Goal: {} (`{}`)\nStatus: {:?}\nWorkspace: {}\nBranch: {}\nWorktree: {}\nConductor: {}\nUpdated: {}\n",
                    g.title,
                    g.id,
                    g.status,
                    bundle
                        .workspace
                        .as_ref()
                        .map(|w| format!("{} (`{}`)", w.name, w.id))
                        .or_else(|| g.workspace_id.map(|id| id.to_string()))
                        .unwrap_or_else(|| "none".into()),
                    g.branch_name.as_deref().unwrap_or("none"),
                    g.worktree_path.as_deref().unwrap_or("none"),
                    g.conductor_node_id
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "unassigned".into()),
                    g.updated_at.to_rfc3339(),
                );

                if !bundle.tasks.is_empty() {
                    out.push_str(&format!("\nTask DAG ({} task(s)):\n", bundle.tasks.len()));
                    for t in &bundle.tasks {
                        let worker = t
                            .assigned_node_id
                            .as_ref()
                            .map(|id| format!(" | worker={id}"))
                            .unwrap_or_default();
                        let retries = if t.retry_count > 0 {
                            format!(" | retries={}", t.retry_count)
                        } else {
                            String::new()
                        };
                        out.push_str(&format!(
                            "- [{:?}] {:?}: {} (`{}`){}{}\n",
                            t.status, t.role, t.title, t.id, worker, retries
                        ));
                    }
                }

                let goal_delegations: Vec<&ActiveDelegationView> = active_delegations
                    .iter()
                    .filter(|d| d.goal_id == goal_id)
                    .collect();
                if !goal_delegations.is_empty() {
                    out.push_str("\nActive Delegations:\n");
                    for del in goal_delegations {
                        out.push_str(&format!(
                            "- {} ({:?}) on {} ({}) | handoffs={}\n",
                            del.task_title,
                            del.role,
                            del.worker_display_name,
                            if del.is_remote_worker { "remote" } else { "local" },
                            del.yield_handoffs
                        ));
                    }
                }

                if !bundle.artifacts.is_empty() {
                    out.push_str("\nRecent Artifacts:\n");
                    for art in bundle.artifacts.iter().rev().take(4) {
                        let preview: String = art.content_preview.chars().take(320).collect();
                        out.push_str(&format!(
                            "- [{:?}] {}: {}\n",
                            art.kind,
                            art.title,
                            preview.replace('\n', " ")
                        ));
                    }
                }

                let recent_notes: Vec<_> = bundle
                    .messages
                    .iter()
                    .filter(|m| {
                        matches!(
                            m.sender_role,
                            symphony_core::domain::MessageRole::System
                                | symphony_core::domain::MessageRole::Conductor
                        )
                    })
                    .rev()
                    .take(4)
                    .collect();
                if !recent_notes.is_empty() {
                    out.push_str("\nRecent Conductor/System Messages:\n");
                    for msg in recent_notes.into_iter().rev() {
                        let preview: String = msg.content.chars().take(280).collect();
                        out.push_str(&format!(
                            "- [{:?}] {}\n",
                            msg.sender_role,
                            preview.replace('\n', " ")
                        ));
                    }
                }

                ToolExecutionOutput::ok(
                    "get_goal_status",
                    out,
                    started.elapsed().as_millis() as u64,
                )
            }
            Ok(None) => ToolExecutionOutput::err(
                "get_goal_status",
                format!("coding goal '{goal_id}' not found"),
                started.elapsed().as_millis() as u64,
            ),
            Err(e) => ToolExecutionOutput::err(
                "get_goal_status",
                e.to_string(),
                started.elapsed().as_millis() as u64,
            ),
        };
    }

    let all_workspaces = arguments
        .get("all_workspaces")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .clamp(1, 30) as usize;

    match store.list_coding_goals() {
        Ok(goals) => {
            let filtered: Vec<_> = goals
                .into_iter()
                .filter(|g| all_workspaces || g.workspace_id == Some(config.workspace.id))
                .take(limit)
                .collect();

            if filtered.is_empty() {
                let scope = if all_workspaces {
                    "any workspace".to_string()
                } else {
                    format!("workspace `{}`", config.workspace.name)
                };
                return ToolExecutionOutput::ok(
                    "get_goal_status",
                    format!("No autonomous coding goals found for {scope}."),
                    started.elapsed().as_millis() as u64,
                );
            }

            let mut out = format!(
                "Autonomous Coding Goals ({} shown{}):\n",
                filtered.len(),
                if all_workspaces {
                    " across all workspaces"
                } else {
                    " for current workspace"
                }
            );
            for g in filtered {
                let branch = g.branch_name.as_deref().unwrap_or("none");
                let del_count = active_delegations
                    .iter()
                    .filter(|d| d.goal_id == g.id)
                    .count();
                let active_note = if del_count > 0 {
                    format!(" | active_delegations={del_count}")
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "- [{:?}] {} (`{}`) | branch={} | updated={}{}\n",
                    g.status,
                    g.title,
                    g.id,
                    branch,
                    g.updated_at.to_rfc3339(),
                    active_note
                ));
            }
            ToolExecutionOutput::ok(
                "get_goal_status",
                out,
                started.elapsed().as_millis() as u64,
            )
        }
        Err(e) => ToolExecutionOutput::err(
            "get_goal_status",
            e.to_string(),
            started.elapsed().as_millis() as u64,
        ),
    }
}

/// Executes the `get_workspace_context` tool, surfacing current workspace configuration,
/// `code_exec` host locality, active worktree path, and other registered workspaces.
fn execute_get_workspace_context(
    store: &SymphonyStore,
    config: &AgentLoopConfig,
    delegation_port: Option<&dyn SubagentDelegationPort>,
    arguments: &Value,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let include_all = arguments
        .get("include_all_workspaces")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let local_ident = delegation_port.and_then(SubagentDelegationPort::local_node_identity);
    let ws = &config.workspace;

    let exec_locality = match (&ws.owner_node_id, &local_ident) {
        (None, _) => "local".to_string(),
        (Some(owner), Some((local_id, _))) if owner.as_str() == local_id.as_str() => {
            format!("local (`{owner}`)")
        }
        (Some(owner), _) => {
            let label = ws
                .owner_display_name
                .as_deref()
                .unwrap_or("remote peer");
            format!("remote: {label} (`{owner}`)")
        }
    };

    let mut out = format!(
        "Current Workspace: {} (`{}`)\nRoot Path: `{}`\nActive Worktree Path: `{}`{}\nDefault Branch: `{}`\nConfigured Test Command: {}\ncode_exec Host: {}\n",
        ws.name,
        ws.id,
        ws.root_path,
        config.worktree_path,
        if config.worktree_path != ws.root_path {
            " (isolated worktree)"
        } else {
            ""
        },
        ws.default_branch,
        ws.test_command
            .as_deref()
            .map(|c| format!("`{c}`"))
            .unwrap_or_else(|| "(auto-detect)".into()),
        exec_locality,
    );

    if include_all {
        if let Ok(all) = store.list_workspaces() {
            let others: Vec<_> = all.into_iter().filter(|w| w.id != ws.id).collect();
            if !others.is_empty() {
                out.push_str(&format!("\nOther Registered Workspaces ({}):\n", others.len()));
                for other in others {
                    let owner = other
                        .owner_display_name
                        .as_deref()
                        .or_else(|| other.owner_node_id.as_ref().map(|id| id.as_str()))
                        .unwrap_or("local");
                    out.push_str(&format!(
                        "- {} (`{}`) | branch=`{}` | host={} | path=`{}`\n",
                        other.name, other.id, other.default_branch, owner, other.root_path
                    ));
                }
            }
        }
    }

    ToolExecutionOutput::ok(
        "get_workspace_context",
        out,
        started.elapsed().as_millis() as u64,
    )
}

const TOOL_OUTPUT_PREVIEW_MAX_CHARS: usize = 2_400;
const SUBAGENT_MAX_TARGET_FILES: usize = 8;
const SUBAGENT_TARGET_FILES_TOTAL_BUDGET: usize = 28_000;
const SUBAGENT_TARGET_FILE_MAX_LINES: usize = 1_500;

/// Strips `<think>...</think>` reasoning blocks (including unclosed trailing `<think>` blocks)
/// from subagent outputs so chain-of-thought does not consume parent context or UI preview budgets.
/// If a model only emitted reasoning and no visible final answer, falls back to a clearly labelled
/// excerpt of the reasoning so the caller is not handed an empty string.
pub(crate) fn strip_think_blocks(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let open_tag = "<think>";
    let close_tag = "</think>";

    let mut visible = String::with_capacity(raw.len());
    let mut reasoning_fallback = String::new();
    let mut cursor = 0usize;

    while let Some(rel_start) = lower[cursor..].find(open_tag) {
        let start = cursor + rel_start;
        visible.push_str(&raw[cursor..start]);
        let after_open = start + open_tag.len();
        if let Some(rel_end) = lower[after_open..].find(close_tag) {
            let end = after_open + rel_end;
            let inner = raw[after_open..end].trim();
            if !inner.is_empty() {
                if !reasoning_fallback.is_empty() {
                    reasoning_fallback.push('\n');
                }
                reasoning_fallback.push_str(inner);
            }
            cursor = end + close_tag.len();
        } else {
            let inner = raw[after_open..].trim();
            if !inner.is_empty() {
                if !reasoning_fallback.is_empty() {
                    reasoning_fallback.push('\n');
                }
                reasoning_fallback.push_str(inner);
            }
            cursor = raw.len();
            break;
        }
    }
    if cursor < raw.len() {
        visible.push_str(&raw[cursor..]);
    }

    let cleaned = visible.trim();
    if !cleaned.is_empty() {
        return cleaned.to_string();
    }
    let fallback = reasoning_fallback.trim();
    if !fallback.is_empty() {
        return format!("[Incomplete reasoning — no final answer emitted]\n{fallback}");
    }
    String::new()
}

/// Builds a clean UI/event preview for tool output, clipping at a word/line boundary with `…`
/// when exceeding `max_chars`.
pub(crate) fn build_tool_output_preview(output: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = output.chars().count();
    if count <= max_chars {
        return output.to_string();
    }
    let mut clipped: String = output.chars().take(max_chars.saturating_sub(1)).collect();
    if let Some(pos) = clipped.rfind(|c: char| c.is_whitespace()) {
        if pos > clipped.len() * 3 / 4 {
            clipped.truncate(pos);
        }
    }
    let trimmed = clipped.trim_end();
    format!("{trimmed}…")
}

/// Detects whether a `read_file` header (`File: <path> (lines 1-N of TOTAL)`) indicates more lines
/// exist beyond `max_lines`.
fn file_header_indicates_more_lines(read_file_output: &str, max_lines: usize) -> bool {
    let Some(first_line) = read_file_output.lines().next() else {
        return false;
    };
    let Some(of_idx) = first_line.rfind(" of ") else {
        return false;
    };
    let rest = &first_line[of_idx + 4..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits
        .parse::<usize>()
        .map(|total| total > max_lines)
        .unwrap_or(false)
}

/// Awaits `fut` while forwarding any live [`SubagentProgressUpdate`] events to `on_event`.
async fn await_with_subagent_progress<Fut, T, F>(
    fut: Fut,
    progress_rx: &mut tokio::sync::mpsc::UnboundedReceiver<SubagentProgressUpdate>,
    on_event: &mut F,
) -> T
where
    Fut: Future<Output = T>,
    F: FnMut(AgentLoopEvent),
{
    tokio::pin!(fut);
    loop {
        tokio::select! {
            biased;
            Some(update) = progress_rx.recv() => {
                on_event(AgentLoopEvent::SubagentProgress(update));
            }
            res = &mut fut => {
                while let Ok(update) = progress_rx.try_recv() {
                    on_event(AgentLoopEvent::SubagentProgress(update));
                }
                return res;
            }
        }
    }
}

/// Normalizes a workspace-relative path for disjoint subagent file-ownership checks.
/// Returns `None` for empty, absolute, or parent-escaping (`..`) paths.
pub(crate) fn normalize_rel_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim().replace('\\', "/");
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return None;
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        match seg {
            "" | "." => continue,
            ".." => return None,
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Executes the `delegate_subtasks` tool by reading any optional `target_files` and fanning out
/// subtasks across connected mesh workers via `SubagentDelegationPort`.
#[allow(clippy::too_many_arguments)]
async fn execute_delegate_subtasks(
    port: Arc<dyn SubagentDelegationPort>,
    exec_port: Arc<dyn WorkspaceExecPort>,
    workspace: RegisteredWorkspace,
    worktree_path: String,
    clean_args: Value,
    parent_context_length: Option<u32>,
    session_read_only: bool,
    call_id: String,
    progress_tx: Option<tokio::sync::mpsc::UnboundedSender<SubagentProgressUpdate>>,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let Some(items) = clean_args.get("subtasks").and_then(Value::as_array) else {
        return ToolExecutionOutput::err(
            "delegate_subtasks",
            "delegate_subtasks requires a non-empty 'subtasks' array",
            started.elapsed().as_millis() as u64,
        );
    };
    if items.is_empty() {
        return ToolExecutionOutput::err(
            "delegate_subtasks",
            "subtasks array cannot be empty",
            started.elapsed().as_millis() as u64,
        );
    }

    let batch_allow_writes = clean_args.get("allow_writes").and_then(Value::as_bool);
    let mut claimed_write_files: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();

    let skipped_count = items.len().saturating_sub(MAX_DELEGATED_SUBTASKS);
    let mut specs = Vec::with_capacity(items.len().min(MAX_DELEGATED_SUBTASKS));
    for (idx, item) in items.iter().take(MAX_DELEGATED_SUBTASKS).enumerate() {
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("Subtask {}", idx + 1));
        let raw_prompt = item
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if raw_prompt.is_empty() {
            continue;
        }
        let role = match item
            .get("role")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("coder") => AgentRole::Coder,
            _ => AgentRole::Researcher,
        };
        let explicit_item_writes = item.get("allow_writes").and_then(Value::as_bool);
        if explicit_item_writes == Some(true) && role != AgentRole::Coder {
            return ToolExecutionOutput::err(
                "delegate_subtasks",
                format!(
                    "subtask '{title}' requested allow_writes=true with role={role:?}; scoped writes are only permitted for role='coder'"
                ),
                started.elapsed().as_millis() as u64,
            );
        }
        let explicit_writes = explicit_item_writes.or(batch_allow_writes);
        if explicit_writes == Some(true) && role == AgentRole::Coder && session_read_only {
            return ToolExecutionOutput::err(
                "delegate_subtasks",
                "write-enabled subagents are not permitted in a read-only session",
                started.elapsed().as_millis() as u64,
            );
        }

        let mut full_prompt = raw_prompt.to_string();
        let mut owned_target_files: Vec<String> = Vec::new();
        let mut allow_writes = false;
        if let Some(files) = item.get("target_files").and_then(Value::as_array) {
            let paths: Vec<String> = files
                .iter()
                .filter_map(|v| v.as_str().map(str::trim))
                .filter(|s| !s.is_empty())
                .take(SUBAGENT_MAX_TARGET_FILES)
                .map(ToString::to_string)
                .collect();
            if role == AgentRole::Coder && explicit_writes == Some(true) {
                allow_writes = true;
                for p in &paths {
                    let Some(norm) = normalize_rel_path(p) else {
                        return ToolExecutionOutput::err(
                            "delegate_subtasks",
                            format!(
                                "subtask '{title}' has invalid write target_file '{p}' (must be a relative path inside the workspace)"
                            ),
                            started.elapsed().as_millis() as u64,
                        );
                    };
                    if let Some(other_title) = claimed_write_files.get(&norm) {
                        return ToolExecutionOutput::err(
                            "delegate_subtasks",
                            format!(
                                "overlapping write target_file '{norm}' claimed by both '{other_title}' and '{title}'; write-enabled coder subtasks must own disjoint target_files"
                            ),
                            started.elapsed().as_millis() as u64,
                        );
                    }
                    claimed_write_files.insert(norm.clone(), title.clone());
                    owned_target_files.push(norm);
                }
            } else if role == AgentRole::Coder
                && explicit_writes.is_none()
                && !session_read_only
                && !paths.is_empty()
            {
                // Auto-enable scoped writes for Coder subtasks that declare valid, disjoint
                // target_files in a writable session (unless the caller opted out with allow_writes=false).
                let normalized: Option<Vec<String>> = paths
                    .iter()
                    .map(|p| normalize_rel_path(p))
                    .collect();
                if let Some(norms) = normalized {
                    let mut seen_local = HashSet::new();
                    let all_disjoint = norms.iter().all(|n| {
                        !claimed_write_files.contains_key(n) && seen_local.insert(n.clone())
                    });
                    if all_disjoint {
                        allow_writes = true;
                        for norm in norms {
                            claimed_write_files.insert(norm.clone(), title.clone());
                            owned_target_files.push(norm);
                        }
                    }
                }
            }
            if !paths.is_empty() {
                let per_file_budget =
                    (SUBAGENT_TARGET_FILES_TOTAL_BUDGET / paths.len().max(1)).clamp(6_000, 24_000);
                let mut attached = String::new();
                for p in &paths {
                    match exec_port
                        .execute_tool(
                            workspace.clone(),
                            worktree_path.clone(),
                            "read_file".into(),
                            json!({ "path": p, "start_line": 1, "end_line": SUBAGENT_TARGET_FILE_MAX_LINES }),
                        )
                        .await
                    {
                        Ok(out) if out.success => {
                            let char_count = out.output.chars().count();
                            let clipped_by_budget = char_count > per_file_budget;
                            let snippet: String = if clipped_by_budget {
                                out.output.chars().take(per_file_budget).collect()
                            } else {
                                out.output.clone()
                            };
                            let truncated_by_tool = out.output.contains("...[truncated]...")
                                || file_header_indicates_more_lines(&out.output, SUBAGENT_TARGET_FILE_MAX_LINES);
                            attached.push_str(&format!("\n\n--- File: `{p}` ---\n{snippet}\n"));
                            if clipped_by_budget || truncated_by_tool {
                                attached.push_str(&format!(
                                    "[Note: `{p}` was partially truncated to fit the initial attachment budget. Call `read_file` with `start_line`/`end_line` to read the remaining lines.]\n"
                                ));
                            }
                        }
                        Ok(out) => {
                            let reason = out.output.lines().next().unwrap_or("unreadable").trim();
                            if allow_writes {
                                attached.push_str(&format!(
                                    "\n\n--- File: `{p}` (new file — does not exist yet; create it with `write_file`) ---\n"
                                ));
                            } else {
                                attached.push_str(&format!(
                                    "\n\n--- File: `{p}` (unavailable: {reason}) ---\n"
                                ));
                            }
                        }
                        Err(err) => {
                            attached.push_str(&format!(
                                "\n\n--- File: `{p}` (unavailable: {err}) ---\n"
                            ));
                        }
                    }
                }
                if !attached.is_empty() {
                    full_prompt.push_str(&attached);
                }
            }
        }
        if (allow_writes || (role == AgentRole::Coder && explicit_writes == Some(true)))
            && owned_target_files.is_empty()
        {
            return ToolExecutionOutput::err(
                "delegate_subtasks",
                format!(
                    "write-enabled coder subtask '{title}' must declare at least one target_file"
                ),
                started.elapsed().as_millis() as u64,
            );
        }

        let sys_prompt = match (role, allow_writes) {
            (AgentRole::Coder, true) => format!(
                "You are a Symphony Coder subagent working on `{}` inside workspace `{}`. You have read-only workspace tools (`read_file`, `grep_search`, `list_dir`, `find_files`, `symbol_outline`) plus scoped write tools (`edit_file`, `write_file`) strictly confined to your owned target files: [{}]. Do not attempt to modify any other files. Apply your changes cleanly and return a concise summary of what you edited.",
                title,
                workspace.name,
                owned_target_files.join(", ")
            ),
            (AgentRole::Coder, false) => format!(
                "You are a Symphony Coder subagent working on `{}` inside workspace `{}`. You have read-only workspace tools (`read_file`, `grep_search`, `list_dir`, `find_files`, `symbol_outline`) — if an attached file is truncated or another referenced file is missing, use those tools to inspect the remaining lines or files before answering. Provide concise, accurate code or technical analysis for your assigned subtask.",
                title, workspace.name
            ),
            _ => format!(
                "You are a Symphony Researcher subagent working on `{}` inside workspace `{}`. You have read-only workspace tools (`read_file`, `grep_search`, `list_dir`, `find_files`, `symbol_outline`) — if an attached file is truncated or another referenced file is missing, use those tools to inspect the remaining lines or files before answering. Analyze the context and return a concise, high-signal technical brief.",
                title, workspace.name
            ),
        };

        specs.push(SubagentTaskSpec {
            title,
            role,
            system_prompt: sys_prompt,
            user_prompt: full_prompt,
            workspace: Some(workspace.clone()),
            worktree_path: Some(worktree_path.clone()),
            allow_writes,
            owned_target_files,
        });
    }

    if specs.is_empty() {
        return ToolExecutionOutput::err(
            "delegate_subtasks",
            "no valid subtasks with non-empty prompts were provided",
            started.elapsed().as_millis() as u64,
        );
    }

    match port
        .delegate_subtasks_with_progress(specs, call_id, progress_tx)
        .await
    {
        Ok(results) => {
            let total_char_budget = match parent_context_length.filter(|&c| c > 0) {
                Some(ctx) => ((ctx as usize).saturating_mul(35) / 100)
                    .saturating_mul(7)
                    .saturating_div(2)
                    .clamp(4_000, 48_000),
                None => 24_000,
            };
            let per_subagent_char_budget =
                (total_char_budget / results.len().max(1)).clamp(600, 24_000);

            let mut rendered = String::new();
            if skipped_count > 0 {
                rendered.push_str(&format!(
                    "[Note: {} subtasks were requested; executed the first {} and skipped {}. Split larger batches across multiple calls if needed.]\n\n",
                    items.len(),
                    MAX_DELEGATED_SUBTASKS,
                    skipped_count
                ));
            }
            let mut all_modified_files: Vec<String> = Vec::new();
            for (i, r) in results.iter().enumerate() {
                if i > 0 {
                    rendered.push_str("\n\n");
                }
                for f in &r.modified_files {
                    if !all_modified_files.contains(f) {
                        all_modified_files.push(f.clone());
                    }
                }
                let cleaned = strip_think_blocks(&r.content);
                let trimmed = cleaned.trim();
                let body = if trimmed.chars().count() > per_subagent_char_budget {
                    let clipped: String = trimmed.chars().take(per_subagent_char_budget).collect();
                    format!("{clipped}\n...[truncated to fit parent context]")
                } else {
                    trimmed.to_string()
                };
                let routing_line = if r.routing_notes.is_empty() {
                    String::new()
                } else {
                    format!("[Routing: {}]\n", r.routing_notes.join("; "))
                };
                rendered.push_str(&format!(
                    "### Subagent {}: {} ({:?} on {} · {}, {:.1} tok/s)\n{}{}",
                    i + 1,
                    r.title,
                    r.role,
                    r.responder_display_name,
                    r.model_id,
                    r.tok_per_sec,
                    routing_line,
                    body
                ));
            }
            ToolExecutionOutput::ok_with_files(
                "delegate_subtasks",
                rendered,
                started.elapsed().as_millis() as u64,
                all_modified_files,
            )
        }
        Err(e) => ToolExecutionOutput::err(
            "delegate_subtasks",
            e.to_string(),
            started.elapsed().as_millis() as u64,
        ),
    }
}

/// Builds a `'static` future for any background-eligible tool (`run_shell`, `run_tests`,
/// `run_linter`, `delegate_subtasks`, `mcp__*`, web/remote git tools).
fn build_backgroundable_tool_future(
    config: &AgentLoopConfig,
    call: &ToolCallRequest,
    exec_port: &Arc<dyn WorkspaceExecPort>,
    mcp_manager: Option<&McpClientManager>,
    delegation_port: Option<&Arc<dyn SubagentDelegationPort>>,
    progress_tx: Option<tokio::sync::mpsc::UnboundedSender<SubagentProgressUpdate>>,
) -> Option<Pin<Box<dyn Future<Output = ToolExecutionOutput> + Send + 'static>>> {
    let clean_args = strip_background_arg(&call.arguments);

    if call.name == "delegate_subtasks" {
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
                Ok(out) => ToolExecutionOutput::ok(
                    mcp_name,
                    out,
                    started.elapsed().as_millis() as u64,
                ),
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
fn record_call_outcome<F>(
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

            on_event(AgentLoopEvent::ToolEnd {
                turn,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                success: exec_out.success,
                duration_ms: exec_out.duration_ms,
                output_preview: build_tool_output_preview(&exec_out.output, TOOL_OUTPUT_PREVIEW_MAX_CHARS),
                modified_files: exec_out.modified_files.clone(),
            });

            let raw_tool_msg = if exec_out.success {
                exec_out.output
            } else {
                format!("ERROR: {}", exec_out.output)
            };
            let tool_msg = cap_tool_output_for_context(&raw_tool_msg, config.context_length);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use chrono::Utc;
    use symphony_core::domain::{
        ComputeTelemetry, CpuArch, NodeCapability, NodeId, NodeLifecycleState, OsFamily,
        PowerTelemetry, ThermalStatus,
    };
    use symphony_exec::{
        execute_exec_tool, ApplyChangesResult, DiscardWorktreeResult, MergeWorktreeResult,
        VerificationReport, WorkspaceFileContent, WorkspaceSnapshot, WorktreeDiffSummary,
        WorktreeProvisionResult,
    };

    struct LocalTestExecPort;

    impl WorkspaceExecPort for LocalTestExecPort {
        fn provision_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<WorktreeProvisionResult>> {
            unimplemented!()
        }
        fn snapshot_files(&self, _ws: RegisteredWorkspace, _wt: String) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
            unimplemented!()
        }
        fn read_files(&self, _ws: RegisteredWorkspace, _wt: String, _p: Vec<String>) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
            unimplemented!()
        }
        fn apply_coder_output(&self, _ws: RegisteredWorkspace, _wt: String, _o: String) -> BoxFuture<'_, Result<ApplyChangesResult>> {
            unimplemented!()
        }
        fn run_verification(&self, _ws: RegisteredWorkspace, _wt: String, _c: Option<String>) -> BoxFuture<'_, Result<VerificationReport>> {
            unimplemented!()
        }
        fn capture_diff_and_checkpoint(&self, _ws: RegisteredWorkspace, _wt: String, _m: String) -> BoxFuture<'_, Result<WorktreeDiffSummary>> {
            unimplemented!()
        }
        fn merge_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid, _t: String) -> BoxFuture<'_, Result<MergeWorktreeResult>> {
            unimplemented!()
        }
        fn discard_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<DiscardWorktreeResult>> {
            unimplemented!()
        }
        fn execute_tool(
            &self,
            workspace: RegisteredWorkspace,
            worktree_path: String,
            tool_name: String,
            arguments: Value,
        ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
            Box::pin(async move {
                let manifest = symphony_core::domain::CapabilityManifest {
                    node_id: NodeId::new("node_local_test").unwrap(),
                    display_name: "Test".into(),
                    os: OsFamily::Macos,
                    arch: CpuArch::Arm64,
                    state: NodeLifecycleState::IdleEligible,
                    power: PowerTelemetry {
                        on_ac: true,
                        battery_pct: 100,
                        thermal: ThermalStatus::Nominal,
                        battery_temp_c: None,
                        silicon_temp_c: None,
                        gpu_temp_c: None,
                    },
                    compute: ComputeTelemetry {
                        share_enabled: true,
                        loaded_model: None,
                        param_billions: 14,
                        context_length: 16_384,
                        bench_tok_per_sec: 30.0,
                        free_mem_mb: 16_000,
                        supports_vision: false,
                        supports_audio: false,
                    },
                    capabilities: vec![NodeCapability::Inference, NodeCapability::CodeExec],
                };
                execute_exec_tool(
                    &manifest,
                    std::path::Path::new(&workspace.root_path),
                    std::path::Path::new(&worktree_path),
                    &tool_name,
                    &arguments,
                )
                .await
            })
        }
    }

    struct ScriptedMultiTurnLlm {
        step: AtomicUsize,
    }

    impl AgentLlmPort for ScriptedMultiTurnLlm {
        fn complete_turn<'a>(
            &'a self,
            _messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let turn = self.step.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                match turn {
                    0 => Ok(ToolChatCompletionOutput {
                        content: "I will load the debugger skill and read app.py.".into(),
                        tool_calls: vec![
                            ToolCallRequest {
                                id: "c1".into(),
                                name: "load_skill".into(),
                                arguments: json!({"name": "bug-hunter-debugger"}),
                            },
                            ToolCallRequest {
                                id: "c2".into(),
                                name: "read_file".into(),
                                arguments: json!({"path": "app.py"}),
                            },
                        ],
                        tokens_generated: 24,
                        tok_per_sec: 40.0,
                        model_id: "mock-14b".into(),
                    }),
                    1 => Ok(ToolChatCompletionOutput {
                        content: "Found the bug! Editing app.py and saving a memory note.".into(),
                        tool_calls: vec![
                            ToolCallRequest {
                                id: "c3".into(),
                                name: "edit_file".into(),
                                arguments: json!({
                                    "path": "app.py",
                                    "target": "return a - b",
                                    "replacement": "return a + b"
                                }),
                            },
                            ToolCallRequest {
                                id: "c4".into(),
                                name: "save_memory".into(),
                                arguments: json!({
                                    "key": "math-module",
                                    "content": "app.py contains core addition helper"
                                }),
                            },
                        ],
                        tokens_generated: 30,
                        tok_per_sec: 42.0,
                        model_id: "mock-14b".into(),
                    }),
                    _ => Ok(ToolChatCompletionOutput {
                        content: "Fixed `add` in `app.py` and verified.".into(),
                        tool_calls: vec![],
                        tokens_generated: 12,
                        tok_per_sec: 45.0,
                        model_id: "mock-14b".into(),
                    }),
                }
            })
        }
    }

    #[tokio::test]
    async fn multi_turn_react_loop_loads_skill_reads_edits_and_persists_invocations() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("app.py"), "def add(a, b):\n    return a - b\n").unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", repo.display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Fix add bug", "Fix add bug in app.py", None)
            .unwrap();

        let cfg = AgentLoopConfig {
            role: AgentRole::Coder,
            max_turns: None,
            context_length: Some(16_384),
            read_only: false,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: true,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: None,
        };

        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
        let llm = ScriptedMultiTurnLlm {
            step: AtomicUsize::new(0),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        let mut events = Vec::new();
        let res = run_agent_loop(
            &cfg,
            "You are Symphony Coder.",
            "Fix the bug in app.py",
            vec![],
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            |ev| events.push(ev),
        )
        .await
        .unwrap();

        assert_eq!(res.tool_calls_executed, 4);
        assert_eq!(res.modified_files, vec!["app.py".to_string()]);
        assert!(res.final_content.contains("Fixed `add`"));

        let updated_file = std::fs::read_to_string(repo.join("app.py")).unwrap();
        assert!(updated_file.contains("return a + b"));

        let invocations = store.list_tool_invocations_for_goal(goal.id).unwrap();
        assert_eq!(invocations.len(), 4);
        assert!(invocations.iter().all(|i| i.success));

        let memories = store.list_workspace_memories(ws.id, Some("math")).unwrap();
        assert_eq!(memories.len(), 1);
        assert_eq!(memories[0].key, "math-module");
        let _ = Utc::now();
    }

    #[tokio::test]
    async fn compact_context_tool_compacts_history_and_continues() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("notes.txt"), "hello world\n".repeat(400)).unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", repo.display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Compact test", "Inspect notes.txt", None)
            .unwrap();

        struct CompactingLlm {
            step: AtomicUsize,
            seen_compacted_msg: std::sync::atomic::AtomicBool,
            seen_notice: std::sync::atomic::AtomicBool,
        }

        impl AgentLlmPort for CompactingLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                let turn = self.step.fetch_add(1, Ordering::SeqCst);
                if messages
                    .iter()
                    .any(|m| m.content.as_deref().unwrap_or("").contains("choose one of two options"))
                {
                    self.seen_notice.store(true, Ordering::SeqCst);
                }
                if messages
                    .iter()
                    .any(|m| m.content.as_deref().unwrap_or("").contains("[Context Compacted]"))
                {
                    self.seen_compacted_msg.store(true, Ordering::SeqCst);
                }
                Box::pin(async move {
                    match turn {
                        0 => Ok(ToolChatCompletionOutput {
                            content: "Reading notes.txt".into(),
                            tool_calls: vec![ToolCallRequest {
                                id: "r1".into(),
                                name: "read_file".into(),
                                arguments: json!({"path": "notes.txt"}),
                            }],
                            tokens_generated: 10,
                            tok_per_sec: 30.0,
                            model_id: "mock".into(),
                        }),
                        1 => Ok(ToolChatCompletionOutput {
                            content: "Compacting context to free space.".into(),
                            tool_calls: vec![ToolCallRequest {
                                id: "c1".into(),
                                name: "compact_context".into(),
                                arguments: json!({
                                    "summary": "Read notes.txt containing repeated hello world lines. Ready to finish."
                                }),
                            }],
                            tokens_generated: 15,
                            tok_per_sec: 30.0,
                            model_id: "mock".into(),
                        }),
                        _ => Ok(ToolChatCompletionOutput {
                            content: "Finished cleanly after compacting context.".into(),
                            tool_calls: vec![],
                            tokens_generated: 12,
                            tok_per_sec: 30.0,
                            model_id: "mock".into(),
                        }),
                    }
                })
            }
        }

        // Choose a context_length such that reading notes.txt pushes usage into the 78%-90% nudge band
        // without triggering the 90% hard wrap-up ceiling.
        let cfg = AgentLoopConfig {
            role: AgentRole::Researcher,
            max_turns: None,
            context_length: Some(4_600),
            read_only: true,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: None,
        };

        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
        let llm = CompactingLlm {
            step: AtomicUsize::new(0),
            seen_compacted_msg: std::sync::atomic::AtomicBool::new(false),
            seen_notice: std::sync::atomic::AtomicBool::new(false),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        let res = run_agent_loop(
            &cfg,
            "You are a researcher.",
            "Inspect notes.txt",
            vec![],
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            |_| {},
        )
        .await
        .unwrap();

        assert!(llm.seen_notice.load(Ordering::SeqCst));
        assert!(llm.seen_compacted_msg.load(Ordering::SeqCst));
        assert!(res.final_content.contains("Finished cleanly after compacting"));
        assert_eq!(res.turns_used, 3);
    }

    #[tokio::test]
    async fn critical_context_limit_triggers_graceful_wrap_up_with_tools_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("huge.txt"), "abcdefghij".repeat(800)).unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", repo.display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Wrap up test", "Read huge.txt", None)
            .unwrap();

        struct WrapUpLlm {
            step: AtomicUsize,
            saw_tools_disabled_on_wrap_up: std::sync::atomic::AtomicBool,
        }

        impl AgentLlmPort for WrapUpLlm {
            fn complete_turn<'a>(
                &'a self,
                _messages: Vec<AgentChatMessage>,
                openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                let turn = self.step.fetch_add(1, Ordering::SeqCst);
                if turn == 1 && openai_tools.is_empty() {
                    self.saw_tools_disabled_on_wrap_up
                        .store(true, Ordering::SeqCst);
                }
                Box::pin(async move {
                    if turn == 0 {
                        Ok(ToolChatCompletionOutput {
                            content: "Reading huge.txt".into(),
                            tool_calls: vec![ToolCallRequest {
                                id: "h1".into(),
                                name: "read_file".into(),
                                arguments: json!({"path": "huge.txt"}),
                            }],
                            tokens_generated: 10,
                            tok_per_sec: 30.0,
                            model_id: "mock".into(),
                        })
                    } else {
                        Ok(ToolChatCompletionOutput {
                            content: "Graceful wrap-up summary: read huge.txt and summarized progress.".into(),
                            tool_calls: vec![],
                            tokens_generated: 20,
                            tok_per_sec: 30.0,
                            model_id: "mock".into(),
                        })
                    }
                })
            }
        }

        let cfg = AgentLoopConfig {
            role: AgentRole::Researcher,
            max_turns: None,
            context_length: Some(1_500),
            read_only: true,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: None,
        };

        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
        let llm = WrapUpLlm {
            step: AtomicUsize::new(0),
            saw_tools_disabled_on_wrap_up: std::sync::atomic::AtomicBool::new(false),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        let res = run_agent_loop(
            &cfg,
            "You are a researcher.",
            "Read huge.txt",
            vec![],
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            |_| {},
        )
        .await
        .unwrap();

        assert!(llm.saw_tools_disabled_on_wrap_up.load(Ordering::SeqCst));
        assert!(res.final_content.contains("Graceful wrap-up summary"));
        assert_eq!(res.turns_used, 2);
    }

    #[tokio::test]
    async fn uncapped_loop_runs_past_former_12_turn_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for i in 0..15 {
            std::fs::write(repo.join(format!("f{i}.txt")), format!("content {i}")).unwrap();
        }

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", repo.display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Long task", "Read 15 files", None)
            .unwrap();

        struct FifteenTurnLlm {
            step: AtomicUsize,
        }

        impl AgentLlmPort for FifteenTurnLlm {
            fn complete_turn<'a>(
                &'a self,
                _messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                let turn = self.step.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if turn < 15 {
                        Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![ToolCallRequest {
                                id: format!("c{turn}"),
                                name: "read_file".into(),
                                arguments: json!({"path": format!("f{turn}.txt")}),
                            }],
                            tokens_generated: 5,
                            tok_per_sec: 50.0,
                            model_id: "mock".into(),
                        })
                    } else {
                        Ok(ToolChatCompletionOutput {
                            content: "Read all 15 files successfully.".into(),
                            tool_calls: vec![],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "mock".into(),
                        })
                    }
                })
            }
        }

        let cfg = AgentLoopConfig {
            role: AgentRole::Coder,
            max_turns: None,
            context_length: Some(32_768),
            read_only: false,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: None,
        };

        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
        let llm = FifteenTurnLlm {
            step: AtomicUsize::new(0),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        let res = run_agent_loop(
            &cfg,
            "You are a coder.",
            "Read 15 files",
            vec![],
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            |_| {},
        )
        .await
        .unwrap();

        assert_eq!(res.tool_calls_executed, 15);
        assert_eq!(res.turns_used, 16);
        assert!(res.final_content.contains("Read all 15 files"));
    }

    #[tokio::test]
    async fn intra_turn_read_only_tools_execute_concurrently_and_preserve_order() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", repo.display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Concurrent reads", "Read 3 files", None)
            .unwrap();

        struct DelayedReadExecPort;

        impl WorkspaceExecPort for DelayedReadExecPort {
            fn provision_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<WorktreeProvisionResult>> { unimplemented!() }
            fn snapshot_files(&self, _ws: RegisteredWorkspace, _wt: String) -> BoxFuture<'_, Result<WorkspaceSnapshot>> { unimplemented!() }
            fn read_files(&self, _ws: RegisteredWorkspace, _wt: String, _p: Vec<String>) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> { unimplemented!() }
            fn apply_coder_output(&self, _ws: RegisteredWorkspace, _wt: String, _o: String) -> BoxFuture<'_, Result<ApplyChangesResult>> { unimplemented!() }
            fn run_verification(&self, _ws: RegisteredWorkspace, _wt: String, _c: Option<String>) -> BoxFuture<'_, Result<VerificationReport>> { unimplemented!() }
            fn capture_diff_and_checkpoint(&self, _ws: RegisteredWorkspace, _wt: String, _m: String) -> BoxFuture<'_, Result<WorktreeDiffSummary>> { unimplemented!() }
            fn merge_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid, _t: String) -> BoxFuture<'_, Result<MergeWorktreeResult>> { unimplemented!() }
            fn discard_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<DiscardWorktreeResult>> { unimplemented!() }
            fn execute_tool(
                &self,
                _workspace: RegisteredWorkspace,
                _worktree_path: String,
                tool_name: String,
                arguments: Value,
            ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
                Box::pin(async move {
                    let path = arguments
                        .get("path")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    Ok(ToolExecutionOutput::ok(
                        tool_name,
                        format!("contents:{path}"),
                        120,
                    ))
                })
            }
        }

        struct ParallelBatchLlm {
            step: AtomicUsize,
            observed_order: std::sync::Mutex<Vec<String>>,
        }

        impl AgentLlmPort for ParallelBatchLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                Box::pin(async move {
                    let s = self.step.fetch_add(1, Ordering::SeqCst);
                    if s == 0 {
                        Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![
                                ToolCallRequest {
                                    id: "c1".into(),
                                    name: "read_file".into(),
                                    arguments: json!({ "path": "a.rs" }),
                                },
                                ToolCallRequest {
                                    id: "c2".into(),
                                    name: "read_file".into(),
                                    arguments: json!({ "path": "b.rs" }),
                                },
                                ToolCallRequest {
                                    id: "c3".into(),
                                    name: "read_file".into(),
                                    arguments: json!({ "path": "c.rs" }),
                                },
                            ],
                            tokens_generated: 15,
                            tok_per_sec: 40.0,
                            model_id: "test-model".into(),
                        })
                    } else {
                        let tool_results: Vec<String> = messages
                            .iter()
                            .filter(|m| m.role == "tool")
                            .filter_map(|m| m.content.clone())
                            .collect();
                        *self.observed_order.lock().unwrap() = tool_results;
                        Ok(ToolChatCompletionOutput {
                            content: "All 3 files read concurrently.".into(),
                            tool_calls: vec![],
                            tokens_generated: 10,
                            tok_per_sec: 40.0,
                            model_id: "test-model".into(),
                        })
                    }
                })
            }
        }

        let cfg = AgentLoopConfig {
            role: AgentRole::Researcher,
            max_turns: Some(4),
            context_length: Some(16_384),
            read_only: true,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: Some(0),
        };

        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(DelayedReadExecPort);
        let llm = ParallelBatchLlm {
            step: AtomicUsize::new(0),
            observed_order: std::sync::Mutex::new(Vec::new()),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        let started = Instant::now();
        let res = run_agent_loop(
            &cfg,
            "You are a researcher.",
            "Read a.rs, b.rs, c.rs",
            vec![],
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            |_| {},
        )
        .await
        .unwrap();
        let elapsed = started.elapsed();

        assert_eq!(res.tool_calls_executed, 3);
        assert!(
            elapsed < Duration::from_millis(300),
            "expected 3x120ms reads to run concurrently in <300ms, took {:?}",
            elapsed
        );
        assert_eq!(
            *llm.observed_order.lock().unwrap(),
            vec!["contents:a.rs", "contents:b.rs", "contents:c.rs"]
        );
    }

    #[tokio::test]
    async fn slow_tool_auto_backgrounds_after_grace_and_delivers_on_subsequent_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", repo.display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Async grace test", "Run tests and read file", None)
            .unwrap();

        struct SlowTestExecPort;

        impl WorkspaceExecPort for SlowTestExecPort {
            fn provision_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<WorktreeProvisionResult>> { unimplemented!() }
            fn snapshot_files(&self, _ws: RegisteredWorkspace, _wt: String) -> BoxFuture<'_, Result<WorkspaceSnapshot>> { unimplemented!() }
            fn read_files(&self, _ws: RegisteredWorkspace, _wt: String, _p: Vec<String>) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> { unimplemented!() }
            fn apply_coder_output(&self, _ws: RegisteredWorkspace, _wt: String, _o: String) -> BoxFuture<'_, Result<ApplyChangesResult>> { unimplemented!() }
            fn run_verification(&self, _ws: RegisteredWorkspace, _wt: String, _c: Option<String>) -> BoxFuture<'_, Result<VerificationReport>> { unimplemented!() }
            fn capture_diff_and_checkpoint(&self, _ws: RegisteredWorkspace, _wt: String, _m: String) -> BoxFuture<'_, Result<WorktreeDiffSummary>> { unimplemented!() }
            fn merge_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid, _t: String) -> BoxFuture<'_, Result<MergeWorktreeResult>> { unimplemented!() }
            fn discard_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<DiscardWorktreeResult>> { unimplemented!() }
            fn execute_tool(
                &self,
                _workspace: RegisteredWorkspace,
                _worktree_path: String,
                tool_name: String,
                _arguments: Value,
            ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
                Box::pin(async move {
                    if tool_name == "run_tests" {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        Ok(ToolExecutionOutput::ok(
                            "run_tests",
                            "PASSED 42 tests in 120ms",
                            120,
                        ))
                    } else {
                        // Simulate doing other work while tests finish in background.
                        tokio::time::sleep(Duration::from_millis(150)).await;
                        Ok(ToolExecutionOutput::ok(
                            tool_name,
                            "README contents",
                            150,
                        ))
                    }
                })
            }
        }

        struct AsyncGraceLlm {
            step: AtomicUsize,
            saw_running_handle: std::sync::atomic::AtomicBool,
            saw_auto_delivered_result: std::sync::atomic::AtomicBool,
        }

        impl AgentLlmPort for AsyncGraceLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                Box::pin(async move {
                    let s = self.step.fetch_add(1, Ordering::SeqCst);
                    match s {
                        0 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![ToolCallRequest {
                                id: "t1".into(),
                                name: "run_tests".into(),
                                arguments: json!({}),
                            }],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        1 => {
                            let has_handle = messages.iter().any(|m| {
                                m.role == "tool"
                                    && m.content
                                        .as_deref()
                                        .map(|c| c.contains("\"status\":\"running\"") && c.contains("job-1"))
                                        .unwrap_or(false)
                            });
                            if has_handle {
                                self.saw_running_handle.store(true, Ordering::SeqCst);
                            }
                            // Continue processing with another tool while `run_tests` finishes.
                            Ok(ToolChatCompletionOutput {
                                content: String::new(),
                                tool_calls: vec![ToolCallRequest {
                                    id: "t2".into(),
                                    name: "read_file".into(),
                                    arguments: json!({ "path": "README.md" }),
                                }],
                                tokens_generated: 10,
                                tok_per_sec: 50.0,
                                model_id: "test-model".into(),
                            })
                        }
                        _ => {
                            let has_completed = messages.iter().any(|m| {
                                m.role == "user"
                                    && m.content
                                        .as_deref()
                                        .map(|c| {
                                            c.contains("[Background Job Completed: job-1")
                                                && c.contains("PASSED 42 tests")
                                        })
                                        .unwrap_or(false)
                            });
                            if has_completed {
                                self.saw_auto_delivered_result.store(true, Ordering::SeqCst);
                            }
                            Ok(ToolChatCompletionOutput {
                                content: "Tests passed and README reviewed!".into(),
                                tool_calls: vec![],
                                tokens_generated: 10,
                                tok_per_sec: 50.0,
                                model_id: "test-model".into(),
                            })
                        }
                    }
                })
            }
        }

        let cfg = AgentLoopConfig {
            role: AgentRole::Coder,
            max_turns: Some(6),
            context_length: Some(16_384),
            read_only: false,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: Some(30),
        };

        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(SlowTestExecPort);
        let llm = AsyncGraceLlm {
            step: AtomicUsize::new(0),
            saw_running_handle: std::sync::atomic::AtomicBool::new(false),
            saw_auto_delivered_result: std::sync::atomic::AtomicBool::new(false),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));
        let mut saw_bg_event = false;
        let mut saw_completed_event = false;

        let res = run_agent_loop(
            &cfg,
            "You are a coder.",
            "Run tests and check README",
            vec![],
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            |ev| match ev {
                AgentLoopEvent::ToolBackgrounded { job_id, tool_name, .. } => {
                    assert_eq!(job_id, "job-1");
                    assert_eq!(tool_name, "run_tests");
                    saw_bg_event = true;
                }
                AgentLoopEvent::BackgroundJobCompleted { job_id, tool_name, success, .. } => {
                    assert_eq!(job_id, "job-1");
                    assert_eq!(tool_name, "run_tests");
                    assert!(success);
                    saw_completed_event = true;
                }
                _ => {}
            },
        )
        .await
        .unwrap();

        assert!(llm.saw_running_handle.load(Ordering::SeqCst));
        assert!(llm.saw_auto_delivered_result.load(Ordering::SeqCst));
        assert!(saw_bg_event);
        assert!(saw_completed_event);
        assert_eq!(res.tool_calls_executed, 2);
        assert!(res.final_content.contains("Tests passed"));
    }

    #[tokio::test]
    async fn explicit_background_flag_and_manage_job_list_wait_cancel() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", repo.display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Manage job test", "Start and manage background jobs", None)
            .unwrap();

        struct VariableShellExecPort;

        impl WorkspaceExecPort for VariableShellExecPort {
            fn provision_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<WorktreeProvisionResult>> { unimplemented!() }
            fn snapshot_files(&self, _ws: RegisteredWorkspace, _wt: String) -> BoxFuture<'_, Result<WorkspaceSnapshot>> { unimplemented!() }
            fn read_files(&self, _ws: RegisteredWorkspace, _wt: String, _p: Vec<String>) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> { unimplemented!() }
            fn apply_coder_output(&self, _ws: RegisteredWorkspace, _wt: String, _o: String) -> BoxFuture<'_, Result<ApplyChangesResult>> { unimplemented!() }
            fn run_verification(&self, _ws: RegisteredWorkspace, _wt: String, _c: Option<String>) -> BoxFuture<'_, Result<VerificationReport>> { unimplemented!() }
            fn capture_diff_and_checkpoint(&self, _ws: RegisteredWorkspace, _wt: String, _m: String) -> BoxFuture<'_, Result<WorktreeDiffSummary>> { unimplemented!() }
            fn merge_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid, _t: String) -> BoxFuture<'_, Result<MergeWorktreeResult>> { unimplemented!() }
            fn discard_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<DiscardWorktreeResult>> { unimplemented!() }
            fn execute_tool(
                &self,
                _workspace: RegisteredWorkspace,
                _worktree_path: String,
                tool_name: String,
                arguments: Value,
            ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
                Box::pin(async move {
                    let cmd = arguments
                        .get("command")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if cmd == "short-bg" {
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        Ok(ToolExecutionOutput::ok(tool_name, "short-bg done!", 80))
                    } else {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        Ok(ToolExecutionOutput::ok(tool_name, "never", 30_000))
                    }
                })
            }
        }

        struct ManageJobLlm {
            step: AtomicUsize,
            saw_wait_output: std::sync::atomic::AtomicBool,
            saw_cancel_output: std::sync::atomic::AtomicBool,
        }

        impl AgentLlmPort for ManageJobLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                Box::pin(async move {
                    let s = self.step.fetch_add(1, Ordering::SeqCst);
                    match s {
                        0 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![
                                ToolCallRequest {
                                    id: "bg1".into(),
                                    name: "run_shell".into(),
                                    arguments: json!({ "command": "short-bg", "background": true }),
                                },
                                ToolCallRequest {
                                    id: "bg2".into(),
                                    name: "run_shell".into(),
                                    arguments: json!({ "command": "forever-bg", "background": true }),
                                },
                            ],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        1 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![
                                ToolCallRequest {
                                    id: "m1".into(),
                                    name: "manage_job".into(),
                                    arguments: json!({ "action": "list" }),
                                },
                                ToolCallRequest {
                                    id: "m2".into(),
                                    name: "manage_job".into(),
                                    arguments: json!({ "action": "wait", "job_id": "job-1", "timeout_secs": 5 }),
                                },
                                ToolCallRequest {
                                    id: "m3".into(),
                                    name: "manage_job".into(),
                                    arguments: json!({ "action": "cancel", "job_id": "job-2" }),
                                },
                            ],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        _ => {
                            for m in &messages {
                                if m.role == "tool" {
                                    if let Some(c) = m.content.as_deref() {
                                        if c.contains("short-bg done!") {
                                            self.saw_wait_output.store(true, Ordering::SeqCst);
                                        }
                                        if c.contains("Cancelled job `job-2`") {
                                            self.saw_cancel_output.store(true, Ordering::SeqCst);
                                        }
                                    }
                                }
                            }
                            Ok(ToolChatCompletionOutput {
                                content: "Managed both jobs cleanly.".into(),
                                tool_calls: vec![],
                                tokens_generated: 10,
                                tok_per_sec: 50.0,
                                model_id: "test-model".into(),
                            })
                        }
                    }
                })
            }
        }

        let cfg = AgentLoopConfig {
            role: AgentRole::Coder,
            max_turns: Some(6),
            context_length: Some(16_384),
            read_only: false,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            // Even with auto-grace disabled (`Some(0)`), explicit `background: true` detaches!
            background_tool_grace_ms: Some(0),
        };

        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(VariableShellExecPort);
        let llm = ManageJobLlm {
            step: AtomicUsize::new(0),
            saw_wait_output: std::sync::atomic::AtomicBool::new(false),
            saw_cancel_output: std::sync::atomic::AtomicBool::new(false),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        let res = run_agent_loop(
            &cfg,
            "You are a coder.",
            "Manage background jobs",
            vec![],
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            |_| {},
        )
        .await
        .unwrap();

        assert!(llm.saw_wait_output.load(Ordering::SeqCst));
        assert!(llm.saw_cancel_output.load(Ordering::SeqCst));
        assert!(res.final_content.contains("Managed both jobs cleanly"));
    }

    #[tokio::test]
    async fn delegate_subtasks_can_run_in_background_and_be_awaited() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", repo.display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Bg delegation", "Delegate in background", None)
            .unwrap();

        struct MockDelegationPort;
        impl SubagentDelegationPort for MockDelegationPort {
            fn delegate_subtasks(
                &self,
                subtasks: Vec<SubagentTaskSpec>,
            ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    Ok(subtasks
                        .into_iter()
                        .map(|s| SubagentTaskResult {
                            title: s.title,
                            role: s.role,
                            content: "Peer analysis complete".into(),
                            responder_display_name: "Mac Studio".into(),
                            model_id: "qwen-32b".into(),
                            tok_per_sec: 55.0,
                            modified_files: Vec::new(),
                            routing_notes: Vec::new(),
                        })
                        .collect())
                })
            }

            fn escalate_to_coding_goal(
                &self,
                _req: SubmitCodingGoalRequest,
            ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
                unimplemented!()
            }
        }

        struct BgDelegationLlm {
            step: AtomicUsize,
            saw_peer_result: std::sync::atomic::AtomicBool,
        }

        impl AgentLlmPort for BgDelegationLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                Box::pin(async move {
                    let s = self.step.fetch_add(1, Ordering::SeqCst);
                    match s {
                        0 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![ToolCallRequest {
                                id: "d1".into(),
                                name: "delegate_subtasks".into(),
                                arguments: json!({
                                    "background": true,
                                    "subtasks": [{ "title": "Audit auth", "prompt": "Check auth flow" }]
                                }),
                            }],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        1 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![ToolCallRequest {
                                id: "w1".into(),
                                name: "manage_job".into(),
                                arguments: json!({ "action": "wait", "job_id": "job-1" }),
                            }],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        _ => {
                            if messages.iter().any(|m| {
                                m.role == "tool"
                                    && m.content
                                        .as_deref()
                                        .map(|c| c.contains("Peer analysis complete"))
                                        .unwrap_or(false)
                            }) {
                                self.saw_peer_result.store(true, Ordering::SeqCst);
                            }
                            Ok(ToolChatCompletionOutput {
                                content: "Delegation complete.".into(),
                                tool_calls: vec![],
                                tokens_generated: 10,
                                tok_per_sec: 50.0,
                                model_id: "test-model".into(),
                            })
                        }
                    }
                })
            }
        }

        let cfg = AgentLoopConfig {
            role: AgentRole::Researcher,
            max_turns: Some(5),
            context_length: Some(16_384),
            read_only: true,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: None,
        };

        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
        let delegation_port: Arc<dyn SubagentDelegationPort> = Arc::new(MockDelegationPort);
        let llm = BgDelegationLlm {
            step: AtomicUsize::new(0),
            saw_peer_result: std::sync::atomic::AtomicBool::new(false),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        let res = run_agent_loop_with_delegation(
            &cfg,
            "You are a researcher.",
            "Audit auth in background",
            vec![],
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            Some(delegation_port),
            |_| {},
        )
        .await
        .unwrap();

        assert!(llm.saw_peer_result.load(Ordering::SeqCst));
        assert!(res.final_content.contains("Delegation complete"));
    }

    #[tokio::test]
    async fn concurrent_delegate_subtasks_works_when_auto_background_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", repo.display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Concurrent delegation", "Read and delegate", None)
            .unwrap();

        struct FastDelegationPort;
        impl SubagentDelegationPort for FastDelegationPort {
            fn delegate_subtasks(
                &self,
                subtasks: Vec<SubagentTaskSpec>,
            ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
                Box::pin(async move {
                    Ok(subtasks
                        .into_iter()
                        .map(|s| SubagentTaskResult {
                            title: s.title,
                            role: s.role,
                            content: "Subagent brief ready".into(),
                            responder_display_name: "Peer".into(),
                            model_id: "qwen".into(),
                            tok_per_sec: 40.0,
                            modified_files: Vec::new(),
                            routing_notes: Vec::new(),
                        })
                        .collect())
                })
            }
            fn escalate_to_coding_goal(
                &self,
                _req: SubmitCodingGoalRequest,
            ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
                unimplemented!()
            }
        }

        struct ConcurrentLlm {
            step: AtomicUsize,
            saw_subagent: std::sync::atomic::AtomicBool,
        }
        impl AgentLlmPort for ConcurrentLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                Box::pin(async move {
                    match self.step.fetch_add(1, Ordering::SeqCst) {
                        0 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![
                                ToolCallRequest {
                                    id: "c1".into(),
                                    name: "read_file".into(),
                                    arguments: json!({ "path": "README.md" }),
                                },
                                ToolCallRequest {
                                    id: "c2".into(),
                                    name: "delegate_subtasks".into(),
                                    arguments: json!({
                                        "subtasks": [{ "title": "Audit", "prompt": "Check docs" }]
                                    }),
                                },
                            ],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        _ => {
                            if messages.iter().any(|m| {
                                m.role == "tool"
                                    && m.tool_call_id.as_deref() == Some("c2")
                                    && m.content
                                        .as_deref()
                                        .map(|c| c.contains("Subagent brief ready"))
                                        .unwrap_or(false)
                            }) {
                                self.saw_subagent.store(true, Ordering::SeqCst);
                            }
                            Ok(ToolChatCompletionOutput {
                                content: "Done.".into(),
                                tool_calls: vec![],
                                tokens_generated: 5,
                                tok_per_sec: 50.0,
                                model_id: "test-model".into(),
                            })
                        }
                    }
                })
            }
        }

        let cfg = AgentLoopConfig {
            role: AgentRole::Researcher,
            max_turns: Some(4),
            context_length: Some(16_384),
            read_only: true,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: Some(0),
        };
        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
        let delegation_port: Arc<dyn SubagentDelegationPort> = Arc::new(FastDelegationPort);
        let llm = ConcurrentLlm {
            step: AtomicUsize::new(0),
            saw_subagent: std::sync::atomic::AtomicBool::new(false),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        let res = run_agent_loop_with_delegation(
            &cfg,
            "You are a researcher.",
            "Read README and delegate audit",
            vec![],
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            Some(delegation_port),
            |_| {},
        )
        .await
        .unwrap();

        assert!(llm.saw_subagent.load(Ordering::SeqCst));
        assert_eq!(res.final_content, "Done.");
    }

    #[tokio::test]
    async fn manage_job_wait_preserves_other_completed_job_notice_and_waits_on_exit() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", repo.display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "BG notices", "Run two bg jobs", None)
            .unwrap();

        struct TwoJobExecPort;
        impl WorkspaceExecPort for TwoJobExecPort {
            fn provision_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<WorktreeProvisionResult>> { unimplemented!() }
            fn snapshot_files(&self, _ws: RegisteredWorkspace, _wt: String) -> BoxFuture<'_, Result<WorkspaceSnapshot>> { unimplemented!() }
            fn read_files(&self, _ws: RegisteredWorkspace, _wt: String, _p: Vec<String>) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> { unimplemented!() }
            fn apply_coder_output(&self, _ws: RegisteredWorkspace, _wt: String, _o: String) -> BoxFuture<'_, Result<ApplyChangesResult>> { unimplemented!() }
            fn run_verification(&self, _ws: RegisteredWorkspace, _wt: String, _c: Option<String>) -> BoxFuture<'_, Result<VerificationReport>> { unimplemented!() }
            fn capture_diff_and_checkpoint(&self, _ws: RegisteredWorkspace, _wt: String, _m: String) -> BoxFuture<'_, Result<WorktreeDiffSummary>> { unimplemented!() }
            fn merge_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid, _t: String) -> BoxFuture<'_, Result<MergeWorktreeResult>> { unimplemented!() }
            fn discard_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<DiscardWorktreeResult>> { unimplemented!() }
            fn execute_tool(
                &self,
                _workspace: RegisteredWorkspace,
                _worktree_path: String,
                tool_name: String,
                arguments: Value,
            ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
                Box::pin(async move {
                    let cmd = arguments.get("command").and_then(Value::as_str).unwrap_or("");
                    match cmd {
                        "job-a" => {
                            tokio::time::sleep(Duration::from_millis(40)).await;
                            Ok(ToolExecutionOutput::ok(tool_name, "result-from-job-1", 40))
                        }
                        "job-b" => {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            Ok(ToolExecutionOutput::ok(tool_name, "result-from-job-2", 20))
                        }
                        _ => {
                            tokio::time::sleep(Duration::from_millis(60)).await;
                            Ok(ToolExecutionOutput::ok(tool_name, "result-from-job-3", 60))
                        }
                    }
                })
            }
        }

        struct BgPreserveLlm {
            step: AtomicUsize,
            saw_job2_notice: std::sync::atomic::AtomicBool,
            saw_job3_after_exit_wait: std::sync::atomic::AtomicBool,
        }
        impl AgentLlmPort for BgPreserveLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                Box::pin(async move {
                    // Assert no consecutive user messages on any turn.
                    for pair in messages.windows(2) {
                        assert!(
                            !(pair[0].role == "user" && pair[1].role == "user"),
                            "consecutive user messages found: {:?}",
                            messages
                        );
                    }
                    match self.step.fetch_add(1, Ordering::SeqCst) {
                        0 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![
                                ToolCallRequest {
                                    id: "j1".into(),
                                    name: "run_shell".into(),
                                    arguments: json!({ "command": "job-a", "background": true }),
                                },
                                ToolCallRequest {
                                    id: "j2".into(),
                                    name: "run_shell".into(),
                                    arguments: json!({ "command": "job-b", "background": true }),
                                },
                            ],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        1 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![ToolCallRequest {
                                id: "w1".into(),
                                name: "manage_job".into(),
                                arguments: json!({ "action": "wait", "job_id": "job-1", "timeout_secs": 5 }),
                            }],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        2 => {
                            if messages.iter().any(|m| {
                                m.role == "user"
                                    && m.content
                                        .as_deref()
                                        .map(|c| c.contains("result-from-job-2"))
                                        .unwrap_or(false)
                            }) {
                                self.saw_job2_notice.store(true, Ordering::SeqCst);
                            }
                            // Launch job-3 in background, then on turn 3 emit no tool calls
                            // to verify the loop waits for job-3 before exiting.
                            Ok(ToolChatCompletionOutput {
                                content: String::new(),
                                tool_calls: vec![ToolCallRequest {
                                    id: "j3".into(),
                                    name: "run_shell".into(),
                                    arguments: json!({ "command": "job-c", "background": true }),
                                }],
                                tokens_generated: 10,
                                tok_per_sec: 50.0,
                                model_id: "test-model".into(),
                            })
                        }
                        3 => Ok(ToolChatCompletionOutput {
                            content: "Waiting for job-3...".into(),
                            tool_calls: vec![],
                            tokens_generated: 5,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        _ => {
                            if messages.iter().any(|m| {
                                m.role == "user"
                                    && m.content
                                        .as_deref()
                                        .map(|c| c.contains("result-from-job-3"))
                                        .unwrap_or(false)
                            }) {
                                self.saw_job3_after_exit_wait.store(true, Ordering::SeqCst);
                            }
                            Ok(ToolChatCompletionOutput {
                                content: "All three background jobs observed!".into(),
                                tool_calls: vec![],
                                tokens_generated: 10,
                                tok_per_sec: 50.0,
                                model_id: "test-model".into(),
                            })
                        }
                    }
                })
            }
        }

        let cfg = AgentLoopConfig {
            role: AgentRole::Coder,
            max_turns: Some(8),
            context_length: Some(16_384),
            read_only: false,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: Some(0),
        };
        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(TwoJobExecPort);
        let llm = BgPreserveLlm {
            step: AtomicUsize::new(0),
            saw_job2_notice: std::sync::atomic::AtomicBool::new(false),
            saw_job3_after_exit_wait: std::sync::atomic::AtomicBool::new(false),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        let res = run_agent_loop(
            &cfg,
            "You are a coder.",
            "Run background jobs",
            vec![],
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            |_| {},
        )
        .await
        .unwrap();

        assert!(llm.saw_job2_notice.load(Ordering::SeqCst));
        assert!(llm.saw_job3_after_exit_wait.load(Ordering::SeqCst));
        assert!(res.final_content.contains("All three background jobs observed"));
    }

    #[tokio::test]
    async fn mutating_tool_clears_duplicate_detection_and_compaction_keeps_same_turn_results() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", repo.display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Edit and re-read", "Update lib.rs", None)
            .unwrap();

        struct EditRereadLlm {
            step: AtomicUsize,
            saw_duplicate_warning: std::sync::atomic::AtomicBool,
            saw_same_turn_edit_in_compact: std::sync::atomic::AtomicBool,
        }
        impl AgentLlmPort for EditRereadLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                Box::pin(async move {
                    // Verify no mid-conversation system messages and no consecutive user messages.
                    for (idx, m) in messages.iter().enumerate() {
                        if idx > 0 {
                            assert_ne!(m.role, "system", "unexpected mid-conversation system msg");
                        }
                    }
                    for pair in messages.windows(2) {
                        assert!(
                            !(pair[0].role == "user" && pair[1].role == "user"),
                            "consecutive user messages found: {:?}",
                            messages
                        );
                    }
                    if messages.iter().any(|m| {
                        m.content
                            .as_deref()
                            .map(|c| c.contains("You repeated identical tool calls"))
                            .unwrap_or(false)
                    }) {
                        self.saw_duplicate_warning.store(true, Ordering::SeqCst);
                    }
                    match self.step.fetch_add(1, Ordering::SeqCst) {
                        0 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![ToolCallRequest {
                                id: "r1".into(),
                                name: "read_file".into(),
                                arguments: json!({ "path": "lib.rs" }),
                            }],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        1 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![ToolCallRequest {
                                id: "e1".into(),
                                name: "edit_file".into(),
                                arguments: json!({
                                    "path": "lib.rs",
                                    "target": "1",
                                    "replacement": "2"
                                }),
                            }],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        2 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![ToolCallRequest {
                                id: "r2".into(),
                                name: "read_file".into(),
                                arguments: json!({ "path": "lib.rs" }),
                            }],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        3 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![
                                ToolCallRequest {
                                    id: "e2".into(),
                                    name: "edit_file".into(),
                                    arguments: json!({
                                        "path": "lib.rs",
                                        "target": "2",
                                        "replacement": "3"
                                    }),
                                },
                                ToolCallRequest {
                                    id: "cmp".into(),
                                    name: "compact_context".into(),
                                    arguments: json!({
                                        "summary": "Bumped v() to 3",
                                        "keep_recent_messages": 2
                                    }),
                                },
                            ],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                        }),
                        _ => {
                            if messages.iter().any(|m| {
                                m.role == "user"
                                    && m.content
                                        .as_deref()
                                        .map(|c| {
                                            c.contains("Results from other tools executed in the same turn")
                                                && c.contains("edit_file")
                                        })
                                        .unwrap_or(false)
                            }) {
                                self.saw_same_turn_edit_in_compact.store(true, Ordering::SeqCst);
                            }
                            Ok(ToolChatCompletionOutput {
                                content: "Updated lib.rs to 3.".into(),
                                tool_calls: vec![],
                                tokens_generated: 10,
                                tok_per_sec: 50.0,
                                model_id: "test-model".into(),
                            })
                        }
                    }
                })
            }
        }

        let cfg = AgentLoopConfig {
            role: AgentRole::Coder,
            max_turns: Some(8),
            context_length: Some(16_384),
            read_only: false,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: None,
        };
        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
        let llm = EditRereadLlm {
            step: AtomicUsize::new(0),
            saw_duplicate_warning: std::sync::atomic::AtomicBool::new(false),
            saw_same_turn_edit_in_compact: std::sync::atomic::AtomicBool::new(false),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        // Include a mid-conversation system message in history to verify sanitization.
        let history = vec![
            AgentChatMessage::user("Earlier question"),
            AgentChatMessage::system("Background note from daemon"),
            AgentChatMessage::assistant("Earlier answer"),
        ];

        let res = run_agent_loop(
            &cfg,
            "You are a coder.",
            "Update lib.rs",
            history,
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            |_| {},
        )
        .await
        .unwrap();

        assert!(!llm.saw_duplicate_warning.load(Ordering::SeqCst));
        assert!(llm.saw_same_turn_edit_in_compact.load(Ordering::SeqCst));
        assert!(res.final_content.contains("Updated lib.rs to 3"));
    }

    #[tokio::test]
    async fn tier1_and_tier2_orchestration_tools_execute_end_to_end() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo-repo", repo.display().to_string(), "main")
            .unwrap();
        let other_ws = store
            .register_workspace("other-repo", "/tmp/other-repo", "develop")
            .unwrap();
        let chat_goal = store
            .create_goal(Some(ws.id), "Chat Session", "Inspect fleet & goals", None)
            .unwrap();
        let coding_goal = store
            .create_goal(Some(ws.id), "Add Auth Middleware", "Implement JWT auth", None)
            .unwrap();
        store
            .update_goal_status(coding_goal.id, symphony_core::domain::GoalStatus::ReadyForReview)
            .unwrap();
        store
            .set_goal_worktree(
                coding_goal.id,
                Some("/tmp/wt/auth"),
                Some("symphony/goal-auth"),
            )
            .unwrap();
        let _task = store
            .create_task(
                coding_goal.id,
                None,
                AgentRole::Coder,
                "Implement auth layer",
                vec![],
                symphony_core::domain::TaskPacket {
                    instructions: "Implement JWT auth".into(),
                    target_files: vec![],
                    interfaces_summary: String::new(),
                    constraints: vec![],
                    acceptance_checks: vec![],
                    max_context_tokens: 4096,
                },
            )
            .unwrap();

        struct FullOrchestrationMockPort {
            store: SymphonyStore,
            revised_calls: Arc<std::sync::Mutex<Vec<RequestGoalRevision>>>,
            run_queued_count: Arc<AtomicUsize>,
        }

        impl SubagentDelegationPort for FullOrchestrationMockPort {
            fn delegate_subtasks(
                &self,
                _subtasks: Vec<SubagentTaskSpec>,
            ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
                Box::pin(async { Ok(vec![]) })
            }

            fn escalate_to_coding_goal(
                &self,
                _req: SubmitCodingGoalRequest,
            ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
                Box::pin(async { Err(SymphonyError::Validation("unused".into())) })
            }

            fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
                Box::pin(async {
                    Ok(MeshStatusReport {
                        local_node_id: "node_local_mac".into(),
                        local_display_name: "Mac Studio".into(),
                        devices: vec![
                            MeshDeviceStatus {
                                node_id: "node_gpu_rig".into(),
                                display_name: "Linux GPU Rig".into(),
                                online: true,
                                platform: Some(PlatformTarget::LinuxX86_64),
                                state: Some(NodeLifecycleState::ModelWarm),
                                share_enabled: true,
                                available_for_work: true,
                                capabilities: vec![
                                    NodeCapability::Inference,
                                    NodeCapability::CodeExec,
                                ],
                                loaded_model: Some("qwen2.5-coder-32b".into()),
                                has_cached_models: true,
                                param_billions: 32,
                                context_length: 32_768,
                                bench_tok_per_sec: 54.2,
                                free_mem_mb: 24_576,
                                on_ac: Some(true),
                                battery_pct: Some(100),
                                thermal: Some(ThermalStatus::Nominal),
                                peak_silicon_temp_c: Some(61.5),
                                in_flight_slots: 0,
                                max_slots: 1,
                            },
                            MeshDeviceStatus {
                                node_id: "node_pixel_offline".into(),
                                display_name: "Pixel 9".into(),
                                online: false,
                                platform: None,
                                state: None,
                                share_enabled: false,
                                available_for_work: false,
                                capabilities: vec![],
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
                                in_flight_slots: 0,
                                max_slots: 1,
                            },
                        ],
                        active_delegations: vec![],
                    })
                })
            }

            fn local_node_identity(&self) -> Option<(String, String)> {
                Some(("node_local_mac".into(), "Mac Studio".into()))
            }

            fn revise_coding_goal(
                &self,
                req: RequestGoalRevision,
            ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
                let store = self.store.clone();
                let calls = Arc::clone(&self.revised_calls);
                Box::pin(async move {
                    let goal_id = req.goal_id;
                    calls.lock().unwrap().push(req);
                    store
                        .update_goal_status(goal_id, symphony_core::domain::GoalStatus::Planning)?;
                    store
                        .get_goal_bundle(goal_id)?
                        .ok_or_else(|| SymphonyError::NotFound("goal".into()))
                })
            }

            fn run_queued_goals(&self) -> BoxFuture<'_, Result<usize>> {
                let counter = Arc::clone(&self.run_queued_count);
                Box::pin(async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(2)
                })
            }
        }

        struct OrchestrationTestLlm {
            step: AtomicUsize,
            coding_goal_id: Uuid,
            observed_tool_outputs: Arc<std::sync::Mutex<Vec<String>>>,
        }

        impl AgentLlmPort for OrchestrationTestLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                let step = self.step.fetch_add(1, Ordering::SeqCst);
                let goal_id = self.coding_goal_id;
                let observed = Arc::clone(&self.observed_tool_outputs);
                Box::pin(async move {
                    for msg in messages.iter().filter(|m| m.role == "tool") {
                        if let Some(c) = &msg.content {
                            observed.lock().unwrap().push(c.clone());
                        }
                    }
                    match step {
                        0 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            // Batch all 3 Tier-1 read-only context tools concurrently.
                            tool_calls: vec![
                                ToolCallRequest {
                                    id: "c1".into(),
                                    name: "get_mesh_status".into(),
                                    arguments: json!({ "include_offline": true }),
                                },
                                ToolCallRequest {
                                    id: "c2".into(),
                                    name: "get_goal_status".into(),
                                    arguments: json!({ "goal_id": goal_id.to_string() }),
                                },
                                ToolCallRequest {
                                    id: "c3".into(),
                                    name: "get_workspace_context".into(),
                                    arguments: json!({ "include_all_workspaces": true }),
                                },
                            ],
                            tokens_generated: 15,
                            tok_per_sec: 40.0,
                            model_id: "test-model".into(),
                        }),
                        1 => Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            // Invoke both Tier-2 lifecycle tools.
                            tool_calls: vec![
                                ToolCallRequest {
                                    id: "c4".into(),
                                    name: "revise_coding_goal".into(),
                                    arguments: json!({
                                        "goal_id": goal_id.to_string(),
                                        "revision_prompt": "Add token expiry check"
                                    }),
                                },
                                ToolCallRequest {
                                    id: "c5".into(),
                                    name: "run_queued_goals".into(),
                                    arguments: json!({}),
                                },
                            ],
                            tokens_generated: 15,
                            tok_per_sec: 40.0,
                            model_id: "test-model".into(),
                        }),
                        _ => Ok(ToolChatCompletionOutput {
                            content: "All orchestration checks complete.".into(),
                            tool_calls: vec![],
                            tokens_generated: 10,
                            tok_per_sec: 40.0,
                            model_id: "test-model".into(),
                        }),
                    }
                })
            }
        }

        let revised_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let run_queued_count = Arc::new(AtomicUsize::new(0));
        let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let delegation_port: Arc<dyn SubagentDelegationPort> = Arc::new(FullOrchestrationMockPort {
            store: store.clone(),
            revised_calls: Arc::clone(&revised_calls),
            run_queued_count: Arc::clone(&run_queued_count),
        });
        let cfg = AgentLoopConfig {
            role: AgentRole::Coder,
            max_turns: Some(6),
            context_length: Some(16_384),
            read_only: false,
            goal_id: chat_goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: None,
        };
        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
        let llm = OrchestrationTestLlm {
            step: AtomicUsize::new(0),
            coding_goal_id: coding_goal.id,
            observed_tool_outputs: Arc::clone(&observed),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        let res = run_agent_loop_with_delegation(
            &cfg,
            "You are a helpful orchestrator.",
            "Check fleet, inspect goal, revise it, and run queued goals.",
            vec![],
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            Some(delegation_port),
            |_| {},
        )
        .await
        .unwrap();

        assert_eq!(res.tool_calls_executed, 5);
        assert!(res.final_content.contains("All orchestration checks complete"));

        let all_outputs = observed.lock().unwrap().join("\n");
        assert!(all_outputs.contains("Linux GPU Rig"));
        assert!(all_outputs.contains("qwen2.5-coder-32b"));
        assert!(all_outputs.contains("Pixel 9"));
        assert!(all_outputs.contains("OFFLINE"));
        assert!(all_outputs.contains("Add Auth Middleware"));
        assert!(all_outputs.contains("Implement auth layer"));
        assert!(all_outputs.contains(&other_ws.name));
        assert!(all_outputs.contains("Started revision cycle"));
        assert!(all_outputs.contains("Started 2 queued coding goal(s)"));

        assert_eq!(revised_calls.lock().unwrap().len(), 1);
        assert_eq!(revised_calls.lock().unwrap()[0].goal_id, coding_goal.id);
        assert_eq!(run_queued_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn agent_loop_injects_fleet_aware_orchestration_guidance() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("orchestration-guidance-ws", repo.display().to_string(), "main")
            .unwrap();
        let chat_goal = store
            .create_goal(Some(ws.id), "Chat", "Chat", None)
            .unwrap();

        struct FleetMockPort {
            devices: Vec<MeshDeviceStatus>,
        }

        impl SubagentDelegationPort for FleetMockPort {
            fn delegate_subtasks(
                &self,
                _subtasks: Vec<SubagentTaskSpec>,
            ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
                Box::pin(async { Ok(vec![]) })
            }

            fn escalate_to_coding_goal(
                &self,
                _req: SubmitCodingGoalRequest,
            ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
                Box::pin(async { Err(SymphonyError::Validation("unused".into())) })
            }

            fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
                let devices = self.devices.clone();
                Box::pin(async move {
                    Ok(MeshStatusReport {
                        local_node_id: "node_local".into(),
                        local_display_name: "MacBook".into(),
                        devices,
                        active_delegations: vec![],
                    })
                })
            }
        }

        struct CaptureSystemPromptLlm {
            captured_system: Arc<std::sync::Mutex<String>>,
        }

        impl AgentLlmPort for CaptureSystemPromptLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                let captured = Arc::clone(&self.captured_system);
                Box::pin(async move {
                    if let Some(sys) = messages
                        .iter()
                        .find(|m| m.role == "system")
                        .and_then(|m| m.content.clone())
                    {
                        *captured.lock().unwrap() = sys;
                    }
                    Ok(ToolChatCompletionOutput {
                        content: "done".into(),
                        tool_calls: vec![],
                        tokens_generated: 4,
                        tok_per_sec: 40.0,
                        model_id: "test-model".into(),
                    })
                })
            }
        }

        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, Some(&repo));

        // 1. Agent mode with an idle remote peer online -> announces live peer + pushes delegate & escalate.
        let captured_agent = Arc::new(std::sync::Mutex::new(String::new()));
        let llm_agent = CaptureSystemPromptLlm {
            captured_system: Arc::clone(&captured_agent),
        };
        let port_ready: Arc<dyn SubagentDelegationPort> = Arc::new(FleetMockPort {
            devices: vec![MeshDeviceStatus {
                node_id: "node_gpu".into(),
                display_name: "Linux GPU Rig".into(),
                online: true,
                platform: Some(PlatformTarget::LinuxX86_64),
                state: Some(NodeLifecycleState::ModelWarm),
                share_enabled: true,
                available_for_work: true,
                capabilities: vec![NodeCapability::Inference],
                loaded_model: Some("qwen2.5-coder-32b".into()),
                has_cached_models: true,
                param_billions: 32,
                context_length: 32_768,
                bench_tok_per_sec: 55.0,
                free_mem_mb: 24_000,
                on_ac: Some(true),
                battery_pct: Some(100),
                thermal: Some(ThermalStatus::Nominal),
                peak_silicon_temp_c: Some(58.0),
                in_flight_slots: 0,
                max_slots: 1,
            }],
        });
        let cfg_agent = AgentLoopConfig {
            role: AgentRole::Coder,
            max_turns: Some(2),
            context_length: Some(16_384),
            read_only: false,
            goal_id: chat_goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: None,
        };
        run_agent_loop_with_delegation(
            &cfg_agent,
            "Base prompt.",
            "Audit this codebase.",
            vec![],
            &store,
            &exec_port,
            &llm_agent,
            &registry,
            &catalog,
            None,
            Some(port_ready.clone()),
            |_| {},
        )
        .await
        .unwrap();
        let sys_agent = captured_agent.lock().unwrap().clone();
        assert!(sys_agent.contains("Mesh Orchestration:"));
        assert!(sys_agent.contains("1 remote peer(s) idle and ready right now (Linux GPU Rig (qwen2.5-coder-32b))"));
        assert!(sys_agent.contains("Be proactive about parallelizing work"));
        assert!(sys_agent.contains("escalate_to_coding_goal"));

        // 2. Plan mode (read_only=true) -> keeps proactive delegate_subtasks, omits escalate_to_coding_goal.
        let captured_plan = Arc::new(std::sync::Mutex::new(String::new()));
        let llm_plan = CaptureSystemPromptLlm {
            captured_system: Arc::clone(&captured_plan),
        };
        let cfg_plan = AgentLoopConfig {
            role: AgentRole::Researcher,
            read_only: true,
            ..cfg_agent.clone()
        };
        run_agent_loop_with_delegation(
            &cfg_plan,
            "Base prompt.",
            "Plan this change.",
            vec![],
            &store,
            &exec_port,
            &llm_plan,
            &registry,
            &catalog,
            None,
            Some(port_ready),
            |_| {},
        )
        .await
        .unwrap();
        let sys_plan = captured_plan.lock().unwrap().clone();
        assert!(sys_plan.contains("Mesh Orchestration:"));
        assert!(sys_plan.contains("Be proactive about parallelizing work"));
        assert!(!sys_plan.contains("- Autonomous Coding Goals ("));

        // 3. No remote peers online -> warns local-only and avoids needless fan-out.
        let captured_local = Arc::new(std::sync::Mutex::new(String::new()));
        let llm_local = CaptureSystemPromptLlm {
            captured_system: Arc::clone(&captured_local),
        };
        let port_empty: Arc<dyn SubagentDelegationPort> =
            Arc::new(FleetMockPort { devices: vec![] });
        run_agent_loop_with_delegation(
            &cfg_agent,
            "Base prompt.",
            "Hello.",
            vec![],
            &store,
            &exec_port,
            &llm_local,
            &registry,
            &catalog,
            None,
            Some(port_empty),
            |_| {},
        )
        .await
        .unwrap();
        let sys_local = captured_local.lock().unwrap().clone();
        assert!(sys_local.contains("No remote peers are currently online (local node only)"));
        assert!(sys_local.contains("avoid unnecessary `delegate_subtasks` fan-out"));
    }

    #[tokio::test]
    async fn delegate_subtasks_supports_large_batches_warns_on_cap_and_budgets_output() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("batch-ws", repo.display().to_string(), "main")
            .unwrap();

        struct EchoBatchPort {
            payload_len: usize,
        }

        impl SubagentDelegationPort for EchoBatchPort {
            fn delegate_subtasks(
                &self,
                subtasks: Vec<SubagentTaskSpec>,
            ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
                let len = self.payload_len;
                Box::pin(async move {
                    Ok(subtasks
                        .into_iter()
                        .map(|s| SubagentTaskResult {
                            title: s.title,
                            role: s.role,
                            content: "x".repeat(len),
                            responder_display_name: "Worker".into(),
                            model_id: "qwen2.5-coder".into(),
                            tok_per_sec: 42.0,
                            modified_files: Vec::new(),
                            routing_notes: Vec::new(),
                        })
                        .collect())
                })
            }

            fn escalate_to_coding_goal(
                &self,
                _req: SubmitCodingGoalRequest,
            ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
                Box::pin(async { Err(SymphonyError::Validation("unused".into())) })
            }
        }

        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);

        // 1. 10 subtasks (above former cap of 6) all execute and render without truncation note.
        let port_10: Arc<dyn SubagentDelegationPort> = Arc::new(EchoBatchPort { payload_len: 32 });
        let ten_items: Vec<Value> = (1..=10)
            .map(|i| json!({ "title": format!("Slice {i}"), "prompt": format!("Inspect slice {i}") }))
            .collect();
        let out_10 = execute_delegate_subtasks(
            port_10,
            Arc::clone(&exec_port),
            ws.clone(),
            repo.display().to_string(),
            json!({ "subtasks": ten_items }),
            Some(16_384),
            false,
            "call-10".into(),
            None,
        )
        .await;
        assert!(out_10.success);
        assert!(out_10.output.contains("### Subagent 10: Slice 10"));
        assert!(!out_10.output.contains("skipped"));
        assert!(!out_10.output.contains("[truncated to fit parent context]"));

        // 2. 26 subtasks (> MAX_DELEGATED_SUBTASKS) executes 24, emits explicit note, and budgets verbose output.
        let port_26: Arc<dyn SubagentDelegationPort> = Arc::new(EchoBatchPort { payload_len: 3_000 });
        let twenty_six_items: Vec<Value> = (1..=26)
            .map(|i| json!({ "title": format!("Slice {i}"), "prompt": format!("Inspect slice {i}") }))
            .collect();
        let out_26 = execute_delegate_subtasks(
            port_26,
            Arc::clone(&exec_port),
            ws.clone(),
            repo.display().to_string(),
            json!({ "subtasks": twenty_six_items }),
            Some(8_192),
            false,
            "call-26".into(),
            None,
        )
        .await;
        assert!(out_26.success);
        assert!(out_26.output.contains("26 subtasks were requested; executed the first 24 and skipped 2"));
        assert!(out_26.output.contains("### Subagent 24: Slice 24"));
        assert!(!out_26.output.contains("### Subagent 25:"));
        assert!(out_26.output.contains("...[truncated to fit parent context]"));

        // 3. Single subagent can use up to 24,000 chars without being prematurely capped at 6,000.
        let port_1: Arc<dyn SubagentDelegationPort> = Arc::new(EchoBatchPort { payload_len: 12_000 });
        let out_1 = execute_delegate_subtasks(
            port_1,
            exec_port,
            ws,
            repo.display().to_string(),
            json!({ "subtasks": [{ "title": "Single deep brief", "prompt": "Return full code" }] }),
            Some(32_768),
            false,
            "call-1".into(),
            None,
        )
        .await;
        assert!(out_1.success);
        assert!(!out_1.output.contains("[truncated to fit parent context]"));
        assert!(out_1.output.len() >= 12_000);
    }

    #[test]
    fn strip_think_blocks_removes_reasoning_and_handles_unclosed_fallback() {
        assert_eq!(
            strip_think_blocks("<think>step 1\nstep 2</think>\nFinal answer here."),
            "Final answer here."
        );
        assert_eq!(
            strip_think_blocks("<THINK>hidden</THINK> Visible <think>more</think> end."),
            "Visible  end."
        );
        assert_eq!(
            strip_think_blocks("Prefix answer.<think>trailing unclosed reasoning"),
            "Prefix answer."
        );
        let fallback = strip_think_blocks("<think>only unclosed reasoning");
        assert!(fallback.contains("[Incomplete reasoning — no final answer emitted]"));
        assert!(fallback.contains("only unclosed reasoning"));
    }

    #[test]
    fn build_tool_output_preview_truncates_cleanly_with_ellipsis() {
        assert_eq!(build_tool_output_preview("short text", 50), "short text");
        let long = "alpha beta gamma delta epsilon zeta eta theta";
        let preview = build_tool_output_preview(long, 20);
        assert!(preview.ends_with('…'));
        assert!(preview.chars().count() <= 20);
    }

    #[tokio::test]
    async fn delegate_subtasks_strips_think_before_budget_and_reads_beyond_250_lines() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        // Create a 400-line file so we verify target_files attachment reads past the 250-line default!
        let mut big_js = String::new();
        for i in 1..=400 {
            big_js.push_str(&format!("const line_{i} = {i};\n"));
        }
        std::fs::write(repo.join("script.js"), &big_js).unwrap();

        let ws = RegisteredWorkspace {
            id: Uuid::new_v4(),
            name: "games".into(),
            root_path: repo.display().to_string(),
            default_branch: "main".into(),
            test_command: None,
            owner_node_id: Some(NodeId::new("node_local").unwrap()),
            owner_display_name: Some("Local".into()),
            created_at: Utc::now(),
        };

        struct InspectingPort {
            captured_prompts: Arc<std::sync::Mutex<Vec<String>>>,
        }
        impl SubagentDelegationPort for InspectingPort {
            fn delegate_subtasks(
                &self,
                subtasks: Vec<SubagentTaskSpec>,
            ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
                let captured = Arc::clone(&self.captured_prompts);
                Box::pin(async move {
                    let mut guard = captured.lock().unwrap();
                    let mut results = Vec::new();
                    for s in subtasks {
                        assert!(s.workspace.is_some());
                        assert!(s.worktree_path.is_some());
                        guard.push(s.user_prompt.clone());
                        // Simulate a thinking model emitting a huge <think> block before a concise answer.
                        let huge_think = "reasoning ".repeat(400);
                        results.push(SubagentTaskResult {
                            title: s.title,
                            role: s.role,
                            content: format!("<think>{huge_think}</think>\nBug 1: script.js:399"),
                            responder_display_name: "macOS".into(),
                            model_id: "qwen4-35b".into(),
                            tok_per_sec: 60.0,
                            modified_files: Vec::new(),
                            routing_notes: Vec::new(),
                        });
                    }
                    Ok(results)
                })
            }
            fn escalate_to_coding_goal(
                &self,
                _req: SubmitCodingGoalRequest,
            ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
                Box::pin(async { Err(SymphonyError::Validation("unused".into())) })
            }
        }

        let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
        let port: Arc<dyn SubagentDelegationPort> = Arc::new(InspectingPort {
            captured_prompts: Arc::clone(&captured),
        });
        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);

        let out = execute_delegate_subtasks(
            port,
            exec_port,
            ws,
            repo.display().to_string(),
            json!({
                "subtasks": [{
                    "title": "Audit game",
                    "prompt": "Find bugs in script.js",
                    "target_files": ["script.js", "missing.css"]
                }]
            }),
            Some(8_192),
            false,
            "call-audit".into(),
            None,
        )
        .await;

        assert!(out.success);
        // Output should contain the real answer, NOT <think>, and NOT be truncated by the huge think block!
        assert!(out.output.contains("Bug 1: script.js:399"));
        assert!(!out.output.contains("<think>"));
        assert!(!out.output.contains("[truncated to fit parent context]"));

        // Verify the subagent received lines past 250 AND an explicit unavailable note for missing.css!
        let prompts = captured.lock().unwrap();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("const line_400 = 400;"));
        assert!(prompts[0].contains("`missing.css` (unavailable:"));
    }

    #[tokio::test]
    async fn delegate_subtasks_rejects_overlapping_or_unauthorized_scoped_writes() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("a.js"), "const a = 1;\n").unwrap();
        std::fs::write(repo.join("b.js"), "const b = 2;\n").unwrap();

        let ws = RegisteredWorkspace {
            id: Uuid::new_v4(),
            name: "games".into(),
            root_path: repo.display().to_string(),
            default_branch: "main".into(),
            test_command: None,
            owner_node_id: Some(NodeId::new("node_local").unwrap()),
            owner_display_name: Some("Local".into()),
            created_at: Utc::now(),
        };

        struct PanicPort;
        impl SubagentDelegationPort for PanicPort {
            fn delegate_subtasks(
                &self,
                _subtasks: Vec<SubagentTaskSpec>,
            ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
                panic!("validation should fail before dispatching to workers")
            }
            fn escalate_to_coding_goal(
                &self,
                _req: SubmitCodingGoalRequest,
            ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
                unimplemented!()
            }
        }

        let port: Arc<dyn SubagentDelegationPort> = Arc::new(PanicPort);
        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);

        // 1. Overlapping target_files across two write-enabled Coder subagents must fail!
        let overlap = execute_delegate_subtasks(
            Arc::clone(&port),
            Arc::clone(&exec_port),
            ws.clone(),
            repo.display().to_string(),
            json!({
                "allow_writes": true,
                "subtasks": [
                    { "title": "Fix A", "role": "coder", "prompt": "Edit a.js", "target_files": ["./a.js"] },
                    { "title": "Fix A2", "role": "coder", "prompt": "Also edit a.js", "target_files": ["a.js"] }
                ]
            }),
            Some(8_192),
            false,
            "c-overlap".into(),
            None,
        )
        .await;
        assert!(!overlap.success);
        assert!(overlap.output.contains("overlapping write target_file 'a.js'"));

        // 2. Researcher requesting allow_writes=true must fail!
        let researcher_write = execute_delegate_subtasks(
            Arc::clone(&port),
            Arc::clone(&exec_port),
            ws.clone(),
            repo.display().to_string(),
            json!({
                "subtasks": [
                    { "title": "Research A", "role": "researcher", "allow_writes": true, "prompt": "Edit a.js", "target_files": ["a.js"] }
                ]
            }),
            Some(8_192),
            false,
            "c-res".into(),
            None,
        )
        .await;
        assert!(!researcher_write.success);
        assert!(researcher_write.output.contains("only permitted for role='coder'"));

        // 3. Read-only session rejects allow_writes=true!
        let ro_session = execute_delegate_subtasks(
            port,
            exec_port,
            ws,
            repo.display().to_string(),
            json!({
                "allow_writes": true,
                "subtasks": [
                    { "title": "Fix A", "role": "coder", "prompt": "Edit a.js", "target_files": ["a.js"] }
                ]
            }),
            Some(8_192),
            true,
            "c-ro".into(),
            None,
        )
        .await;
        assert!(!ro_session.success);
        assert!(ro_session.output.contains("not permitted in a read-only session"));
    }

    #[tokio::test]
    async fn delegate_subtasks_auto_enables_coder_writes_and_renders_routing_notes() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        let ws = RegisteredWorkspace {
            id: Uuid::new_v4(),
            name: "arcade".into(),
            root_path: repo.display().to_string(),
            default_branch: "main".into(),
            test_command: None,
            owner_node_id: Some(NodeId::new("node_local").unwrap()),
            owner_display_name: Some("Local".into()),
            created_at: Utc::now(),
        };

        let captured = Arc::new(std::sync::Mutex::new(Vec::<SubagentTaskSpec>::new()));
        struct CapturePort {
            captured: Arc<std::sync::Mutex<Vec<SubagentTaskSpec>>>,
        }
        impl SubagentDelegationPort for CapturePort {
            fn delegate_subtasks(
                &self,
                subtasks: Vec<SubagentTaskSpec>,
            ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
                let captured = Arc::clone(&self.captured);
                Box::pin(async move {
                    captured.lock().unwrap().extend(subtasks.clone());
                    Ok(subtasks
                        .into_iter()
                        .map(|s| SubagentTaskResult {
                            title: s.title,
                            role: s.role,
                            content: "Done.".into(),
                            responder_display_name: "macOS".into(),
                            model_id: "qwen4-35b".into(),
                            tok_per_sec: 60.0,
                            modified_files: Vec::new(),
                            routing_notes: vec!["Android failed (HTTP 500)".into()],
                        })
                        .collect())
                })
            }
            fn escalate_to_coding_goal(
                &self,
                _req: SubmitCodingGoalRequest,
            ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
                unimplemented!()
            }
        }

        let port: Arc<dyn SubagentDelegationPort> = Arc::new(CapturePort {
            captured: Arc::clone(&captured),
        });
        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);

        let out = execute_delegate_subtasks(
            port,
            exec_port,
            ws,
            repo.display().to_string(),
            json!({
                "subtasks": [
                    {
                        "title": "Build game",
                        "role": "coder",
                        "prompt": "Create the game files",
                        "target_files": ["games/gw/index.html", "games/gw/script.js"]
                    },
                    {
                        "title": "Read-only coder",
                        "role": "coder",
                        "allow_writes": false,
                        "prompt": "Review only",
                        "target_files": ["games/gw/styles.css"]
                    }
                ]
            }),
            Some(32_768),
            false,
            "c-auto".into(),
            None,
        )
        .await;

        assert!(out.success);
        assert!(out.output.contains("[Routing: Android failed (HTTP 500)]"));

        let specs = captured.lock().unwrap();
        assert_eq!(specs.len(), 2);
        assert!(specs[0].allow_writes);
        assert_eq!(
            specs[0].owned_target_files,
            vec!["games/gw/index.html", "games/gw/script.js"]
        );
        assert!(specs[0]
            .user_prompt
            .contains("new file — does not exist yet; create it with `write_file`"));
        assert!(!specs[1].allow_writes);
        assert!(specs[1].owned_target_files.is_empty());
    }

    #[tokio::test]
    async fn cancel_token_aborts_in_flight_tool_quickly_and_emits_tool_end() {
        struct SlowToolExecPort;
        impl WorkspaceExecPort for SlowToolExecPort {
            fn provision_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<WorktreeProvisionResult>> { unimplemented!() }
            fn snapshot_files(&self, _ws: RegisteredWorkspace, _wt: String) -> BoxFuture<'_, Result<WorkspaceSnapshot>> { unimplemented!() }
            fn read_files(&self, _ws: RegisteredWorkspace, _wt: String, _p: Vec<String>) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> { unimplemented!() }
            fn apply_coder_output(&self, _ws: RegisteredWorkspace, _wt: String, _o: String) -> BoxFuture<'_, Result<ApplyChangesResult>> { unimplemented!() }
            fn run_verification(&self, _ws: RegisteredWorkspace, _wt: String, _c: Option<String>) -> BoxFuture<'_, Result<VerificationReport>> { unimplemented!() }
            fn capture_diff_and_checkpoint(&self, _ws: RegisteredWorkspace, _wt: String, _m: String) -> BoxFuture<'_, Result<WorktreeDiffSummary>> { unimplemented!() }
            fn merge_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid, _t: String) -> BoxFuture<'_, Result<MergeWorktreeResult>> { unimplemented!() }
            fn discard_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<DiscardWorktreeResult>> { unimplemented!() }
            fn execute_tool(
                &self,
                _ws: RegisteredWorkspace,
                _wt: String,
                tool_name: String,
                _args: Value,
            ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    Ok(ToolExecutionOutput::ok(&tool_name, "slow done", 10_000))
                })
            }
        }

        struct SingleToolCallLlm;
        impl AgentLlmPort for SingleToolCallLlm {
            fn complete_turn<'a>(
                &'a self,
                _messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                Box::pin(async move {
                    Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "call_slow_1".into(),
                            name: "read_file".into(),
                            arguments: json!({ "path": "README.md" }),
                        }],
                        tokens_generated: 5,
                        tok_per_sec: 10.0,
                        model_id: "test-model".into(),
                    })
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("cancel-ws", dir.path().display().to_string(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Cancel test", "run slow tool", None)
            .unwrap();

        let cfg = AgentLoopConfig {
            role: AgentRole::Coder,
            max_turns: Some(4),
            context_length: Some(8192),
            read_only: false,
            goal_id: goal.id,
            task_id: None,
            workspace: ws,
            worktree_path: dir.path().display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: Some(0),
        };

        let cancel_token = CancellationToken::new();
        let cancel_trigger = cancel_token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_trigger.cancel();
        });

        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(SlowToolExecPort);
        let llm = SingleToolCallLlm;
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::discover(None, None);
        let mut events = Vec::new();
        let started = Instant::now();

        let res = run_agent_loop_with_delegation_and_cancel(
            &cfg,
            "You are a test agent.",
            "List files",
            Vec::new(),
            &store,
            &exec_port,
            &llm,
            &registry,
            &catalog,
            None,
            None,
            Some(cancel_token),
            |ev| events.push(ev),
        )
        .await
        .expect("cancelled loop should return cleanly");

        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "expected cancellation within 500ms, took {elapsed:?}"
        );
        assert_eq!(res.turns_used, 1);
        assert!(
            events.iter().any(|ev| matches!(
                ev,
                AgentLoopEvent::ToolEnd {
                    call_id,
                    success: false,
                    ..
                } if call_id == "call_slow_1"
            )),
            "expected cancelled ToolEnd event for in-flight tool"
        );
    }
}
