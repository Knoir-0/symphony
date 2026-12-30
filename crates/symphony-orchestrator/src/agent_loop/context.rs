use std::collections::{HashMap, HashSet};

use serde_json::Value;
use symphony_core::domain::{GoalQuestionInput, QuestionOption};
use symphony_inference::AgentChatMessage;

const LEDGER_PREFIX: &str = "[Earlier tool turns compacted";
const LEDGER_BRIDGE_TEXT: &str = "Continuing with the most recent turns below.";
const COMPACT_CONTINUE_TEXT: &str = "Continue the task from the compacted state above.";
const MAX_LEDGER_ENTRIES: usize = 24;

#[derive(Debug, Clone)]
struct ToolCallMeta {
    name: String,
    action: Option<String>,
    path: Option<String>,
    command: Option<String>,
    query: Option<String>,
}

impl ToolCallMeta {
    fn is_file_read(&self) -> bool {
        self.name == "read_file" || (self.name == "file" && self.action.as_deref() == Some("read"))
    }

    fn is_file_write(&self) -> bool {
        matches!(self.name.as_str(), "edit_file" | "write_file")
            || (self.name == "file"
                && matches!(
                    self.action.as_deref(),
                    Some("edit" | "write" | "copy" | "revert")
                ))
    }
}

fn parse_tool_call_meta(tc: &Value) -> Option<(String, ToolCallMeta)> {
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
    let command = str_arg("command");
    let query = str_arg("query").or_else(|| str_arg("pattern"));

    Some((
        id,
        ToolCallMeta {
            name,
            action,
            path,
            command,
            query,
        },
    ))
}

fn is_synthetic_context_message(content: &str) -> bool {
    let trimmed = content.trim();
    trimmed.starts_with("[Context Compacted]")
        || trimmed.starts_with("[Context Automatically Compacted]")
        || trimmed.starts_with("[Earlier turns were trimmed")
        || trimmed.starts_with("[System Notice]")
        || trimmed.starts_with(LEDGER_PREFIX)
        || trimmed == LEDGER_BRIDGE_TEXT
        || trimmed == COMPACT_CONTINUE_TEXT
}

fn strip_trailing_system_notices(content: &str) -> &str {
    let mut current = content.trim();
    while let Some(idx) = current.rfind("\n\n[System Notice]") {
        current = current[..idx].trim_end();
    }
    current
}

