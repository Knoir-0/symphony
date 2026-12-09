use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use symphony_core::domain::{AgentRole, GoalDetailBundle, RegisteredWorkspace};
use symphony_core::{Result, SymphonyStore};
use symphony_exec::ToolExecutionOutput;
use symphony_inference::{
    strip_xml_tool_calls, AgentChatMessage, ToolCallRequest, ToolChatCompletionOutput,
};
use symphony_skills::{McpClientManager, SkillCatalog, ToolFilter, ToolRegistry};
use uuid::Uuid;

use crate::engine::{BoxFuture, SubmitCodingGoalRequest, WorkspaceExecPort};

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
}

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
}

/// Port enabling any ReAct agent loop (such as Workspace Chat) to fan out parallel subagents
/// across connected LAN devices or escalate a task into a full Autonomous Coding Goal.
pub trait SubagentDelegationPort: Send + Sync {
    fn delegate_subtasks(
        &self,
        subtasks: Vec<SubagentTaskSpec>,
    ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>>;

    fn escalate_to_coding_goal(
        &self,
        req: SubmitCodingGoalRequest,
    ) -> BoxFuture<'_, Result<GoalDetailBundle>>;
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
    delegation_port: Option<&dyn SubagentDelegationPort>,
    mut on_event: F,
) -> Result<AgentLoopResult>
where
    F: FnMut(AgentLoopEvent) + Send,
{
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

    let mut messages = Vec::with_capacity(history_messages.len() + 2);
    messages.push(AgentChatMessage::system(enriched_system));
    messages.extend(history_messages);
    messages.push(AgentChatMessage::user(initial_user_prompt));

    let max_turns = config.max_turns.map(|m| m.max(1));
    let mut total_tokens = 0u32;
    let mut last_tps = 0.0f32;
    let mut last_model_id = "local-model".to_string();
    let mut tool_calls_executed = 0usize;
    let mut turns_used = 0usize;
    let mut modified_files: Vec<String> = Vec::new();
    let mut recent_call_signatures: HashSet<String> = HashSet::new();
    let mut consecutive_duplicate_turns = 0usize;
    let mut context_warned = false;
    let final_content;

    loop {
        turns_used += 1;
        let turn = turns_used;
        let out = llm_port
            .complete_turn(messages.clone(), openai_tools.clone())
            .await?;

        total_tokens = total_tokens.saturating_add(out.tokens_generated);
        if out.tok_per_sec > 0.0 {
            last_tps = out.tok_per_sec;
        }
        if !out.model_id.is_empty() {
            last_model_id = out.model_id.clone();
        }

        // If the model emitted no tool calls, we've reached the final answer!
        if out.tool_calls.is_empty() {
            final_content = out.content;
            break;
        }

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

        for call in &out.tool_calls {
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

            let exec_out = if call.name == "compact_context" {
                let started = Instant::now();
                if !allowed_tool_names.contains("compact_context") {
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
                }
            } else {
                dispatch_single_tool(
                    config,
                    call,
                    &allowed_tool_names,
                    store,
                    exec_port,
                    skill_catalog,
                    mcp_manager,
                    delegation_port,
                    &mut loaded_skills,
                    &mut on_event,
                )
                .await
            };

            tool_calls_executed += 1;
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
                output_preview: exec_out.output.chars().take(600).collect(),
                modified_files: exec_out.modified_files.clone(),
            });

            let tool_msg = if exec_out.success {
                exec_out.output
            } else {
                format!("ERROR: {}", exec_out.output)
            };
            messages.push(AgentChatMessage::tool_result(call.id.clone(), tool_msg));
        }

