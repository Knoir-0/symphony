mod background_jobs;
mod compaction;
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
    SubagentMode, SubagentStatus, ThermalStatus,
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

use crate::engine::{BoxFuture, WorkspaceExecPort};

use background_jobs::{
    build_backgroundable_tool_future, extract_background_flag, is_background_eligible,
    is_concurrent_safe_tool, partition_tool_batches, record_call_outcome, strip_background_arg,
    BackgroundJobManager, BatchCallOutcome, PendingResolution,
};
use compaction::{
    execute_compaction_handoff, hard_compaction_threshold_tokens, is_context_overflow_error,
    nudge_threshold_tokens, CompactionTrigger, ContextUsageTracker,
};
pub use context::strip_think_blocks;
pub(crate) use context::normalize_rel_path;
use context::{
    dedupe_turn_context_sections, extract_markdown_questions, push_user_notice,
    split_think_for_history, strip_think_blocks_for_history,
};
use tool_dispatch::{dispatch_single_tool, execute_get_mesh_status, execute_symphony_status};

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
    ApprovalRequired {
        approval: PermissionApproval,
    },
    SubagentStarted {
        subagent_id: String,
        role: String,
        task: String,
        mode: SubagentMode,
        route_label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_id: Option<String>,
    },
    SubagentProgress {
        subagent_id: String,
        status: SubagentStatus,
        turns_used: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_tool: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_args_summary: Option<String>,
        duration_ms: u64,
    },
    SubagentCompleted {
        subagent_id: String,
        role: String,
        success: bool,
        status: SubagentStatus,
        turns_used: u32,
        tokens_generated: u32,
        duration_ms: u64,
        output_preview: String,
        #[serde(default)]
        modified_files: Vec<String>,
    },
}

/// Default maximum nesting depth for spawned subagents (`1` = no recursive sub-subagents).
pub const DEFAULT_MAX_SUBAGENT_DEPTH: u8 = 1;
/// Default maximum concurrently running subagents per parent session.
pub const DEFAULT_MAX_CONCURRENT_SUBAGENTS: usize = 4;
/// Default turn budget for a spawned subagent.
pub const DEFAULT_SUBAGENT_MAX_TURNS: usize = 15;
/// Hard upper bound on a subagent's `max_turns` parameter.
pub const HARD_CAP_SUBAGENT_MAX_TURNS: usize = 25;

/// Subagent depth, concurrency, and identity settings for an [`AgentLoopConfig`].
#[derive(Debug, Clone)]
pub struct SubagentLoopOptions {
    pub depth: u8,
    pub max_depth: u8,
    pub max_concurrent: usize,
    /// Present only when this loop is itself a spawned subagent (`(subagent_id, role)`).
    pub identity: Option<(String, String)>,
}

impl Default for SubagentLoopOptions {
    fn default() -> Self {
        Self {
            depth: 0,
            max_depth: DEFAULT_MAX_SUBAGENT_DEPTH,
            max_concurrent: DEFAULT_MAX_CONCURRENT_SUBAGENTS,
            identity: None,
        }
    }
}

/// Normalized spawn request handed to [`SubagentRunnerPort::spawn_subagent`].
#[derive(Debug, Clone)]
pub struct SubagentSpawnRequest {
    pub subagent_id: String,
    pub parent_goal_id: Uuid,
    pub role: String,
    pub task: String,
    pub mode: SubagentMode,
    pub model_override: Option<String>,
    pub max_turns: usize,
    pub depth: u8,
}

/// Port enabling a parent ReAct agent loop to spawn asynchronous background subagents
/// without coupling `symphony-orchestrator` to `symphony-mesh` routing internals.
pub trait SubagentRunnerPort: Send + Sync {
    fn spawn_subagent(
        &self,
        req: SubagentSpawnRequest,
        cancel_token: CancellationToken,
        on_event: Arc<dyn Fn(AgentLoopEvent) + Send + Sync>,
    ) -> BoxFuture<'static, ToolExecutionOutput>;

    /// Notifies the runner whether the parent loop is currently yielded waiting for background
    /// jobs/subagents. Single-slot local runners use this to defer same-node subagents until the
    /// parent yields so the parent and subagents never thrash the shared KV cache.
    fn set_parent_waiting(&self, _waiting: bool) {}

    /// Returns `true` while one or more active/queued subagents share the parent's single-slot
    /// inference node, signaling the parent wait loop to drain the full same-node batch before
    /// waking up.
    fn has_active_same_node_subagents(&self) -> bool {
        false
    }
}

/// Configuration for a multi-turn ReAct agent loop execution.
#[derive(Debug, Clone)]
pub struct AgentLoopConfig {
    /// Optional upper bound on ReAct turns. `None` runs uncapped (bounded instead by model
    /// completion, duplicate-call loop detection, and context-window wrap-up).
    pub max_turns: Option<usize>,
    /// Active model's context window size in tokens (used for skill auto-match budgeting and
    /// per-tool output sizing).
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
    /// Grace period (in milliseconds) before eligible long-running tools (`run_command`,
    /// `mcp__*`, and slow web calls)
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
    /// Depth, concurrency cap, and optional child identity for subagent execution.
    pub subagent_options: SubagentLoopOptions,
}