fn clip_inline(s: &str, max_chars: usize) -> String {
    let single: String = s
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let count = single.chars().count();
    if count <= max_chars {
        single
    } else {
        let mut out: String = single.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn summarize_tool_outcome(tool_output: Option<&str>) -> &'static str {
    let Some(raw) = tool_output else {
        return "ok";
    };
    let trimmed = raw.trim();
    if trimmed.starts_with("ERROR:")
        || trimmed.starts_with("FAILED ")
        || trimmed.starts_with("validation error:")
        || trimmed.starts_with("Permission denied:")
    {
        "error"
    } else {
        "ok"
    }
}

fn format_ledger_entry(tc: &Value, tool_output: Option<&str>) -> String {
    let outcome = summarize_tool_outcome(tool_output);
    let Some((_, meta)) = parse_tool_call_meta(tc) else {
        let fallback_name = tc
            .get("function")
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("tool");
        return format!("- {fallback_name} -> {outcome}");
    };

    match (meta.name.as_str(), meta.action.as_deref()) {
        ("file", Some("read")) | ("read_file", _) => {
            let path = meta.path.as_deref().unwrap_or("file");
            if let Some(out) = tool_output {
                if let Some((start, end, _)) = parse_read_file_delivered_range(out) {
                    return format!("- file(read) `{path}` lines {start}-{end} -> {outcome}");
                }
            }
            format!("- file(read) `{path}` -> {outcome}")
        }
        ("file", Some("edit")) | ("edit_file", _) => {
            let path = meta.path.as_deref().unwrap_or("file");
            format!("- file(edit) `{path}` -> {outcome}")
        }
        ("file", Some("write")) | ("write_file", _) => {
            let path = meta.path.as_deref().unwrap_or("file");
            format!("- file(write) `{path}` -> {outcome}")
        }
        ("file", Some("snapshot")) => format!("- file(snapshot) -> {outcome}"),
        ("file", Some("diff")) => match meta.path.as_deref() {
            Some(p) => format!("- file(diff) `{p}` -> {outcome}"),
            None => format!("- file(diff) -> {outcome}"),
        },
        ("file", Some(act)) => {
            let path = meta.path.as_deref().unwrap_or("file");
            format!("- file({act}) `{path}` -> {outcome}")
        }
        ("run_shell" | "run_tests" | "run_linter", _) => {
            let cmd = meta
                .command
                .as_deref()
                .map(|c| clip_inline(c, 56))
                .unwrap_or_else(|| meta.name.clone());
            format!("- {} `{cmd}` -> {outcome}", meta.name)
        }
        ("files", Some("find")) | ("find_files", _) => {
            let q = meta
                .query
                .as_deref()
                .map(|s| clip_inline(s, 32))
                .unwrap_or_default();
            if q.is_empty() {
                format!("- files(find) -> {outcome}")
            } else {
                format!("- files(find) `{q}` -> {outcome}")
            }
        }
        ("files", Some("list")) | ("list_dir", _) => {
            let path = meta.path.as_deref().unwrap_or(".");
            format!("- files(list) `{path}` -> {outcome}")
        }
        ("files", Some("grep")) | ("grep_search", _) => {
            let q = meta
                .query
                .as_deref()
                .map(|s| clip_inline(s, 32))
                .unwrap_or_default();
            match meta.path.as_deref() {
                Some(p) if !q.is_empty() => format!("- files(grep) `{q}` in `{p}` -> {outcome}"),
                Some(p) => format!("- files(grep) `{p}` -> {outcome}"),
                None if !q.is_empty() => format!("- files(grep) `{q}` -> {outcome}"),
                None => format!("- files(grep) -> {outcome}"),
            }
        }
        _ => match meta.path.as_deref() {
            Some(p) => format!("- {} `{p}` -> {outcome}", meta.name),
            None => format!("- {} -> {outcome}", meta.name),
        },
    }
}

fn parse_existing_ledger(content: &str) -> (usize, usize, Vec<String>) {
    let mut collapsed_turns = 0usize;
    let mut omitted_actions = 0usize;
    let mut entries = Vec::new();
    let trimmed = content.trim().trim_end_matches(']');
    for (idx, line) in trimmed.lines().enumerate() {
        let l = line.trim();
        if idx == 0 {
            if let Some(after) = l.split('(').nth(1) {
                if let Some(num_str) = after.split_whitespace().next() {
                    collapsed_turns = num_str.parse::<usize>().unwrap_or(0);
                }
            }
            continue;
        }
        if let Some(rest) = l.strip_prefix("... (+") {
            if let Some(num_str) = rest.split_whitespace().next() {
                omitted_actions = num_str.parse::<usize>().unwrap_or(0);
            }
            continue;
        }
        if l.starts_with("- ") {
            entries.push(l.to_string());
        }
    }
    (collapsed_turns, omitted_actions, entries)
}

fn render_ledger(collapsed_turns: usize, mut omitted_actions: usize, entries: &[String]) -> String {
    let kept = if entries.len() > MAX_LEDGER_ENTRIES {
        let drop_n = entries.len() - MAX_LEDGER_ENTRIES;
        omitted_actions = omitted_actions.saturating_add(drop_n);
        &entries[drop_n..]
    } else {
        entries
    };
    let mut out = format!(
        "{LEDGER_PREFIX} ({collapsed_turns} {}):",
        if collapsed_turns == 1 {
            "turn"
        } else {
            "turns"
        }
    );
    if omitted_actions > 0 {
        out.push_str(&format!(
            "\n... (+{omitted_actions} earlier actions omitted)"
        ));
    }
    for entry in kept {
        out.push('\n');
        out.push_str(entry);
    }
    out.push(']');
    out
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

/// Scales [`estimate_messages_tokens`] by the server-calibrated token ratio (`>= 1.0`).
pub(super) fn calibrated_messages_tokens(
    messages: &[AgentChatMessage],
    openai_tools: &[Value],
    token_scale: f64,
) -> usize {
    let raw = estimate_messages_tokens(messages, openai_tools);
    let scale = if token_scale.is_finite() && token_scale > 1.0 {
        token_scale
    } else {
        1.0
    };
    ((raw as f64) * scale).ceil() as usize
}

/// Reference context window where the linear small-context compaction ratio transitions to the
/// sublinear power-law curve so small local models (`<= 16K`) stay lean while large-context
/// models (`32K–1M+`) compact sooner as a percentage of their window.
pub(super) const COMPACTION_CURVE_REF_CTX: u32 = 16_384;
pub(super) const COMPACTION_CURVE_EXPONENT: f64 = 0.50;
const COMPACTION_CURVE_BASE_RATIO: f64 = 0.78;
const COMPACTION_CURVE_TARGET_FRACTION: f64 = 0.72;
const LOCAL_MECHANICAL_TRIGGER_RATIO: f64 = 0.68;
const LOCAL_MECHANICAL_TARGET_RATIO: f64 = 0.50;
const LOCAL_WARN_RATIO: f64 = 0.65;

/// Computes the mechanical compaction trigger threshold (in tokens) for a model with
/// `ctx_len` context tokens.
///
/// - For `ctx_len <= 16_384`: `0.68 * ctx_len` (leaner small-context local/mobile budget).
/// - For `ctx_len > 16_384`: `0.78 * 16_384 * (ctx_len / 16_384)^0.50`, strictly increasing
///   in absolute tokens while strictly decreasing as a percentage of `ctx_len`.
pub(super) fn mechanical_compact_trigger_tokens(ctx_len: u32) -> usize {
    if ctx_len == 0 {
        return 0;
    }
    let c = ctx_len as f64;
    let trigger = if ctx_len <= COMPACTION_CURVE_REF_CTX {
        c * LOCAL_MECHANICAL_TRIGGER_RATIO
    } else {
        let c0 = COMPACTION_CURVE_REF_CTX as f64;
        let base = c0 * COMPACTION_CURVE_BASE_RATIO;
        (base * (c / c0).powf(COMPACTION_CURVE_EXPONENT)).min(c * COMPACTION_CURVE_BASE_RATIO)
    };
    (trigger.round() as usize).max(1)
}

/// Computes the post-compaction target token budget for `ctx_len`.
///
/// Leaving hysteresis (`~72%` of trigger for large windows, `50%` vs `68%` of `ctx_len` for `<= 16K`)
/// ensures compaction fires periodically rather than every turn, keeping prompt prefixes
/// immutable across turns for provider prefix caching.
pub(super) fn mechanical_compact_target_tokens(ctx_len: u32) -> usize {
    if ctx_len == 0 {
        return 0;
    }
    if ctx_len <= COMPACTION_CURVE_REF_CTX {
        ((ctx_len as f64) * LOCAL_MECHANICAL_TARGET_RATIO).round() as usize
    } else {
        let trigger = mechanical_compact_trigger_tokens(ctx_len) as f64;
        (trigger * COMPACTION_CURVE_TARGET_FRACTION).round() as usize
    }
}

/// Computes the `compact_context` nudge threshold (in tokens) for `ctx_len`.
///
/// For `<= 16_384`, nudges at `65%` of `ctx_len`. For larger windows,
/// nudges only if post-compaction usage still exceeds the curve's mechanical trigger.
pub(super) fn context_warn_trigger_tokens(ctx_len: u32) -> usize {
    if ctx_len == 0 {
        return 0;
    }
    if ctx_len <= COMPACTION_CURVE_REF_CTX {
        ((ctx_len as f64) * LOCAL_WARN_RATIO).round() as usize
    } else {
        mechanical_compact_trigger_tokens(ctx_len)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegmentKind {
    ToolTurn,
    ProseTurn,
    SystemNotice,
    UserMessage,
    OrphanTool,
}

#[derive(Debug, Clone)]
struct MessageSegment {
    kind: SegmentKind,
    messages: Vec<AgentChatMessage>,
}

fn partition_segments(slice: &[AgentChatMessage]) -> Vec<MessageSegment> {
    let mut segments = Vec::new();
    let mut i = 0usize;
    while i < slice.len() {
        let msg = &slice[i];
        if msg.role == "assistant"
            && msg
                .tool_calls
                .as_ref()
                .map(|c| !c.is_empty())
                .unwrap_or(false)
        {
            let mut group = vec![msg.clone()];
            i += 1;
            while i < slice.len() && slice[i].role == "tool" {
                group.push(slice[i].clone());
                i += 1;
            }
            segments.push(MessageSegment {
                kind: SegmentKind::ToolTurn,
                messages: group,
            });
        } else if msg.role == "assistant" {
            segments.push(MessageSegment {
                kind: SegmentKind::ProseTurn,
                messages: vec![msg.clone()],
            });
            i += 1;
        } else if msg.role == "user" {
            let kind = if msg
                .content
                .as_deref()
                .map(is_synthetic_context_message)
                .unwrap_or(true)
            {
                SegmentKind::SystemNotice
            } else {
                SegmentKind::UserMessage
            };
            segments.push(MessageSegment {
                kind,
                messages: vec![msg.clone()],
            });
            i += 1;
        } else {
            segments.push(MessageSegment {
                kind: SegmentKind::OrphanTool,
                messages: vec![msg.clone()],
            });
            i += 1;
        }
    }
    segments
}

fn rebuild_with_ledger(
    prefix: &[AgentChatMessage],
    collapsed_turns: usize,
    omitted_actions: usize,
    ledger_entries: &[String],
    segments: &[MessageSegment],
    collapsed_mask: &[bool],
) -> Vec<AgentChatMessage> {
    let mut rebuilt = Vec::with_capacity(prefix.len() + segments.len() * 2 + 2);
    rebuilt.extend_from_slice(prefix);

    let first_kept = segments
        .iter()
        .enumerate()
        .find(|(idx, _)| !collapsed_mask[*idx])
        .map(|(_, seg)| seg);

    if collapsed_turns > 0 || !ledger_entries.is_empty() {
        let ledger_text = render_ledger(collapsed_turns, omitted_actions, ledger_entries);
        rebuilt.push(AgentChatMessage::assistant(ledger_text));
        match first_kept.and_then(|s| s.messages.first()) {
            Some(first_msg) if first_msg.role == "assistant" => {
                rebuilt.push(AgentChatMessage::user(LEDGER_BRIDGE_TEXT));
            }
            None => {
                rebuilt.push(AgentChatMessage::user(COMPACT_CONTINUE_TEXT));
            }
            _ => {}
        }
    }

    for (idx, seg) in segments.iter().enumerate() {
        if collapsed_mask[idx] {
            continue;
        }
        for msg in &seg.messages {
            let can_coalesce = rebuilt
                .last()
                .map(|prev| {
                    prev.role == msg.role && prev.tool_calls.is_none() && msg.tool_calls.is_none()
                })
                .unwrap_or(false);
            if can_coalesce {
                if let Some(prev) = rebuilt.last_mut() {
                    if let Some(next_content) = msg.content.as_deref() {
                        if let Some(ref mut prev_content) = prev.content {
                            if !prev_content.is_empty() && !next_content.is_empty() {
                                prev_content.push_str("\n\n");
                            }
                            prev_content.push_str(next_content);
                        } else {
                            prev.content = Some(next_content.to_string());
                        }
                    }
                    if let Some(next_rc) = msg.reasoning_content.as_deref() {
                        if let Some(ref mut prev_rc) = prev.reasoning_content {
                            if !prev_rc.is_empty() && !next_rc.is_empty() {
                                prev_rc.push('\n');
                            }
                            prev_rc.push_str(next_rc);
                        } else {
                            prev.reasoning_content = Some(next_rc.to_string());
                        }
                    }
                }
            } else {
                rebuilt.push(msg.clone());
            }
        }
    }

    rebuilt
}

/// Mechanically compacts older middle turns into a single concise plain-text ledger while keeping
/// `messages[0]` (`system`), `messages[1]` (`user` task), and the newest tool-call turn(s)
/// completely verbatim with real, unmodified `tool_calls` JSON.
///
/// - **Pass 1 (middle tool-turn collapse):** Collapses oldest-first `(assistant tool_calls + paired
///   tool[])` turn groups (and stale `[System Notice]` / orphan tool messages) into a single
///   bounded `[Earlier tool turns compacted]` ledger at `messages[2]`, folding into any existing
///   ledger instead of stacking.
/// - **Pass 2 (older prose & notice cleanup):** If still above `target_tokens`, also collapses
///   older non-tool assistant prose turns before the protected tail (preserving real user
///   follow-ups).
///
/// Returns the number of collapsed turns/segments.
pub(super) fn compact_older_tool_outputs(
    messages: &mut Vec<AgentChatMessage>,
    target_tokens: usize,
    token_scale: f64,
    openai_tools: &[Value],
    ctx_len: u32,
    include_latest: bool,
) -> usize {
    if messages.len() <= 2 {
        return 0;
    }
    let prefix_tokens = calibrated_messages_tokens(&messages[..2], openai_tools, token_scale);
    let effective_target = if prefix_tokens >= target_tokens {
        prefix_tokens.saturating_add((ctx_len as usize / 16).clamp(1_024, 4_096))
    } else {
        target_tokens
    };
    if calibrated_messages_tokens(messages, openai_tools, token_scale) <= effective_target {
        return 0;
    }

    let mut collapsed_turns = 0usize;
    let mut omitted_actions = 0usize;
    let mut ledger_entries: Vec<String> = Vec::new();
    let mut content_start = 2usize;

    if let Some(m2) = messages.get(2) {
        if m2.role == "assistant"
            && m2.tool_calls.is_none()
            && m2
                .content
                .as_deref()
                .map(|c| c.trim().starts_with(LEDGER_PREFIX))
                .unwrap_or(false)
        {
            let (prev_turns, prev_omitted, prev_entries) =
                parse_existing_ledger(m2.content.as_deref().unwrap_or(""));
            collapsed_turns = prev_turns;
            omitted_actions = prev_omitted;
            ledger_entries = prev_entries;
            content_start = 3;
            if messages
                .get(3)
                .map(|m3| {
                    m3.role == "user"
                        && m3.tool_calls.is_none()
                        && matches!(
                            m3.content.as_deref().map(str::trim),
                            Some(LEDGER_BRIDGE_TEXT | COMPACT_CONTINUE_TEXT)
                        )
                })
                .unwrap_or(false)
            {
                content_start = 4;
            }
        }
    }

    let mut segments = partition_segments(&messages[content_start..]);
    if segments.is_empty() {
        return 0;
    }

    let protected_start = if include_latest {
        segments.len()
    } else {
        segments
            .iter()
            .rposition(|s| s.kind == SegmentKind::ToolTurn)
            .unwrap_or(0)
    };

    let mut collapsed_mask = vec![false; segments.len()];
    let mut compacted_count = 0usize;
    let prefix = &messages[..2];

    // Pass 0: Shed older `reasoning_content` blocks first (before collapsing actual tool
    // outputs or prose turns) when context usage crosses the compaction threshold. Only clear
    // reasoning on assistant messages that still carry visible content or tool calls so an
    // interrupted think-only turn is never reduced to an empty message.
    for idx in 0..protected_start {
        let mut stripped_any = false;
        for msg in &mut segments[idx].messages {
            if msg.role == "assistant"
                && msg.reasoning_content.is_some()
                && (msg.content.as_deref().is_some_and(|s| !s.is_empty())
                    || msg.tool_calls.as_ref().is_some_and(|c| !c.is_empty()))
            {
                msg.reasoning_content = None;
                stripped_any = true;
            }
        }
        if stripped_any {
            compacted_count += 1;
            let candidate = rebuild_with_ledger(
                prefix,
                collapsed_turns,
                omitted_actions,
                &ledger_entries,
                &segments,
                &collapsed_mask,
            );
            if calibrated_messages_tokens(&candidate, openai_tools, token_scale) <= effective_target
            {
                *messages = candidate;
                return compacted_count;
            }
        }
    }

    // Pass 1: Collapse oldest-first middle ToolTurn segments (plus stale SystemNotice /
    // OrphanTool messages) until under `target_tokens`.
    for idx in 0..protected_start {
        let seg = &segments[idx];
        match seg.kind {
            SegmentKind::ToolTurn => {
                let assistant_msg = &seg.messages[0];
                let tool_outputs: HashMap<&str, &str> = seg.messages[1..]
                    .iter()
                    .filter_map(|m| Some((m.tool_call_id.as_deref()?, m.content.as_deref()?)))
                    .collect();
                if let Some(ref calls) = assistant_msg.tool_calls {
                    for tc in calls {
                        let out = tc
                            .get("id")
                            .and_then(Value::as_str)
                            .and_then(|id| tool_outputs.get(id).copied());
                        ledger_entries.push(format_ledger_entry(tc, out));
                    }
                }
                collapsed_turns += 1;
                collapsed_mask[idx] = true;
                compacted_count += 1;
            }
            SegmentKind::SystemNotice | SegmentKind::OrphanTool => {
                collapsed_mask[idx] = true;
                compacted_count += 1;
            }
            SegmentKind::ProseTurn | SegmentKind::UserMessage => continue,
        }

        let candidate = rebuild_with_ledger(
            prefix,
            collapsed_turns,
            omitted_actions,
            &ledger_entries,
            &segments,
            &collapsed_mask,
        );
        if calibrated_messages_tokens(&candidate, openai_tools, token_scale) <= effective_target {
            *messages = candidate;
            return compacted_count;
        }
    }

    // Pass 2: If still above `target_tokens`, also collapse older non-tool assistant prose turns
    // before the protected tail while keeping genuine user follow-ups intact.
    for idx in 0..protected_start {
        if collapsed_mask[idx] || segments[idx].kind != SegmentKind::ProseTurn {
            continue;
        }
        collapsed_mask[idx] = true;
        collapsed_turns += 1;
        compacted_count += 1;

        let candidate = rebuild_with_ledger(
            prefix,
            collapsed_turns,
            omitted_actions,
            &ledger_entries,
            &segments,
            &collapsed_mask,
        );
        if calibrated_messages_tokens(&candidate, openai_tools, token_scale) <= effective_target {
            *messages = candidate;
            return compacted_count;
        }
    }

    if compacted_count > 0 {
        *messages = rebuild_with_ledger(
            prefix,
            collapsed_turns,
            omitted_actions,
            &ledger_entries,
            &segments,
            &collapsed_mask,
        );
    }

    compacted_count
}

/// Parses `llama-server` context-overflow errors (`exceed_context_size_error` /
/// `"exceeds the available context size"`) and extracts `(n_prompt_tokens, n_ctx)` when present.
pub(super) fn parse_context_overflow_error(err_msg: &str) -> Option<(Option<u32>, Option<u32>)> {
    let lower = err_msg.to_ascii_lowercase();
    let is_overflow = lower.contains("exceed_context_size_error")
        || lower.contains("exceeds the available context size")
        || lower.contains("context length exceeded")
        || lower.contains("maximum context length");
    if !is_overflow {
        return None;
    }

    let mut n_prompt: Option<u32> = None;
    let mut n_ctx: Option<u32> = None;
    if let Some(json_start) = err_msg.find('{') {
        if let Ok(val) = serde_json::from_str::<Value>(&err_msg[json_start..]) {
            let err_obj = val.get("error").unwrap_or(&val);
            n_prompt = err_obj
                .get("n_prompt_tokens")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| n > 0);
            n_ctx = err_obj
                .get("n_ctx")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| n > 0);
        }
    }
    Some((n_prompt, n_ctx))
}

/// Returns the maximum character budget for a single tool result pushed into LLM `messages`:
/// - `<= 16K` local/mobile windows: ~25% of `context_length`, clamped to `[1_800, MAX_TOOL_OUTPUT_CHARS]`.
/// - `> 16K` windows: ~35% of `context_length`, clamped to `[2_000, MAX_TOOL_OUTPUT_CHARS]`.
pub(super) fn tool_output_context_char_limit(context_length: Option<u32>) -> Option<usize> {
    let ctx_len = context_length.filter(|&c| c > 0)?;
    if ctx_len <= COMPACTION_CURVE_REF_CTX {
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

/// Extracts up to 2 of the most recent unmodified `file(action="read")` / `read_file` tool
/// outputs from `messages` so an LLM `compact_context` turn doesn't immediately wipe code the
/// model just read before editing. Skips any file that was modified after that read, and bounds
/// total preserved characters to `max_total_chars`.
fn extract_recent_unmodified_file_reads(
    messages: &[AgentChatMessage],
    max_total_chars: usize,
) -> Vec<String> {
    if max_total_chars < 600 || messages.len() <= 1 {
        return Vec::new();
    }
    let mut call_meta: HashMap<String, ToolCallMeta> = HashMap::new();
    for msg in &messages[1..] {
        if msg.role == "assistant" {
            if let Some(calls) = msg.tool_calls.as_ref() {
                for tc in calls {
                    if let Some((id, meta)) = parse_tool_call_meta(tc) {
                        call_meta.insert(id, meta);
                    }
                }
            }
        }
    }

    let mut written_paths: HashSet<String> = HashSet::new();
    let mut kept_paths: HashSet<String> = HashSet::new();
    let mut kept: Vec<String> = Vec::new();
    let mut remaining = max_total_chars;

    for msg in messages[1..].iter().rev() {
        if msg.role == "assistant" {
            if let Some(calls) = msg.tool_calls.as_ref() {
                for tc in calls {
                    if let Some((_, meta)) = parse_tool_call_meta(tc) {
                        if meta.is_file_write() {
                            if let Some(path) = meta.path {
                                written_paths.insert(path);
                            }
                        }
                    }
                }
            }
            continue;
        }
        if msg.role != "tool" {
            continue;
        }
        let Some(call_id) = msg.tool_call_id.as_deref() else {
            continue;
        };
        let Some(meta) = call_meta.get(call_id) else {
            continue;
        };
        if !meta.is_file_read() {
            continue;
        }
        let Some(path) = meta.path.as_deref() else {
            continue;
        };
        if written_paths.contains(path) || kept_paths.contains(path) {
            continue;
        }
        let Some(content) = msg.content.as_deref() else {
            continue;
        };
        let trimmed = content.trim();
        if !trimmed.starts_with("File: ")
            || trimmed.contains("compacted to free")
            || trimmed.contains("[earlier file read")
        {
            continue;
        }
        let (snippet, clipped) = clip_chars_at_line_boundary(trimmed, remaining);
        let snippet_chars = snippet.chars().count();
        if snippet_chars == 0 {
            continue;
        }
        let entry = if clipped {
            format!("{snippet}\n... [truncated for compaction budget]")
        } else {
            snippet
        };
        kept_paths.insert(path.to_string());
        kept.push(entry);
        remaining = remaining.saturating_sub(snippet_chars);
        if kept.len() >= 2 || remaining < 400 {
            break;
        }
    }

    kept.reverse();
    kept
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
    _openai_tools: &[Value],
) {
    let system_msg = messages.first().cloned();

    let initial_trimmed = initial_user_prompt.trim();
    let kept_tail: Vec<AgentChatMessage> = if keep_recent_messages > 0 && messages.len() > 1 {
        messages[1..]
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(offset, m)| {
                if !((m.role == "user" || m.role == "assistant") && m.tool_calls.is_none()) {
                    return None;
                }
                let raw = m.content.as_deref()?;
                let cleaned = if m.role == "user" {
                    strip_trailing_system_notices(raw)
                } else {
                    raw.trim()
                };
                if cleaned.is_empty() || is_synthetic_context_message(cleaned) {
                    return None;
                }
                if offset == 0 && m.role == "user" && cleaned == initial_trimmed {
                    return None;
                }
                let mut cloned = m.clone();
                cloned.content = Some(cleaned.to_string());
                Some(cloned)
            })
            .take(keep_recent_messages.min(4))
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

    let recent_reads = extract_recent_unmodified_file_reads(
        messages,
        (before_tokens / 5).min(1_500).saturating_mul(4),
    );
    let recent_reads_section = if recent_reads.is_empty() {
        String::new()
    } else {
        format!(
            "\nRecent file reads preserved verbatim (still current):\n{}\n",
            recent_reads.join("\n\n")
        )
    };

    let mut rebuilt = Vec::with_capacity(kept_tail.len() + 3);
    if let Some(sys) = system_msg {
        rebuilt.push(sys);
    }
    rebuilt.push(AgentChatMessage::user(format!(
        "[Context Compacted]\nOriginal task:\n{initial_user_prompt}\n{files_section}{jobs_section}{same_turn_section}{recent_reads_section}\nWorking summary from previous turns:\n{summary}\n\nContinue the task from this compacted state."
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

    *messages = rebuilt;
}

/// Trims oldest middle messages before a final wrap-up turn so the model always has headroom
/// to generate a complete wrap-up summary without overflowing `context_length`.
pub(super) fn trim_messages_for_wrap_up(
    messages: &mut Vec<AgentChatMessage>,
    initial_user_prompt: &str,
    target_max_tokens: usize,
) {
    let header_text = format!(
        "[Earlier turns were trimmed to reserve space for your final wrap-up summary.]\nOriginal task:\n{initial_user_prompt}"
    );
    trim_messages_with_header(messages, header_text, target_max_tokens);
}

/// Emergency mechanical compaction used when a `compact_context` call is truncated by the context
/// limit or `llama-server` rejects a prompt with `exceed_context_size_error`. Preserves modified
/// files, running background jobs, and the most recent turns that fit inside `target_max_tokens`.
pub(super) fn trim_messages_for_context_recovery(
    messages: &mut Vec<AgentChatMessage>,
    initial_user_prompt: &str,
    modified_files: &[String],
    running_jobs: &[String],
    target_max_tokens: usize,
    reason: &str,
) {
    let files_section = if modified_files.is_empty() {
        String::new()
    } else {
        format!("\nModified files so far: {}", modified_files.join(", "))
    };
    let jobs_section = if running_jobs.is_empty() {
        String::new()
    } else {
        format!("\nActive background jobs: {}", running_jobs.join(", "))
    };
    let header_text = format!(
        "[Context Automatically Compacted]\n{reason}\nOriginal task:\n{initial_user_prompt}{files_section}{jobs_section}\nEarlier turns and large tool outputs were trimmed to free context space. Continue from this state (call `read_file` with targeted `start_line`/`end_line` if you need to re-check earlier files)."
    );
    trim_messages_with_header(messages, header_text, target_max_tokens);
}

fn trim_messages_with_header(
    messages: &mut Vec<AgentChatMessage>,
    header_text: String,
    target_max_tokens: usize,
) {
    if estimate_messages_tokens(messages, &[]) <= target_max_tokens || messages.len() <= 2 {
        return;
    }

    let system_msg = messages[0].clone();
    let mut kept_tail: Vec<AgentChatMessage> = Vec::new();
    let header_msg = AgentChatMessage::user(header_text);
    let base_tokens = estimate_messages_tokens(&[system_msg.clone(), header_msg.clone()], &[]);
    let mut budget_remaining = target_max_tokens.saturating_sub(base_tokens);

    for msg in messages[1..].iter().rev() {
        if msg.tool_calls.is_none()
            && msg
                .content
                .as_deref()
                .map(is_synthetic_context_message)
                .unwrap_or(false)
        {
            continue;
        }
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
fn allocate_file_char_budgets(needs: &[usize], total_budget: usize) -> Vec<usize> {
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

/// Compacts Turn-0 inline `--- File: ... ---` attachment bodies inside `messages[1]` down to
/// compact metadata stubs while preserving the original task instructions (`base_user_prompt`),
/// freeing context space on small-window workers so later `read_file` pages fit cleanly.
/// Returns `true` if `user_msg` was compacted.
pub(crate) fn compact_subagent_turn0_attachments(
    user_msg: &mut AgentChatMessage,
    base_user_prompt: Option<&str>,
    attachment_summaries: &[String],
) -> bool {
    let Some(current) = user_msg.content.as_deref() else {
        return false;
    };
    if !current.contains("\n\n--- File: `") {
        return false;
    }
    let preserved_base = base_user_prompt
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            current
                .split_once("\n\n--- File: `")
                .map(|(head, _)| head.to_string())
                .unwrap_or_default()
        });
    let summary_list = if attachment_summaries.is_empty() {
        "attached target files".to_string()
    } else {
        attachment_summaries.join(", ")
    };
    let compacted = format!(
        "{preserved_base}\n\n[Turn-0 attached files compacted to free context for subsequent tool reads: {summary_list}. Call `read_file` with `start_line`/`end_line` if you need to re-inspect any earlier section.]"
    );
    if compacted.chars().count() >= current.chars().count() {
        return false;
    }
    user_msg.content = Some(compacted);
    true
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
    if trimmed.starts_with("Mesh Skill Available:") {
        "mesh_skill".to_string()
    } else if trimmed.starts_with("Workspace Memories (")
        || trimmed.starts_with("Workspace Memory Notes:")
    {
        "workspace_memories".to_string()
    } else if trimmed.starts_with("Live Mesh Fleet:") {
        "live_mesh".to_string()
    } else if trimmed.starts_with("### Active Skill: ") {
        trimmed.lines().next().unwrap_or(trimmed).trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_turn_context_section_header(line: &str) -> bool {
    line.starts_with("Mesh Skill Available:")
        || line.starts_with("Workspace Memories (")
        || line.starts_with("Workspace Memory Notes:")
        || line.starts_with("Live Mesh Fleet:")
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
