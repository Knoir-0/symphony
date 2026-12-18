use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::Value;
use symphony_inference::AgentChatMessage;

const ARCHIVE_MAX_ENTRIES: usize = 64;
const ARCHIVE_MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;
const COMPACT_MIN_TOOL_OUTPUT_CHARS: usize = 500;

/// Single archived tool output retained in-memory for the duration of an agent loop run so
/// compacted outputs can be paged back in on demand via `recall_context`.
#[derive(Debug, Clone)]
pub(super) struct ArchivedToolOutput {
    pub ref_id: String,
    pub tool_name: String,
    pub label: String,
    pub content: String,
    pub line_count: usize,
    pub char_count: usize,
}

/// Bounded, run-scoped in-memory archive of compacted tool outputs.
#[derive(Debug, Default)]
pub(super) struct CompactedOutputArchive {
    next_seq: usize,
    total_bytes: usize,
    entries: VecDeque<ArchivedToolOutput>,
}

impl CompactedOutputArchive {
    pub(super) fn store(&mut self, tool_name: &str, label: &str, content: &str) -> String {
        self.next_seq = self.next_seq.saturating_add(1);
        let ref_id = format!("o{}", self.next_seq);
        let line_count = content.lines().count().max(1);
        let char_count = content.chars().count();
        self.total_bytes = self.total_bytes.saturating_add(content.len());
        self.entries.push_back(ArchivedToolOutput {
            ref_id: ref_id.clone(),
            tool_name: tool_name.to_string(),
            label: label.to_string(),
            content: content.to_string(),
            line_count,
            char_count,
        });
        while self.entries.len() > ARCHIVE_MAX_ENTRIES
            || (self.total_bytes > ARCHIVE_MAX_TOTAL_BYTES && self.entries.len() > 1)
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.content.len());
            } else {
                break;
            }
        }
        ref_id
    }

    pub(super) fn list_summary(&self) -> String {
        if self.entries.is_empty() {
            return "No compacted tool outputs are currently archived in this session.".to_string();
        }
        let mut out = String::from("Archived compacted tool outputs in this session:\n");
        for entry in &self.entries {
            out.push_str(&format!(
                "- {}: {} ({}) — {} lines, {} chars\n",
                entry.ref_id, entry.tool_name, entry.label, entry.line_count, entry.char_count
            ));
        }
        out.trim_end().to_string()
    }

    pub(super) fn recall(
        &self,
        ref_id: Option<&str>,
        query: Option<&str>,
        start_line: Option<usize>,
        end_line: Option<usize>,
        context_length: Option<u32>,
    ) -> Result<String, String> {
        let Some(id) = ref_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(self.list_summary());
        };
        let Some(entry) = self.entries.iter().find(|e| e.ref_id == id) else {
            return Err(format!(
                "Archived ref '{id}' was not found.\n{}",
                self.list_summary()
            ));
        };

        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            let needle = q.to_ascii_lowercase();
            let mut matches = Vec::new();
            for (idx, line) in entry.content.lines().enumerate() {
                if line.to_ascii_lowercase().contains(&needle) {
                    matches.push(format!("{:>5} | {}", idx + 1, line));
                }
            }
            if matches.is_empty() {
                return Ok(format!(
                    "Archive {} ({}: {}, {} lines): no lines matched query {:?}.",
                    entry.ref_id, entry.tool_name, entry.label, entry.line_count, q
                ));
            }
            let body = format!(
                "Archive {} ({}: {}, {} matching line(s) for {:?} out of {} total):\n{}",
                entry.ref_id,
                entry.tool_name,
                entry.label,
                matches.len(),
                q,
                entry.line_count,
                matches.join("\n")
            );
            return Ok(cap_tool_output_for_context_named(
                "recall_context",
                true,
                &body,
                context_length,
            ));
        }

        let start = start_line.unwrap_or(1).max(1);
        if start > entry.line_count {
            return Ok(format!(
                "Archive {} ({}: {}) has {} line(s); requested start_line={start} is past EOF.",
                entry.ref_id, entry.tool_name, entry.label, entry.line_count
            ));
        }
        let default_span = 200usize;
        let requested_end = end_line
            .unwrap_or_else(|| start.saturating_add(default_span.saturating_sub(1)))
            .max(start)
            .min(entry.line_count);
        let mut lines = Vec::with_capacity(requested_end.saturating_sub(start) + 1);
        for (idx, line) in entry
            .content
            .lines()
            .enumerate()
            .skip(start.saturating_sub(1))
            .take(requested_end.saturating_sub(start) + 1)
        {
            lines.push(format!("{:>5} | {}", idx + 1, line));
        }
        let mut body = format!(
            "Archive {} ({}: {}) (lines {start}-{requested_end} of {}):\n{}",
            entry.ref_id,
            entry.tool_name,
            entry.label,
            entry.line_count,
            lines.join("\n")
        );
        if requested_end < entry.line_count {
            body.push_str(&format!(
                "\n...[more lines available; call `recall_context(ref_id=\"{}\", start_line={})` to continue]",
                entry.ref_id,
                requested_end.saturating_add(1)
            ));
        }
        Ok(cap_tool_output_for_context_named(
            "recall_context",
            true,
            &body,
            context_length,
        ))
    }
}

