mod background_jobs;
mod context;
#[cfg(test)]
mod tests;
mod tool_dispatch;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use symphony_core::domain::{
    ModelTier, NodeCapability, NodeLifecycleState, PlatformTarget, RegisteredWorkspace,
    ThermalStatus,
};
use symphony_core::permissions::{
    PermissionApproval, PermissionApprovalInput, PermissionApprovalStatus, PermissionDecision,
};
use symphony_core::{Result, SymphonyError, SymphonyStore};
use symphony_exec::ToolExecutionOutput;
use symphony_inference::{
    contains_tool_call_markup, strip_xml_tool_calls, AgentChatMessage, ToolChatCompletionOutput,
};
use symphony_skills::{McpClientManager, SkillCatalog, ToolCategory, ToolFilter, ToolRegistry};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::engine::{ActiveDelegationView, BoxFuture, WorkspaceExecPort};

use background_jobs::{
    build_backgroundable_tool_future, extract_background_flag, is_background_eligible,
    is_concurrent_safe_tool, partition_tool_batches, record_call_outcome, strip_background_arg,
    BackgroundJobManager, BatchCallOutcome, PendingResolution,
};
pub use context::strip_think_blocks;
use context::{
    auto_match_skill_budget, auto_match_skill_token_cap, calibrated_messages_tokens,
    compact_conversation_messages, compact_older_tool_outputs, context_warn_trigger_tokens,
    dedupe_turn_context_sections, effective_prompt_text_for_skill_match, estimate_text_tokens,
    extract_markdown_questions, mechanical_compact_target_tokens,
    mechanical_compact_trigger_tokens, parse_context_overflow_error, push_user_notice,
    split_think_for_history, strip_think_blocks_for_history, trim_messages_for_context_recovery,
    trim_messages_for_wrap_up,
};
pub(crate) use context::{
    clip_chars_at_line_boundary, compact_subagent_turn0_attachments, estimate_messages_tokens,
    normalize_rel_path, parse_read_file_delivered_range, render_subagent_user_prompt_with_summary,
    suggested_read_chunk_lines_for_ctx,
};
use tool_dispatch::{
    await_with_subagent_progress, build_live_mesh_snapshot, build_static_orchestration_guidance,
    dispatch_single_tool, execute_delegate_subtasks, execute_get_mesh_status,
    execute_symphony_status,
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
    #[serde(default)]
    pub allow_writes: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_generated: Option<u32>,
}

/// Reserved internal `tool_invocations.tool_name` used to persist the system-loaded
/// tools and skills snapshot for an Orchestrate session without a schema migration.
pub const SESSION_CONTEXT_TOOL_NAME: &str = "__session_context";

/// Single tool entry included in a [`SessionContextSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionContextTool {
    pub name: String,
    pub category: String,
    pub read_only: bool,
}

/// Single skill entry included in a [`SessionContextSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionContextSkill {
    pub name: String,
    pub scope: String,
    #[serde(default)]
    pub auto_loaded: bool,
}

/// Snapshot of the tools and skills loaded by the system for an agent turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionContextSnapshot {
    pub mode: String,
    #[serde(default)]
    pub tools: Vec<SessionContextTool>,
    #[serde(default)]
    pub skills: Vec<SessionContextSkill>,
}

impl SessionContextSnapshot {
    /// Returns `true` when two snapshots expose the same mode, toolset, and available skill
    /// catalog (ignoring per-turn `auto_loaded` differences so follow-up turns in the same
    /// mode do not re-emit duplicate snapshots).
    pub fn same_capabilities(&self, other: &Self) -> bool {
        if self.mode != other.mode
            || self.tools != other.tools
            || self.skills.len() != other.skills.len()
        {
            return false;
        }
        self.skills
            .iter()
            .zip(other.skills.iter())
            .all(|(a, b)| a.name == b.name && a.scope == b.scope)
    }
}

/// Live event emitted by the multi-turn ReAct agent loop for SSE streaming & UI traces.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AgentLoopEvent {
    TextDelta {
        delta: String,
    },
    SessionContextLoaded {
        snapshot: SessionContextSnapshot,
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
    ApprovalRequired {
        approval: PermissionApproval,
    },
}

/// Configuration for a multi-turn ReAct agent loop execution.
#[derive(Debug, Clone)]
pub struct AgentLoopConfig {
    /// Optional upper bound on ReAct turns. `None` runs uncapped (bounded instead by model
    /// completion, duplicate-call loop detection, and context-window wrap-up).
    pub max_turns: Option<usize>,
    /// Active model's context window size in tokens. When set, the loop tracks estimated token
    /// usage, nudges the model to call `compact_context` when context fills up, and runs a
    /// graceful wrap-up summary turn before overflowing the window.
    pub context_length: Option<u32>,
    /// Active model's capability tier (`Small`, `Medium`, `Large`). When set, skills whose
    /// `min_model_tier` exceeds this tier are omitted from the skill index and auto-matching.
    pub model_tier: Option<ModelTier>,
    pub read_only: bool,
    pub goal_id: Uuid,
    pub task_id: Option<Uuid>,
    pub workspace: RegisteredWorkspace,
    pub worktree_path: String,
    /// When `true`, injects XML `<tool_call>` instructions into the system prompt alongside
    /// OpenAI `tools` JSON so both 14B–70B `--jinja` models and 3B–8B local models can invoke tools.
    pub include_xml_tool_guide: bool,
    /// Opt-in flag to expose outbound web tool (`web`).
    pub allow_web_tools: bool,
    /// Opt-in flag to expose `git_push` and `create_pull_request`.
    pub allow_git_push: bool,
    /// Grace period (in milliseconds) before eligible long-running tools (`run_shell`,
    /// `delegate_subtasks`, `mcp__*`, and slow web calls)
    /// automatically detach into a background job and return a `job_id`.
    /// `None` uses [`DEFAULT_BACKGROUND_TOOL_GRACE_MS`] (4000ms); `Some(0)` disables
    /// auto-detaching (only explicit `background: true` detaches).
    pub background_tool_grace_ms: Option<u64>,
    /// Optional trust profile override pinned to this execution (e.g. from a scheduled
    /// automation). When `None`, the workspace/global trust profile from SQLite is used.
    pub trust_profile_override: Option<symphony_core::permissions::TrustProfile>,
    /// Optional timeout (in seconds) when waiting for interactive permission approval.
    /// `None` waits indefinitely; `Some(0)` disables interactive prompts (auto-deny immediately);
    /// `Some(n)` pauses up to `n` seconds then auto-denies so the agent can adapt.
    pub approval_timeout_secs: Option<u64>,
}

/// Default grace period before long-running tools detach to a background job.
pub const DEFAULT_BACKGROUND_TOOL_GRACE_MS: u64 = 4_000;

/// Maximum number of subtasks accepted in a single `delegate_subtasks` invocation.
pub const MAX_DELEGATED_SUBTASKS: usize = 24;

const CONTEXT_HARD_WRAP_UP_RATIO: f64 = 0.88;
const WRAP_UP_TRIM_RATIO: f64 = 0.70;
const MAX_CONTEXT_OVERFLOW_RECOVERIES: usize = 2;
const MAX_TRUNCATED_EMPTY_RECOVERIES: usize = 2;
const MAX_CONSECUTIVE_DUPLICATE_TURNS: usize = 3;
const SAME_FILE_READ_NUDGE_THRESHOLD: usize = 8;
const SAME_FILE_READ_WRAP_UP_THRESHOLD: usize = 14;
const WRITE_SESSION_READ_ONLY_NUDGE_THRESHOLD: usize = 14;
const WRITE_SESSION_READ_ONLY_WRAP_UP_THRESHOLD: usize = 22;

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
    /// Canonical post-loop non-system conversation transcript (`messages[1..]` plus the final
    /// `<think>`-stripped assistant reply) so subsequent user turns in the same active thread can
    /// replay the exact Turn-N prefix (including `<turn_context>` and tool turns) for KV-cache reuse.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transcript: Vec<AgentChatMessage>,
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

/// Raw `target_files` read snapshot carried on a [`SubagentTaskSpec`] so each selected worker
/// receives file attachments budgeted to *its own* context window (e.g. 65K desktop gets full
/// files while an 8K mobile peer gets right-sized chunks).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentAttachedFile {
    pub path: String,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub truncated_by_tool: bool,
    #[serde(default)]
    pub status_note: Option<String>,
}