/// Default grace period before long-running tools detach to a background job.
pub const DEFAULT_BACKGROUND_TOOL_GRACE_MS: u64 = 4_000;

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

    /// Silent internal completion (e.g., handoff compaction summarization) executed on the
    /// active warm model without streaming deltas into the user-facing assistant bubble and
    /// with thinking disabled for speed/token efficiency. Defaults to `complete_turn(messages, vec![])`.
    fn complete_internal<'a>(
        &'a self,
        messages: Vec<AgentChatMessage>,
    ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
        self.complete_turn(messages, Vec::new())
    }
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
}

/// Live snapshot of the Symphony LAN mesh returned by `MeshStatusPort::mesh_status`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeshStatusReport {
    pub local_node_id: String,
    pub local_display_name: String,
    pub devices: Vec<MeshDeviceStatus>,
}

/// Port enabling any ReAct agent loop (such as Workspace Chat) to inspect mesh fleet status.
pub trait MeshStatusPort: Send + Sync {
    /// Returns a live snapshot of connected/paired mesh devices, telemetry, and slot load.
    fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
        Box::pin(async {
            Err(SymphonyError::Orchestration(
                "mesh_status is not implemented on this MeshStatusPort".into(),
            ))
        })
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
    pub mesh_status_port: Option<Arc<dyn MeshStatusPort>>,
    pub approval_waiter: Option<Arc<dyn ApprovalWaiterPort>>,
    pub subagent_runner: Option<Arc<dyn SubagentRunnerPort>>,
    pub cancel_token: Option<CancellationToken>,
}