#[derive(Debug, Clone)]
struct ToolCallMeta {
    name: String,
    path: Option<String>,
    dedup_key: Option<String>,
    label: String,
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

    let path = str_arg("path").and_then(|p| normalize_rel_path(&p).or(Some(p)));

    let dedup_key = match name.as_str() {
        "run_tests" | "run_linter" => {
            let cmd = str_arg("command").unwrap_or_default();
            Some(format!("{name}:{cmd}"))
        }
        "grep_search" => {
            let q = str_arg("query").unwrap_or_default();
            let p = path.as_deref().unwrap_or("");
            Some(format!("grep_search:{q}|{p}"))
        }
        "list_dir" => {
            let p = path.as_deref().unwrap_or(".");
            Some(format!("list_dir:{p}"))
        }
        "find_files" => {
            let pat = str_arg("pattern").unwrap_or_default();
            let p = path.as_deref().unwrap_or(".");
            Some(format!("find_files:{pat}|{p}"))
        }
        _ => None,
    };

    let label = match name.as_str() {
        "read_file" | "edit_file" | "write_file" | "list_dir" => {
            path.clone().unwrap_or_else(|| name.clone())
        }
        "grep_search" => match (str_arg("query"), path.as_deref()) {
            (Some(q), Some(p)) => format!("query={q:?} in {p}"),
            (Some(q), None) => format!("query={q:?}"),
            _ => name.clone(),
        },
        "find_files" => str_arg("pattern")
            .map(|pat| format!("pattern={pat:?}"))
            .unwrap_or_else(|| name.clone()),
        "run_shell" | "run_tests" | "run_linter" => str_arg("command")
            .map(|c| build_tool_output_preview(&c, 60))
            .unwrap_or_else(|| name.clone()),
        _ => path.clone().unwrap_or_else(|| name.clone()),
    };

    Some((
        id,
        ToolCallMeta {
            name,
            path,
            dedup_key,
            label,
        },
    ))
}

fn index_tool_calls(messages: &[AgentChatMessage]) -> HashMap<String, ToolCallMeta> {
    let mut map = HashMap::new();
    for msg in messages {
        if msg.role != "assistant" {
            continue;
        }
        if let Some(ref calls) = msg.tool_calls {
            for tc in calls {
                if let Some((id, meta)) = parse_tool_call_meta(tc) {
                    map.insert(id, meta);
                }
            }
        }
    }
    map
}

fn read_file_path_from_content(content: &str) -> Option<String> {
    let first_line = content.lines().next()?;
    let rest = first_line.strip_prefix("File: ")?;
    let raw_path = rest
        .split_once(" (lines ")
        .map(|(p, _)| p)
        .unwrap_or(rest)
        .trim();
    normalize_rel_path(raw_path).or_else(|| (!raw_path.is_empty()).then(|| raw_path.to_string()))
}

