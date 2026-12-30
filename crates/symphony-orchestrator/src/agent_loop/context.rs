use std::collections::{HashMap, HashSet};

use serde_json::Value;
use symphony_core::domain::{GoalQuestionInput, QuestionOption};
use symphony_inference::AgentChatMessage;
use symphony_skills::SkillCatalog;

#[derive(Debug, Clone)]
pub(super) struct ToolCallMeta {
    pub(super) name: String,
    pub(super) action: Option<String>,
    pub(super) path: Option<String>,
}

impl ToolCallMeta {
    pub(super) fn is_file_write(&self) -> bool {
        matches!(self.name.as_str(), "edit_file" | "write_file")
            || (self.name == "file"
                && matches!(
                    self.action.as_deref(),
                    Some("edit" | "write" | "copy" | "revert")
                ))
    }
}

pub(super) fn parse_tool_call_meta(tc: &Value) -> Option<(String, ToolCallMeta)> {
    let id = tc.get("id").and_then(Value::as_str)?.to_string();
    let func = tc.get("function")?;
    let name = func.get("name").and_then(Value::as_str)?.to_string();
    let args_obj = func
        .get("arguments")
        .and_then(Value::as_str)
        .and_then(|raw| serde_json::from_str::<serde_json::Map<String, Value>>(raw).ok());

    let str_arg = |key: &str| -> Option<String> {
        args_obj
            .as_ref()
            .and_then(|m| m.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    let action = str_arg("action");
    let path = str_arg("path").and_then(|p| normalize_rel_path(&p).or(Some(p)));

    Some((id, ToolCallMeta { name, action, path }))
}

/// Conservative character-to-token estimate (~3.5 chars/token for code + JSON).
pub(super) fn estimate_text_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let chars = text.chars().count();
    (chars * 2).div_ceil(7)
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
        if let Some(ref rc) = msg.reasoning_content {
            total += estimate_text_tokens(rc);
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

/// Context length threshold separating smaller local/mobile windows (`<= 16K`) from larger windows.
const SMALL_CONTEXT_THRESHOLD_TOKENS: u32 = 16_384;

/// Returns the maximum character budget for a single tool result pushed into LLM `messages`:
/// - `<= 16K` local/mobile windows: ~25% of `context_length`, clamped to `[1_800, MAX_TOOL_OUTPUT_CHARS]`.
/// - `> 16K` windows: ~35% of `context_length`, clamped to `[2_000, MAX_TOOL_OUTPUT_CHARS]`.
pub(super) fn tool_output_context_char_limit(context_length: Option<u32>) -> Option<usize> {
    let ctx_len = context_length.filter(|&c| c > 0)?;
    if ctx_len <= SMALL_CONTEXT_THRESHOLD_TOKENS {
        Some(((ctx_len as usize) * 25 / 100 * 3).clamp(1_800, symphony_exec::MAX_TOOL_OUTPUT_CHARS))
    } else {
        Some(((ctx_len as usize) * 35 / 100 * 3).clamp(2_000, symphony_exec::MAX_TOOL_OUTPUT_CHARS))
    }
}

/// Tool-aware capping of a single tool result pushed into LLM `messages` proportionally to the
/// active model's `context_length` so one huge `read_file` or `run_tests` output cannot instantly
/// overflow a small context model in a single turn.
///
/// - Command/verification outputs (`run_shell`, `run_tests`, `run_linter`) and failed tool results
///   use head+tail truncation (20% head / 80% tail) so trailing errors/summaries survive.
/// - `read_file` truncates at a line boundary and appends a `start_line` continuation hint.
/// - Other tools truncate cleanly at a line boundary.
pub(super) fn cap_tool_output_for_context_named(
    tool_name: &str,
    success: bool,
    text: &str,
    context_length: Option<u32>,
) -> String {
    let Some(ctx_len) = context_length.filter(|&c| c > 0) else {
        return text.to_string();
    };
    let max_chars = tool_output_context_char_limit(Some(ctx_len)).unwrap_or(32_000);
    if text.chars().count() <= max_chars {
        return text.to_string();
    }

    let prefer_tail = !success || tool_name == "run_shell" || text.starts_with("ERROR: ");
    if prefer_tail {
        return symphony_exec::truncate_head_tail(text, max_chars, 20);
    }

    let (clipped, _) = clip_chars_at_line_boundary(text, max_chars);
    let is_file_read =
        tool_name == "read_file" || (tool_name == "file" && clipped.starts_with("File: "));
    if is_file_read {
        if let Some((_, delivered_end, total)) = parse_read_file_delivered_range(&clipped) {
            if delivered_end < total {
                let next_start = delivered_end.saturating_add(1);
                let hint_tool = if tool_name == "file" {
                    "`file` (`action=\"read\"`)"
                } else {
                    "`read_file`"
                };
                return format!(
                    "{clipped}\n...[truncated at line {delivered_end} of {total} to fit {ctx_len}-token context window; call {hint_tool} with `start_line={next_start}` to continue]..."
                );
            }
        }
    }

    format!(
        "{clipped}\n...[truncated to {max_chars} chars to fit {ctx_len}-token context window]..."
    )
}

/// Convenience wrapper for [`cap_tool_output_for_context_named`] without tool metadata.
#[cfg(test)]
pub(super) fn cap_tool_output_for_context(text: &str, context_length: Option<u32>) -> String {
    cap_tool_output_for_context_named("", true, text, context_length)
}

const REDUNDANT_READ_DEDUP_MIN_CHARS: usize = 400;

fn file_read_header_path(content: &str) -> Option<String> {
    let first_line = content.lines().next()?;
    let rest = first_line.strip_prefix("File: ")?;
    let raw_path = rest
        .split_once(" (lines ")
        .map(|(p, _)| p)
        .unwrap_or(rest)
        .trim();
    normalize_rel_path(raw_path).or_else(|| (!raw_path.is_empty()).then(|| raw_path.to_string()))
}

/// Cache-safe append-boundary deduplication for redundant `file(action="read")` / `read_file`
/// results. If an earlier, still-verbatim `role == "tool"` message in `messages` already contains
/// the exact same numbered lines for `path` (and no edit/write to `path` occurred afterward),
/// returns a 1-line pointer instead of appending duplicate code.
pub(super) fn dedup_redundant_file_read_for_context(
    messages: &[AgentChatMessage],
    tool_name: &str,
    tool_args: &Value,
    success: bool,
    candidate_output: &str,
) -> Option<String> {
    if !success || candidate_output.chars().count() < REDUNDANT_READ_DEDUP_MIN_CHARS {
        return None;
    }
    let is_read_call = tool_name == "read_file"
        || (tool_name == "file" && tool_args.get("action").and_then(Value::as_str) == Some("read"));
    if !is_read_call || !candidate_output.starts_with("File: ") {
        return None;
    }

    let path = tool_args
        .get("path")
        .and_then(Value::as_str)
        .and_then(|p| normalize_rel_path(p).or_else(|| Some(p.trim().to_string())))
        .or_else(|| file_read_header_path(candidate_output))?;
    let (start, end, total) = parse_read_file_delivered_range(candidate_output)?;
    let (_, new_body) = candidate_output.split_once('\n')?;
    if new_body.trim().is_empty() {
        return None;
    }

    for msg in messages.iter().skip(1).rev() {
        if msg.role == "assistant" {
            if let Some(ref calls) = msg.tool_calls {
                for tc in calls {
                    if let Some((_, meta)) = parse_tool_call_meta(tc) {
                        if meta.is_file_write() && meta.path.as_deref() == Some(path.as_str()) {
                            return None;
                        }
                    }
                }
            }
            continue;
        }
        if msg.role != "tool" {
            continue;
        }
        let Some(prev) = msg.content.as_deref() else {
            continue;
        };
        if !prev.starts_with("File: ") {
            continue;
        }
        if file_read_header_path(prev).as_deref() != Some(path.as_str()) {
            continue;
        }
        let Some((prev_start, prev_end, prev_total)) = parse_read_file_delivered_range(prev) else {
            continue;
        };
        if prev_total == total && prev_start <= start && prev_end >= end && prev.contains(new_body)
        {
            return Some(format!(
                "File: {path} (lines {start}-{end} of {total}) — unchanged since your earlier read still in context above."
            ));
        }
    }

    None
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

pub(super) const TOOL_OUTPUT_PREVIEW_MAX_CHARS: usize = 2_400;
pub(super) const SUBAGENT_MAX_TARGET_FILES: usize = 8;
pub(super) const SUBAGENT_TARGET_FILES_TOTAL_BUDGET: usize = 28_000;
pub(super) const SUBAGENT_TARGET_FILE_MAX_LINES: usize = 1_500;

/// Computes the initial `target_files` character budget appropriate for a worker's context window:
/// - Small mobile/edge windows (`<= 12K`, e.g. 8K Android) get ~40% of context (~9.8K chars for 8K)
/// - Mid windows (`12K..24K`, e.g. 16K) get ~45% of context (up to 24K chars)
/// - Large desktop windows (`>= 48K`, e.g. 64K macOS) get up to 48K chars so large files fit whole
/// - Standard 24K–48K or unknown windows use [`SUBAGENT_TARGET_FILES_TOTAL_BUDGET`] (28K chars)
pub(crate) fn subagent_target_files_budget_for_ctx(worker_ctx: Option<u32>) -> usize {
    match worker_ctx.filter(|&c| c > 0) {
        Some(ctx) if ctx <= 12_288 => ((ctx as usize) * 40 / 100 * 3).clamp(3_500, 12_000),
        Some(ctx) if ctx < 24_000 => ((ctx as usize) * 45 / 100 * 3).clamp(10_000, 24_000),
        Some(ctx) if ctx >= 48_000 => {
            ((ctx as usize) * 35 / 100 * 3).clamp(SUBAGENT_TARGET_FILES_TOTAL_BUDGET, 48_000)
        }
        _ => SUBAGENT_TARGET_FILES_TOTAL_BUDGET,
    }
}

/// Allocates `total_budget` characters across file sizes via max-min fair water-filling so small
/// files (e.g. `index.html`) take only what they need and larger files (e.g. `script.js`) receive
/// all remaining budget instead of wasting unused equal-split headroom.
pub(super) fn allocate_file_char_budgets(needs: &[usize], total_budget: usize) -> Vec<usize> {
    let mut alloc = vec![0usize; needs.len()];
    let mut unfilled: Vec<usize> = needs
        .iter()
        .enumerate()
        .filter_map(|(i, &n)| (n > 0).then_some(i))
        .collect();
    let mut remaining = total_budget;

    while !unfilled.is_empty() && remaining > 0 {
        let share = remaining / unfilled.len();
        if share == 0 {
            for &idx in unfilled.iter().take(remaining) {
                alloc[idx] = 1;
            }
            break;
        }
        let mut progressed = false;
        let mut next_unfilled = Vec::with_capacity(unfilled.len());
        for idx in unfilled {
            if needs[idx] <= share {
                alloc[idx] = needs[idx];
                remaining = remaining.saturating_sub(needs[idx]);
                progressed = true;
            } else {
                next_unfilled.push(idx);
            }
        }
        if !progressed {
            let final_share = remaining / next_unfilled.len();
            let mut extra = remaining % next_unfilled.len();
            for idx in next_unfilled {
                let bonus = if extra > 0 {
                    extra -= 1;
                    1
                } else {
                    0
                };
                alloc[idx] = final_share + bonus;
            }
            break;
        }
        unfilled = next_unfilled;
    }

    alloc
}

/// Clips `text` to at most `max_chars` Unicode scalar values, snapping backward to the last
/// newline when that preserves at least half the budget so code is never sliced mid-line or
/// mid-line-number prefix (while still gracefully handling huge single-line minified files).
pub(crate) fn clip_chars_at_line_boundary(text: &str, max_chars: usize) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_string(), false);
    }
    let raw: String = text.chars().take(max_chars).collect();
    if let Some(nl_byte) = raw.rfind('\n') {
        let prefix = &raw[..nl_byte];
        if prefix.chars().count() >= max_chars / 2 {
            return (prefix.to_string(), true);
        }
    }
    (raw, true)
}

/// Parses a `read_file` output header (`File: <path> (lines <start>-<end> of <total>)`) and
/// scans the numbered lines (`NNNNN | ...`) to return the actual `(start, delivered_end, total)`
/// range present in `text` (accounting for any budget truncation).
pub(crate) fn parse_read_file_delivered_range(text: &str) -> Option<(usize, usize, usize)> {
    let mut lines_iter = text.lines();
    let first_line = lines_iter.next()?;
    let paren_start = first_line.find("(lines ")?;
    let after = &first_line[paren_start + "(lines ".len()..];
    let paren_end = after.find(')')?;
    let spec = &after[..paren_end];
    let (range_part, total_part) = spec.split_once(" of ")?;
    let (start_s, end_s) = range_part.split_once('-')?;
    let header_start = start_s.trim().parse::<usize>().ok()?;
    let header_end = end_s.trim().parse::<usize>().ok()?;
    let total = total_part.trim().parse::<usize>().ok()?;

    let mut last_numbered: Option<usize> = None;
    for line in lines_iter.rev() {
        if let Some((num_part, _)) = line.split_once(" | ") {
            if let Ok(line_no) = num_part.trim().parse::<usize>() {
                last_numbered = Some(line_no);
                break;
            }
        }
    }

    let delivered_end = match last_numbered {
        Some(n) if n >= header_start && n <= total => n,
        _ => header_end,
    };
    Some((header_start, delivered_end, total))
}

/// Suggested `read_file` line chunk size sized to the worker's context window so follow-up reads
/// fit cleanly without hitting per-call truncation.
pub(crate) fn suggested_read_chunk_lines_for_ctx(worker_ctx: Option<u32>) -> usize {
    match worker_ctx.filter(|&c| c > 0) {
        Some(ctx) if ctx <= 12_288 => 100,
        Some(ctx) if ctx <= 24_000 => 180,
        _ => 250,
    }
}

/// Parses an optional line-range suffix from a `target_files` entry:
/// - `"games/pong/script.js:1-200"` -> `("games/pong/script.js", Some((1, 200)))`
/// - `"games/pong/script.js:201-"`  -> `("games/pong/script.js", Some((201, 201 + SUBAGENT_TARGET_FILE_MAX_LINES - 1)))`
/// - `"games/pong/script.js:42"`    -> `("games/pong/script.js", Some((42, 42)))`
/// - `"games/pong/script.js"`       -> `("games/pong/script.js", None)`
pub(crate) fn parse_target_file_spec(raw: &str) -> (String, Option<(usize, usize)>) {
    let trimmed = raw.trim();
    let Some((path_part, suffix)) = trimmed.rsplit_once(':') else {
        return (trimmed.to_string(), None);
    };
    if path_part.is_empty() || suffix.is_empty() {
        return (trimmed.to_string(), None);
    }
    if let Some((start_s, end_s)) = suffix.split_once('-') {
        let Ok(start) = start_s.parse::<usize>() else {
            return (trimmed.to_string(), None);
        };
        if start == 0 {
            return (trimmed.to_string(), None);
        }
        let end = if end_s.is_empty() {
            start.saturating_add(SUBAGENT_TARGET_FILE_MAX_LINES.saturating_sub(1))
        } else if let Ok(parsed_end) = end_s.parse::<usize>() {
            if parsed_end < start {
                return (trimmed.to_string(), None);
            }
            parsed_end
        } else {
            return (trimmed.to_string(), None);
        };
        return (path_part.to_string(), Some((start, end)));
    }
    if let Ok(line) = suffix.parse::<usize>() {
        if line >= 1 {
            return (path_part.to_string(), Some((line, line)));
        }
    }
    (trimmed.to_string(), None)
}

/// Result of rendering a subagent's Turn-0 prompt with worker-sized `target_files` attachments.
#[derive(Debug, Clone)]
pub(crate) struct RenderedSubagentPrompt {
    pub prompt: String,
    pub attachment_summaries: Vec<String>,
    /// True when at least one file was attached and every attached file was delivered in full
    /// without truncation or missing-file fallback (making tool-free single-shot safe on small peers).
    pub all_attachments_complete: bool,
}

/// Renders a subagent's initial user prompt with `attached_files` sized to `worker_ctx`,
/// returning both the prompt text and a compact per-file coverage summary for execution traces.
pub(crate) fn render_subagent_user_prompt_with_summary(
    base_prompt: &str,
    attached_files: &[super::SubagentAttachedFile],
    worker_ctx: Option<u32>,
) -> RenderedSubagentPrompt {
    if attached_files.is_empty() {
        return RenderedSubagentPrompt {
            prompt: base_prompt.to_string(),
            attachment_summaries: Vec::new(),
            all_attachments_complete: false,
        };
    }

    let total_budget = subagent_target_files_budget_for_ctx(worker_ctx);
    let needs: Vec<usize> = attached_files
        .iter()
        .map(|f| f.content.as_deref().map(|s| s.chars().count()).unwrap_or(0))
        .collect();
    let budgets = allocate_file_char_budgets(&needs, total_budget);
    let chunk_lines = suggested_read_chunk_lines_for_ctx(worker_ctx);

    let mut out = base_prompt.to_string();
    let mut attachment_summaries = Vec::with_capacity(attached_files.len());
    let mut all_attachments_complete = true;
    for (file, (need, budget)) in attached_files.iter().zip(needs.into_iter().zip(budgets)) {
        if let Some(ref content) = file.content {
            let (snippet, clipped_by_budget) = if need > budget {
                clip_chars_at_line_boundary(content, budget)
            } else {
                (content.clone(), false)
            };
            let delivered_range = parse_read_file_delivered_range(&snippet);
            out.push_str(&format!("\n\n--- File: `{}` ---\n{snippet}\n", file.path));
            if clipped_by_budget || file.truncated_by_tool {
                all_attachments_complete = false;
                if let Some((start, delivered_end, total)) = delivered_range {
                    if delivered_end < total {
                        let next_start = delivered_end.saturating_add(1);
                        let next_end = next_start
                            .saturating_add(chunk_lines.saturating_sub(1))
                            .min(total);
                        out.push_str(&format!(
                            "[Note: `{}` was partially truncated to fit the initial attachment budget (delivered lines {start}-{delivered_end} of {total}). Call `read_file` with `start_line={next_start}`, `end_line={next_end}` to read the remaining lines.]\n",
                            file.path
                        ));
                        attachment_summaries.push(format!(
                            "{} ({start}-{delivered_end}/{total} truncated)",
                            file.path
                        ));
                    } else {
                        out.push_str(&format!(
                            "[Note: `{}` was partially truncated to fit the initial attachment budget. Call `read_file` with `start_line`/`end_line` to read the remaining lines.]\n",
                            file.path
                        ));
                        attachment_summaries.push(format!("{} (truncated)", file.path));
                    }
                } else {
                    out.push_str(&format!(
                        "[Note: `{}` was partially truncated to fit the initial attachment budget. Call `read_file` with `start_line`/`end_line` to read the remaining lines.]\n",
                        file.path
                    ));
                    attachment_summaries.push(format!("{} (truncated)", file.path));
                }
            } else if let Some((start, delivered_end, total)) = delivered_range {
                attachment_summaries
                    .push(format!("{} ({start}-{delivered_end}/{total})", file.path));
            } else {
                attachment_summaries.push(format!("{} (full)", file.path));
            }
        } else if let Some(ref note) = file.status_note {
            all_attachments_complete = false;
            out.push_str(&format!("\n\n--- File: `{}` ({note}) ---\n", file.path));
            attachment_summaries.push(format!("{} ({note})", file.path));
        } else {
            all_attachments_complete = false;
        }
    }
    RenderedSubagentPrompt {
        prompt: out,
        attachment_summaries,
        all_attachments_complete,
    }
}

/// Renders a subagent's initial user prompt with `attached_files` sized to `worker_ctx`.
pub(crate) fn render_subagent_user_prompt(
    base_prompt: &str,
    attached_files: &[super::SubagentAttachedFile],
    worker_ctx: Option<u32>,
) -> String {
    render_subagent_user_prompt_with_summary(base_prompt, attached_files, worker_ctx).prompt
}

fn split_think_blocks(raw: &str) -> (String, String) {
    let lower = raw.to_ascii_lowercase();
    let tag_pairs = [("<think>", "</think>"), ("<|channel>thought", "<channel|>")];

    let mut visible = String::with_capacity(raw.len());
    let mut reasoning_fallback = String::new();
    let mut cursor = 0usize;

    // If a closing reasoning tag (`</think>` or `<channel|>`) appears before any opening tag
    // (e.g. when the prompt prefilled `<think>` / `<|channel>thought` or the tokenizer omitted
    // the opening special token), treat the leading prefix as reasoning.
    let earliest_open = tag_pairs
        .iter()
        .filter_map(|&(open_tag, _)| lower.find(open_tag))
        .min();
    let earliest_close = tag_pairs
        .iter()
        .filter_map(|&(_, close_tag)| lower.find(close_tag).map(|pos| (pos, close_tag)))
        .min_by_key(|&(pos, _)| pos);
    if let Some((close_pos, close_tag)) = earliest_close {
        if earliest_open.map_or(true, |open_pos| close_pos < open_pos) {
            let inner = raw[..close_pos].trim();
            if !inner.is_empty() {
                reasoning_fallback.push_str(inner);
            }
            cursor = close_pos + close_tag.len();
        }
    }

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

    (
        visible.trim().to_string(),
        reasoning_fallback.trim().to_string(),
    )
}

/// Strips `<think>...</think>` and Gemma 4 `<|channel>thought...<channel|>` reasoning blocks
/// (including unclosed trailing blocks) from subagent outputs so chain-of-thought does not
/// consume parent context or UI preview budgets.
/// If a model only emitted reasoning and no visible final answer, falls back to a clearly labelled
/// excerpt of the reasoning so the caller is not handed an empty string.
pub fn strip_think_blocks(raw: &str) -> String {
    let (cleaned, fallback) = split_think_blocks(raw);
    if !cleaned.is_empty() {
        return cleaned;
    }
    if !fallback.is_empty() {
        return format!("[Incomplete reasoning — no final answer emitted]\n{fallback}");
    }
    String::new()
}

/// Splits `<think>...</think>` and `<|channel>thought...<channel|>` reasoning blocks out of an
/// assistant message into `(visible_content, reasoning_content)` so both can be retained cleanly
/// on [`AgentChatMessage`] (preserving exact KV prefixes for Jinja templates like Qwen4 and
/// keeping interrupted reasoning visible to subsequent turns).
pub(super) fn split_think_for_history(raw: &str) -> (Option<String>, Option<String>) {
    let (cleaned, reasoning) = split_think_blocks(raw);
    (
        (!cleaned.is_empty()).then_some(cleaned),
        (!reasoning.is_empty()).then_some(reasoning),
    )
}

/// Returns only the visible (non-reasoning) portion of an assistant message, or `None` when the
/// turn only contained chain-of-thought. Used for semantic checks (e.g. detecting whether a final
/// turn emitted visible prose or question blocks).
pub(super) fn strip_think_blocks_for_history(raw: &str) -> Option<String> {
    let (cleaned, _) = split_think_blocks(raw);
    (!cleaned.is_empty()).then_some(cleaned)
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

/// Parses an optional fenced ```` ```questions ```` markdown block from the assistant's final
/// response into structured [`GoalQuestionInput`] items for the interactive `QuestionQueueCard`.
///
/// Format expected inside the fence (1–5 questions, up to 8 options each):
/// ```text
/// 1. Which stack do you prefer?
///    - Full-Stack TypeScript (Recommended) — React + Fastify + SQLite
///    - React + Python FastAPI — Best for NumPy/SciPy
/// 2. Which extras should we include? [multi]
///    - Crypto
///    - Options
/// ```
///
/// If no valid `questions` block is present (or it fails to yield at least one question),
/// returns `(content.to_string(), Vec::new())` untouched for graceful markdown degradation.
pub(crate) fn extract_markdown_questions(content: &str) -> (String, Vec<GoalQuestionInput>) {
    // Only scan outside `<think>...</think>` blocks so reasoning never triggers question cards.
    let scan_start = content
        .rfind("</think>")
        .map(|idx| idx + "</think>".len())
        .unwrap_or(0);

    // Collect line byte ranges in the scannable tail.
    let tail = &content[scan_start..];
    let mut lines: Vec<(usize, usize, &str)> = Vec::new();
    let mut offset = scan_start;
    for seg in tail.split_inclusive('\n') {
        let end = offset + seg.len();
        let trimmed_line = seg.trim_end_matches(&['\r', '\n'][..]);
        lines.push((offset, end, trimmed_line));
        offset = end;
    }

    let mut open_idx: Option<usize> = None;
    let mut close_idx: Option<usize> = None;
    for (i, (_, _, line)) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if open_idx.is_none() {
            if let Some(rest) = trimmed.strip_prefix("```") {
                if rest.trim().eq_ignore_ascii_case("questions") {
                    open_idx = Some(i);
                }
            }
        } else if trimmed == "```" {
            close_idx = Some(i);
            break;
        }
    }

    let Some(open_line_idx) = open_idx else {
        return (content.to_string(), Vec::new());
    };
    let body_end_idx = close_idx.unwrap_or(lines.len());
    let body_lines = &lines[open_line_idx + 1..body_end_idx];

    let mut parsed: Vec<GoalQuestionInput> = Vec::new();
    let mut current: Option<GoalQuestionInput> = None;

    for (_, _, raw_line) in body_lines {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Option bullet (`- `, `* `, `• `) attached to the current question.
        let bullet_rest = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "));
        if let Some(opt_text) = bullet_rest {
            if let Some(ref mut q) = current {
                if q.options.len() < 8 {
                    let opt_text = opt_text.trim();
                    if !opt_text.is_empty() {
                        let (raw_label, raw_desc) = split_option_label_desc(opt_text);
                        let label = strip_surrounding_bold(raw_label).trim().to_string();
                        if !label.is_empty() {
                            let description = raw_desc
                                .map(|d| d.trim().to_string())
                                .filter(|d| !d.is_empty());
                            q.options.push(QuestionOption { label, description });
                        }
                    }
                }
            }
            continue;
        }

        // Otherwise treat as a new question heading / numbered item.
        if let Some(prev) = current.take() {
            parsed.push(prev);
            if parsed.len() >= 5 {
                break;
            }
        }
        let q_line = strip_question_prefix(trimmed);
        let (q_text, multi_select) = extract_multi_select_tag(q_line);
        let q_text = strip_surrounding_bold(q_text).trim().to_string();
        if !q_text.is_empty() {
            current = Some(GoalQuestionInput {
                question: q_text,
                multi_select,
                options: Vec::new(),
            });
        }
    }
    if parsed.len() < 5 {
        if let Some(last) = current.take() {
            parsed.push(last);
        }
    }

    if parsed.is_empty() {
        return (content.to_string(), Vec::new());
    }

    let block_start = lines[open_line_idx].0;
    let block_end = if let Some(ci) = close_idx {
        lines[ci].1
    } else {
        content.len()
    };

    let before = content[..block_start].trim_end();
    let after = content[block_end..].trim_start();
    let mut cleaned = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (false, true) => before.to_string(),
        (true, false) => after.to_string(),
        (false, false) => format!("{before}\n\n{after}"),
    };

    if strip_think_blocks_for_history(&cleaned).is_none() {
        if !cleaned.is_empty() && !cleaned.ends_with('\n') {
            cleaned.push('\n');
        }
        cleaned.push_str("Please answer the questions below so I can continue.");
    }

    (cleaned, parsed)
}