        let compacted_this_turn = if let Some((summary, keep_recent)) = pending_compaction.take() {
            let before_tokens = estimate_messages_tokens(&messages, &openai_tools);
            compact_conversation_messages(
                &mut messages,
                initial_user_prompt,
                &summary,
                keep_recent,
                &modified_files,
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
                messages.push(AgentChatMessage::user(format!(
                    "[System Notice] Context usage is nearing the model's limit (~{pct}%, ~{est_tokens}/{ctx_len} estimated tokens). On your next turn, choose one of two options:\n1. Call `compact_context` with a thorough working summary to free space and continue working, OR\n2. Stop calling tools and provide a clear wrap-up summary of what you completed, key findings, and any remaining steps."
                )));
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
            messages.push(AgentChatMessage::user(format!(
                "[System Notice] {reason} Tools are now disabled for this final wrap-up turn. Provide a clear, concise summary of: (1) what you completed and any files modified, (2) key findings so far, and (3) any remaining steps to continue in a follow-up."
            )));

            let wrap_out = llm_port.complete_turn(messages.clone(), vec![]).await?;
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
            messages.push(AgentChatMessage::user(
                "You repeated identical tool calls. Stop repeating and summarize your final answer or changes now.",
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

/// Replaces older conversation history with a concise compacted working summary while keeping
/// the system prompt intact and guaranteeing valid chat-template alternation.
fn compact_conversation_messages(
    messages: &mut Vec<AgentChatMessage>,
    initial_user_prompt: &str,
    summary: &str,
    keep_recent_messages: usize,
    modified_files: &[String],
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

    let mut rebuilt = Vec::with_capacity(kept_tail.len() + 3);
    if let Some(sys) = system_msg {
        rebuilt.push(sys);
    }
    rebuilt.push(AgentChatMessage::user(format!(
        "[Context Compacted]\nOriginal task:\n{initial_user_prompt}\n{files_section}\nWorking summary from previous turns:\n{summary}\n\nContinue the task from this compacted state."
    )));
    let ends_with_assistant = kept_tail
        .last()
        .map(|m| m.role == "assistant")
        .unwrap_or(false);
    rebuilt.extend(kept_tail);
    if ends_with_assistant {
        rebuilt.push(AgentChatMessage::user(
            "Continue the task from the compacted state above.",
        ));
    }

    let after_tokens = estimate_messages_tokens(&rebuilt, openai_tools);
    if let Some(compact_msg) = rebuilt.get_mut(1) {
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
    rebuilt.extend(kept_tail);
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
    delegation_port: Option<&dyn SubagentDelegationPort>,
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
        "recall_memory" => {
            let query = call.arguments.get("query").and_then(Value::as_str);
            match store.list_workspace_memories(config.workspace.id, query) {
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
        "delegate_subtasks" => {
            let Some(port) = delegation_port else {
                return ToolExecutionOutput::err(
                    "delegate_subtasks",
                    "mesh subagent delegation is not enabled in this session",
                    started.elapsed().as_millis() as u64,
                );
            };
            let Some(items) = call.arguments.get("subtasks").and_then(Value::as_array) else {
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

            let mut specs = Vec::with_capacity(items.len().min(6));
            for (idx, item) in items.iter().take(6).enumerate() {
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

                // Optional: read target_files via confined exec_port and attach as context for the remote subagent.
                let mut full_prompt = raw_prompt.to_string();
                if let Some(files) = item.get("target_files").and_then(Value::as_array) {
                    let paths: Vec<String> = files
                        .iter()
                        .filter_map(|v| v.as_str().map(str::trim))
                        .filter(|s| !s.is_empty())
                        .take(4)
                        .map(ToString::to_string)
                        .collect();
                    if !paths.is_empty() {
                        let mut attached = String::new();
                        for p in &paths {
                            if let Ok(out) = exec_port
                                .execute_tool(
                                    config.workspace.clone(),
                                    config.worktree_path.clone(),
                                    "read_file".into(),
                                    json!({ "path": p }),
                                )
                                .await
                            {
                                if out.success {
                                    attached.push_str(&format!(
                                        "\n\n--- File: `{p}` ---\n{}\n",
                                        out.output.chars().take(6_000).collect::<String>()
                                    ));
                                }
                            }
                        }
                        if !attached.is_empty() {
                            full_prompt.push_str(&attached);
                        }
                    }
                }

                let sys_prompt = match role {
                    AgentRole::Coder => format!(
                        "You are a Symphony Coder subagent working on `{}` inside workspace `{}`. Provide concise, accurate code or technical analysis for your assigned subtask.",
                        title, config.workspace.name
                    ),
                    _ => format!(
                        "You are a Symphony Researcher subagent working on `{}` inside workspace `{}`. Analyze the provided context and return a concise, high-signal technical brief.",
                        title, config.workspace.name
                    ),
                };

                specs.push(SubagentTaskSpec {
                    title,
                    role,
                    system_prompt: sys_prompt,
                    user_prompt: full_prompt,
                });
            }

            if specs.is_empty() {
                return ToolExecutionOutput::err(
                    "delegate_subtasks",
                    "no valid subtasks with non-empty prompts were provided",
                    started.elapsed().as_millis() as u64,
                );
            }

            match port.delegate_subtasks(specs).await {
                Ok(results) => {
                    let mut rendered = String::new();
                    for (i, r) in results.iter().enumerate() {
                        if i > 0 {
                            rendered.push_str("\n\n");
                        }
                        rendered.push_str(&format!(
                            "### Subagent {}: {} ({:?} on {} · {}, {:.1} tok/s)\n{}",
                            i + 1,
                            r.title,
                            r.role,
                            r.responder_display_name,
                            r.model_id,
                            r.tok_per_sec,
                            r.content.trim()
                        ));
                    }
                    ToolExecutionOutput::ok(
                        "delegate_subtasks",
                        rendered,
                        started.elapsed().as_millis() as u64,
                    )
                }
                Err(e) => ToolExecutionOutput::err(
                    "delegate_subtasks",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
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
            context_length: Some(4_000),
            read_only: true,
            goal_id: goal.id,
            task_id: None,
            workspace: ws.clone(),
            worktree_path: repo.display().to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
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
}
