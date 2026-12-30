use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use symphony_core::SymphonyStore;
use symphony_inference::{AgentChatMessage, ToolChatCompletionOutput};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::engine::WorkspaceExecPort;

use super::context::{
    allocate_file_char_budgets, clip_chars_at_line_boundary, estimate_messages_tokens,
    normalize_rel_path, parse_read_file_delivered_range, parse_tool_call_meta, strip_think_blocks,
};
use super::{
    await_cancellable_llm_turn, AgentLlmPort, AgentLoopConfig, AgentLoopEvent,
    SubagentProgressUpdate,
};

/// Context usage percentage at which the agent receives a gentle nudge to wrap up or call `compact`.
pub(super) const CONTEXT_NUDGE_PCT: usize = 80;

/// Minimum token reserve kept for generation & safety margin on smaller context windows (`<= 16K`).
const SMALL_CTX_RESERVE_TOKENS: usize = 1_024;
const SMALL_CTX_THRESHOLD: u32 = 16_384;
const LARGE_CTX_THRESHOLD: u32 = 65_536;

/// Maximum chars of the handoff summary stored inside `CompactionReport::handoff_summary` for UI previews.
const REPORT_SUMMARY_PREVIEW_MAX_CHARS: usize = 1_500;
/// Maximum number of modified files whose latest on-disk contents are attached to the summarizer.
const MAX_SUMMARIZER_FILES: usize = 12;

/// Computes the gentle nudge threshold (80% of `context_length`).
pub(super) fn nudge_threshold_tokens(context_length: u32) -> usize {
    ((context_length as usize) * CONTEXT_NUDGE_PCT / 100).max(1)
}

/// Computes the dynamic hard compaction threshold:
/// - `<= 16K` windows: `min(92%, ctx - 1024)` (e.g. ~88% on 8K, ~92% on 16K)
/// - `16K..64K` windows: `92%`
/// - `>= 64K` windows: `94%`
///
/// Always clamped to at least `85%` (or `ctx.saturating_sub(1)` for tiny test windows).
pub(super) fn hard_compaction_threshold_tokens(context_length: u32) -> usize {
    let ctx = context_length as usize;
    if ctx <= 1 {
        return ctx;
    }
    let raw = if context_length <= SMALL_CTX_THRESHOLD {
        let pct_cap = ctx * 92 / 100;
        let reserve_cap = ctx.saturating_sub(SMALL_CTX_RESERVE_TOKENS);
        pct_cap.min(reserve_cap)
    } else if context_length >= LARGE_CTX_THRESHOLD {
        ctx * 94 / 100
    } else {
        ctx * 92 / 100
    };
    let floor = (ctx * 85 / 100).max(1);
    raw.max(floor).min(ctx.saturating_sub(1).max(1))
}

/// Tracks exact server-reported prompt+completion tokens across turns and adds an incremental
/// estimate for newly appended tool results / notices since the last LLM response.
#[derive(Debug, Default)]
pub(super) struct ContextUsageTracker {
    last_reported_total_tokens: Option<usize>,
    messages_len_at_report: usize,
}

impl ContextUsageTracker {
    pub(super) fn record_llm_output(
        &mut self,
        out: &ToolChatCompletionOutput,
        current_messages_len: usize,
    ) {
        if let Some(prompt_tokens) = out.prompt_tokens.filter(|&n| n > 0) {
            self.last_reported_total_tokens =
                Some((prompt_tokens as usize).saturating_add(out.tokens_generated as usize));
            self.messages_len_at_report = current_messages_len;
        }
    }

    pub(super) fn reset(&mut self) {
        self.last_reported_total_tokens = None;
        self.messages_len_at_report = 0;
    }

    pub(super) fn estimate_used_tokens(
        &self,
        messages: &[AgentChatMessage],
        openai_tools: &[Value],
    ) -> usize {
        if let Some(base) = self.last_reported_total_tokens {
            if messages.len() >= self.messages_len_at_report {
                let delta = estimate_messages_tokens(&messages[self.messages_len_at_report..], &[]);
                return base.saturating_add(delta);
            }
        }
        estimate_messages_tokens(messages, openai_tools)
    }
}

/// Why compaction was triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompactionTrigger {
    Agent,
    AutoThreshold { pct: usize },
    AutoOverflow,
}

impl CompactionTrigger {
    pub(super) fn kind_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::AutoThreshold { .. } => "auto",
            Self::AutoOverflow => "overflow",
        }
    }
}

/// Structured compaction report serialized into `ToolEnd.output_preview` and `tool_invocations`
/// so the UI Activity timeline can render exact before/after metrics and an expandable handoff summary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct CompactionReport {
    pub(super) trigger: String,
    pub(super) before_tokens: usize,
    pub(super) after_tokens: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) context_length: Option<u32>,
    pub(super) turns_trimmed: usize,
    #[serde(default)]
    pub(super) modified_files: Vec<String>,
    #[serde(default)]
    pub(super) snapshots: Vec<String>,
    pub(super) handoff_summary: String,
}