fn strip_question_prefix(s: &str) -> &str {
    let s = s.trim_start_matches('#').trim();
    // Match `1. `, `1) `, `Q1: `, `Q1. `
    let bytes = s.as_bytes();
    let mut i = 0;
    if bytes.first().is_some_and(|b| *b == b'Q' || *b == b'q') {
        i = 1;
    }
    let digit_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > digit_start
        && bytes
            .get(i)
            .is_some_and(|b| matches!(*b, b'.' | b')' | b':'))
    {
        return s[i + 1..].trim();
    }
    s
}

fn extract_multi_select_tag(s: &str) -> (&str, bool) {
    let lower = s.to_ascii_lowercase();
    for tag in [
        "[multi-select]",
        "[multi]",
        "(multi-select)",
        "(multi)",
        "(select all that apply)",
        "[select all that apply]",
    ] {
        if let Some(idx) = lower.rfind(tag) {
            let trimmed = s[..idx].trim_end();
            let suffix = s[idx + tag.len()..].trim();
            if suffix.is_empty() {
                return (trimmed, true);
            }
        }
    }
    (s, false)
}

fn split_option_label_desc(s: &str) -> (&str, Option<&str>) {
    for sep in [" — ", " – ", " - "] {
        if let Some(idx) = s.find(sep) {
            return (&s[..idx], Some(&s[idx + sep.len()..]));
        }
    }
    (s, None)
}