/// Specification for a single subagent task fanned out by the `delegate_subtasks` tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentTaskSpec {
    pub title: String,
    pub system_prompt: String,
    pub user_prompt: String,
    /// Optional workspace + worktree context enabling bounded tool calls inside the subagent.
    #[serde(default)]
    pub workspace: Option<RegisteredWorkspace>,
    #[serde(default)]
    pub worktree_path: Option<String>,
    /// Opt-in flag enabling scoped `edit_file`/`write_file` tools for subagents promoted to write.
    #[serde(default)]
    pub allow_writes: bool,
    /// Normalized workspace-relative file paths this write-enabled Coder subagent exclusively owns.
    #[serde(default)]
    pub owned_target_files: Vec<String>,
    /// When `true` (e.g. `delegate_subtasks` running in the background while the parent Conductor
    /// continues local work), queue subtasks onto eligible remote mesh workers instead of falling
    /// back onto the local Conductor and thrashing its KV cache while remote workers are busy.
    #[serde(default)]
    pub prefer_remote_workers: bool,
    /// Original un-attached user prompt, paired with `attached_files` for per-worker Turn-0 sizing.
    #[serde(default)]
    pub base_user_prompt: Option<String>,
    /// Pre-read target file snapshots rendered at dispatch time against the selected worker's context.
    #[serde(default)]
    pub attached_files: Vec<SubagentAttachedFile>,
    /// Local Conductor's active context window (if known), used when a subtask runs locally.
    #[serde(default)]
    pub local_context_length: Option<u32>,
    /// Optional explicit single-shot hint: when `Some(true)`, omits workspace tool schemas and
    /// runs a single-turn completion against the attached context (saving prefill tokens on small peers).
    #[serde(default)]
    pub single_shot: Option<bool>,
}

/// Completed result returned by a subagent worker for `delegate_subtasks`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentTaskResult {
    pub title: String,
    #[serde(default)]
    pub allow_writes: bool,
    pub content: String,
    pub responder_display_name: String,
    pub model_id: String,
    pub tok_per_sec: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill_ms: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub modified_files: Vec<String>,
    #[serde(default)]
    pub routing_notes: Vec<String>,
    #[serde(default)]
    pub turn_history: Vec<String>,
    #[serde(default)]
    pub attachment_summary: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yielded_partial_output: Option<String>,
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
    #[serde(default)]
    pub battery_temp_c: Option<f32>,
    pub in_flight_slots: usize,
    pub max_slots: usize,
    /// Empirical runtime profile observed for `(node_id, loaded_model)` across prior subtasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_profile: Option<symphony_core::domain::PeerModelProfile>,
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
}

/// Optional hook allowing the agent loop to suspend a gated tool call in-flight
/// until the user approves or denies the queued [`PermissionApproval`].
pub trait ApprovalWaiterPort: Send + Sync {
    /// Synchronously registers an in-flight waiter for `approval_id` and returns a future
    /// that resolves with the user's decision (or `None` if the waiter is dropped).
    fn register_waiter(
        &self,
        approval_id: Uuid,
    ) -> BoxFuture<'static, Option<PermissionApprovalStatus>>;
}

/// Dependencies and optional hooks supplied to [`run_agent_loop`].
pub struct AgentLoopContext<'a> {
    pub store: &'a SymphonyStore,
    pub exec_port: &'a Arc<dyn WorkspaceExecPort>,
    pub llm_port: &'a dyn AgentLlmPort,
    pub tool_registry: &'a ToolRegistry,
    pub skill_catalog: &'a SkillCatalog,
    pub mcp_manager: Option<&'a McpClientManager>,
    pub delegation_port: Option<Arc<dyn SubagentDelegationPort>>,
    pub approval_waiter: Option<Arc<dyn ApprovalWaiterPort>>,
    pub cancel_token: Option<CancellationToken>,
}

