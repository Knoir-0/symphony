use serde_json::Value;
use symphony_inference::AgentChatMessage;

/// Conservative character-to-token estimate (~3.5 chars/token for code + JSON).
pub(super) fn estimate_text_tokens(text: &str) -> usize {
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
pub(super) fn cap_tool_output_for_context(text: &str, context_length: Option<u32>) -> String {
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
pub(super) fn push_user_notice(messages: &mut Vec<AgentChatMessage>, notice: String) {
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
pub(super) fn compact_conversation_messages(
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
                    && m.content
                        .as_deref()
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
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
            .map(|prev| {
                prev.role == msg.role && prev.tool_calls.is_none() && msg.tool_calls.is_none()
            })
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
pub(super) fn trim_messages_for_wrap_up(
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

pub(super) const TOOL_OUTPUT_PREVIEW_MAX_CHARS: usize = 2_400;
pub(super) const SUBAGENT_MAX_TARGET_FILES: usize = 8;
pub(super) const SUBAGENT_TARGET_FILES_TOTAL_BUDGET: usize = 28_000;
pub(super) const SUBAGENT_TARGET_FILE_MAX_LINES: usize = 1_500;

/// Strips `<think>...</think>` and Gemma 4 `<|channel>thought...<channel|>` reasoning blocks
/// (including unclosed trailing blocks) from subagent outputs so chain-of-thought does not
/// consume parent context or UI preview budgets.
/// If a model only emitted reasoning and no visible final answer, falls back to a clearly labelled
/// excerpt of the reasoning so the caller is not handed an empty string.
pub(crate) fn strip_think_blocks(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let tag_pairs = [("<think>", "</think>"), ("<|channel>thought", "<channel|>")];

    let mut visible = String::with_capacity(raw.len());
    let mut reasoning_fallback = String::new();
    let mut cursor = 0usize;

    while cursor < raw.len() {
        let next_match = tag_pairs
            .iter()
            .filter_map(|&(open_tag, close_tag)| {
                lower[cursor..]
                    .find(open_tag)
                    .map(|rel| (cursor + rel, open_tag, close_tag))
            })
            .min_by_key(|&(pos, _, _)| pos);

        let Some((start, open_tag, close_tag)) = next_match else {
            break;
        };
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