fn strip_surrounding_bold(s: &str) -> &str {
    let trimmed = s.trim();
    if trimmed.len() >= 4 && trimmed.starts_with("**") && trimmed.ends_with("**") {
        let inner = &trimmed[2..trimmed.len() - 2];
        if !inner.contains("**") {
            return inner.trim();
        }
    }
    trimmed
}

fn turn_context_section_key(section: &str) -> String {
    let trimmed = section.trim();
    if trimmed.starts_with("Workspace Memories (") || trimmed.starts_with("Workspace Memory Notes:")
    {
        "workspace_memories".to_string()
    } else if trimmed.starts_with("### Active Skill: ") {
        trimmed.lines().next().unwrap_or(trimmed).trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_turn_context_section_header(line: &str) -> bool {
    line.starts_with("Workspace Memories (")
        || line.starts_with("Workspace Memory Notes:")
        || line.starts_with("### Active Skill: ")
}

fn parse_turn_context_block(body: &str) -> Vec<String> {
    let mut sections: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in body.lines() {
        if is_turn_context_section_header(line) && !current.is_empty() {
            let joined = current.join("\n").trim().to_string();
            if !joined.is_empty() {
                sections.push(joined);
            }
            current.clear();
        }
        current.push(line);
    }
    if !current.is_empty() {
        let joined = current.join("\n").trim().to_string();
        if !joined.is_empty() {
            sections.push(joined);
        }
    }
    sections
}

/// Dynamically scales the auto-matched skill budget `(max_workflow, max_stack, max_total)`
/// based on remaining available context window headroom (`context_length - used_tokens`).
/// When `available_tokens` is `None` (unknown context window), defaults to the `<= 32K` tier.
pub(super) fn auto_match_skill_budget(available_tokens: Option<usize>) -> (usize, usize, usize) {
    let Some(avail) = available_tokens else {
        return (2, 2, 3);
    };
    match avail {
        0..=4_096 => (1, 0, 1),
        4_097..=8_192 => (1, 1, 1),
        8_193..=12_288 => (1, 1, 2),
        12_289..=16_384 => (2, 1, 2),
        16_385..=32_768 => (2, 2, 3),
        32_769..=65_536 => (2, 2, 4),
        65_537..=131_072 => (3, 2, 4),
        131_073..=262_144 => (3, 3, 5),
        262_145..=524_288 => (4, 3, 6),
        _ => (5, 3, 7),
    }
}

/// Returns the maximum estimated tokens allowed for eagerly auto-injected skills on a single turn
/// given remaining context headroom, preventing oversized custom `SKILL.md` playbooks from
/// crowding out small windows while keeping normal playbooks eligible even in the `<= 4K` tier.
pub(super) fn auto_match_skill_token_cap(available_tokens: Option<usize>) -> Option<usize> {
    let avail = available_tokens?;
    if avail < 512 {
        return Some(0);
    }
    Some((avail / 10).max(400).min(avail / 2))
}

/// Extracts text from `initial_user_prompt`, falling back to `ContentPart::Text` segments of a
/// trailing multimodal user message in `messages` (when attachments caused `initial_user_prompt`
/// to be passed empty).
pub(super) fn effective_prompt_text_for_skill_match(
    initial_user_prompt: &str,
    messages: &[AgentChatMessage],
) -> String {
    if !initial_user_prompt.trim().is_empty() {
        return initial_user_prompt.to_string();
    }
    if let Some(last) = messages.last().filter(|m| m.role == "user") {
        if let Some(parts) = &last.content_parts {
            let joined: Vec<&str> = parts
                .iter()
                .filter_map(|p| match p {
                    symphony_inference::ContentPart::Text { text } if !text.trim().is_empty() => {
                        Some(text.as_str())
                    }
                    _ => None,
                })
                .collect();
            if !joined.is_empty() {
                return joined.join("\n");
            }
        }
        if let Some(text) = last.content.as_deref().filter(|s| !s.trim().is_empty()) {
            return text.to_string();
        }
    }
    String::new()
}

pub(super) fn format_active_skill_section(name: &str, instructions: &str) -> String {
    format!("### Active Skill: `{name}`\n{instructions}")
}

fn active_skill_name_from_section(section: &str) -> Option<&str> {
    let first_line = section.trim().lines().next()?.trim();
    let rest = first_line.strip_prefix("### Active Skill:")?.trim();
    let name = rest.strip_prefix('`')?.strip_suffix('`')?.trim();
    (!name.is_empty()).then_some(name)
}

fn loaded_skill_name_from_tool_output(content: &str) -> Option<&str> {
    let first_line = content.trim_start().lines().next()?.trim();
    let name = first_line.strip_prefix("# Skill:")?.trim();
    (!name.is_empty()).then_some(name)
}

fn collect_turn_context_history(
    history_messages: &[AgentChatMessage],
) -> (HashMap<String, String>, HashSet<String>) {
    let mut latest_by_key: HashMap<String, String> = HashMap::new();
    let mut tool_loaded_skills: HashSet<String> = HashSet::new();
    for msg in history_messages {
        let Some(content) = msg.content.as_deref() else {
            continue;
        };
        if msg.role == "tool" {
            if let Some(name) = loaded_skill_name_from_tool_output(content) {
                tool_loaded_skills.insert(name.to_string());
            }
            continue;
        }
        if msg.role != "user" {
            continue;
        }
        let mut cursor = content;
        while let Some(start) = cursor.find("<turn_context>") {
            let after_open = &cursor[start + "<turn_context>".len()..];
            let Some(end) = after_open.find("</turn_context>") else {
                break;
            };
            let body = &after_open[..end];
            for sec in parse_turn_context_block(body) {
                let key = turn_context_section_key(&sec);
                latest_by_key.insert(key, sec);
            }
            cursor = &after_open[end + "</turn_context>".len()..];
        }
    }
    (latest_by_key, tool_loaded_skills)
}

/// Returns skill names already present in `history_messages` (either via a `load_skill` tool
/// output or an unchanged `<turn_context>` `### Active Skill: \`<name>\`` section) so
/// `auto_match_with_budget_excluding` does not spend per-turn slot or token budget on them.
pub(super) fn already_loaded_skill_names(
    history_messages: &[AgentChatMessage],
    skill_catalog: &SkillCatalog,
) -> Vec<String> {
    if history_messages.is_empty() {
        return Vec::new();
    }
    let (latest_by_key, mut loaded) = collect_turn_context_history(history_messages);
    for (key, body) in &latest_by_key {
        if let Some(skill_name) = active_skill_name_from_section(key) {
            if let Some(doc) = skill_catalog.get(skill_name) {
                let expected = format_active_skill_section(&doc.name, &doc.instructions);
                if body.trim() == expected.trim() {
                    loaded.insert(doc.name.clone());
                }
            }
        }
    }
    loaded.into_iter().collect()
}

/// Drops `<turn_context>` sections whose exact text already matches the most recent injection
/// for that section kind in `history_messages`, or whose `### Active Skill: \`<name>\`` was
/// already delivered via a `load_skill` tool result in `history_messages`, avoiding redundant
/// re-injection across turns while preserving the prior KV-cache prefix byte-for-byte.
pub(super) fn dedupe_turn_context_sections(
    history_messages: &[AgentChatMessage],
    sections: Vec<String>,
) -> Vec<String> {
    if sections.is_empty() || history_messages.is_empty() {
        return sections;
    }

    let (mut latest_by_key, tool_loaded_skills) = collect_turn_context_history(history_messages);

    if latest_by_key.is_empty() && tool_loaded_skills.is_empty() {
        return sections;
    }

    let mut filtered = Vec::with_capacity(sections.len());
    for sec in sections {
        let trimmed = sec.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(skill_name) = active_skill_name_from_section(trimmed) {
            if tool_loaded_skills.contains(skill_name) {
                continue;
            }
        }
        let key = turn_context_section_key(trimmed);
        if latest_by_key.get(&key).map(String::as_str) == Some(trimmed) {
            continue;
        }
        latest_by_key.insert(key, trimmed.to_string());
        filtered.push(sec);
    }
    filtered
}