/// Executes a bounded multi-turn **Think → Tool Call → Observe → Repeat** agent loop.
///
/// - Injects progressive-disclosure `SKILL.md` index + auto-matched skills + workspace memories.
/// - Dispatches `load_skill`, `memories`, `memory`, `mcp__*`, and built-in `symphony-exec` tools.
/// - Optionally wires a [`SubagentDelegationPort`] and [`CancellationToken`] via [`AgentLoopContext`].
/// - Persists every tool invocation in SQLite (`tool_invocations`) and emits `AgentLoopEvent`s for live UI traces.
/// - Guards against infinite duplicate tool-call loops and enforces `max_turns`.
pub async fn run_agent_loop<F>(
    config: &AgentLoopConfig,
    base_system_prompt: &str,
    initial_user_prompt: &str,
    history_messages: Vec<AgentChatMessage>,
    ctx: AgentLoopContext<'_>,
    mut on_event: F,
) -> Result<AgentLoopResult>
where
    F: FnMut(AgentLoopEvent) + Send,
{
    let AgentLoopContext {
        store,
        exec_port,
        llm_port,
        tool_registry,
        skill_catalog,
        mcp_manager,
        delegation_port,
        approval_waiter,
        cancel_token,
    } = ctx;
    let cancel_token = cancel_token.unwrap_or_default();
    // Query live mesh status once upfront so we can gate `mesh-delegation` on having at least
    // one online remote peer with available compute and a free slot, and reuse the same report
    // for `build_orchestration_guidance`.
    let mesh_report = match delegation_port.as_deref() {
        Some(port) => port.mesh_status().await.ok(),
        None => None,
    };
    let has_ready_remote_peer = mesh_report.as_ref().is_some_and(|report| {
        report.devices.iter().any(|d| {
            d.node_id != report.local_node_id
                && d.online
                && d.available_for_work
                && d.in_flight_slots < d.max_slots.max(1)
        })
    });
    let excluded_skills: &[&str] = if has_ready_remote_peer {
        &[]
    } else {
        &["mesh-delegation"]
    };

    // Keep `messages[0]` strictly cache-stable across user turns: static skill index (excluding
    // peer-dependent `mesh-delegation`), static tool/compaction/background/orchestration rules.
    // Volatile per-turn context (auto-matched skills, workspace/conversation memories, live mesh
    // telemetry, and conditional `mesh-delegation` availability) is attached transiently to the
    // current tail user turn (`<turn_context>`) so the prompt prefix stays byte-identical.
    let mut enriched_system = base_system_prompt.to_string();

    let skill_index = skill_catalog
        .format_skill_index_for_tier_excluding(config.model_tier, &["mesh-delegation"]);
    if !skill_index.is_empty() {
        enriched_system.push_str("\n\n");
        enriched_system.push_str(&skill_index);
    }

    let (mut permission_policy, mut approved_once_calls) =
        tool_dispatch::build_session_permission_policy(config, store);

    let is_android_hosted = config.workspace.is_android_hosted();
    let mut role_tools = tool_registry.tools_for_filter(&ToolFilter {
        read_only: config.read_only,
        allow_web_tools: config.allow_web_tools,
        allow_git_push: false,
        allow_delegation: delegation_port.is_some(),
        allowed_permissions: None,
    });
    role_tools.retain(|t| t.category != ToolCategory::Git);
    if is_android_hosted {
        role_tools.retain(|t| t.category != ToolCategory::Shell && t.category != ToolCategory::Mcp);
    }
    role_tools.sort_by(|a, b| a.name.cmp(&b.name));
    let openai_tools = ToolRegistry::to_openai_tools_json(&role_tools);
    let allowed_tool_names: HashSet<String> = role_tools.iter().map(|t| t.name.clone()).collect();

    if is_android_hosted && !config.read_only {
        enriched_system.push_str(
            "\n\nMobile-Hosted Workspace Scope: This workspace is an Android scoped folder (SAF). You can inspect and edit files inside this folder (`files`, `file`), but shell commands (`run_shell`), git, and MCP tools are unavailable.",
        );
    }

    let mut turn_context_sections: Vec<String> = Vec::new();
    let mut loaded_skills: Vec<String> = Vec::new();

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

    let has_memory = allowed_tool_names.contains("memory");
    let has_memories = allowed_tool_names.contains("memories");
    if has_memory || has_memories {
        let guidance = match (has_memories, has_memory) {
            (true, true) => "\n\nWorkspace Memory: Store only durable cross-session facts (preferences, decisions, gotchas)—no task logs or code-readable facts. Use `memories` (`list`/`search`) and `memory` (`read`/`write`/`edit`/`delete`) by `key`.",
            (true, false) => "\n\nWorkspace Memory: Use `memories` (`list`/`search`) to inspect durable cross-session workspace notes.",
            (false, true) => "\n\nWorkspace Memory: Store only durable cross-session facts (preferences, decisions, gotchas)—no task logs or code-readable facts. Use `memory` (`read`/`write`/`edit`/`delete`) by `key`.",
            (false, false) => unreachable!(),
        };
        enriched_system.push_str(guidance);
    }

    if allowed_tool_names
        .iter()
        .any(|name| is_background_eligible(name, &Value::Null, true, 0))
    {
        enriched_system.push_str(
            "\n\nBackground Tool Execution: Long-running tools (`run_shell`, `delegate_subtasks`, `mcp__*`) may return a `job_id` and continue running in the background while you work on other steps (or pass `\"background\": true` to detach immediately). Completed job results are delivered automatically on subsequent turns; if you have no other work to do while a background job is running, simply end your turn with no tool calls and you will be woken up immediately when a job finishes. Avoid editing files in the workspace while a background test/build `run_shell` job is still running.",
        );
    }

    if permission_policy.interactive && config.task_id.is_none() {
        enriched_system.push_str(
            "\n\nAsking the User (Clarifying Questions): When requirements are ambiguous or you need explicit user choices before proceeding, append a `questions` fenced block at the very end of your response (1–5 questions). Use a numbered list for questions (add `[multi]` for multi-select) and `- Option — optional short description` bullets for choices (omit bullets for free-text):\n```questions\n1. Which approach do you prefer?\n   - Option A (Recommended) — short reason\n   - Option B — alternative tradeoff\n2. Which extras should we include? [multi]\n   - Feature X\n   - Feature Y\n```\nThe UI renders this block as an interactive question card; keep any context or plan in normal markdown above it.",
        );
    }

    if delegation_port.is_some() {
        if let Some(static_orch) =
            build_static_orchestration_guidance(&allowed_tool_names, config.read_only)
        {
            enriched_system.push_str("\n\n");
            enriched_system.push_str(&static_orch);
        }
    }

    let mut messages = Vec::with_capacity(history_messages.len() + 2);
    messages.push(AgentChatMessage::system(enriched_system));
    for mut h in history_messages {
        if h.role == "system" {
            if let Some(content) = h.content.filter(|s| !s.trim().is_empty()) {
                push_user_notice(&mut messages, format!("[System Notice] {content}"));
            }
        } else if h.role == "user" && h.tool_calls.is_none() && h.content_parts.is_none() {
            if let Some(content) = h.content {
                push_user_notice(&mut messages, content);
            }
        } else if h.role == "assistant" && h.content_parts.is_none() {
            let (visible, extracted_reasoning) = h
                .content
                .as_deref()
                .map(split_think_for_history)
                .unwrap_or((None, None));
            let merged_reasoning = match (h.reasoning_content.take(), extracted_reasoning) {
                (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => Some(format!("{a}\n{b}")),
                (Some(a), _) if !a.is_empty() => Some(a),
                (_, Some(b)) if !b.is_empty() => Some(b),
                _ => None,
            };
            if h.tool_calls.is_none() {
                if visible.is_some() || merged_reasoning.is_some() {
                    if let Some(last) = messages
                        .last_mut()
                        .filter(|m| m.role == "assistant" && m.tool_calls.is_none())
                    {
                        if let Some(text) = visible {
                            if let Some(ref mut existing) = last.content {
                                if !existing.is_empty() {
                                    existing.push_str("\n\n");
                                }
                                existing.push_str(&text);
                            } else {
                                last.content = Some(text);
                            }
                        }
                        if let Some(rc) = merged_reasoning {
                            if let Some(ref mut existing_rc) = last.reasoning_content {
                                if !existing_rc.is_empty() {
                                    existing_rc.push('\n');
                                }
                                existing_rc.push_str(&rc);
                            } else {
                                last.reasoning_content = Some(rc);
                            }
                        }
                    } else {
                        messages.push(AgentChatMessage::assistant_with_reasoning(
                            visible,
                            merged_reasoning,
                        ));
                    }
                }
            } else {
                h.content = visible;
                h.reasoning_content = merged_reasoning;
                messages.push(h);
            }
        } else {
            messages.push(h);
        }
    }

    // Dynamically scale auto-matched skill budget based on remaining available context headroom
    // (after system prompt, fixed tool schemas, normalized history, and current user text).
    let match_prompt_text = effective_prompt_text_for_skill_match(initial_user_prompt, &messages);
    let available_tokens = config.context_length.filter(|&c| c > 0).map(|ctx_len| {
        let used = estimate_messages_tokens(&messages, &openai_tools)
            + estimate_text_tokens(initial_user_prompt);
        (ctx_len as usize).saturating_sub(used)
    });
    let (max_workflow, max_stack, max_total) = auto_match_skill_budget(available_tokens);
    let skill_token_cap = auto_match_skill_token_cap(available_tokens);

    let candidate_auto_skills = skill_catalog.auto_match_with_budget_excluding(
        &match_prompt_text,
        max_workflow,
        max_stack,
        max_total,
        config.model_tier,
        excluded_skills,
    );
    let mut candidate_skill_sections: Vec<(String, String, String)> = Vec::new();
    let mut injected_skill_tokens = 0usize;
    for sk in &candidate_auto_skills {
        let section = format!("### Active Skill: `{}`\n{}", sk.name, sk.instructions);
        let section_tokens = estimate_text_tokens(&section);
        if let Some(cap) = skill_token_cap {
            if cap == 0 || injected_skill_tokens.saturating_add(section_tokens) > cap {
                continue;
            }
        }
        injected_skill_tokens = injected_skill_tokens.saturating_add(section_tokens);
        candidate_skill_sections.push((
            sk.name.clone(),
            format!("{:?}", sk.scope).to_lowercase(),
            section,
        ));
    }

    let matched_mesh_skill = candidate_skill_sections
        .iter()
        .any(|(name, _, _)| name == "mesh-delegation");
    for (_, _, section) in &candidate_skill_sections {
        turn_context_sections.push(section.clone());
    }

    if has_ready_remote_peer && !matched_mesh_skill {
        if let Some(mesh_skill) = skill_catalog.get_enabled("mesh-delegation") {
            turn_context_sections.push(format!(
                "Mesh Skill Available:\n- `{}`: {}",
                mesh_skill.name, mesh_skill.description
            ));
        }
    }

    if has_memory || has_memories {
        if let Ok(memories) = store.list_workspace_memories(config.workspace.id, None) {
            if !memories.is_empty() {
                let mut block = String::from(
                    "Workspace Memories (read selectively with `memory` `action=\"read\"` by `key`, or search with `memories`; keep concise and prune stale entries):\n",
                );
                for m in &memories {
                    block.push_str(&format!("- `{}`\n", m.key));
                }
                turn_context_sections.push(block.trim_end().to_string());
            }
        }
    }

    if delegation_port.is_some() {
        if let Some(live_mesh) =
            build_live_mesh_snapshot(mesh_report.as_ref(), &allowed_tool_names, config.read_only)
        {
            turn_context_sections.push(live_mesh);
        }
    }

    let turn_context_sections = dedupe_turn_context_sections(&messages, turn_context_sections);
    let mut turn_auto_loaded_skills: Vec<(String, String)> = Vec::new();
    for (skill_name, scope, section) in candidate_skill_sections {
        if turn_context_sections
            .iter()
            .any(|kept| kept.trim() == section.trim())
        {
            loaded_skills.push(skill_name.clone());
            turn_auto_loaded_skills.push((skill_name, scope));
        }
    }

    if config.task_id.is_none() {
        let auto_loaded_set: HashSet<&str> = turn_auto_loaded_skills
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        let snapshot_tools: Vec<SessionContextTool> = role_tools
            .iter()
            .map(|t| {
                let category = serde_json::to_value(t.category)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_else(|| format!("{:?}", t.category).to_lowercase());
                SessionContextTool {
                    name: t.name.clone(),
                    category,
                    read_only: t.read_only,
                }
            })
            .collect();

        let mut skill_map: std::collections::BTreeMap<String, SessionContextSkill> =
            std::collections::BTreeMap::new();
        for s in
            skill_catalog.indexed_skills_for_tier_excluding(config.model_tier, &["mesh-delegation"])
        {
            let scope = format!("{:?}", s.scope).to_lowercase();
            let auto_loaded = auto_loaded_set.contains(s.name.as_str());
            skill_map.insert(
                s.name.clone(),
                SessionContextSkill {
                    name: s.name.clone(),
                    scope,
                    auto_loaded,
                },
            );
        }
        if has_ready_remote_peer {
            if let Some(mesh_skill) = skill_catalog.get_enabled("mesh-delegation") {
                let scope = format!("{:?}", mesh_skill.scope).to_lowercase();
                let auto_loaded = auto_loaded_set.contains(mesh_skill.name.as_str());
                skill_map.insert(
                    mesh_skill.name.clone(),
                    SessionContextSkill {
                        name: mesh_skill.name.clone(),
                        scope,
                        auto_loaded,
                    },
                );
            }
        }
        for (skill_name, scope) in &turn_auto_loaded_skills {
            skill_map
                .entry(skill_name.clone())
                .and_modify(|entry| entry.auto_loaded = true)
                .or_insert_with(|| SessionContextSkill {
                    name: skill_name.clone(),
                    scope: scope.clone(),
                    auto_loaded: true,
                });
        }

        let snapshot = SessionContextSnapshot {
            mode: if config.read_only { "plan" } else { "agent" }.to_string(),
            tools: snapshot_tools,
            skills: skill_map.into_values().collect(),
        };

        let last_snapshot = store
            .list_tool_invocations_for_goal(config.goal_id)
            .ok()
            .and_then(|invocations| {
                invocations
                    .into_iter()
                    .rev()
                    .find(|rec| rec.tool_name == SESSION_CONTEXT_TOOL_NAME)
                    .and_then(|rec| {
                        serde_json::from_str::<SessionContextSnapshot>(&rec.arguments_json).ok()
                    })
            });

        let should_emit_snapshot = match last_snapshot {
            Some(prev) => !prev.same_capabilities(&snapshot),
            None => true,
        };

        if should_emit_snapshot {
            let auto_count = snapshot.skills.iter().filter(|s| s.auto_loaded).count();
            let mode_label = if config.read_only { "Plan" } else { "Agent" };
            let preview = if auto_count > 0 {
                format!(
                    "{mode_label} mode: {} tools, {} skills ({auto_count} auto-loaded)",
                    snapshot.tools.len(),
                    snapshot.skills.len()
                )
            } else {
                format!(
                    "{mode_label} mode: {} tools, {} skills",
                    snapshot.tools.len(),
                    snapshot.skills.len()
                )
            };
            if let Ok(args_json) = serde_json::to_string(&snapshot) {
                let _ = store.record_tool_invocation(
                    config.goal_id,
                    config.task_id,
                    SESSION_CONTEXT_TOOL_NAME,
                    &args_json,
                    &preview,
                    true,
                    0,
                );
            }
            on_event(AgentLoopEvent::SessionContextLoaded { snapshot });
        }
    }

    for (skill_name, scope) in turn_auto_loaded_skills {
        on_event(AgentLoopEvent::SkillLoaded { skill_name, scope });
    }
    let turn_context_block = if turn_context_sections.is_empty() {
        None
    } else {
        Some(format!(
            "<turn_context>\n{}\n</turn_context>",
            turn_context_sections.join("\n\n")
        ))
    };
    let tail_is_multimodal_user = matches!(messages.last(), Some(last) if last.role == "user" && last.content_parts.is_some());
    if !initial_user_prompt.trim().is_empty() || !tail_is_multimodal_user {
        let user_body = match turn_context_block {
            Some(ctx) if initial_user_prompt.trim().is_empty() => ctx,
            Some(ctx) => format!("{ctx}\n\n{initial_user_prompt}"),
            None => initial_user_prompt.to_string(),
        };
        push_user_notice(&mut messages, user_body);
    } else if let Some(ctx) = turn_context_block {
        push_user_notice(&mut messages, ctx);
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
    let mut reads_per_file_since_mutation: HashMap<String, usize> = HashMap::new();
    let mut read_calls_since_mutation = 0usize;
    let mut read_thrash_nudged = false;
    let mut context_warned = false;
    let mut token_scale: f64 = 1.0;
    let mut overflow_recoveries = 0usize;
    let mut truncated_empty_recoveries = 0usize;
    let mut malformed_tool_call_recoveries = 0usize;
    let mut final_content;

    loop {
        if cancel_token.is_cancelled() {
            final_content = String::new();
            break;
        }

        // Deliver any buffered subagent progress and background jobs that finished before the next LLM turn.
        job_manager.drain_subagent_progress(&mut subagent_progress_rx, &mut on_event);
        job_manager.drain_completed_into_messages(
            config,
            store,
            &mut messages,
            &mut modified_files,
            &mut tool_calls_executed,
            &mut on_event,
        );

        let pre_turn_est = estimate_messages_tokens(&messages, &openai_tools);
        turns_used += 1;
        let turn = turns_used;
        let llm_attempt = await_cancellable_llm_turn(
            llm_port.complete_turn(messages.clone(), openai_tools.clone()),
            &mut subagent_progress_rx,
            &cancel_token,
            &mut on_event,
        )
        .await;
        let out = match llm_attempt {
            None => {
                final_content = String::new();
                break;
            }
            Some(Ok(out)) => out,
            Some(Err(err)) => {
                if cancel_token.is_cancelled() {
                    final_content = String::new();
                    break;
                }
                if let Some((reported_prompt, reported_ctx)) =
                    parse_context_overflow_error(&err.to_string())
                {
                    if overflow_recoveries < MAX_CONTEXT_OVERFLOW_RECOVERIES {
                        overflow_recoveries += 1;
                        turns_used = turns_used.saturating_sub(1);
                        if let Some(actual) = reported_prompt {
                            if pre_turn_est > 0 {
                                token_scale =
                                    (actual as f64 / pre_turn_est as f64).clamp(token_scale, 3.0);
                            }
                        } else {
                            token_scale = (token_scale * 1.25).clamp(1.25, 3.0);
                        }
                        let eff_ctx = reported_ctx
                            .or(config.context_length.filter(|&c| c > 0))
                            .unwrap_or(8_192);
                        let target_total = ((eff_ctx as f64) * 0.55) as usize;
                        let compacted_tools = compact_older_tool_outputs(
                            &mut messages,
                            target_total,
                            token_scale,
                            &openai_tools,
                            eff_ctx,
                            true,
                        );
                        let after_tools_est =
                            calibrated_messages_tokens(&messages, &openai_tools, token_scale);
                        if after_tools_est > ((eff_ctx as f64) * 0.68) as usize
                            || compacted_tools == 0
                        {
                            let tool_tokens =
                                calibrated_messages_tokens(&[], &openai_tools, token_scale);
                            let scaled_msg_budget = target_total.saturating_sub(tool_tokens);
                            let raw_msg_budget =
                                ((scaled_msg_budget as f64) / token_scale.max(1.0)) as usize;
                            let running_jobs = job_manager.running_job_summaries();
                            trim_messages_for_context_recovery(
                                &mut messages,
                                initial_user_prompt,
                                &modified_files,
                                &running_jobs,
                                raw_msg_budget,
                                "The previous request exceeded the model's context window.",
                            );
                        }
                        context_warned = false;
                        recent_call_signatures.clear();
                        consecutive_duplicate_turns = 0;
                        tracing::warn!(
                            goal_id = %config.goal_id,
                            turn,
                            eff_ctx,
                            reported_prompt = ?reported_prompt,
                            token_scale,
                            compacted_tools,
                            "Recovered from context overflow error via automatic mechanical compaction"
                        );
                        continue;
                    }
                }
                tracing::error!(
                    goal_id = %config.goal_id,
                    turn,
                    "Agent turn failed: {err}"
                );
                job_manager.abort_all_and_record(
                    &format!("Aborted because parent agent turn failed: {err}"),
                    config,
                    store,
                    &mut on_event,
                );
                return Err(err);
            }
        };

        if let Some(actual_prompt) = out.prompt_tokens.filter(|&n| n > 0) {
            // Guard against older peers/servers that report only uncached `timings.prompt_n`
            // (far smaller than the full prompt estimate) from resetting a calibrated `token_scale`.
            if pre_turn_est > 0 && (actual_prompt as usize).saturating_mul(2) >= pre_turn_est {
                token_scale = (actual_prompt as f64 / pre_turn_est as f64).clamp(1.0, 2.5);
            }
        }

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

        // If the model emitted no tool calls, handle truncated outputs (e.g. hitting the context
        // ceiling mid-`<think>` before emitting `compact_context` or a visible reply) and check
        // whether background jobs are still running before exiting.
        if out.tool_calls.is_empty() {
            let can_continue = max_turns.map(|limit| turn < limit).unwrap_or(true);
            if out.truncated {
                let prose = strip_xml_tool_calls(&out.content);
                let visible_prose = strip_think_blocks_for_history(&prose);
                if visible_prose.is_none() {
                    if can_continue && truncated_empty_recoveries < MAX_TRUNCATED_EMPTY_RECOVERIES {
                        truncated_empty_recoveries += 1;
                        turns_used = turns_used.saturating_sub(1);
                        let eff_ctx = config.context_length.filter(|&c| c > 0).unwrap_or(8_192);
                        let likely_turn_cap = (eff_ctx / 2).clamp(4_096, 16_384);
                        if out.prompt_tokens.is_none()
                            && pre_turn_est > 0
                            && out.tokens_generated < likely_turn_cap
                        {
                            let inferred_prompt =
                                eff_ctx.saturating_sub(out.tokens_generated) as usize;
                            token_scale = (inferred_prompt as f64 / pre_turn_est as f64)
                                .clamp(token_scale.max(1.25), 3.0);
                        }
                        let target_total = ((eff_ctx as f64) * 0.55) as usize;
                        let compacted_tools = compact_older_tool_outputs(
                            &mut messages,
                            target_total,
                            token_scale,
                            &openai_tools,
                            eff_ctx,
                            true,
                        );
                        let after_tools_est =
                            calibrated_messages_tokens(&messages, &openai_tools, token_scale);
                        let trimmed_history = if after_tools_est
                            > ((eff_ctx as f64) * 0.68) as usize
                            || (compacted_tools == 0 && after_tools_est > target_total)
                        {
                            let tool_tokens =
                                calibrated_messages_tokens(&[], &openai_tools, token_scale);
                            let scaled_msg_budget = target_total.saturating_sub(tool_tokens);
                            let raw_msg_budget =
                                ((scaled_msg_budget as f64) / token_scale.max(1.0)) as usize;
                            let running_jobs = job_manager.running_job_summaries();
                            trim_messages_for_context_recovery(
                                &mut messages,
                                initial_user_prompt,
                                &modified_files,
                                &running_jobs,
                                raw_msg_budget,
                                "Your previous response was truncated by the model's context/output limit before producing a visible answer or tool call.",
                            );
                            true
                        } else {
                            false
                        };
                        if !trimmed_history {
                            let notice = if compacted_tools > 0 {
                                "[System Notice] Your previous response was truncated by the model's context/output limit before producing a visible answer or tool call, so older tool outputs were automatically compacted to free space. Keep your reasoning concise and either call the next tool or provide a clear final response."
                            } else {
                                "[System Notice] Your previous response was truncated by the model's context/output limit before producing a visible answer or tool call. Keep your reasoning brief and either call the next tool or provide a concise final response."
                            };
                            push_user_notice(&mut messages, notice.to_string());
                        }
                        context_warned = false;
                        recent_call_signatures.clear();
                        consecutive_duplicate_turns = 0;
                        tracing::warn!(
                            goal_id = %config.goal_id,
                            turn,
                            recovery_attempt = truncated_empty_recoveries,
                            tokens_generated = out.tokens_generated,
                            prompt_tokens = ?out.prompt_tokens,
                            eff_ctx,
                            token_scale,
                            compacted_tools,
                            trimmed_history,
                            "Recovered from truncated empty-tool turn (no visible output) via automatic mechanical compaction"
                        );
                        continue;
                    }
                    tracing::warn!(
                        goal_id = %config.goal_id,
                        turn,
                        tokens_generated = out.tokens_generated,
                        prompt_tokens = ?out.prompt_tokens,
                        recoveries_used = truncated_empty_recoveries,
                        "Agent turn was truncated before producing any visible response or tool call; exiting loop"
                    );
                    let mut content = out.content;
                    if !content.is_empty() && !content.ends_with("\n\n") {
                        content.push_str("\n\n");
                    }
                    content.push_str(
                        "[Generation was truncated by the model's context/output limit before producing a visible response. Send a follow-up message to continue.]",
                    );
                    final_content = content;
                    break;
                }
                tracing::warn!(
                    goal_id = %config.goal_id,
                    turn,
                    tokens_generated = out.tokens_generated,
                    prompt_tokens = ?out.prompt_tokens,
                    visible_chars = visible_prose.as_ref().map_or(0, String::len),
                    "Agent final response was truncated by the model's context/output limit"
                );
            }
            if job_manager.has_running_jobs() && can_continue {
                let prose = strip_xml_tool_calls(&out.content);
                if !prose.is_empty() {
                    on_event(AgentLoopEvent::TextDelta {
                        delta: format!("{prose}\n"),
                    });
                }
                let (visible_prose, reasoning_prose) = split_think_for_history(&prose);
                let history_msg = if visible_prose.is_some() || reasoning_prose.is_some() {
                    AgentChatMessage::assistant_with_reasoning(visible_prose, reasoning_prose)
                } else {
                    AgentChatMessage::assistant("[Waiting for background jobs to finish.]")
                };
                messages.push(history_msg);

                let completed_notices = tokio::select! {
                    biased;
                    _ = cancel_token.cancelled() => {
                        // Pop the just-pushed history_msg so loop teardown doesn't merge
                        // `final_content` into it and duplicate assistant prose/reasoning.
                        messages.pop();
                        final_content = out.content;
                        break;
                    }
                    notices = job_manager.wait_for_any_completion(
                        config,
                        store,
                        &mut modified_files,
                        &mut tool_calls_executed,
                        &mut subagent_progress_rx,
                        &mut on_event,
                    ) => notices,
                };
                if !completed_notices.is_empty() {
                    push_user_notice(&mut messages, completed_notices.join("\n\n"));
                    continue;
                }
            }
            if contains_tool_call_markup(&out.content) {
                let cleaned = strip_xml_tool_calls(&out.content);
                if can_continue && malformed_tool_call_recoveries < 2 {
                    malformed_tool_call_recoveries += 1;
                    let (visible_prose, reasoning_prose) = split_think_for_history(&cleaned);
                    if visible_prose.is_some() || reasoning_prose.is_some() {
                        messages.push(AgentChatMessage::assistant_with_reasoning(
                            visible_prose,
                            reasoning_prose,
                        ));
                    }
                    push_user_notice(
                        &mut messages,
                        "Your previous tool call was malformed or incomplete and was NOT executed. Emit a complete, properly closed <tool_call name=\"...\">{\"param\": \"value\"}</tool_call> with valid JSON (escape newlines as \\n), or provide a plain-text final answer.".to_string(),
                    );
                    continue;
                }
                final_content = if cleaned.trim().is_empty() {
                    "[Tool call could not be parsed and was not executed. Please try again.]"
                        .to_string()
                } else {
                    cleaned
                };
                break;
            }
            final_content = out.content;
            break;
        }

        let prose = strip_xml_tool_calls(&out.content);
        if !prose.is_empty() {
            on_event(AgentLoopEvent::TextDelta {
                delta: format!("{prose}\n"),
            });
        }

        let messages_len_before_turn = messages.len();
        let (history_prose, history_reasoning) = split_think_for_history(&prose);
        messages.push(AgentChatMessage::assistant_with_tool_calls_and_reasoning(
            history_prose,
            history_reasoning,
            &out.tool_calls,
        ));

        let truncated_compact_call = out.truncated
            && out
                .tool_calls
                .iter()
                .any(|c| c.name == "compact_context" && c.malformed_args_error().is_some());
        let all_calls_truncated_compact = truncated_compact_call
            && out
                .tool_calls
                .iter()
                .all(|c| c.name == "compact_context" && c.malformed_args_error().is_some());
        let truncated_other_malformed = out.truncated
            && out
                .tool_calls
                .iter()
                .any(|c| c.name != "compact_context" && c.malformed_args_error().is_some());

        let mut all_duplicates = true;
        let mut pending_compaction: Option<(String, usize)> = None;
        let mut same_turn_tool_summaries: Vec<String> = Vec::new();

        // Partition tool calls into consecutive concurrent-safe batches and serial steps.
        let batches = partition_tool_batches(&out.tool_calls);
        let mut cancelled_in_tools = false;
        let mut approval_paused = false;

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

                    if let Some(err_msg) = call.malformed_args_error() {
                        let detailed = if out.truncated {
                            format!(
                                "{err_msg} (Generation was truncated by the model's context/output limit; reduce payload size or batch smaller edits.)"
                            )
                        } else {
                            err_msg.to_string()
                        };
                        let out = ToolExecutionOutput::err(&call.name, detailed, 0);
                        batch_futs.push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                        continue;
                    }

                    let (canon_name, canon_args) =
                        symphony_skills::normalize_legacy_tool_call(&call.name, &call.arguments);
                    if !allowed_tool_names.contains(&canon_name) {
                        let out = ToolExecutionOutput::err(
                            &call.name,
                            format!(
                                "tool '{}' is not permitted in this mode (read_only={})",
                                call.name, config.read_only
                            ),
                            0,
                        );
                        batch_futs.push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                        continue;
                    }
                    let sig_key = tool_dispatch::approval_call_signature(&canon_name, &canon_args);
                    if !approved_once_calls.contains(&call.id)
                        && !approved_once_calls.contains(&sig_key)
                    {
                        let eval = tool_dispatch::evaluate_tool_call(
                            &permission_policy,
                            config.read_only,
                            &canon_name,
                            &canon_args,
                        );
                        match eval.decision {
                            PermissionDecision::Allow => {}
                            PermissionDecision::Deny => {
                                let out = ToolExecutionOutput::err(
                                    &call.name,
                                    format!("Permission denied: {}", eval.reason),
                                    0,
                                );
                                batch_futs
                                    .push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                                continue;
                            }
                            PermissionDecision::Ask => {
                                let summary = tool_dispatch::summarize_tool_call_for_approval(
                                    &canon_name,
                                    &canon_args,
                                );
                                match store.insert_permission_approval(
                                    config.goal_id,
                                    &PermissionApprovalInput {
                                        call_id: call.id.clone(),
                                        tool_name: canon_name.clone(),
                                        arguments: canon_args.clone(),
                                        summary: summary.clone(),
                                        reason: eval.reason.clone(),
                                        suggested_rule: eval.suggested_rule.clone(),
                                    },
                                ) {
                                    Ok(approval) => {
                                        let approval_id = approval.id;
                                        if let Some(waiter) = approval_waiter.as_ref() {
                                            let wait_started = Instant::now();
                                            let waiter_fut = waiter.register_waiter(approval_id);
                                            on_event(AgentLoopEvent::ApprovalRequired { approval });
                                            let mut timed_out = false;
                                            let resolution = if let Some(timeout_secs) =
                                                config.approval_timeout_secs
                                            {
                                                let sleep = tokio::time::sleep(
                                                    std::time::Duration::from_secs(timeout_secs),
                                                );
                                                tokio::pin!(sleep);
                                                tokio::select! {
                                                    biased;
                                                    _ = cancel_token.cancelled() => {
                                                        let _ = store.dismiss_pending_permission_approvals(config.goal_id);
                                                        cancelled_in_tools = true;
                                                        break;
                                                    }
                                                    _ = &mut sleep => {
                                                        timed_out = true;
                                                        None
                                                    }
                                                    res = waiter_fut => res,
                                                }
                                            } else {
                                                tokio::select! {
                                                    biased;
                                                    _ = cancel_token.cancelled() => {
                                                        let _ = store.dismiss_pending_permission_approvals(config.goal_id);
                                                        cancelled_in_tools = true;
                                                        break;
                                                    }
                                                    res = waiter_fut => res,
                                                }
                                            };
                                            if timed_out {
                                                let _ = store.resolve_permission_approval(
                                                    approval_id,
                                                    PermissionApprovalStatus::Denied,
                                                );
                                                let secs =
                                                    config.approval_timeout_secs.unwrap_or(0);
                                                let out = ToolExecutionOutput::err(
                                                    &call.name,
                                                    format!(
                                                        "Permission approval timed out after {secs}s for `{summary}`. Choose an alternative approach that does not require interactive approval."
                                                    ),
                                                    wait_started.elapsed().as_millis() as u64,
                                                );
                                                batch_futs.push(Box::pin(async move {
                                                    BatchCallOutcome::Finished(out)
                                                }));
                                                continue;
                                            }
                                            match resolution {
                                                Some(
                                                    PermissionApprovalStatus::ApprovedOnce
                                                    | PermissionApprovalStatus::ApprovedSession
                                                    | PermissionApprovalStatus::ApprovedWorkspace,
                                                ) => {
                                                    let (next_policy, next_once) =
                                                        tool_dispatch::build_session_permission_policy(
                                                            config, store,
                                                        );
                                                    permission_policy = next_policy;
                                                    approved_once_calls = next_once;
                                                    // Fall through to execute the approved tool call.
                                                }
                                                Some(PermissionApprovalStatus::Denied) => {
                                                    let out = ToolExecutionOutput::err(
                                                        &call.name,
                                                        format!(
                                                            "Permission denied by user for `{summary}`."
                                                        ),
                                                        0,
                                                    );
                                                    batch_futs.push(Box::pin(async move {
                                                        BatchCallOutcome::Finished(out)
                                                    }));
                                                    continue;
                                                }
                                                Some(PermissionApprovalStatus::Pending) | None => {
                                                    approval_paused = true;
                                                    let out = ToolExecutionOutput::ok(
                                                        &call.name,
                                                        format!(
                                                            "Action `{summary}` requires user approval (approval_id={approval_id}). Pausing turn until approved or denied."
                                                        ),
                                                        0,
                                                    );
                                                    batch_futs.push(Box::pin(async move {
                                                        BatchCallOutcome::Finished(out)
                                                    }));
                                                    continue;
                                                }
                                            }
                                        } else {
                                            approval_paused = true;
                                            on_event(AgentLoopEvent::ApprovalRequired { approval });
                                            let out = ToolExecutionOutput::ok(
                                                &call.name,
                                                format!(
                                                    "Action `{summary}` requires user approval (approval_id={approval_id}). Pausing turn until approved or denied."
                                                ),
                                                0,
                                            );
                                            batch_futs.push(Box::pin(async move {
                                                BatchCallOutcome::Finished(out)
                                            }));
                                            continue;
                                        }
                                    }
                                    Err(e) => {
                                        let out = ToolExecutionOutput::err(
                                            &call.name,
                                            format!("failed to queue permission approval: {e}"),
                                            0,
                                        );
                                        batch_futs.push(Box::pin(async move {
                                            BatchCallOutcome::Finished(out)
                                        }));
                                        continue;
                                    }
                                }
                            }
                        }
                    }

                    if is_background_eligible(&call.name, &call.arguments, explicit_bg, grace_ms) {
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

                    // Non-backgroundable concurrent-safe read tool (symphony_status, delegate_subtasks, or exec_port read).
                    if call.name == "symphony_status" {
                        let scope = call
                            .arguments
                            .get("scope")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if scope == "mesh" {
                            if let Some(port) = delegation_port.as_ref() {
                                let port = Arc::clone(port);
                                let args = call.arguments.clone();
                                batch_futs.push(Box::pin(async move {
                                    let mut out = execute_get_mesh_status(port, &args).await;
                                    out.tool_name = "symphony_status".to_string();
                                    BatchCallOutcome::Finished(out)
                                }));
                            } else {
                                batch_futs.push(Box::pin(async move {
                                    BatchCallOutcome::Finished(ToolExecutionOutput::err(
                                        "symphony_status",
                                        "mesh status inspection is not enabled in this session",
                                        0,
                                    ))
                                }));
                            }
                        } else {
                            let out = execute_symphony_status(
                                store,
                                config,
                                delegation_port.as_ref(),
                                &call.arguments,
                            )
                            .await;
                            batch_futs
                                .push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                        }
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
                                    false,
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
                    } else if canon_name == "memories" {
                        let out = tool_dispatch::execute_memories_tool(
                            store,
                            config.workspace.id,
                            &canon_args,
                            Instant::now(),
                        );
                        batch_futs.push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                    } else if canon_name == "memory" {
                        let out = tool_dispatch::execute_memory_tool(
                            store,
                            config.workspace.id,
                            &canon_args,
                            Instant::now(),
                        );
                        batch_futs.push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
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
                                .execute_tool(
                                    workspace,
                                    worktree_path,
                                    tool_name.clone(),
                                    tool_args,
                                )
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

                if cancelled_in_tools {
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
                    break;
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
                        let preview = if !exec_out.success || call.name == "run_shell" {
                            symphony_exec::truncate_head_tail(&exec_out.output, 800, 25)
                        } else {
                            exec_out.output.chars().take(600).collect()
                        };
                        same_turn_tool_summaries
                            .push(format!("- `{}` ({status}): {preview}", call.name));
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
                    let sig = format!(
                        "{}:{}",
                        call.name,
                        serde_json::to_string(&call.arguments).unwrap_or_default()
                    );
                    if recent_call_signatures.insert(sig.clone()) {
                        all_duplicates = false;
                    }

                    on_event(AgentLoopEvent::ToolStart {
                        turn,
                        call_id: call.id.clone(),
                        tool_name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    });

                    let outcome = if let Some(err_msg) = call.malformed_args_error() {
                        let detailed = if out.truncated {
                            format!(
                                "{err_msg} (Generation was truncated by the model's context/output limit; reduce payload size or batch smaller edits.)"
                            )
                        } else {
                            err_msg.to_string()
                        };
                        BatchCallOutcome::Finished(ToolExecutionOutput::err(
                            &call.name, detailed, 0,
                        ))
                    } else if call.name == "compact_context" {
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
                                let keep_recent =
                                    call.arguments
                                        .get("keep_recent_messages")
                                        .and_then(Value::as_u64)
                                        .unwrap_or(2)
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
                    } else {
                        let explicit_bg = extract_background_flag(&call.arguments);
                        let (canon_name, canon_args) = symphony_skills::normalize_legacy_tool_call(
                            &call.name,
                            &call.arguments,
                        );
                        let sig_key =
                            tool_dispatch::approval_call_signature(&canon_name, &canon_args);
                        let serial_bg_allowed = approved_once_calls.contains(&call.id)
                            || approved_once_calls.contains(&sig_key)
                            || tool_dispatch::evaluate_tool_call(
                                &permission_policy,
                                config.read_only,
                                &canon_name,
                                &canon_args,
                            )
                            .decision
                                == PermissionDecision::Allow;
                        if allowed_tool_names.contains(&canon_name)
                            && serial_bg_allowed
                            && is_background_eligible(
                                &call.name,
                                &call.arguments,
                                explicit_bg,
                                grace_ms,
                            )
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
                                let mut approval_resolved = false;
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
                                        &permission_policy,
                                        &approved_once_calls,
                                        store,
                                        exec_port,
                                        tool_registry,
                                        skill_catalog,
                                        excluded_skills,
                                        mcp_manager,
                                        delegation_port.as_ref(),
                                        approval_waiter.as_ref(),
                                        &mut loaded_skills,
                                        &mut approval_paused,
                                        &mut approval_resolved,
                                        &mut on_event,
                                    ) => res,
                                };
                                if approval_resolved {
                                    let (next_policy, next_once) =
                                        tool_dispatch::build_session_permission_policy(
                                            config, store,
                                        );
                                    permission_policy = next_policy;
                                    approved_once_calls = next_once;
                                }
                                BatchCallOutcome::Finished(out)
                            }
                        } else {
                            let mut approval_resolved = false;
                            let out = tokio::select! {
                                biased;
                                _ = cancel_token.cancelled() => {
                                    let _ = store.dismiss_pending_permission_approvals(config.goal_id);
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
                                    &permission_policy,
                                    &approved_once_calls,
                                    store,
                                    exec_port,
                                    tool_registry,
                                    skill_catalog,
                                    excluded_skills,
                                    mcp_manager,
                                    delegation_port.as_ref(),
                                    approval_waiter.as_ref(),
                                    &mut loaded_skills,
                                    &mut approval_paused,
                                    &mut approval_resolved,
                                    &mut on_event,
                                ) => res,
                            };
                            if approval_resolved {
                                let (next_policy, next_once) =
                                    tool_dispatch::build_session_permission_policy(config, store);
                                permission_policy = next_policy;
                                approved_once_calls = next_once;
                            }
                            BatchCallOutcome::Finished(out)
                        }
                    };

                    // If a mutating tool succeeded, invalidate prior read/test call signatures so
                    // legitimate re-checks (e.g. `run_tests` -> `edit_file` -> `run_tests`) are
                    // not misclassified as duplicate loops. Keep this call's own signature so
                    // repeating the exact same mutating call back-to-back is still caught.
                    if let BatchCallOutcome::Finished(ref exec_out) = outcome {
                        let is_mutating_success = exec_out.success
                            && ((!is_concurrent_safe_tool(&call.name, &call.arguments)
                                && !matches!(
                                    call.name.as_str(),
                                    "compact_context" | "load_skill"
                                ))
                                || !exec_out.modified_files.is_empty());
                        let is_file_read_call = call.name == "read_file"
                            || (call.name == "file"
                                && call.arguments.get("action").and_then(Value::as_str)
                                    == Some("read"));
                        if is_mutating_success {
                            recent_call_signatures.clear();
                            recent_call_signatures.insert(sig);
                            reads_per_file_since_mutation.clear();
                            read_calls_since_mutation = 0;
                            read_thrash_nudged = false;
                        } else if exec_out.success && is_file_read_call {
                            read_calls_since_mutation += 1;
                            if let Some(raw_path) =
                                call.arguments.get("path").and_then(Value::as_str)
                            {
                                let key = normalize_rel_path(raw_path)
                                    .unwrap_or_else(|| raw_path.trim().to_string());
                                if !key.is_empty() {
                                    *reads_per_file_since_mutation.entry(key).or_insert(0) += 1;
                                }
                            }
                        }
                        if call.name != "compact_context" {
                            let status = if exec_out.success { "ok" } else { "error" };
                            let preview = if !exec_out.success || call.name == "run_shell" {
                                symphony_exec::truncate_head_tail(&exec_out.output, 800, 25)
                            } else {
                                exec_out.output.chars().take(600).collect()
                            };
                            same_turn_tool_summaries
                                .push(format!("- `{}` ({status}): {preview}", call.name));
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
            // Ensure every tool call emitted in this turn's assistant message has a matching
            // `role: "tool"` result so the persisted transcript remains schema-valid for all
            // LLM backends when the user resumes or interjects.
            if let Some(assistant_msg) = messages.get(messages_len_before_turn) {
                if assistant_msg.role == "assistant" && assistant_msg.tool_calls.is_some() {
                    let answered_ids: HashSet<String> = messages[messages_len_before_turn + 1..]
                        .iter()
                        .filter(|m| m.role == "tool")
                        .filter_map(|m| m.tool_call_id.clone())
                        .collect();
                    for call in &out.tool_calls {
                        if !answered_ids.contains(&call.id) {
                            messages.push(AgentChatMessage::tool_result(
                                call.id.clone(),
                                "[Tool call cancelled by user.]",
                            ));
                        }
                    }
                }
            }
            final_content = String::new();
            break;
        }

        if approval_paused {
            let cleaned = strip_xml_tool_calls(&out.content);
            let visible = strip_think_blocks_for_history(&cleaned);
            final_content = if visible.is_some() {
                cleaned
            } else {
                "Waiting for your approval on the gated action below before continuing.".to_string()
            };
            break;
        }

        let mut compacted_this_turn = if let Some((summary, keep_recent)) =
            pending_compaction.take()
        {
            let before_tokens = calibrated_messages_tokens(&messages, &openai_tools, token_scale);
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

        // If `compact_context` itself was truncated by the context limit, mechanically free space
        // right away instead of retrying into an already-full prompt.
        if !compacted_this_turn && truncated_compact_call {
            if all_calls_truncated_compact && messages.len() > messages_len_before_turn {
                messages.truncate(messages_len_before_turn);
            }
            let eff_ctx = config.context_length.filter(|&c| c > 0).unwrap_or(8_192);
            let target_total = ((eff_ctx as f64) * 0.55) as usize;
            let compacted_tools = compact_older_tool_outputs(
                &mut messages,
                target_total,
                token_scale,
                &openai_tools,
                eff_ctx,
                true,
            );
            let after_tools_est = calibrated_messages_tokens(&messages, &openai_tools, token_scale);
            let trimmed_history = if after_tools_est > ((eff_ctx as f64) * 0.68) as usize
                || compacted_tools == 0
            {
                let tool_tokens = calibrated_messages_tokens(&[], &openai_tools, token_scale);
                let scaled_msg_budget = target_total.saturating_sub(tool_tokens);
                let raw_msg_budget = ((scaled_msg_budget as f64) / token_scale.max(1.0)) as usize;
                let running_jobs = job_manager.running_job_summaries();
                trim_messages_for_context_recovery(
                    &mut messages,
                    initial_user_prompt,
                    &modified_files,
                    &running_jobs,
                    raw_msg_budget,
                    "Your `compact_context` call was truncated by the model's context limit.",
                );
                true
            } else {
                false
            };
            if !trimmed_history {
                push_user_notice(
                    &mut messages,
                    "[System Notice] Your previous `compact_context` call was truncated by the context limit, so older tool outputs were automatically compacted to free space. Continue the task from here (or call `compact_context` with a shorter summary if needed).".to_string(),
                );
            }
            recent_call_signatures.clear();
            consecutive_duplicate_turns = 0;
            context_warned = false;
            compacted_this_turn = true;
            tracing::warn!(
                goal_id = %config.goal_id,
                turn,
                eff_ctx,
                compacted_tools,
                trimmed_history,
                "Recovered from truncated compact_context call via automatic mechanical compaction"
            );
        } else if !compacted_this_turn && truncated_other_malformed {
            if let Some(ctx_len) = config.context_length.filter(|&c| c > 0) {
                let target_total = mechanical_compact_target_tokens(ctx_len);
                compact_older_tool_outputs(
                    &mut messages,
                    target_total,
                    token_scale,
                    &openai_tools,
                    ctx_len,
                    false,
                );
            }
        }

        if !compacted_this_turn {
            if all_duplicates {
                consecutive_duplicate_turns += 1;
            } else {
                consecutive_duplicate_turns = 0;
            }
        }

        // Check whether we should proactively compact older tool outputs, nudge `compact_context`,
        // or run a graceful wrap-up summary turn (with tools disabled).
        let mut wrap_up_reason: Option<String> = None;

        if let Some(ctx_len) = config.context_length.filter(|&c| c > 0) {
            let post_turn_raw_est = estimate_messages_tokens(&messages, &openai_tools);
            let scaled_est = calibrated_messages_tokens(&messages, &openai_tools, token_scale);
            let mut est_tokens = if !compacted_this_turn {
                if let Some(actual_prompt) = out.prompt_tokens.filter(|&n| n > 0) {
                    let delta_raw = post_turn_raw_est.saturating_sub(pre_turn_est);
                    let delta_scaled = ((delta_raw as f64) * token_scale.max(1.0)).ceil() as usize;
                    scaled_est.max((actual_prompt as usize).saturating_add(delta_scaled))
                } else {
                    scaled_est
                }
            } else {
                scaled_est
            };

            let mechanical_trigger = mechanical_compact_trigger_tokens(ctx_len);
            if !compacted_this_turn && est_tokens >= mechanical_trigger {
                let target_total = mechanical_compact_target_tokens(ctx_len);
                let compacted_tools = compact_older_tool_outputs(
                    &mut messages,
                    target_total,
                    token_scale,
                    &openai_tools,
                    ctx_len,
                    false,
                );
                if compacted_tools > 0 {
                    est_tokens = calibrated_messages_tokens(&messages, &openai_tools, token_scale);
                }
            }

            let ratio = est_tokens as f64 / ctx_len as f64;
            let pct = (ratio * 100.0).round() as u32;
            let warn_trigger = context_warn_trigger_tokens(ctx_len);
            if ratio >= CONTEXT_HARD_WRAP_UP_RATIO {
                wrap_up_reason = Some(format!(
                    "The model's context window is critically full (~{pct}%, ~{est_tokens}/{ctx_len} estimated tokens)."
                ));
            } else if est_tokens >= warn_trigger && !context_warned {
                context_warned = true;
                push_user_notice(
                    &mut messages,
                    format!(
                        "[System Notice] Context usage is nearing the model's limit (~{pct}%, ~{est_tokens}/{ctx_len} estimated tokens). On your next turn, choose one of two options:\n1. Call `compact_context` with a concise working summary to free space and continue working, OR\n2. Stop calling tools and provide a clear wrap-up summary of what you completed, key findings, and any remaining steps."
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

        if wrap_up_reason.is_none()
            && consecutive_duplicate_turns >= MAX_CONSECUTIVE_DUPLICATE_TURNS
        {
            wrap_up_reason = Some(
                "Detected repeated identical tool calls across consecutive turns.".to_string(),
            );
        }

        if wrap_up_reason.is_none() {
            let has_write_tools = allowed_tool_names.contains("file") && !config.read_only;
            let max_file_read = reads_per_file_since_mutation
                .iter()
                .max_by_key(|(_, count)| **count)
                .map(|(path, count)| (path.clone(), *count));

            if let Some((ref path, count)) = max_file_read {
                if count >= SAME_FILE_READ_WRAP_UP_THRESHOLD {
                    wrap_up_reason = Some(format!(
                        "Detected cyclic re-reading of `{path}` ({count} `read_file` calls without making any edits)."
                    ));
                }
            }
            if wrap_up_reason.is_none()
                && has_write_tools
                && read_calls_since_mutation >= WRITE_SESSION_READ_ONLY_WRAP_UP_THRESHOLD
            {
                wrap_up_reason = Some(format!(
                    "Executed {read_calls_since_mutation} `read_file` calls without making any edits."
                ));
            }
            if wrap_up_reason.is_none() && !read_thrash_nudged {
                let nudge_msg = if let Some((ref path, count)) = max_file_read {
                    if count >= SAME_FILE_READ_NUDGE_THRESHOLD {
                        Some(format!(
                            "[System Notice] You have called `read_file` on `{path}` {count} times without making any edits. Stop re-reading the entire file — make targeted, incremental `edit_file` changes using the section already in context, or stop calling tools and summarize what is blocking you."
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                }
                .or_else(|| {
                    (has_write_tools
                        && read_calls_since_mutation >= WRITE_SESSION_READ_ONLY_NUDGE_THRESHOLD)
                        .then(|| {
                            format!(
                                "[System Notice] You have executed {read_calls_since_mutation} `read_file` calls without making any edits. Stop reading additional files and begin applying targeted `edit_file` / `write_file` changes now, or summarize if you are blocked."
                            )
                        })
                });
                if let Some(notice) = nudge_msg {
                    read_thrash_nudged = true;
                    push_user_notice(&mut messages, notice);
                }
            }
        }

        if let Some(reason) = wrap_up_reason {
            if let Some(ctx_len) = config.context_length.filter(|&c| c > 0) {
                let target_tokens =
                    (((ctx_len as f64) * WRAP_UP_TRIM_RATIO) / token_scale.max(1.0)) as usize;
                trim_messages_for_wrap_up(&mut messages, initial_user_prompt, target_tokens);
            }
            push_user_notice(
                &mut messages,
                format!(
                    "[System Notice] {reason} Tools are now disabled for this final wrap-up turn. Provide a clear, concise summary of: (1) what you completed and any files modified, (2) key findings so far, and (3) any remaining steps to continue in a follow-up."
                ),
            );

            let wrap_attempt = await_cancellable_llm_turn(
                llm_port.complete_turn(messages.clone(), vec![]),
                &mut subagent_progress_rx,
                &cancel_token,
                &mut on_event,
            )
            .await;
            let wrap_out = match wrap_attempt {
                None => {
                    final_content = String::new();
                    break;
                }
                Some(Ok(out)) => out,
                Some(Err(err)) => {
                    if cancel_token.is_cancelled() {
                        final_content = String::new();
                        break;
                    }
                    if let Some((reported_prompt, reported_ctx)) =
                        parse_context_overflow_error(&err.to_string())
                    {
                        let eff_ctx = reported_ctx
                            .or(config.context_length.filter(|&c| c > 0))
                            .unwrap_or(8_192);
                        let wrap_est = estimate_messages_tokens(&messages, &[]);
                        if let Some(actual) = reported_prompt {
                            if wrap_est > 0 {
                                token_scale =
                                    (actual as f64 / wrap_est as f64).clamp(token_scale, 3.0);
                            }
                        } else {
                            token_scale = (token_scale * 1.35).clamp(1.35, 3.0);
                        }
                        let aggressive_target =
                            (((eff_ctx as f64) * 0.45) / token_scale.max(1.0)) as usize;
                        trim_messages_for_wrap_up(
                            &mut messages,
                            initial_user_prompt,
                            aggressive_target,
                        );
                        match tokio::select! {
                            biased;
                            _ = cancel_token.cancelled() => {
                                final_content = String::new();
                                break;
                            }
                            res = await_with_subagent_progress(
                                llm_port.complete_turn(messages.clone(), vec![]),
                                &mut subagent_progress_rx,
                                &mut on_event,
                            ) => res,
                        } {
                            Ok(out) => out,
                            Err(retry_err) => {
                                tracing::error!(
                                    goal_id = %config.goal_id,
                                    turn,
                                    "Agent wrap-up turn failed after emergency trim: {retry_err}"
                                );
                                job_manager.abort_all_and_record(
                                    &format!("Aborted because wrap-up turn failed: {retry_err}"),
                                    config,
                                    store,
                                    &mut on_event,
                                );
                                return Err(retry_err);
                            }
                        }
                    } else {
                        tracing::error!(
                            goal_id = %config.goal_id,
                            turn,
                            "Agent wrap-up turn failed: {err}"
                        );
                        job_manager.abort_all_and_record(
                            &format!("Aborted because wrap-up turn failed: {err}"),
                            config,
                            store,
                            &mut on_event,
                        );
                        return Err(err);
                    }
                }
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
            let wrap_visible = strip_think_blocks_for_history(&cleaned);
            if wrap_out.truncated {
                tracing::warn!(
                    goal_id = %config.goal_id,
                    turn,
                    tokens_generated = wrap_out.tokens_generated,
                    prompt_tokens = ?wrap_out.prompt_tokens,
                    visible_empty = wrap_visible.is_none(),
                    "Agent wrap-up turn was truncated by the model's context/output limit"
                );
            }
            final_content =
                if wrap_visible.is_some() || (!cleaned.trim().is_empty() && !wrap_out.truncated) {
                    cleaned
                } else if !wrap_out.content.trim().is_empty() {
                    if wrap_out.truncated {
                        let mut content = wrap_out.content;
                        if !content.ends_with("\n\n") {
                            content.push_str("\n\n");
                        }
                        content.push_str(&format!(
                            "Completed {} tool call(s) across {} turn(s). {}",
                            tool_calls_executed, turns_used, reason
                        ));
                        content
                    } else {
                        wrap_out.content
                    }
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

    job_manager.drain_subagent_progress(&mut subagent_progress_rx, &mut on_event);
    if job_manager.has_running_jobs() {
        let abort_reason = if cancel_token.is_cancelled() {
            "Cancelled by user."
        } else {
            "Aborted when parent agent turn ended."
        };
        job_manager.abort_all_and_record(abort_reason, config, store, &mut on_event);
    }

    // Capture the final assistant turn before UI-only `questions` block extraction so the
    // canonical transcript matches the exact tokens cached by the inference backend.
    let raw_final_for_transcript = final_content.clone();

    if permission_policy.interactive
        && config.task_id.is_none()
        && !cancel_token.is_cancelled()
        && !final_content.trim().is_empty()
    {
        let (cleaned_content, parsed_questions) = extract_markdown_questions(&final_content);
        if !parsed_questions.is_empty()
            && store
                .insert_goal_questions(config.goal_id, &parsed_questions)
                .is_ok()
        {
            final_content = cleaned_content;
        }
    }

    let mut transcript = if messages.len() > 1 {
        messages[1..].to_vec()
    } else {
        Vec::new()
    };
    let (clean_final, final_reasoning) = split_think_for_history(&raw_final_for_transcript);
    if clean_final.is_some() || final_reasoning.is_some() {
        if let Some(last) = transcript
            .last_mut()
            .filter(|m| m.role == "assistant" && m.tool_calls.is_none())
        {
            if let Some(text) = clean_final {
                if let Some(ref mut existing) = last.content {
                    if !existing.is_empty() {
                        existing.push_str("\n\n");
                    }
                    existing.push_str(&text);
                } else {
                    last.content = Some(text);
                }
            }
            if let Some(rc) = final_reasoning {
                if let Some(ref mut existing_rc) = last.reasoning_content {
                    if !existing_rc.is_empty() {
                        existing_rc.push('\n');
                    }
                    existing_rc.push_str(&rc);
                } else {
                    last.reasoning_content = Some(rc);
                }
            }
        } else {
            transcript.push(AgentChatMessage::assistant_with_reasoning(
                clean_final,
                final_reasoning,
            ));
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
        transcript,
    })
}

/// Awaits an LLM turn while racing against `cancel_token`. When cancellation fires, grants the
/// in-flight future a brief grace window (`150ms`) to unwind its SSE stream and return any partial
/// reasoning/prose already emitted so interjections never lose mid-stream context.
async fn await_cancellable_llm_turn<F>(
    fut: BoxFuture<'_, Result<ToolChatCompletionOutput>>,
    subagent_progress_rx: &mut tokio::sync::mpsc::UnboundedReceiver<SubagentProgressUpdate>,
    cancel_token: &CancellationToken,
    on_event: &mut F,
) -> Option<Result<ToolChatCompletionOutput>>
where
    F: FnMut(AgentLoopEvent) + Send,
{
    let mut llm_fut = Box::pin(await_with_subagent_progress(
        fut,
        subagent_progress_rx,
        on_event,
    ));
    tokio::select! {
        biased;
        res = &mut llm_fut => Some(res),
        _ = cancel_token.cancelled() => {
            tokio::time::timeout(std::time::Duration::from_millis(150), &mut llm_fut)
                .await
                .ok()
        }
    }
}