/// Result returned when the compaction pipeline finishes and rewrites `messages`.
pub(super) struct CompactionOutcome {
    pub(super) tokens_generated: u32,
    pub(super) tok_per_sec: f32,
    pub(super) model_id: String,
}

/// Returns `true` when an LLM error message indicates the prompt exceeded the model's context window.
pub(super) fn is_context_overflow_error(err_msg: &str) -> bool {
    let lower = err_msg.to_ascii_lowercase();
    lower.contains("exceeds the available context size")
        || lower.contains("context length exceeded")
        || lower.contains("maximum context length")
        || lower.contains("prompt is too long")
        || lower.contains("too many tokens")
        || lower.contains("n_ctx")
}

/// Strips `<turn_context>...</turn_context>` blocks from a user message so volatile per-turn
/// injections aren't duplicated inside the historical transcript fed to the summarizer.
fn strip_turn_context_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<turn_context>") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "<turn_context>".len()..];
        if let Some(end) = after.find("</turn_context>") {
            rest = &after[end + "</turn_context>".len()..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// Summarizes a single tool output into a compact, high-signal 1-line or error-tail digest.
fn summarize_tool_result_for_compaction(
    tool_name: &str,
    action: Option<&str>,
    path: Option<&str>,
    raw_output: &str,
) -> String {
    let trimmed = raw_output.trim();
    let is_err = trimmed.starts_with("ERROR:")
        || trimmed.starts_with("Error:")
        || trimmed.contains("exit code ")
        || trimmed.contains("failed");

    let label = match (action, path) {
        (Some(a), Some(p)) => format!("{tool_name}({a}, {p})"),
        (Some(a), None) => format!("{tool_name}({a})"),
        (None, Some(p)) => format!("{tool_name}({p})"),
        (None, None) => tool_name.to_string(),
    };

    if is_err {
        let tail = if trimmed.chars().count() > 420 {
            let skip = trimmed.chars().count().saturating_sub(420);
            format!("…{}", trimmed.chars().skip(skip).collect::<String>())
        } else {
            trimmed.to_string()
        };
        return format!("{label} -> ERROR: {}", tail.replace('\n', " "));
    }

    if tool_name == "read_file"
        || (tool_name == "file" && action == Some("read"))
        || trimmed.starts_with("File: ")
    {
        if let Some((start, end, total)) = parse_read_file_delivered_range(trimmed) {
            return format!("{label} -> ok (lines {start}-{end}/{total})");
        }
        let lines = trimmed.lines().count();
        return format!("{label} -> ok ({lines} lines)");
    }

    if matches!(tool_name, "edit_file" | "write_file")
        || (tool_name == "file"
            && matches!(
                action,
                Some("edit" | "write" | "copy" | "delete" | "move" | "revert" | "snapshot")
            ))
    {
        let first_line = trimmed.lines().next().unwrap_or("ok");
        let (short, _) = clip_chars_at_line_boundary(first_line, 180);
        return format!("{label} -> {short}");
    }

    if tool_name == "run_shell" {
        let (short, clipped) = clip_chars_at_line_boundary(trimmed, 240);
        let one_line = short.replace('\n', " | ");
        return if clipped {
            format!("{label} -> ok: {one_line}…")
        } else {
            format!("{label} -> ok: {one_line}")
        };
    }

    let (short, clipped) = clip_chars_at_line_boundary(trimmed, 220);
    let one_line = short.replace('\n', " ");
    if clipped {
        format!("{label} -> {one_line}…")
    } else {
        format!("{label} -> {one_line}")
    }
}

/// Deterministically trims `messages[1..]` into a compact narrative for the warm-model summarizer.
/// Returns `(trimmed_text, turns_trimmed, transcript_modified_files)`.
pub(super) fn build_trimmed_transcript_for_summarizer(
    messages: &[AgentChatMessage],
    max_chars: usize,
) -> (String, usize, Vec<String>) {
    let history = if messages.len() > 1 {
        &messages[1..]
    } else {
        &[]
    };

    let mut tool_meta_by_id: HashMap<String, (String, Option<String>, Option<String>)> =
        HashMap::new();
    let mut touched_files: BTreeSet<String> = BTreeSet::new();
    let mut entries: Vec<String> = Vec::new();
    let mut turns_trimmed = 0usize;

    let last_assistant_idx = history.iter().rposition(|m| m.role == "assistant");

    for (idx, msg) in history.iter().enumerate() {
        match msg.role.as_str() {
            "user" => {
                let raw = msg.content.as_deref().unwrap_or("");
                let cleaned = strip_turn_context_blocks(raw);
                if cleaned.is_empty() {
                    continue;
                }
                let (clipped, was_clipped) = clip_chars_at_line_boundary(&cleaned, 2_000);
                let suffix = if was_clipped { "…" } else { "" };
                entries.push(format!("USER: {clipped}{suffix}"));
            }
            "assistant" => {
                turns_trimmed += 1;
                let mut parts: Vec<String> = Vec::new();
                if let Some(ref content) = msg.content {
                    let visible = strip_think_blocks(content);
                    let trimmed = visible.trim();
                    if !trimmed.is_empty() {
                        let (clipped, was_clipped) = clip_chars_at_line_boundary(trimmed, 1_400);
                        let suffix = if was_clipped { "…" } else { "" };
                        parts.push(format!("ASSISTANT: {clipped}{suffix}"));
                    }
                }
                // Keep only a brief tail of the very last assistant's reasoning if it had no prose.
                if parts.is_empty() && Some(idx) == last_assistant_idx {
                    if let Some(ref rc) = msg.reasoning_content {
                        let trimmed = rc.trim();
                        if !trimmed.is_empty() {
                            let tail = if trimmed.chars().count() > 400 {
                                let skip = trimmed.chars().count().saturating_sub(400);
                                format!("…{}", trimmed.chars().skip(skip).collect::<String>())
                            } else {
                                trimmed.to_string()
                            };
                            parts.push(format!("ASSISTANT (latest thought): {tail}"));
                        }
                    }
                }
                if let Some(ref calls) = msg.tool_calls {
                    for tc in calls {
                        if let Some((id, meta)) = parse_tool_call_meta(tc) {
                            if meta.is_file_write() {
                                if let Some(ref p) = meta.path {
                                    touched_files.insert(p.clone());
                                }
                            }
                            tool_meta_by_id.insert(id, (meta.name, meta.action, meta.path));
                        }
                    }
                }
                if !parts.is_empty() {
                    entries.push(parts.join("\n"));
                }
            }
            "tool" => {
                let raw = msg.content.as_deref().unwrap_or("");
                let (tool_name, action, path) = msg
                    .tool_call_id
                    .as_deref()
                    .and_then(|id| tool_meta_by_id.get(id))
                    .map(|(n, a, p)| (n.as_str(), a.as_deref(), p.as_deref()))
                    .unwrap_or(("tool", None, None));
                if tool_name == "compact" {
                    continue;
                }
                let digest = summarize_tool_result_for_compaction(tool_name, action, path, raw);
                entries.push(format!("TOOL: {digest}"));
            }
            _ => {}
        }
    }

    // Fit within `max_chars` by always keeping the first USER entry (original goal) and filling
    // from the most recent entries backwards.
    let joined_all = entries.join("\n");
    if joined_all.chars().count() <= max_chars {
        return (
            joined_all,
            turns_trimmed,
            touched_files.into_iter().collect(),
        );
    }

    let first_user_idx = entries.iter().position(|e| e.starts_with("USER: "));
    let mut kept_head = String::new();
    let mut budget = max_chars;
    if let Some(u_idx) = first_user_idx {
        let (clipped, _) = clip_chars_at_line_boundary(&entries[u_idx], (max_chars / 4).max(400));
        budget = budget.saturating_sub(clipped.chars().count() + 40);
        kept_head = clipped;
    }

    let mut tail_entries: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for (idx, entry) in entries.iter().enumerate().rev() {
        if Some(idx) == first_user_idx {
            continue;
        }
        let len = entry.chars().count() + 1;
        if used + len > budget {
            break;
        }
        used += len;
        tail_entries.push(entry.as_str());
    }
    tail_entries.reverse();

    let mut result = String::new();
    if !kept_head.is_empty() {
        result.push_str(&kept_head);
        result.push_str("\n...[earlier turns omitted for compaction budget]...\n");
    }
    result.push_str(&tail_entries.join("\n"));

    (result, turns_trimmed, touched_files.into_iter().collect())
}

struct WorkspaceHandoffState {
    modified_files: Vec<String>,
    snapshots: Vec<String>,
    file_snippets: String,
}

/// Collects latest on-disk states of modified files and available hidden scratch snapshots
/// so the warm model can write an accurate handoff grounded in the current workspace.
async fn collect_workspace_handoff_state(
    config: &AgentLoopConfig,
    exec_port: &Arc<dyn WorkspaceExecPort>,
    loop_modified_files: &[String],
    transcript_modified_files: &[String],
    file_budget_chars: usize,
) -> WorkspaceHandoffState {
    let mut file_set: BTreeSet<String> = BTreeSet::new();
    for f in loop_modified_files.iter().chain(transcript_modified_files) {
        let norm = normalize_rel_path(f).unwrap_or_else(|| f.trim().to_string());
        if !norm.is_empty() {
            file_set.insert(norm);
        }
    }
    let modified_files: Vec<String> = file_set.into_iter().collect();

    let snapshots = exec_port
        .list_scratch_snapshots(config.workspace.clone(), config.worktree_path.clone())
        .await
        .unwrap_or_default();

    let mut file_snippets = String::new();
    if !modified_files.is_empty() && file_budget_chars > 0 {
        let paths_to_read: Vec<String> = modified_files
            .iter()
            .take(MAX_SUMMARIZER_FILES)
            .cloned()
            .collect();
        if let Ok(read_results) = exec_port
            .read_files(
                config.workspace.clone(),
                config.worktree_path.clone(),
                paths_to_read,
            )
            .await
        {
            if !read_results.is_empty() {
                let needs: Vec<usize> = read_results
                    .iter()
                    .map(|f| f.content.chars().count())
                    .collect();
                let allocs = allocate_file_char_budgets(&needs, file_budget_chars);
                for (file, alloc) in read_results.into_iter().zip(allocs) {
                    if alloc == 0 {
                        continue;
                    }
                    let (clipped, was_clipped) = clip_chars_at_line_boundary(&file.content, alloc);
                    file_snippets.push_str(&format!("### File: `{}`\n", file.path));
                    file_snippets.push_str(&clipped);
                    if was_clipped {
                        file_snippets.push_str("\n...[truncated]...");
                    }
                    file_snippets.push_str("\n\n");
                }
            }
        }
    }

    WorkspaceHandoffState {
        modified_files,
        snapshots,
        file_snippets: file_snippets.trim_end().to_string(),
    }
}

/// Runs the full handoff compaction pipeline:
/// 1. Emits `ToolStart` for `compact` with live token telemetry.
/// 2. Deterministically trims `messages[1..]` and collects latest file states + snapshot list.
/// 3. Calls `llm_port.complete_internal` (warm model, thinking off, silent to UI) to summarize.
/// 4. Resets `messages` to `[messages[0], handoff_user_message]` for the new agent to continue.
/// 5. Records `tool_invocations` and emits `ToolEnd` with the structured `CompactionReport`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_compaction_handoff<F>(
    turn: usize,
    call_id: String,
    trigger: CompactionTrigger,
    before_tokens: usize,
    config: &AgentLoopConfig,
    store: &SymphonyStore,
    exec_port: &Arc<dyn WorkspaceExecPort>,
    llm_port: &dyn AgentLlmPort,
    messages: &mut Vec<AgentChatMessage>,
    openai_tools: &[Value],
    modified_files: &[String],
    loaded_skills: &[String],
    subagent_progress_rx: &mut mpsc::UnboundedReceiver<SubagentProgressUpdate>,
    cancel_token: &CancellationToken,
    on_event: &mut F,
) -> std::result::Result<Option<CompactionOutcome>, String>
where
    F: FnMut(AgentLoopEvent) + Send,
{
    let started = Instant::now();
    let usage_pct = config
        .context_length
        .filter(|&c| c > 0)
        .map(|c| (before_tokens.saturating_mul(100) / c as usize).min(100));

    let start_args = json!({
        "trigger": trigger.kind_str(),
        "before_tokens": before_tokens,
        "context_length": config.context_length,
        "usage_pct": usage_pct,
    });
    let start_args_json = serde_json::to_string(&start_args).unwrap_or_else(|_| "{}".into());

    on_event(AgentLoopEvent::ToolStart {
        turn,
        call_id: call_id.clone(),
        tool_name: "compact".to_string(),
        arguments: start_args,
    });

    // Budget summarizer input to comfortably fit inside the warm model's context window
    // (leaving ~35% for system instructions + generated handoff summary).
    let ctx_tokens = config.context_length.filter(|&c| c > 0).unwrap_or(32_768) as usize;
    let transcript_budget_chars = ((ctx_tokens * 42 / 100) * 3).clamp(4_000, 48_000);
    let file_budget_chars = ((ctx_tokens * 20 / 100) * 3).clamp(2_000, 24_000);

    let (trimmed_transcript, turns_trimmed, transcript_modified_files) =
        build_trimmed_transcript_for_summarizer(messages, transcript_budget_chars);

    let ws_state = collect_workspace_handoff_state(
        config,
        exec_port,
        modified_files,
        &transcript_modified_files,
        file_budget_chars,
    )
    .await;

    let summarizer_system = concat!(
        "You are writing a concise, high-signal handoff briefing for a fresh coding agent ",
        "that will immediately continue this task in a new context window.\n",
        "Preserve exact facts, file paths, symbol names, commands, test results, and user constraints. ",
        "Do not invent information or include filler.\n",
        "Respond with these exact markdown sections:\n",
        "## Goal & Constraints\n",
        "## Completed Work & Current File State\n",
        "## Verification & Open Issues\n",
        "## Next Steps"
    );

    let mut summarizer_user = String::new();
    summarizer_user.push_str("### Trimmed Session History\n");
    if trimmed_transcript.is_empty() {
        summarizer_user.push_str("(No prior messages.)\n");
    } else {
        summarizer_user.push_str(&trimmed_transcript);
        summarizer_user.push('\n');
    }

    if !ws_state.file_snippets.is_empty() {
        summarizer_user.push_str("\n### Latest On-Disk State of Modified Files\n");
        summarizer_user.push_str(&ws_state.file_snippets);
        summarizer_user.push('\n');
    } else if !ws_state.modified_files.is_empty() {
        summarizer_user.push_str(&format!(
            "\n### Modified Files\n{}\n",
            ws_state.modified_files.join(", ")
        ));
    }

    if !ws_state.snapshots.is_empty() {
        summarizer_user.push_str(&format!(
            "\n### Available Hidden Snapshots\n{}\n",
            ws_state.snapshots.join(", ")
        ));
    }

    if !loaded_skills.is_empty() {
        summarizer_user.push_str(&format!(
            "\n### Loaded Skills\n{}\n",
            loaded_skills.join(", ")
        ));
    }

    let sum_messages = vec![
        AgentChatMessage::system(summarizer_system),
        AgentChatMessage::user(summarizer_user),
    ];

    let llm_res = await_cancellable_llm_turn(
        llm_port.complete_internal(sum_messages),
        subagent_progress_rx,
        cancel_token,
        on_event,
    )
    .await;

    let duration_ms = started.elapsed().as_millis() as u64;

    let sum_out = match llm_res {
        None => {
            on_event(AgentLoopEvent::ToolEnd {
                turn,
                call_id,
                tool_name: "compact".to_string(),
                success: false,
                duration_ms,
                output_preview: "Compaction cancelled by user.".to_string(),
                modified_files: Vec::new(),
            });
            return Ok(None);
        }
        Some(Err(err)) => {
            let msg = format!("Compaction summarization failed: {err}");
            let _ = store.record_tool_invocation(
                config.goal_id,
                config.task_id,
                "compact",
                &start_args_json,
                &msg,
                false,
                duration_ms,
            );
            on_event(AgentLoopEvent::ToolEnd {
                turn,
                call_id,
                tool_name: "compact".to_string(),
                success: false,
                duration_ms,
                output_preview: msg.clone(),
                modified_files: Vec::new(),
            });
            return Err(msg);
        }
        Some(Ok(out)) => out,
    };

    let clean_summary = strip_think_blocks(&sum_out.content).trim().to_string();
    if clean_summary.is_empty() {
        let msg = "Compaction summarizer returned an empty handoff summary.".to_string();
        let _ = store.record_tool_invocation(
            config.goal_id,
            config.task_id,
            "compact",
            &start_args_json,
            &msg,
            false,
            duration_ms,
        );
        on_event(AgentLoopEvent::ToolEnd {
            turn,
            call_id,
            tool_name: "compact".to_string(),
            success: false,
            duration_ms,
            output_preview: msg.clone(),
            modified_files: Vec::new(),
        });
        return Err(msg);
    }

    // Build the fresh handoff message for the new agent (minimal context: summary + path/snapshot lists;
    // the new agent reads exact file lines on demand via `file`).
    let mut handoff_body = String::new();
    handoff_body.push_str("[Compacted Context Handoff]\n");
    handoff_body.push_str(
        "Prior conversation history was compacted into the handoff below. Continue from Next Steps and use `file` to inspect exact lines on demand.\n\n",
    );
    handoff_body.push_str(&clean_summary);

    if !ws_state.modified_files.is_empty() {
        handoff_body.push_str("\n\nModified files in workspace: ");
        handoff_body.push_str(
            &ws_state
                .modified_files
                .iter()
                .map(|p| format!("`{p}`"))
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    if !ws_state.snapshots.is_empty() {
        handoff_body.push_str("\nAvailable snapshots (for `file` `diff`/`revert`): ");
        handoff_body.push_str(
            &ws_state
                .snapshots
                .iter()
                .map(|s| format!("`{s}`"))
                .collect::<Vec<_>>()
                .join(", "),
        );
    }

    // Preserve `messages[0]` byte-identically for system/tool KV-cache reuse, and hand off
    // to a fresh context with only `[system, handoff_user]`.
    if let Some(system_msg) = messages.first().cloned() {
        messages.clear();
        messages.push(system_msg);
    }
    messages.push(AgentChatMessage::user(handoff_body));

    let after_tokens = estimate_messages_tokens(messages, openai_tools);
    let (preview_summary, was_clipped) =
        clip_chars_at_line_boundary(&clean_summary, REPORT_SUMMARY_PREVIEW_MAX_CHARS);
    let preview_summary = if was_clipped {
        format!("{preview_summary}\n…")
    } else {
        preview_summary
    };

    let report = CompactionReport {
        trigger: trigger.kind_str().to_string(),
        before_tokens,
        after_tokens,
        context_length: config.context_length,
        turns_trimmed,
        modified_files: ws_state.modified_files,
        snapshots: ws_state.snapshots,
        handoff_summary: preview_summary,
    };
    let report_json = serde_json::to_string(&report).unwrap_or_else(|_| {
        format!("Context compacted: {before_tokens} -> {after_tokens} tokens.")
    });

    let _ = store.record_tool_invocation(
        config.goal_id,
        config.task_id,
        "compact",
        &start_args_json,
        &report_json,
        true,
        duration_ms,
    );

    on_event(AgentLoopEvent::ToolEnd {
        turn,
        call_id,
        tool_name: "compact".to_string(),
        success: true,
        duration_ms,
        output_preview: report_json,
        modified_files: Vec::new(),
    });

    Ok(Some(CompactionOutcome {
        tokens_generated: sum_out.tokens_generated,
        tok_per_sec: sum_out.tok_per_sec,
        model_id: sum_out.model_id,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use symphony_core::domain::RegisteredWorkspace;
    use symphony_core::{Result, SymphonyStore};
    use symphony_exec::{ToolExecutionOutput, WorkspaceFileContent};
    use symphony_inference::{ToolCallRequest, ToolChatCompletionOutput};
    use symphony_skills::{SkillCatalog, ToolRegistry};
    use uuid::Uuid;

    use crate::agent_loop::{run_agent_loop, AgentLlmPort, AgentLoopConfig, AgentLoopContext};
    use crate::engine::{BoxFuture, WorkspaceExecPort};

    #[test]
    fn thresholds_scale_across_context_window_sizes() {
        // 8K window: 80% nudge = 6553, hard = min(92% = 7536, 8192 - 1024 = 7168) -> 7168 (~87.5%)
        assert_eq!(nudge_threshold_tokens(8_192), 6_553);
        assert_eq!(hard_compaction_threshold_tokens(8_192), 7_168);

        // 16K window: 92% = 15073, 16384 - 1024 = 15360 -> 15073
        assert_eq!(nudge_threshold_tokens(16_384), 13_107);
        assert_eq!(hard_compaction_threshold_tokens(16_384), 15_073);

        // 32K window: 92% = 30146
        assert_eq!(hard_compaction_threshold_tokens(32_768), 30_146);

        // 64K window: 94% = 61603
        assert_eq!(hard_compaction_threshold_tokens(65_536), 61_603);
    }

    #[test]
    fn pre_trimmer_strips_turn_context_and_collapses_verbose_tool_reads() {
        let messages = vec![
            AgentChatMessage::system("system prompt"),
            AgentChatMessage::user(
                "<turn_context>\nvolatile skill\n</turn_context>\n\nImplement feature X carefully.",
            ),
            AgentChatMessage::assistant_with_tool_calls_and_reasoning(
                Some("Inspecting main.rs first.".into()),
                Some("old long reasoning that should be dropped".into()),
                &[ToolCallRequest {
                    id: "c1".into(),
                    name: "file".into(),
                    arguments: json!({"action": "read", "path": "src/main.rs"}),
                    thought_signature: None,
                }],
            ),
            AgentChatMessage::tool_result(
                "c1",
                "File: src/main.rs (lines 1-120 of 120)\n1 | fn main() {}\n2 | // lots of code",
            ),
            AgentChatMessage::assistant_with_tool_calls_and_reasoning(
                None,
                Some("latest thought tail when no visible prose exists".into()),
                &[ToolCallRequest {
                    id: "c2".into(),
                    name: "file".into(),
                    arguments: json!({"action": "edit", "path": "src/main.rs"}),
                    thought_signature: None,
                }],
            ),
            AgentChatMessage::tool_result("c2", "Edited src/main.rs successfully."),
        ];

        let (trimmed, turns, touched) = build_trimmed_transcript_for_summarizer(&messages, 10_000);
        assert_eq!(turns, 2);
        assert_eq!(touched, vec!["src/main.rs".to_string()]);
        assert!(!trimmed.contains("<turn_context>"));
        assert!(trimmed.contains("USER: Implement feature X carefully."));
        assert!(!trimmed.contains("old long reasoning"));
        assert!(trimmed.contains("latest thought tail"));
        assert!(trimmed.contains("file(read, src/main.rs) -> ok (lines 1-2/120)"));
        assert!(trimmed.contains("file(edit, src/main.rs) -> Edited src/main.rs successfully."));
    }

    struct MockCompactionExecPort {
        files: Vec<WorkspaceFileContent>,
        snapshots: Vec<String>,
    }

    impl WorkspaceExecPort for MockCompactionExecPort {
        fn read_files(
            &self,
            _workspace: RegisteredWorkspace,
            _worktree_path: String,
            _paths: Vec<String>,
        ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
            let files = self.files.clone();
            Box::pin(async move { Ok(files) })
        }

        fn execute_tool(
            &self,
            _workspace: RegisteredWorkspace,
            _worktree_path: String,
            tool_name: String,
            _arguments: Value,
        ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
            Box::pin(async move {
                let mut out = ToolExecutionOutput::ok(&tool_name, "Edited src/lib.rs", 2);
                if tool_name == "file" {
                    out.modified_files = vec!["src/lib.rs".to_string()];
                }
                Ok(out)
            })
        }

        fn list_scratch_snapshots(
            &self,
            _workspace: RegisteredWorkspace,
            _worktree_path: String,
        ) -> BoxFuture<'_, Result<Vec<String>>> {
            let snaps = self.snapshots.clone();
            Box::pin(async move { Ok(snaps) })
        }
    }

    fn test_config() -> AgentLoopConfig {
        let ws = RegisteredWorkspace {
            id: Uuid::new_v4(),
            name: "test-ws".into(),
            root_path: "/tmp/test-ws".into(),
            default_branch: "main".into(),
            test_command: None,
            created_at: chrono::Utc::now(),
            owner_node_id: None,
            owner_display_name: None,
            owner_platform: None,
        };
        AgentLoopConfig {
            max_turns: Some(8),
            context_length: Some(10_000),
            model_tier: None,
            read_only: false,
            goal_id: Uuid::new_v4(),
            task_id: None,
            workspace: ws,
            worktree_path: "/tmp/test-ws".into(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            background_tool_grace_ms: Some(0),
            trust_profile_override: None,
            approval_timeout_secs: Some(0),
        }
    }

    #[tokio::test]
    async fn agent_invoked_compact_summarizes_with_files_and_snapshots_and_hands_off() {
        struct CompactFlowLlm {
            turns: Mutex<usize>,
            internal_calls: Mutex<Vec<Vec<AgentChatMessage>>>,
            captured_turns: Mutex<Vec<Vec<AgentChatMessage>>>,
        }

        impl AgentLlmPort for CompactFlowLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                self.captured_turns.lock().unwrap().push(messages);
                let mut turn = self.turns.lock().unwrap();
                *turn += 1;
                let out = match *turn {
                    1 => ToolChatCompletionOutput {
                        content: "Editing and compacting.".into(),
                        tool_calls: vec![
                            ToolCallRequest {
                                id: "t1".into(),
                                name: "file".into(),
                                arguments: json!({"action": "edit", "path": "src/lib.rs", "old_text": "a", "new_text": "b"}),
                                thought_signature: None,
                            },
                            ToolCallRequest {
                                id: "t2".into(),
                                name: "compact".into(),
                                arguments: json!({}),
                                thought_signature: None,
                            },
                        ],
                        tokens_generated: 40,
                        prompt_tokens: Some(4_000),
                        model_id: "warm-model".into(),
                        ..Default::default()
                    },
                    _ => ToolChatCompletionOutput {
                        content: "Continued seamlessly after handoff.".into(),
                        tokens_generated: 20,
                        prompt_tokens: Some(600),
                        model_id: "warm-model".into(),
                        ..Default::default()
                    },
                };
                Box::pin(async move { Ok(out) })
            }

            fn complete_internal<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                self.internal_calls.lock().unwrap().push(messages);
                Box::pin(async move {
                    Ok(ToolChatCompletionOutput {
                        content: "<think>hidden</think>## Goal & Constraints\nFinish lib.rs.\n## Next Steps\nReport done.".into(),
                        tokens_generated: 30,
                        model_id: "warm-model".into(),
                        ..Default::default()
                    })
                })
            }
        }

        let store = SymphonyStore::open_in_memory().unwrap();
        let cfg = test_config();
        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(MockCompactionExecPort {
            files: vec![WorkspaceFileContent {
                path: "src/lib.rs".into(),
                content: "pub fn answer() -> u32 { 42 }\n".into(),
                truncated: false,
            }],
            snapshots: vec!["pre-refactor".into()],
        });
        let llm = CompactFlowLlm {
            turns: Mutex::new(0),
            internal_calls: Mutex::new(Vec::new()),
            captured_turns: Mutex::new(Vec::new()),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::default();
        let mut events = Vec::new();

        let res = run_agent_loop(
            &cfg,
            "You are a test agent.",
            "Update src/lib.rs and compact.",
            vec![],
            AgentLoopContext {
                store: &store,
                exec_port: &exec_port,
                llm_port: &llm,
                tool_registry: &registry,
                skill_catalog: &catalog,
                mcp_manager: None,
                delegation_port: None,
                approval_waiter: None,
                cancel_token: None,
            },
            |ev| events.push(ev),
        )
        .await
        .unwrap();

        assert_eq!(res.final_content, "Continued seamlessly after handoff.");

        // Summarizer received latest file content and snapshot name.
        let internal = llm.internal_calls.lock().unwrap();
        assert_eq!(internal.len(), 1);
        let sum_user = internal[0][1].content.as_deref().unwrap_or("");
        assert!(sum_user.contains("pub fn answer() -> u32 { 42 }"));
        assert!(sum_user.contains("pre-refactor"));

        // Turn 2 received fresh [system, handoff_user] with `<think>` stripped and snapshot listed.
        let turns = llm.captured_turns.lock().unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].len(), 2);
        assert_eq!(turns[1][0].content, turns[0][0].content);
        let handoff = turns[1][1].content.as_deref().unwrap_or("");
        assert!(handoff.contains("[Compacted Context Handoff]"));
        assert!(!handoff.contains("<think>"));
        assert!(handoff.contains("`src/lib.rs`"));
        assert!(handoff.contains("`pre-refactor`"));

        // ToolEnd emitted structured CompactionReport JSON.
        let compact_end = events.iter().find_map(|ev| match ev {
            AgentLoopEvent::ToolEnd {
                tool_name,
                success,
                output_preview,
                ..
            } if tool_name == "compact" => Some((*success, output_preview.clone())),
            _ => None,
        });
        let (ok, preview) = compact_end.expect("expected compact ToolEnd event");
        assert!(ok);
        let report: CompactionReport = serde_json::from_str(&preview).unwrap();
        assert_eq!(report.trigger, "agent");
        assert_eq!(report.snapshots, vec!["pre-refactor".to_string()]);
        assert_eq!(report.modified_files, vec!["src/lib.rs".to_string()]);
    }

    #[tokio::test]
    async fn context_nudge_at_80_pct_and_forced_auto_compaction_at_hard_threshold() {
        struct BudgetLlm {
            turns: Mutex<usize>,
            captured_turns: Mutex<Vec<Vec<AgentChatMessage>>>,
            internal_count: Mutex<usize>,
        }

        impl AgentLlmPort for BudgetLlm {
            fn complete_turn<'a>(
                &'a self,
                messages: Vec<AgentChatMessage>,
                _openai_tools: Vec<Value>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                self.captured_turns.lock().unwrap().push(messages);
                let mut turn = self.turns.lock().unwrap();
                *turn += 1;
                let out = match *turn {
                    // Turn 1 reports 82% of 10_000 -> should trigger 80% gentle nudge.
                    1 => ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "r1".into(),
                            name: "files".into(),
                            arguments: json!({"action": "list"}),
                            thought_signature: None,
                        }],
                        tokens_generated: 100,
                        prompt_tokens: Some(8_100),
                        model_id: "warm-model".into(),
                        ..Default::default()
                    },
                    // Turn 2 reports 91% of 10_000 (>= hard threshold 8_976 for 10K) -> forces auto compaction!
                    2 => ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "r2".into(),
                            name: "files".into(),
                            arguments: json!({"action": "list", "path": "src"}),
                            thought_signature: None,
                        }],
                        tokens_generated: 100,
                        prompt_tokens: Some(9_050),
                        model_id: "warm-model".into(),
                        ..Default::default()
                    },
                    // Turn 3 runs as the fresh compacted agent and finishes.
                    _ => ToolChatCompletionOutput {
                        content: "Finished after auto-compaction.".into(),
                        tokens_generated: 20,
                        prompt_tokens: Some(500),
                        model_id: "warm-model".into(),
                        ..Default::default()
                    },
                };
                Box::pin(async move { Ok(out) })
            }

            fn complete_internal<'a>(
                &'a self,
                _messages: Vec<AgentChatMessage>,
            ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
                *self.internal_count.lock().unwrap() += 1;
                Box::pin(async move {
                    Ok(ToolChatCompletionOutput {
                        content: "## Goal & Constraints\nFinish task.\n## Next Steps\nWrap up."
                            .into(),
                        tokens_generated: 25,
                        model_id: "warm-model".into(),
                        ..Default::default()
                    })
                })
            }
        }

        let store = SymphonyStore::open_in_memory().unwrap();
        let cfg = test_config();
        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(MockCompactionExecPort {
            files: vec![],
            snapshots: vec![],
        });
        let llm = BudgetLlm {
            turns: Mutex::new(0),
            captured_turns: Mutex::new(Vec::new()),
            internal_count: Mutex::new(0),
        };
        let registry = ToolRegistry::with_builtins();
        let catalog = SkillCatalog::default();

        let res = run_agent_loop(
            &cfg,
            "System",
            "Do work",
            vec![],
            AgentLoopContext {
                store: &store,
                exec_port: &exec_port,
                llm_port: &llm,
                tool_registry: &registry,
                skill_catalog: &catalog,
                mcp_manager: None,
                delegation_port: None,
                approval_waiter: None,
                cancel_token: None,
            },
            |_| {},
        )
        .await
        .unwrap();

        assert_eq!(res.final_content, "Finished after auto-compaction.");
        assert_eq!(*llm.internal_count.lock().unwrap(), 1);

        let turns = llm.captured_turns.lock().unwrap();
        assert_eq!(turns.len(), 3);
        // Turn 2 received the 80% gentle nudge notice at the tail.
        let turn2_tail = turns[1]
            .last()
            .and_then(|m| m.content.as_deref())
            .unwrap_or("");
        assert!(turn2_tail.contains("call `compact`"));
        // Turn 3 received the fresh compacted handoff.
        assert_eq!(turns[2].len(), 2);
        assert!(turns[2][1]
            .content
            .as_deref()
            .unwrap_or("")
            .contains("[Compacted Context Handoff]"));
    }
}