/// Executes a bounded multi-turn **Think → Tool Call → Observe → Repeat** agent loop.
///
/// - Injects progressive-disclosure `SKILL.md` index (on-demand via `load_skill`) + workspace memories.
/// - Dispatches `load_skill`, `memories`, `memory`, `mcp__*`, and built-in `symphony-exec` tools.
/// - Optionally wires a [`MeshStatusPort`] and [`CancellationToken`] via [`AgentLoopContext`].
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
        mesh_status_port,
        approval_waiter,
        subagent_runner,
        cancel_token,
    } = ctx;
    let cancel_token = cancel_token.unwrap_or_default();
    let (subagent_ev_tx, mut subagent_ev_rx) =
        tokio::sync::mpsc::unbounded_channel::<AgentLoopEvent>();
    let subagent_ev_cb: Arc<dyn Fn(AgentLoopEvent) + Send + Sync> = Arc::new(move |ev| {
        let _ = subagent_ev_tx.send(ev);
    });

    // Keep `messages[0]` strictly cache-stable across user turns: static skill index and
    // static tool/background/orchestration rules. Volatile per-turn context (workspace
    // memory paths) is attached transiently to the current tail user turn (`<turn_context>`)
    // so the prompt prefix stays byte-identical.
    let mut enriched_system = base_system_prompt.to_string();

    let (mut permission_policy, mut approved_once_calls) =
        tool_dispatch::build_session_permission_policy(config, store);

    let is_android_hosted = config.workspace.is_android_hosted();
    let allow_subagents = subagent_runner.is_some()
        && config.subagent_options.depth < config.subagent_options.max_depth;
    let mut role_tools = tool_registry.tools_for_filter(&ToolFilter {
        read_only: config.read_only,
        allow_web_tools: config.allow_web_tools,
        allow_orchestration: mesh_status_port.is_some() || allow_subagents,
        allow_subagents,
        allowed_permissions: None,
    });
    if is_android_hosted || symphony_exec::is_saf_tree_uri(&config.workspace.root_path) {
        role_tools.retain(|t| !matches!(t.category, ToolCategory::Mcp | ToolCategory::Command));
    }
    role_tools.sort_by(|a, b| a.name.cmp(&b.name));
    let openai_tools = ToolRegistry::to_openai_tools_json(&role_tools);
    let allowed_tool_names: HashSet<String> = role_tools.iter().map(|t| t.name.clone()).collect();
    let has_load_skill = allowed_tool_names.contains("load_skill");

    if has_load_skill {
        let skill_index =
            skill_catalog.format_skill_index_for_tier_excluding(config.model_tier, &[]);
        if !skill_index.is_empty() {
            enriched_system.push_str("\n\n");
            enriched_system.push_str(&skill_index);
        }
    }

    if is_android_hosted && !config.read_only {
        enriched_system.push_str(
            "\n\nMobile-Hosted Workspace Scope: This workspace is an Android scoped folder (SAF). You can inspect and edit files inside this folder (`files`, `file`), while command execution and MCP tools are unavailable.",
        );
    }

    let mut turn_context_sections: Vec<String> = Vec::new();
    let mut loaded_skills: Vec<String> = Vec::new();

    if config.include_xml_tool_guide && !role_tools.is_empty() {
        enriched_system.push_str("\n\n");
        enriched_system.push_str(&ToolRegistry::to_xml_tool_instructions(&role_tools));
    }

    let has_memory = allowed_tool_names.contains("memory");
    let has_memories = allowed_tool_names.contains("memories");
    if has_memory || has_memories {
        let guidance = match (has_memories, has_memory) {
            (true, true) => "\n\nWorkspace Memory: Virtual filesystem organized under `plans/` (active plans, delete after verified build), `designs/` (active UI/UX specs & mockups, delete after verified build), `reports/` (point-in-time audits/RCAs), and `context/` (durable conventions, decisions, gotchas); custom subfolders allowed, never dump turn logs. For non-trivial work, encourage saving approved plans/designs for a fresh build session and pruning them once built. Mirrors `files`/`file`: use `memories` (`list`/`find`/`grep`) and `memory` (`read`/`write`/`edit`/`delete`/`move`/`copy`) by `path`.",
            (true, false) => "\n\nWorkspace Memory: Use `memories` (`list`/`find`/`grep`, optional `path`/`tag`) to inspect workspace files under `plans/`, `designs/`, `reports/`, and `context/`.",
            (false, true) => "\n\nWorkspace Memory: Virtual filesystem organized under `plans/`, `designs/` (ephemeral handoffs; delete after verified build), `reports/` (audits/RCAs), and `context/` (durable facts)—never dump turn logs. Use `memory` (`read`/`write`/`edit`/`delete`/`move`/`copy`) by `path`.",
            (false, false) => unreachable!(),
        };
        enriched_system.push_str(guidance);
    }

    if allowed_tool_names.contains("web") {
        enriched_system.push_str(
            "\n\nWeb Access: Use `web` (`search` or `fetch`) when you need up-to-date docs, package versions, or unfamiliar errors beyond the local workspace.",
        );
    }

    if allowed_tool_names.contains("subagent") {
        enriched_system.push_str(
            "\n\nSubagents: Use `subagent` (`action: \"spawn\"`) to delegate scoped independent tasks asynchronously (defaults to `read_only`; `write` is available in Agent mode). Emit multiple `subagent` calls in one turn to fan out across idle mesh peers or cloud routes (when running solo on a single local model, spawned subagents run sequentially once you finish your turn to preserve KV cache), then end your turn to wait automatically for their results. Never assign overlapping files to parallel `write` subagents.",
        );
    }

    if allowed_tool_names
        .iter()
        .any(|name| is_background_eligible(name, &Value::Null, true, 0))
    {
        let bg_list = if allowed_tool_names.contains("run_command") {
            "`run_command`, `web`, `mcp__*`"
        } else {
            "`web`, `mcp__*`"
        };
        enriched_system.push_str(&format!(
            "\n\nBackground Tool Execution: Long-running tools ({bg_list}) may return a `job_id` and continue running in the background while you work on other steps (or pass `\"background\": true` to detach immediately). Completed job results are delivered automatically on subsequent turns; if you have no other work to do while a background job is running, simply end your turn with no tool calls and you will be woken up immediately when a job finishes."
        ));
    }

    if permission_policy.interactive && config.task_id.is_none() {
        enriched_system.push_str(
            "\n\nAsking the User (Clarifying Questions): When requirements are ambiguous or you need explicit user choices before proceeding, append a `questions` fenced block at the very end of your response (1–5 questions). Use a numbered list for questions (add `[multi]` for multi-select) and `- Option — optional short description` bullets for choices (omit bullets for free-text):\n```questions\n1. Which approach do you prefer?\n   - Option A (Recommended) — short reason\n   - Option B — alternative tradeoff\n2. Which extras should we include? [multi]\n   - Feature X\n   - Feature Y\n```\nThe UI renders this block as an interactive question card; keep any context or plan in normal markdown above it.",
        );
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

    if has_memory || has_memories {
        if let Ok(mut memories) = store.list_workspace_memories(config.workspace.id, None) {
            if !memories.is_empty() {
                memories.sort_by(|a, b| {
                    tool_dispatch::memory_folder_sort_rank(&a.key)
                        .cmp(&tool_dispatch::memory_folder_sort_rank(&b.key))
                });
                let mut block = String::from(
                    "Workspace Memories (paths only — read selectively with `memory` `action=\"read\"`, or inspect with `memories` `list`/`find`/`grep`; prune completed `plans/` & `designs/` after build):\n",
                );
                const COMPACT_PATH_CAP: usize = 40;
                if memories.len() <= COMPACT_PATH_CAP {
                    for m in &memories {
                        block.push_str(&format!("- `{}`\n", m.key));
                    }
                } else {
                    let mut folder_counts: std::collections::BTreeMap<&str, usize> =
                        std::collections::BTreeMap::new();
                    for m in &memories {
                        let top = m.key.split_once('/').map(|(d, _)| d);
                        if matches!(top, Some("plans" | "designs")) {
                            block.push_str(&format!("- `{}`\n", m.key));
                        } else {
                            *folder_counts.entry(top.unwrap_or("(root)")).or_insert(0) += 1;
                        }
                    }
                    for (folder, count) in folder_counts {
                        let label = if folder == "(root)" {
                            "(root)".to_string()
                        } else {
                            format!("{folder}/")
                        };
                        block.push_str(&format!(
                            "- `{label}` ({count} files — call `memories` `list`)\n"
                        ));
                    }
                }
                turn_context_sections.push(block.trim_end().to_string());
            }
        }
    }

    let turn_context_sections = dedupe_turn_context_sections(&messages, turn_context_sections);

    if config.task_id.is_none() {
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
        if has_load_skill {
            for s in skill_catalog.indexed_skills_for_tier_excluding(config.model_tier, &[]) {
                let scope = format!("{:?}", s.scope).to_lowercase();
                skill_map.insert(
                    s.name.clone(),
                    SessionContextSkill {
                        name: s.name.clone(),
                        scope,
                        auto_loaded: false,
                    },
                );
            }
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
            let mode_label = if config.read_only { "Plan" } else { "Agent" };
            let preview = format!(
                "{mode_label} mode: {} tools, {} skills",
                snapshot.tools.len(),
                snapshot.skills.len()
            );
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

    let max_turns = config.max_turns.map(|m| m.max(1));
    let grace_ms = config
        .background_tool_grace_ms
        .unwrap_or(DEFAULT_BACKGROUND_TOOL_GRACE_MS);
    let mut job_manager = BackgroundJobManager::new();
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
    let mut malformed_tool_call_recoveries = 0usize;
    let mut usage_tracker = ContextUsageTracker::default();
    let mut context_nudge_sent = false;
    let mut turns_since_last_compaction: usize = 1;
    let mut auto_overflow_compactions_in_row: usize = 0;
    let mut final_content;

    // Pre-Turn 1 check: if a follow-up user turn arrives on a thread already at or above the
    // hard context threshold, compact cleanly before invoking the model.
    if messages.len() > 2 && !cancel_token.is_cancelled() {
        if let Some(ctx_len) = config.context_length.filter(|&c| c > 0) {
            let est_tokens = usage_tracker.estimate_used_tokens(&messages, &openai_tools);
            if est_tokens >= hard_compaction_threshold_tokens(ctx_len) {
                let pct = (est_tokens.saturating_mul(100) / ctx_len as usize).min(100);
                let call_id = format!("compact_auto_pre_{}", Uuid::new_v4());
                if let Ok(Some(outcome)) = execute_compaction_handoff(
                    0,
                    call_id,
                    CompactionTrigger::AutoThreshold { pct },
                    est_tokens,
                    config,
                    store,
                    exec_port,
                    llm_port,
                    &mut messages,
                    &openai_tools,
                    &modified_files,
                    &loaded_skills,
                    &cancel_token,
                    &mut on_event,
                )
                .await
                {
                    total_tokens = total_tokens.saturating_add(outcome.tokens_generated);
                    if outcome.tok_per_sec > 0.0 {
                        last_tps = outcome.tok_per_sec;
                    }
                    if !outcome.model_id.is_empty() {
                        last_model_id = outcome.model_id;
                    }
                    tool_calls_executed += 1;
                    usage_tracker.reset();
                    context_nudge_sent = false;
                    turns_since_last_compaction = 0;
                }
            }
        }
    }

    loop {
        if cancel_token.is_cancelled() {
            final_content = String::new();
            break;
        }

        // Deliver any background jobs and live subagent events before the next LLM turn.
        while let Ok(ev) = subagent_ev_rx.try_recv() {
            on_event(ev);
        }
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
        let llm_attempt = await_cancellable_llm_turn(
            llm_port.complete_turn(messages.clone(), openai_tools.clone()),
            &cancel_token,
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
                let can_retry_overflow = max_turns.map(|limit| turn < limit).unwrap_or(true)
                    && messages.len() > 2
                    && auto_overflow_compactions_in_row == 0
                    && is_context_overflow_error(&err.to_string());
                if can_retry_overflow {
                    auto_overflow_compactions_in_row += 1;
                    let est_tokens = usage_tracker.estimate_used_tokens(&messages, &openai_tools);
                    let call_id = format!("compact_overflow_{}", Uuid::new_v4());
                    match execute_compaction_handoff(
                        turn,
                        call_id,
                        CompactionTrigger::AutoOverflow,
                        est_tokens,
                        config,
                        store,
                        exec_port,
                        llm_port,
                        &mut messages,
                        &openai_tools,
                        &modified_files,
                        &loaded_skills,
                        &cancel_token,
                        &mut on_event,
                    )
                    .await
                    {
                        Ok(Some(outcome)) => {
                            total_tokens = total_tokens.saturating_add(outcome.tokens_generated);
                            if outcome.tok_per_sec > 0.0 {
                                last_tps = outcome.tok_per_sec;
                            }
                            if !outcome.model_id.is_empty() {
                                last_model_id = outcome.model_id;
                            }
                            tool_calls_executed += 1;
                            usage_tracker.reset();
                            context_nudge_sent = false;
                            turns_since_last_compaction = 0;
                            recent_call_signatures.clear();
                            consecutive_duplicate_turns = 0;
                            reads_per_file_since_mutation.clear();
                            read_calls_since_mutation = 0;
                            read_thrash_nudged = false;
                            continue;
                        }
                        Ok(None) => {
                            final_content = String::new();
                            break;
                        }
                        Err(_) => {}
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

        total_tokens = total_tokens.saturating_add(out.tokens_generated);
        if out.tok_per_sec > 0.0 {
            last_tps = out.tok_per_sec;
        }
        if !out.model_id.is_empty() {
            last_model_id = out.model_id.clone();
        }
        auto_overflow_compactions_in_row = 0;
        usage_tracker.record_llm_output(&out, messages.len());

        if cancel_token.is_cancelled() {
            final_content = out.content;
            break;
        }

        // If the model emitted no tool calls, handle truncated outputs and check whether
        // background jobs are still running before exiting.
        if out.tool_calls.is_empty() {
            let can_continue = max_turns.map(|limit| turn < limit).unwrap_or(true);
            if out.truncated {
                let prose = strip_xml_tool_calls(&out.content);
                let visible_prose = strip_think_blocks_for_history(&prose);
                if visible_prose.is_none() {
                    if can_continue && messages.len() > 2 && turns_since_last_compaction > 0 {
                        let est_tokens =
                            usage_tracker.estimate_used_tokens(&messages, &openai_tools);
                        let call_id = format!("compact_overflow_{}", Uuid::new_v4());
                        match execute_compaction_handoff(
                            turn,
                            call_id,
                            CompactionTrigger::AutoOverflow,
                            est_tokens,
                            config,
                            store,
                            exec_port,
                            llm_port,
                            &mut messages,
                            &openai_tools,
                            &modified_files,
                            &loaded_skills,
                            &cancel_token,
                            &mut on_event,
                        )
                        .await
                        {
                            Ok(Some(outcome)) => {
                                total_tokens =
                                    total_tokens.saturating_add(outcome.tokens_generated);
                                if outcome.tok_per_sec > 0.0 {
                                    last_tps = outcome.tok_per_sec;
                                }
                                if !outcome.model_id.is_empty() {
                                    last_model_id = outcome.model_id;
                                }
                                tool_calls_executed += 1;
                                usage_tracker.reset();
                                context_nudge_sent = false;
                                turns_since_last_compaction = 0;
                                recent_call_signatures.clear();
                                consecutive_duplicate_turns = 0;
                                reads_per_file_since_mutation.clear();
                                read_calls_since_mutation = 0;
                                read_thrash_nudged = false;
                                continue;
                            }
                            Ok(None) => {
                                final_content = String::new();
                                break;
                            }
                            Err(_) => {}
                        }
                    }
                    tracing::warn!(
                        goal_id = %config.goal_id,
                        turn,
                        tokens_generated = out.tokens_generated,
                        prompt_tokens = ?out.prompt_tokens,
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

                struct ParentWaitingGuard<'a> {
                    runner: Option<&'a Arc<dyn SubagentRunnerPort>>,
                }
                impl Drop for ParentWaitingGuard<'_> {
                    fn drop(&mut self) {
                        if let Some(runner) = self.runner {
                            runner.set_parent_waiting(false);
                        }
                    }
                }
                if let Some(ref runner) = subagent_runner {
                    runner.set_parent_waiting(true);
                }
                let _parent_waiting_guard = ParentWaitingGuard {
                    runner: subagent_runner.as_ref(),
                };
                let should_drain_all = || {
                    subagent_runner
                        .as_ref()
                        .is_some_and(|r| r.has_active_same_node_subagents())
                };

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
                        &mut subagent_ev_rx,
                        should_drain_all,
                        &mut on_event,
                    ) => notices,
                };
                drop(_parent_waiting_guard);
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

        let mut all_duplicates = true;

        // Separate any `compact` calls so all other tool calls in this turn finish first
        // before handing off to a fresh context window.
        let mut regular_tool_calls = Vec::with_capacity(out.tool_calls.len());
        let mut compact_tool_calls = Vec::new();
        for call in &out.tool_calls {
            if call.name == "compact" {
                compact_tool_calls.push(call);
            } else {
                regular_tool_calls.push(call.clone());
            }
        }

        // Partition tool calls into consecutive concurrent-safe batches and serial steps.
        let batches = partition_tool_batches(&regular_tool_calls);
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
                                        subagent_id: config
                                            .subagent_options
                                            .identity
                                            .as_ref()
                                            .map(|(id, _)| id.clone()),
                                        subagent_role: config
                                            .subagent_options
                                            .identity
                                            .as_ref()
                                            .map(|(_, role)| role.clone()),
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

                    let can_background_call =
                        is_background_eligible(&call.name, &call.arguments, explicit_bg, grace_ms);
                    if can_background_call {
                        if let Some(bg_fut) = build_backgroundable_tool_future(
                            config,
                            call,
                            exec_port,
                            mcp_manager,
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

                    // Always-asynchronous subagent spawn / cancel handler.
                    if canon_name == "subagent" {
                        let action = canon_args
                            .get("action")
                            .and_then(Value::as_str)
                            .unwrap_or("spawn")
                            .trim();
                        if action == "cancel" {
                            let target_id = canon_args
                                .get("subagent_id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim();
                            let out = if target_id.is_empty() {
                                ToolExecutionOutput::err(
                                    "subagent",
                                    "missing required 'subagent_id' for action 'cancel'",
                                    0,
                                )
                            } else if job_manager.cancel_job(target_id) {
                                ToolExecutionOutput::ok(
                                    "subagent",
                                    json!({ "status": "cancelled", "subagent_id": target_id })
                                        .to_string(),
                                    0,
                                )
                            } else {
                                ToolExecutionOutput::err(
                                    "subagent",
                                    format!("no active subagent found with id '{target_id}'"),
                                    0,
                                )
                            };
                            batch_futs
                                .push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                            continue;
                        }

                        if action != "spawn" {
                            let out = ToolExecutionOutput::err(
                                "subagent",
                                format!("unsupported subagent action '{action}'; expected 'spawn' or 'cancel'"),
                                0,
                            );
                            batch_futs
                                .push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                            continue;
                        }

                        let Some(runner) = subagent_runner.as_ref() else {
                            let out = ToolExecutionOutput::err(
                                "subagent",
                                "subagent execution is not enabled in this session",
                                0,
                            );
                            batch_futs
                                .push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                            continue;
                        };

                        if config.subagent_options.depth >= config.subagent_options.max_depth {
                            let out = ToolExecutionOutput::err(
                                "subagent",
                                format!(
                                    "maximum subagent nesting depth ({}) reached",
                                    config.subagent_options.max_depth
                                ),
                                0,
                            );
                            batch_futs
                                .push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                            continue;
                        }

                        let task = canon_args
                            .get("task")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if task.is_empty() {
                            let out = ToolExecutionOutput::err(
                                "subagent",
                                "missing required non-empty 'task' for subagent spawn",
                                0,
                            );
                            batch_futs
                                .push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                            continue;
                        }

                        let mode_raw = canon_args
                            .get("mode")
                            .and_then(Value::as_str)
                            .unwrap_or("read_only")
                            .trim();
                        let mode = match mode_raw {
                            "read_only" | "" => SubagentMode::ReadOnly,
                            "write" => {
                                if config.read_only {
                                    let out = ToolExecutionOutput::err(
                                        "subagent",
                                        "cannot spawn a 'write' subagent while parent session is in read-only Plan mode; use mode='read_only'",
                                        0,
                                    );
                                    batch_futs.push(Box::pin(async move {
                                        BatchCallOutcome::Finished(out)
                                    }));
                                    continue;
                                }
                                SubagentMode::Write
                            }
                            other => {
                                let out = ToolExecutionOutput::err(
                                    "subagent",
                                    format!("invalid subagent mode '{other}'; expected 'read_only' or 'write'"),
                                    0,
                                );
                                batch_futs.push(Box::pin(async move {
                                    BatchCallOutcome::Finished(out)
                                }));
                                continue;
                            }
                        };

                        if job_manager.active_subagent_count()
                            >= config.subagent_options.max_concurrent
                        {
                            let out = ToolExecutionOutput::err(
                                "subagent",
                                format!(
                                    "concurrency limit reached ({} active subagents); wait for a running subagent to finish or cancel one first",
                                    config.subagent_options.max_concurrent
                                ),
                                0,
                            );
                            batch_futs
                                .push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
                            continue;
                        }

                        let role = canon_args
                            .get("role")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("subagent")
                            .to_string();
                        let model_override = canon_args
                            .get("model")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let max_turns_req = canon_args
                            .get("max_turns")
                            .and_then(Value::as_u64)
                            .map(|v| (v as usize).clamp(1, HARD_CAP_SUBAGENT_MAX_TURNS))
                            .unwrap_or(DEFAULT_SUBAGENT_MAX_TURNS);

                        let subagent_id = format!("sa-{}", &Uuid::new_v4().to_string()[..8]);
                        let child_cancel = cancel_token.child_token();
                        let req = SubagentSpawnRequest {
                            subagent_id: subagent_id.clone(),
                            parent_goal_id: config.goal_id,
                            role: role.clone(),
                            task,
                            mode,
                            model_override,
                            max_turns: max_turns_req,
                            depth: config.subagent_options.depth.saturating_add(1),
                        };
                        let fut = runner.spawn_subagent(
                            req,
                            child_cancel.clone(),
                            Arc::clone(&subagent_ev_cb),
                        );
                        job_manager.start_subagent_task(
                            subagent_id.clone(),
                            args_json,
                            child_cancel,
                            fut,
                        );
                        let receipt = ToolExecutionOutput::ok(
                            "subagent",
                            json!({
                                "status": "started",
                                "subagent_id": subagent_id,
                                "role": role,
                                "mode": mode.as_str(),
                                "note": "Running asynchronously in the background. You will be notified automatically when it finishes."
                            })
                            .to_string(),
                            0,
                        );
                        batch_futs
                            .push(Box::pin(async move { BatchCallOutcome::Finished(receipt) }));
                        continue;
                    }

                    // Non-backgroundable concurrent-safe read tool (symphony_status, memory, or exec_port read).
                    if call.name == "symphony_status" {
                        let scope = call
                            .arguments
                            .get("scope")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if scope == "mesh" {
                            if let Some(port) = mesh_status_port.as_ref() {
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
                                mesh_status_port.as_ref(),
                                &call.arguments,
                            )
                            .await;
                            batch_futs
                                .push(Box::pin(async move { BatchCallOutcome::Finished(out) }));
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
                    res = join_all(batch_futs) => res,
                };
                for (call, outcome) in batch.calls.iter().zip(outcomes) {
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
                        let can_background_serial = is_background_eligible(
                            &call.name,
                            &call.arguments,
                            explicit_bg,
                            grace_ms,
                        );
                        if allowed_tool_names.contains(&canon_name)
                            && serial_bg_allowed
                            && can_background_serial
                        {
                            if let Some(bg_fut) = build_backgroundable_tool_future(
                                config,
                                call,
                                exec_port,
                                mcp_manager,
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
                                    res = pending.await_with_grace(explicit_bg, grace_ms) => res,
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
                                        mcp_manager,
                                        mesh_status_port.as_ref(),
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
                                    mcp_manager,
                                    mesh_status_port.as_ref(),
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

                    // If a mutating tool succeeded, invalidate prior read/search call signatures so
                    // legitimate re-checks (e.g. `file(read)` -> `file(edit)` -> `file(read)`) are
                    // not misclassified as duplicate loops. Keep this call's own signature so
                    // repeating the exact same mutating call back-to-back is still caught.
                    if let BatchCallOutcome::Finished(ref exec_out) = outcome {
                        let is_mutating_success = exec_out.success
                            && ((!is_concurrent_safe_tool(&call.name, &call.arguments)
                                && call.name != "load_skill")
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

        // Handle explicit `compact` tool calls after all other tools in this turn completed.
        if !compact_tool_calls.is_empty() {
            let mut compacted_this_turn = false;
            for (idx, call) in compact_tool_calls.iter().enumerate() {
                if !allowed_tool_names.contains("compact") {
                    let msg = format!(
                        "tool 'compact' is not permitted in this mode (read_only={})",
                        config.read_only
                    );
                    on_event(AgentLoopEvent::ToolStart {
                        turn,
                        call_id: call.id.clone(),
                        tool_name: "compact".to_string(),
                        arguments: json!({}),
                    });
                    on_event(AgentLoopEvent::ToolEnd {
                        turn,
                        call_id: call.id.clone(),
                        tool_name: "compact".to_string(),
                        success: false,
                        duration_ms: 0,
                        output_preview: msg.clone(),
                        modified_files: Vec::new(),
                    });
                    messages.push(AgentChatMessage::tool_result(
                        call.id.clone(),
                        format!("ERROR: {msg}"),
                    ));
                    continue;
                }
                if idx > 0 || turns_since_last_compaction == 0 {
                    let msg = "Context was just compacted. Continue working on the task before compacting again.".to_string();
                    on_event(AgentLoopEvent::ToolStart {
                        turn,
                        call_id: call.id.clone(),
                        tool_name: "compact".to_string(),
                        arguments: json!({}),
                    });
                    on_event(AgentLoopEvent::ToolEnd {
                        turn,
                        call_id: call.id.clone(),
                        tool_name: "compact".to_string(),
                        success: false,
                        duration_ms: 0,
                        output_preview: msg.clone(),
                        modified_files: Vec::new(),
                    });
                    messages.push(AgentChatMessage::tool_result(
                        call.id.clone(),
                        format!("ERROR: {msg}"),
                    ));
                    continue;
                }
                // Drop the just-appended assistant turn's trailing compact call from the
                // handoff input if there were no other tool calls; otherwise keep tool results.
                let before_tokens = usage_tracker.estimate_used_tokens(&messages, &openai_tools);
                match execute_compaction_handoff(
                    turn,
                    call.id.clone(),
                    CompactionTrigger::Agent,
                    before_tokens,
                    config,
                    store,
                    exec_port,
                    llm_port,
                    &mut messages,
                    &openai_tools,
                    &modified_files,
                    &loaded_skills,
                    &cancel_token,
                    &mut on_event,
                )
                .await
                {
                    Ok(Some(outcome)) => {
                        total_tokens = total_tokens.saturating_add(outcome.tokens_generated);
                        if outcome.tok_per_sec > 0.0 {
                            last_tps = outcome.tok_per_sec;
                        }
                        if !outcome.model_id.is_empty() {
                            last_model_id = outcome.model_id;
                        }
                        tool_calls_executed += 1;
                        usage_tracker.reset();
                        context_nudge_sent = false;
                        turns_since_last_compaction = 0;
                        recent_call_signatures.clear();
                        consecutive_duplicate_turns = 0;
                        reads_per_file_since_mutation.clear();
                        read_calls_since_mutation = 0;
                        read_thrash_nudged = false;
                        compacted_this_turn = true;
                        break;
                    }
                    Ok(None) => {
                        compacted_this_turn = true;
                        break;
                    }
                    Err(msg) => {
                        messages.push(AgentChatMessage::tool_result(
                            call.id.clone(),
                            format!("ERROR: {msg}"),
                        ));
                    }
                }
            }
            if cancel_token.is_cancelled() {
                final_content = String::new();
                break;
            }
            if compacted_this_turn {
                continue;
            }
        }

        turns_since_last_compaction = turns_since_last_compaction.saturating_add(1);

        // Post-turn context budget check: force compaction at the hard threshold, or gently
        // nudge at 80% without mutating earlier messages (KV-cache safe).
        if let Some(ctx_len) = config.context_length.filter(|&c| c > 0) {
            let can_continue = max_turns.map(|limit| turn < limit).unwrap_or(true);
            let used_tokens = usage_tracker.estimate_used_tokens(&messages, &openai_tools);
            let hard_threshold = hard_compaction_threshold_tokens(ctx_len);
            let nudge_threshold = nudge_threshold_tokens(ctx_len);
            let pct = (used_tokens.saturating_mul(100) / ctx_len as usize).min(100);

            if used_tokens >= hard_threshold && turns_since_last_compaction > 0 && can_continue {
                let call_id = format!("compact_auto_{}", Uuid::new_v4());
                match execute_compaction_handoff(
                    turn,
                    call_id,
                    CompactionTrigger::AutoThreshold { pct },
                    used_tokens,
                    config,
                    store,
                    exec_port,
                    llm_port,
                    &mut messages,
                    &openai_tools,
                    &modified_files,
                    &loaded_skills,
                    &cancel_token,
                    &mut on_event,
                )
                .await
                {
                    Ok(Some(outcome)) => {
                        total_tokens = total_tokens.saturating_add(outcome.tokens_generated);
                        if outcome.tok_per_sec > 0.0 {
                            last_tps = outcome.tok_per_sec;
                        }
                        if !outcome.model_id.is_empty() {
                            last_model_id = outcome.model_id;
                        }
                        tool_calls_executed += 1;
                        usage_tracker.reset();
                        context_nudge_sent = false;
                        turns_since_last_compaction = 0;
                        recent_call_signatures.clear();
                        consecutive_duplicate_turns = 0;
                        reads_per_file_since_mutation.clear();
                        read_calls_since_mutation = 0;
                        read_thrash_nudged = false;
                        continue;
                    }
                    Ok(None) => {
                        final_content = String::new();
                        break;
                    }
                    Err(_) => {}
                }
            } else if used_tokens >= nudge_threshold && !context_nudge_sent {
                context_nudge_sent = true;
                push_user_notice(
                    &mut messages,
                    format!(
                        "[System Notice] Context usage is around {pct}% ({used_tokens}/{ctx_len} tokens). Start wrapping up your current step or call `compact` to hand off into a fresh context window."
                    ),
                );
            }
        }

        if all_duplicates {
            consecutive_duplicate_turns += 1;
        } else {
            consecutive_duplicate_turns = 0;
        }

        // Check whether we should run a graceful wrap-up summary turn (with tools disabled).
        let mut wrap_up_reason: Option<String> = None;

        if let Some(limit) = max_turns {
            if turn >= limit {
                wrap_up_reason = Some(format!("Reached configured turn limit ({limit})."));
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
            push_user_notice(
                &mut messages,
                format!(
                    "[System Notice] {reason} Tools are now disabled for this final wrap-up turn. Provide a clear, concise summary of: (1) what you completed and any files modified, (2) key findings so far, and (3) any remaining steps to continue in a follow-up."
                ),
            );

            let wrap_attempt = await_cancellable_llm_turn(
                llm_port.complete_turn(messages.clone(), vec![]),
                &cancel_token,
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

        if all_duplicates {
            push_user_notice(
                &mut messages,
                "You repeated identical tool calls. Stop repeating and summarize your final answer or changes now.".to_string(),
            );
        }
    }

    if job_manager.has_running_jobs() {
        let abort_reason = if cancel_token.is_cancelled() {
            "Cancelled by user."
        } else {
            "Aborted when parent agent turn ended."
        };
        job_manager.abort_all_and_record(abort_reason, config, store, &mut on_event);
    }
    while let Ok(ev) = subagent_ev_rx.try_recv() {
        on_event(ev);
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
async fn await_cancellable_llm_turn(
    mut fut: BoxFuture<'_, Result<ToolChatCompletionOutput>>,
    cancel_token: &CancellationToken,
) -> Option<Result<ToolChatCompletionOutput>> {
    tokio::select! {
        biased;
        res = &mut fut => Some(res),
        _ = cancel_token.cancelled() => {
            tokio::time::timeout(std::time::Duration::from_millis(150), &mut fut)
                .await
                .ok()
        }
    }
}