fn build_tool_stub(
    content: &str,
    meta: Option<&ToolCallMeta>,
    superseded_reason: Option<&str>,
    ctx_len: u32,
    archive: Option<&mut CompactedOutputArchive>,
) -> String {
    let tool_name = meta.map(|m| m.name.as_str()).unwrap_or("tool");
    let label = meta
        .map(|m| m.label.as_str())
        .or_else(|| {
            content
                .lines()
                .next()
                .and_then(|l| l.strip_prefix("File: "))
        })
        .unwrap_or("output");
    let line_count = content.lines().count().max(1);
    let char_count = content.chars().count();

    let archive_suffix = if let Some(arch) = archive {
        let ref_id = arch.store(tool_name, label, content);
        format!(
            "; archived as ref=\"{ref_id}\" ({line_count} lines, {char_count} chars) — call `recall_context(ref_id=\"{ref_id}\")` to inspect"
        )
    } else {
        String::new()
    };

    let reason_tag = match superseded_reason {
        Some(reason) => format!("{reason}; compacted to free {ctx_len}-token context"),
        None => format!("compacted to free {ctx_len}-token context"),
    };

    if let Some((first_line, rest)) = content.split_once('\n') {
        if first_line.starts_with("File: ") {
            let (preview, _) = clip_chars_at_line_boundary(rest, 220);
            return format!(
                "{first_line}\n{preview}\n...[earlier file read {reason_tag}; call `read_file` with `start_line`/`end_line` if you need to re-inspect{archive_suffix}]"
            );
        }
    }
    let (preview, _) = clip_chars_at_line_boundary(content, 360);
    format!("{preview}\n...[earlier tool output {reason_tag}{archive_suffix}]")
}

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
pub(super) const COMPACTION_CURVE_EXPONENT: f64 = 0.36;
const COMPACTION_CURVE_BASE_RATIO: f64 = 0.78;
const COMPACTION_CURVE_TARGET_FRACTION: f64 = 0.65;
const LOCAL_MECHANICAL_TRIGGER_RATIO: f64 = 0.68;
const LOCAL_MECHANICAL_TARGET_RATIO: f64 = 0.50;
const LOCAL_WARN_RATIO: f64 = 0.65;

/// Computes the mechanical compaction trigger threshold (in tokens) for a model with
/// `ctx_len` context tokens.
///
/// - For `ctx_len <= 16_384`: `0.68 * ctx_len` (leaner small-context local/mobile budget).
/// - For `ctx_len > 16_384`: `0.78 * 16_384 * (ctx_len / 16_384)^0.36`, strictly increasing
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
/// Leaving hysteresis (`~65%` of trigger for large windows, `50%` vs `68%` of `ctx_len` for `<= 16K`)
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
enum ToolArgCompactMode {
    /// Compacts only `edit_file.old_string` (and `edits[].old_string`), which is dead text once
    /// the edit succeeds, while keeping `new_string` and `write_file.content` verbatim.
    OldStringsOnly,
    /// Compacts all large `write_file.content` and `edit_file.{old_string,new_string}` payloads.
    AllWritePayloads,
}

/// Compacts large `edit_file` / `write_file` argument payloads in a single OpenAI-format
/// tool-call object while preserving `id`, `name`, `path`, and any provider metadata such as
/// Gemini `thought_signature`.
fn compact_tool_call_arguments(tc: &mut Value, mode: ToolArgCompactMode) -> bool {
    let Some(func) = tc.get_mut("function").and_then(Value::as_object_mut) else {
        return false;
    };
    let Some(name) = func.get("name").and_then(Value::as_str) else {
        return false;
    };
    match (mode, name) {
        (ToolArgCompactMode::OldStringsOnly, "edit_file")
        | (ToolArgCompactMode::AllWritePayloads, "edit_file" | "write_file") => {}
        _ => return false,
    }
    let Some(raw_args) = func.get("arguments").and_then(Value::as_str) else {
        return false;
    };
    let raw_len = raw_args.chars().count();
    if raw_len <= 200 {
        return false;
    }
    let Ok(mut args_map) = serde_json::from_str::<serde_json::Map<String, Value>>(raw_args) else {
        return false;
    };

    let path = args_map
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("file")
        .to_string();
    let mut changed = false;

    let stub_field = |map: &mut serde_json::Map<String, Value>, key: &str, verb: &str| -> bool {
        if let Some(s) = map.get(key).and_then(Value::as_str) {
            let n = s.chars().count();
            if n > 200 && !s.contains("[compacted:") {
                map.insert(
                    key.to_string(),
                    Value::String(format!("[compacted: {n} chars {verb} {path}]")),
                );
                return true;
            }
        }
        false
    };

    match name {
        "write_file" => {
            if mode == ToolArgCompactMode::AllWritePayloads {
                changed |= stub_field(&mut args_map, "content", "written to");
            }
        }
        "edit_file" => {
            changed |= stub_field(&mut args_map, "old_string", "matched in");
            if mode == ToolArgCompactMode::AllWritePayloads {
                changed |= stub_field(&mut args_map, "new_string", "written to");
            }
            if let Some(edits) = args_map.get_mut("edits").and_then(Value::as_array_mut) {
                for item in edits.iter_mut() {
                    if let Some(obj) = item.as_object_mut() {
                        changed |= stub_field(obj, "old_string", "matched in");
                        if mode == ToolArgCompactMode::AllWritePayloads {
                            changed |= stub_field(obj, "new_string", "written to");
                        }
                    }
                }
            }
        }
        _ => {}
    }

    if !changed {
        return false;
    }
    let Ok(new_args) = serde_json::to_string(&Value::Object(args_map)) else {
        return false;
    };
    if new_args.chars().count() < raw_len {
        func.insert("arguments".to_string(), Value::String(new_args));
        true
    } else {
        false
    }
}

/// Cache-safe append-boundary pre-compaction for the current turn's assistant tool calls.
///
/// Called immediately after tool execution finishes and **before** the next LLM turn is sent,
/// so the compacted assistant message is cached in its final form without invalidating any
/// previously cached prompt prefix.
///
/// Only compacts `edit_file.old_string` (including `edits[].old_string`) for tool calls whose
/// execution succeeded; failed calls, `edit_file.new_string`, and `write_file.content` are
/// preserved verbatim so the model can still inspect failures or adjust what it just wrote.
pub(crate) fn precompact_succeeded_tool_call_arguments(
    msg: &mut AgentChatMessage,
    succeeded_call_ids: &HashSet<String>,
) -> usize {
    if msg.role != "assistant" || succeeded_call_ids.is_empty() {
        return 0;
    }
    let Some(ref mut calls) = msg.tool_calls else {
        return 0;
    };
    let mut compacted = 0usize;
    for tc in calls.iter_mut() {
        let Some(call_id) = tc.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !succeeded_call_ids.contains(call_id) {
            continue;
        }
        if compact_tool_call_arguments(tc, ToolArgCompactMode::OldStringsOnly) {
            compacted += 1;
        }
    }
    compacted
}

/// Mechanically compacts large `role == "tool"` outputs and `edit_file` / `write_file` assistant
/// tool-call arguments down to compact stubs so long multi-turn runs free context space without
/// waiting on an LLM `compact_context` turn.
///
/// Uses a three-pass supersession- and write-aware strategy:
/// - **Pass 1 (provably superseded items first):** compacts remaining `edit_file.old_string`
///   payloads, `write_file.content` / `edit_file.new_string` payloads superseded by a later write
///   to the same file, `read_file` outputs invalidated by a later edit/write or covering read of
///   the same file, and earlier duplicate repeatable checks/searches (`run_tests`, `run_linter`,
///   `grep_search`, `list_dir`, `find_files`).
/// - **Pass 2 (oldest-first read/tool fallback):** if still above `target_tokens`, stubs
///   remaining large `role == "tool"` outputs oldest-first while preserving un-superseded writes.
/// - **Pass 3 (last-resort write fallback):** if still above `target_tokens`, compacts remaining
///   un-superseded `write_file.content` / `edit_file.new_string` payloads oldest-first.
///
/// When `archive` is `Some`, compacted tool outputs are stored in the run-scoped archive and the
/// stub includes a `recall_context(ref_id=...)` pointer.
/// When `include_latest` is `false`, tool calls and results belonging to the most recent
/// assistant tool-call turn are preserved verbatim so the model can still act on its fresh reads.
/// Returns the number of distinct tool messages / tool-call argument payloads compacted.
pub(super) fn compact_older_tool_outputs(
    messages: &mut [AgentChatMessage],
    target_tokens: usize,
    token_scale: f64,
    openai_tools: &[Value],
    ctx_len: u32,
    include_latest: bool,
    mut archive: Option<&mut CompactedOutputArchive>,
) -> usize {
    if calibrated_messages_tokens(messages, openai_tools, token_scale) <= target_tokens {
        return 0;
    }

    let cutoff_idx = if include_latest {
        messages.len()
    } else {
        messages
            .iter()
            .rposition(|m| {
                m.role == "assistant"
                    && m.tool_calls
                        .as_ref()
                        .map(|c| !c.is_empty())
                        .unwrap_or(false)
            })
            .unwrap_or(0)
    };

    // Index tool-call metadata across the entire transcript (including the latest turn) so
    // recent edits/reads/checks accurately mark older turns as superseded.
    let call_meta = index_tool_calls(messages);
    let mut last_write_idx: HashMap<String, usize> = HashMap::new();
    let mut last_dedup_idx: HashMap<String, usize> = HashMap::new();
    let mut read_ranges_by_path: HashMap<String, Vec<(usize, usize, usize)>> = HashMap::new();

    for (idx, msg) in messages.iter().enumerate().skip(1) {
        if msg.role == "assistant" {
            if let Some(ref calls) = msg.tool_calls {
                for tc in calls {
                    if let Some((_, meta)) = parse_tool_call_meta(tc) {
                        if matches!(meta.name.as_str(), "edit_file" | "write_file") {
                            if let Some(path) = meta.path {
                                last_write_idx.insert(path, idx);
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
        let meta = msg.tool_call_id.as_deref().and_then(|id| call_meta.get(id));
        if let Some(m) = meta {
            if let Some(ref key) = m.dedup_key {
                last_dedup_idx.insert(key.clone(), idx);
            }
        }
        let is_read_file = meta.map(|m| m.name == "read_file").unwrap_or(false)
            || msg
                .content
                .as_deref()
                .map(|c| c.starts_with("File: "))
                .unwrap_or(false);
        if is_read_file {
            if let Some(ref content) = msg.content {
                let path = meta
                    .and_then(|m| m.path.clone())
                    .or_else(|| read_file_path_from_content(content));
                if let (Some(path), Some((start, end, _))) =
                    (path, parse_read_file_delivered_range(content))
                {
                    read_ranges_by_path
                        .entry(path)
                        .or_default()
                        .push((idx, start, end));
                }
            }
        }
    }

    let superseded_reason_for = |idx: usize, msg: &AgentChatMessage| -> Option<String> {
        let meta = msg.tool_call_id.as_deref().and_then(|id| call_meta.get(id));
        if let Some(m) = meta {
            if let Some(ref key) = m.dedup_key {
                if last_dedup_idx.get(key).copied().unwrap_or(0) > idx {
                    return Some(format!("superseded by later `{}` call", m.name));
                }
            }
        }
        let is_read_file = meta.map(|m| m.name == "read_file").unwrap_or(false)
            || msg
                .content
                .as_deref()
                .map(|c| c.starts_with("File: "))
                .unwrap_or(false);
        if is_read_file {
            if let Some(ref content) = msg.content {
                let path = meta
                    .and_then(|m| m.path.clone())
                    .or_else(|| read_file_path_from_content(content));
                if let Some(path) = path {
                    if last_write_idx.get(&path).copied().unwrap_or(0) > idx {
                        return Some(format!("superseded by later edit to `{path}`"));
                    }
                    if let Some((start, end, _)) = parse_read_file_delivered_range(content) {
                        if let Some(ranges) = read_ranges_by_path.get(&path) {
                            if ranges.iter().any(|&(later_idx, s2, e2)| {
                                later_idx > idx && s2 <= start && e2 >= end
                            }) {
                                return Some(format!("superseded by later read of `{path}`"));
                            }
                        }
                    }
                }
            }
        }
        None
    };

    let mut compacted_count = 0usize;
    let mut compacted_calls: HashSet<(usize, usize)> = HashSet::new();

    // Pass 1: evict remaining edit_file.old_string, superseded write/edit payloads, and provably
    // stale tool outputs first.
    for idx in 1..cutoff_idx {
        if messages[idx].role == "assistant" {
            let mut any_arg_compacted = false;
            if let Some(ref mut calls) = messages[idx].tool_calls {
                for (tc_idx, tc) in calls.iter_mut().enumerate() {
                    let write_superseded = parse_tool_call_meta(tc).is_some_and(|(_, meta)| {
                        matches!(meta.name.as_str(), "edit_file" | "write_file")
                            && meta
                                .path
                                .as_deref()
                                .is_some_and(|p| last_write_idx.get(p).copied().unwrap_or(0) > idx)
                    });
                    let mode = if write_superseded {
                        ToolArgCompactMode::AllWritePayloads
                    } else {
                        ToolArgCompactMode::OldStringsOnly
                    };
                    if compact_tool_call_arguments(tc, mode) {
                        if compacted_calls.insert((idx, tc_idx)) {
                            compacted_count += 1;
                        }
                        any_arg_compacted = true;
                    }
                }
            }
            if any_arg_compacted
                && calibrated_messages_tokens(messages, openai_tools, token_scale) <= target_tokens
            {
                return compacted_count;
            }
            continue;
        }
        if messages[idx].role != "tool" {
            continue;
        }
        let Some(content) = messages[idx].content.clone() else {
            continue;
        };
        if content.chars().count() <= COMPACT_MIN_TOOL_OUTPUT_CHARS
            || content.contains("compacted to free")
        {
            continue;
        }
        let Some(reason) = superseded_reason_for(idx, &messages[idx]) else {
            continue;
        };
        let meta = messages[idx]
            .tool_call_id
            .as_deref()
            .and_then(|id| call_meta.get(id));
        let stub = build_tool_stub(
            &content,
            meta,
            Some(&reason),
            ctx_len,
            archive.as_deref_mut(),
        );
        if stub.chars().count() < content.chars().count() {
            messages[idx].content = Some(stub);
            compacted_count += 1;
            if calibrated_messages_tokens(messages, openai_tools, token_scale) <= target_tokens {
                return compacted_count;
            }
        }
    }

    // Pass 2: oldest-first fallback for remaining large tool outputs if still above target.
    for idx in 1..cutoff_idx {
        if messages[idx].role != "tool" {
            continue;
        }
        let Some(content) = messages[idx].content.clone() else {
            continue;
        };
        if content.chars().count() <= COMPACT_MIN_TOOL_OUTPUT_CHARS
            || content.contains("compacted to free")
        {
            continue;
        }
        let meta = messages[idx]
            .tool_call_id
            .as_deref()
            .and_then(|id| call_meta.get(id));
        let stub = build_tool_stub(&content, meta, None, ctx_len, archive.as_deref_mut());
        if stub.chars().count() < content.chars().count() {
            messages[idx].content = Some(stub);
            compacted_count += 1;
            if calibrated_messages_tokens(messages, openai_tools, token_scale) <= target_tokens {
                return compacted_count;
            }
        }
    }

    // Pass 3: last-resort fallback for un-superseded write_file.content / edit_file.new_string
    // payloads if evicting older tool outputs still did not reach target_tokens.
    for idx in 1..cutoff_idx {
        if messages[idx].role != "assistant" {
            continue;
        }
        let mut any_arg_compacted = false;
        if let Some(ref mut calls) = messages[idx].tool_calls {
            for (tc_idx, tc) in calls.iter_mut().enumerate() {
                if compact_tool_call_arguments(tc, ToolArgCompactMode::AllWritePayloads) {
                    if compacted_calls.insert((idx, tc_idx)) {
                        compacted_count += 1;
                    }
                    any_arg_compacted = true;
                }
            }
        }
        if any_arg_compacted
            && calibrated_messages_tokens(messages, openai_tools, token_scale) <= target_tokens
        {
            break;
        }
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

    let prefer_tail = !success
        || matches!(tool_name, "run_shell" | "run_tests" | "run_linter")
        || text.starts_with("ERROR: ");
    if prefer_tail {
        return symphony_exec::truncate_head_tail(text, max_chars, 20);
    }

    let (clipped, _) = clip_chars_at_line_boundary(text, max_chars);
    if tool_name == "read_file" {
        if let Some((_, delivered_end, total)) = parse_read_file_delivered_range(&clipped) {
            if delivered_end < total {
                let next_start = delivered_end.saturating_add(1);
                return format!(
                    "{clipped}\n...[truncated at line {delivered_end} of {total} to fit {ctx_len}-token context window; call `read_file` with `start_line={next_start}` to continue]..."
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

fn archive_tool_outputs_in_slice(
    messages: &[AgentChatMessage],
    call_meta: &HashMap<String, ToolCallMeta>,
    archive: &mut CompactedOutputArchive,
) -> Vec<String> {
    let mut archived_labels = Vec::new();
    for msg in messages {
        if msg.role != "tool" {
            continue;
        }
        let Some(ref content) = msg.content else {
            continue;
        };
        if content.chars().count() <= COMPACT_MIN_TOOL_OUTPUT_CHARS
            || content.contains("compacted to free")
            || content.contains("archived as ref=")
        {
            continue;
        }
        let meta = msg.tool_call_id.as_deref().and_then(|id| call_meta.get(id));
        let tool_name = meta.map(|m| m.name.as_str()).unwrap_or("tool");
        let label = meta
            .map(|m| m.label.as_str())
            .or_else(|| {
                content
                    .lines()
                    .next()
                    .and_then(|l| l.strip_prefix("File: "))
            })
            .unwrap_or("output");
        let ref_id = archive.store(tool_name, label, content);
        archived_labels.push(format!("{ref_id} ({tool_name}: {label})"));
    }
    archived_labels
}

fn format_archived_refs_section(archived_labels: &[String], has_any_archived: bool) -> String {
    if !archived_labels.is_empty() {
        let preview = if archived_labels.len() > 8 {
            let tail = &archived_labels[archived_labels.len() - 8..];
            format!(
                "{}, … ({} total; call `recall_context()` to list all)",
                tail.join(", "),
                archived_labels.len()
            )
        } else {
            archived_labels.join(", ")
        };
        format!("\nArchived tool outputs available via `recall_context(ref_id=...)`: {preview}\n")
    } else if has_any_archived {
        "\nEarlier compacted tool outputs remain archived; call `recall_context()` to list or inspect them.\n".to_string()
    } else {
        String::new()
    }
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
    working_memories: &[String],
    before_tokens: usize,
    openai_tools: &[Value],
    archive: Option<&mut CompactedOutputArchive>,
) {
    let system_msg = messages.first().cloned();

    let archived_section = if let Some(arch) = archive {
        let call_meta = index_tool_calls(messages);
        let newly_archived = if messages.len() > 1 {
            archive_tool_outputs_in_slice(&messages[1..], &call_meta, arch)
        } else {
            Vec::new()
        };
        format_archived_refs_section(&newly_archived, !arch.entries.is_empty())
    } else {
        String::new()
    };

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
    let working_memory_section = if working_memories.is_empty() {
        String::new()
    } else {
        format!(
            "\nConversation working memory notes:\n{}\n",
            working_memories.join("\n")
        )
    };

    let mut rebuilt = Vec::with_capacity(kept_tail.len() + 3);
    if let Some(sys) = system_msg {
        rebuilt.push(sys);
    }
    let compact_idx = rebuilt.len();
    rebuilt.push(AgentChatMessage::user(format!(
        "[Context Compacted]\nOriginal task:\n{initial_user_prompt}\n{files_section}{jobs_section}{same_turn_section}{working_memory_section}{archived_section}\nWorking summary from previous turns:\n{summary}\n\nContinue the task from this compacted state."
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
    archive: Option<&mut CompactedOutputArchive>,
) {
    let archived_section = if let Some(arch) = archive {
        let call_meta = index_tool_calls(messages);
        let newly_archived = if messages.len() > 1 {
            archive_tool_outputs_in_slice(&messages[1..], &call_meta, arch)
        } else {
            Vec::new()
        };
        format_archived_refs_section(&newly_archived, !arch.entries.is_empty())
    } else {
        String::new()
    };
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
        "[Context Automatically Compacted]\n{reason}\nOriginal task:\n{initial_user_prompt}{files_section}{jobs_section}{archived_section}\nEarlier turns and large tool outputs were trimmed to free context space. Continue from this state (call `read_file` with targeted `start_line`/`end_line` or `recall_context` if you need to re-check earlier outputs)."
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
    for (file, (need, budget)) in attached_files
        .iter()
        .zip(needs.into_iter().zip(budgets.into_iter()))
    {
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
pub(crate) fn strip_think_blocks(raw: &str) -> String {
    let (cleaned, fallback) = split_think_blocks(raw);
    if !cleaned.is_empty() {
        return cleaned;
    }
    if !fallback.is_empty() {
        return format!("[Incomplete reasoning — no final answer emitted]\n{fallback}");
    }
    String::new()
}

/// Strips `<think>...</think>` and `<|channel>thought...<channel|>` reasoning blocks from
/// assistant messages retained in multi-turn LLM `messages` history. Unlike [`strip_think_blocks`],
/// returns `None` when the turn only contained chain-of-thought so huge prior reasoning blocks
/// are never re-fed into subsequent prompts.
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
