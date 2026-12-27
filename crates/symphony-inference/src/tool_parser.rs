use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

static NEXT_XML_CALL_ID: AtomicU64 = AtomicU64::new(1);

/// Reserved argument key attached when streamed tool-call JSON was truncated, looped, or
/// failed to parse so the agent loop can return an explicit parse error instead of silently
/// invoking the tool with empty `{}` arguments.
pub const MALFORMED_TOOL_ARGS_ERROR_KEY: &str = "__symphony_args_error";

/// A single structured tool call requested by an LLM (either via native OpenAI `tool_calls`
/// or via XML `<tool_call>` fallback for 3B–8B local GGUFs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    /// Opaque provider reasoning signature (e.g. Gemini `thoughtSignature`) that must be
    /// echoed back on subsequent turns for thinking models that enforce signed tool calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

impl ToolCallRequest {
    /// Returns the argument parse/guard error if this tool call had malformed or runaway JSON.
    pub fn malformed_args_error(&self) -> Option<&str> {
        self.arguments
            .get(MALFORMED_TOOL_ARGS_ERROR_KEY)
            .and_then(Value::as_str)
    }
}

/// OpenAI-compatible image URL payload (`data:<mime>;base64,...`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageUrlPart {
    pub url: String,
}

/// OpenAI-compatible input audio payload for `llama-server --mmproj` audio-capable models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputAudioPart {
    pub data: String,
    pub format: String,
}

/// Single part inside a multimodal OpenAI chat message `content` array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text { text: String },
    ImageUrl { image_url: ImageUrlPart },
    InputAudio { input_audio: InputAudioPart },
}

/// Chat message content that serializes as a plain JSON string for text-only turns
/// (100% backwards-compatible) or an OpenAI-compatible content-parts array for multimodal turns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

impl Default for MessageContent {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl From<String> for MessageContent {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&str> for MessageContent {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

impl MessageContent {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Text(s) => s.is_empty(),
            Self::Parts(parts) => parts.is_empty(),
        }
    }

    pub fn has_image(&self) -> bool {
        match self {
            Self::Text(_) => false,
            Self::Parts(parts) => parts
                .iter()
                .any(|p| matches!(p, ContentPart::ImageUrl { .. })),
        }
    }

    pub fn has_audio(&self) -> bool {
        match self {
            Self::Text(_) => false,
            Self::Parts(parts) => parts
                .iter()
                .any(|p| matches!(p, ContentPart::InputAudio { .. })),
        }
    }

    pub fn has_media(&self) -> bool {
        self.has_image() || self.has_audio()
    }

    /// Extracts all text parts joined by newlines (used for plain-text fallback / token estimation).
    pub fn as_text_lossy(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Parts(parts) => parts
                .iter()
                .filter_map(|p| match p {
                    ContentPart::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    /// Appends another text paragraph onto text content (used when merging consecutive assistant turns).
    pub fn push_text_paragraph(&mut self, addition: &str) {
        if addition.is_empty() {
            return;
        }
        match self {
            Self::Text(s) => {
                if !s.is_empty() {
                    s.push_str("\n\n");
                }
                s.push_str(addition);
            }
            Self::Parts(parts) => {
                parts.push(ContentPart::Text {
                    text: addition.to_string(),
                });
            }
        }
    }
}

/// OpenAI-compatible multi-turn message supporting `system`, `user`, `assistant` (with `tool_calls`
/// and optional `reasoning_content`), and `tool` (with `tool_call_id`), plus optional multimodal
/// `content_parts` that serialize as OpenAI-compatible `"content": [...]` arrays when present.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentChatMessage {
    pub role: String,
    pub content: Option<String>,
    pub content_parts: Option<Vec<ContentPart>>,
    pub reasoning_content: Option<String>,
    pub tool_call_id: Option<String>,
    pub tool_calls: Option<Vec<Value>>,
}

#[derive(Serialize, Deserialize)]
struct AgentChatMessageWire {
    role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content: Option<MessageContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<Value>>,
}

impl Serialize for AgentChatMessage {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let content = match (&self.content_parts, &self.content) {
            (Some(parts), _) if !parts.is_empty() => Some(MessageContent::Parts(parts.clone())),
            (_, Some(text)) => Some(MessageContent::Text(text.clone())),
            _ => None,
        };
        let reasoning_content = self
            .reasoning_content
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        AgentChatMessageWire {
            role: self.role.clone(),
            content,
            reasoning_content,
            tool_call_id: self.tool_call_id.clone(),
            tool_calls: self.tool_calls.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AgentChatMessage {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = AgentChatMessageWire::deserialize(deserializer)?;
        let (content, content_parts) = match wire.content {
            Some(MessageContent::Text(s)) => (Some(s), None),
            Some(MessageContent::Parts(parts)) => {
                let text = MessageContent::Parts(parts.clone()).as_text_lossy();
                (Some(text), Some(parts))
            }
            None => (None, None),
        };
        Ok(Self {
            role: wire.role,
            content,
            content_parts,
            reasoning_content: wire.reasoning_content.filter(|s| !s.is_empty()),
            tool_call_id: wire.tool_call_id,
            tool_calls: wire.tool_calls,
        })
    }
}

impl AgentChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: Some(content.into()),
            content_parts: None,
            reasoning_content: None,
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: Some(content.into()),
            content_parts: None,
            reasoning_content: None,
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn user_with_content(content: MessageContent) -> Self {
        match content {
            MessageContent::Text(s) => Self::user(s),
            MessageContent::Parts(parts) => {
                let text = MessageContent::Parts(parts.clone()).as_text_lossy();
                Self {
                    role: "user".into(),
                    content: Some(text),
                    content_parts: Some(parts),
                    reasoning_content: None,
                    tool_call_id: None,
                    tool_calls: None,
                }
            }
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".into(),
            content: Some(content.into()),
            content_parts: None,
            reasoning_content: None,
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn assistant_with_reasoning(
        content: Option<String>,
        reasoning_content: Option<String>,
    ) -> Self {
        Self {
            role: "assistant".into(),
            content: content.filter(|s| !s.is_empty()),
            content_parts: None,
            reasoning_content: reasoning_content.filter(|s| !s.is_empty()),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn assistant_with_tool_calls(content: Option<String>, calls: &[ToolCallRequest]) -> Self {
        Self::assistant_with_tool_calls_and_reasoning(content, None, calls)
    }

    pub fn assistant_with_tool_calls_and_reasoning(
        content: Option<String>,
        reasoning_content: Option<String>,
        calls: &[ToolCallRequest],
    ) -> Self {
        let serialized_calls: Vec<Value> = calls
            .iter()
            .map(|c| {
                let args_str = if c.malformed_args_error().is_some() {
                    "{}".to_string()
                } else {
                    serde_json::to_string(&c.arguments).unwrap_or_else(|_| "{}".into())
                };
                let mut obj = serde_json::json!({
                    "id": c.id,
                    "type": "function",
                    "function": {
                        "name": c.name,
                        "arguments": args_str,
                    }
                });
                if let Some(sig) = c.thought_signature.as_deref().filter(|s| !s.is_empty()) {
                    obj["thought_signature"] = Value::String(sig.to_string());
                }
                obj
            })
            .collect();
        Self {
            role: "assistant".into(),
            content: content.filter(|s| !s.is_empty()),
            content_parts: None,
            reasoning_content: reasoning_content.filter(|s| !s.is_empty()),
            tool_call_id: None,
            tool_calls: Some(serialized_calls),
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, output: impl Into<String>) -> Self {
        Self {
            role: "tool".into(),
            content: Some(output.into()),
            content_parts: None,
            reasoning_content: None,
            tool_call_id: Some(tool_call_id.into()),
            tool_calls: None,
        }
    }

    pub fn to_message_content(&self) -> MessageContent {
        match (&self.content_parts, &self.content) {
            (Some(parts), _) if !parts.is_empty() => MessageContent::Parts(parts.clone()),
            (_, Some(text)) => MessageContent::Text(text.clone()),
            _ => MessageContent::Text(String::new()),
        }
    }
}

/// Finds the earliest valid XML `<tool_call>` / `<tool_call ...>` open tag (excluding Gemma 4's
/// `<tool_call|>` closing delimiter).
fn find_next_xml_open(text: &str) -> Option<usize> {
    let mut offset = 0usize;
    while let Some(rel) = text[offset..].find("<tool_call") {
        let idx = offset + rel;
        let after = &text[idx + 10..];
        if after.starts_with('>') || after.starts_with(|c: char| c.is_ascii_whitespace()) {
            return Some(idx);
        }
        offset = idx + 10;
    }
    None
}

const GEMMA4_TOOL_OPEN: &str = "<|tool_call>";
const GEMMA4_TOOL_CLOSE: &str = "<tool_call|>";
const GEMMA4_STR_DELIM: &str = "<|\"|>";

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextToolTagKind {
    Xml,
    Gemma4,
}

fn find_next_tool_open(text: &str) -> Option<(usize, TextToolTagKind)> {
    match (find_next_xml_open(text), text.find(GEMMA4_TOOL_OPEN)) {
        (Some(x), Some(g)) => {
            if x <= g {
                Some((x, TextToolTagKind::Xml))
            } else {
                Some((g, TextToolTagKind::Gemma4))
            }
        }
        (Some(x), None) => Some((x, TextToolTagKind::Xml)),
        (None, Some(g)) => Some((g, TextToolTagKind::Gemma4)),
        (None, None) => None,
    }
}

/// Parses a Gemma 4 native tool call body:
/// - `call:read_file{end_line:289,path:<|"|>games/2048/script.js<|"|>,start_line:132}`
/// - `call:default_api:read_file{...}`
/// - JSON fallback `{"name": "read_file", "arguments": {...}}`
fn parse_gemma4_tool_call_body(body: &str) -> Option<(String, Value)> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix("call:") {
        let rest = rest.trim_start();
        let (raw_name, raw_args) = match rest.find('{') {
            Some(brace_idx) => (rest[..brace_idx].trim(), rest[brace_idx..].trim()),
            None => (rest.trim(), "{}"),
        };
        let name = raw_name
            .rsplit(':')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let mut cur = raw_args;
        let args = parse_gemma4_value(&mut cur)
            .filter(Value::is_object)
            .or_else(|| serde_json::from_str::<Value>(raw_args).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        return Some((name.to_string(), args));
    }

    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(name) = val.get("name").and_then(Value::as_str) {
            let args = val
                .get("arguments")
                .or_else(|| val.get("args"))
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            let parsed_args = match args {
                Value::String(s) => {
                    serde_json::from_str::<Value>(&s).unwrap_or_else(|_| serde_json::json!({}))
                }
                other => other,
            };
            return Some((name.to_string(), parsed_args));
        }
    }

    None
}

fn parse_gemma4_value(cur: &mut &str) -> Option<Value> {
    *cur = cur.trim_start();
    if cur.is_empty() {
        return None;
    }

    if let Some(rest) = cur.strip_prefix(GEMMA4_STR_DELIM) {
        if let Some(end_idx) = rest.find(GEMMA4_STR_DELIM) {
            let s = rest[..end_idx].to_string();
            *cur = &rest[end_idx + GEMMA4_STR_DELIM.len()..];
            return Some(Value::String(s));
        }
        let s = rest.to_string();
        *cur = "";
        return Some(Value::String(s));
    }

    if cur.starts_with('"') {
        return parse_json_quoted_string(cur).map(Value::String);
    }

    if let Some(rest) = cur.strip_prefix('{') {
        *cur = rest;
        let mut map = serde_json::Map::new();
        loop {
            *cur = cur.trim_start();
            if let Some(after) = cur.strip_prefix('}') {
                *cur = after;
                break;
            }
            if cur.is_empty() {
                break;
            }
            let key = parse_gemma4_key(cur)?;
            *cur = cur.trim_start();
            let Some(after_sep) = cur.strip_prefix(':').or_else(|| cur.strip_prefix('=')) else {
                break;
            };
            *cur = after_sep;
            let val = parse_gemma4_value(cur)?;
            map.insert(key, val);
            *cur = cur.trim_start();
            if let Some(after_comma) = cur.strip_prefix(',') {
                *cur = after_comma;
            } else if let Some(after_close) = cur.strip_prefix('}') {
                *cur = after_close;
                break;
            } else {
                break;
            }
        }
        return Some(Value::Object(map));
    }

    if let Some(rest) = cur.strip_prefix('[') {
        *cur = rest;
        let mut arr = Vec::new();
        loop {
            *cur = cur.trim_start();
            if let Some(after) = cur.strip_prefix(']') {
                *cur = after;
                break;
            }
            if cur.is_empty() {
                break;
            }
            let val = parse_gemma4_value(cur)?;
            arr.push(val);
            *cur = cur.trim_start();
            if let Some(after_comma) = cur.strip_prefix(',') {
                *cur = after_comma;
            } else if let Some(after_close) = cur.strip_prefix(']') {
                *cur = after_close;
                break;
            } else {
                break;
            }
        }
        return Some(Value::Array(arr));
    }

    let end = cur
        .find(|c: char| matches!(c, ',' | '}' | ']') || c.is_ascii_whitespace())
        .unwrap_or(cur.len());
    if end == 0 {
        return None;
    }
    let token = &cur[..end];
    *cur = &cur[end..];
    match token {
        "true" => Some(Value::Bool(true)),
        "false" => Some(Value::Bool(false)),
        "null" => Some(Value::Null),
        _ => {
            if let Ok(i) = token.parse::<i64>() {
                Some(Value::Number(i.into()))
            } else if let Ok(f) = token.parse::<f64>() {
                serde_json::Number::from_f64(f)
                    .map(Value::Number)
                    .or_else(|| Some(Value::String(token.to_string())))
            } else {
                Some(Value::String(token.to_string()))
            }
        }
    }
}

fn parse_gemma4_key(cur: &mut &str) -> Option<String> {
    *cur = cur.trim_start();
    if let Some(rest) = cur.strip_prefix(GEMMA4_STR_DELIM) {
        if let Some(end_idx) = rest.find(GEMMA4_STR_DELIM) {
            let key = rest[..end_idx].to_string();
            *cur = &rest[end_idx + GEMMA4_STR_DELIM.len()..];
            return Some(key);
        }
        return None;
    }
    if cur.starts_with('"') {
        return parse_json_quoted_string(cur);
    }
    let end = cur.find(|c: char| matches!(c, ':' | '=' | '}') || c.is_ascii_whitespace())?;
    if end == 0 {
        return None;
    }
    let key = cur[..end].to_string();
    *cur = &cur[end..];
    Some(key)
}

fn parse_json_quoted_string(cur: &mut &str) -> Option<String> {
    if !cur.starts_with('"') {
        return None;
    }
    let bytes = cur.as_bytes();
    let mut i = 1usize;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            let slice = &cur[..=i];
            *cur = &cur[i + 1..];
            return serde_json::from_str::<String>(slice)
                .ok()
                .or_else(|| Some(slice[1..slice.len() - 1].to_string()));
        }
        i += 1;
    }
    None
}

/// Returns `true` if `content` contains an XML `<tool_call` or Gemma 4 `<|tool_call>` opening tag.
pub fn contains_tool_call_markup(content: &str) -> bool {
    find_next_tool_open(content).is_some()
}

/// Escapes raw unescaped control characters (`\n`, `\r`, `\t`, `< 0x20`) inside double-quoted JSON
/// string literals so multi-line code strings emitted by small models still parse as valid JSON.
fn escape_control_chars_in_json_strings(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 16);
    let mut in_string = false;
    let mut escaped = false;
    for ch in raw.chars() {
        if in_string {
            if escaped {
                out.push(ch);
                escaped = false;
            } else {
                match ch {
                    '\\' => {
                        out.push(ch);
                        escaped = true;
                    }
                    '"' => {
                        out.push(ch);
                        in_string = false;
                    }
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => {
                        out.push_str(&format!("\\u{:04x}", c as u32));
                    }
                    other => out.push(other),
                }
            }
        } else {
            if ch == '"' {
                in_string = true;
            }
            out.push(ch);
        }
    }
    out
}

fn parse_json_lenient(raw: &str) -> std::result::Result<Value, serde_json::Error> {
    match serde_json::from_str::<Value>(raw) {
        Ok(v) => Ok(v),
        Err(first_err) => {
            let repaired = escape_control_chars_in_json_strings(raw);
            serde_json::from_str::<Value>(&repaired).map_err(|_| first_err)
        }
    }
}

/// Parses text-embedded tool-call blocks emitted by smaller local GGUFs (3B–8B), Qwen/Hermes XML
/// templates, or Gemma 4's native tool-call format.
///
/// Supports:
/// 1. `<tool_call name="grep_search">{"query": "foo"}</tool_call>`
/// 2. `<tool_call>{"name": "grep_search", "arguments": {"query": "foo"}}</tool_call>`
/// 3. `<|tool_call>call:read_file{end_line:289,path:<|"|>a.js<|"|>,start_line:132}<tool_call|>`
pub fn parse_xml_tool_calls(content: &str) -> Vec<ToolCallRequest> {
    let mut calls = Vec::new();
    let mut cursor = content;

    while let Some((start_idx, kind)) = find_next_tool_open(cursor) {
        match kind {
            TextToolTagKind::Xml => {
                let after_open = &cursor[start_idx + 10..];
                let Some(gt_idx) = after_open.find('>') else {
                    break;
                };
                let attrs = &after_open[..gt_idx];
                let body_start = &after_open[gt_idx + 1..];
                let (body, next_cursor, was_closed) = match body_start.find("</tool_call>") {
                    Some(end_idx) => (
                        body_start[..end_idx].trim(),
                        &body_start[end_idx + 12..],
                        true,
                    ),
                    None => {
                        let slice_end = find_next_tool_open(body_start)
                            .map(|(i, _)| i)
                            .unwrap_or(body_start.len());
                        (
                            body_start[..slice_end].trim().trim_end_matches('>').trim(),
                            &body_start[slice_end..],
                            false,
                        )
                    }
                };

                let attr_name = extract_xml_attr(attrs, "name");
                if let Some(name) = attr_name {
                    let args = if body.is_empty() {
                        serde_json::json!({})
                    } else {
                        match parse_json_lenient(body) {
                            Ok(v) if v.is_object() => v,
                            Ok(_) => serde_json::json!({
                                MALFORMED_TOOL_ARGS_ERROR_KEY: "tool arguments must be a JSON object"
                            }),
                            Err(e) => serde_json::json!({
                                MALFORMED_TOOL_ARGS_ERROR_KEY: if was_closed {
                                    format!("invalid JSON arguments: {e}")
                                } else {
                                    format!("unclosed <tool_call> tag with invalid JSON arguments: {e}")
                                }
                            }),
                        }
                    };
                    let seq = NEXT_XML_CALL_ID.fetch_add(1, Ordering::Relaxed);
                    calls.push(ToolCallRequest {
                        id: format!("xml_call_{seq}"),
                        name,
                        arguments: args,
                        thought_signature: None,
                    });
                } else if let Ok(val) = parse_json_lenient(body) {
                    if let Some(name) = val.get("name").and_then(Value::as_str) {
                        let args = val
                            .get("arguments")
                            .or_else(|| val.get("args"))
                            .cloned()
                            .unwrap_or_else(|| serde_json::json!({}));
                        let parsed_args = match args {
                            Value::String(s) => parse_json_lenient(&s).unwrap_or_else(|e| {
                                serde_json::json!({
                                    MALFORMED_TOOL_ARGS_ERROR_KEY: format!("invalid JSON arguments: {e}")
                                })
                            }),
                            other => other,
                        };
                        let seq = NEXT_XML_CALL_ID.fetch_add(1, Ordering::Relaxed);
                        calls.push(ToolCallRequest {
                            id: format!("xml_call_{seq}"),
                            name: name.to_string(),
                            arguments: parsed_args,
                            thought_signature: None,
                        });
                    }
                }

                cursor = next_cursor;
            }
            TextToolTagKind::Gemma4 => {
                let body_start = &cursor[start_idx + GEMMA4_TOOL_OPEN.len()..];
                let (body, next_cursor) = match body_start.find(GEMMA4_TOOL_CLOSE) {
                    Some(end_idx) => (
                        body_start[..end_idx].trim(),
                        &body_start[end_idx + GEMMA4_TOOL_CLOSE.len()..],
                    ),
                    None => {
                        let slice_end = find_next_tool_open(body_start)
                            .map(|(i, _)| i)
                            .unwrap_or(body_start.len());
                        (
                            body_start[..slice_end].trim().trim_end_matches('>').trim(),
                            &body_start[slice_end..],
                        )
                    }
                };
                if let Some((name, arguments)) = parse_gemma4_tool_call_body(body) {
                    let seq = NEXT_XML_CALL_ID.fetch_add(1, Ordering::Relaxed);
                    calls.push(ToolCallRequest {
                        id: format!("xml_call_{seq}"),
                        name,
                        arguments,
                        thought_signature: None,
                    });
                }
                cursor = next_cursor;
            }
        }
    }

    calls
}

/// Removes XML `<tool_call>...</tool_call>` and Gemma 4 `<|tool_call>...<tool_call|>` blocks
/// from assistant text for clean UI rendering.
pub fn strip_xml_tool_calls(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut cursor = content;
    while let Some((start_idx, kind)) = find_next_tool_open(cursor) {
        out.push_str(&cursor[..start_idx]);
        let rest = &cursor[start_idx..];
        let close_tag = match kind {
            TextToolTagKind::Xml => "</tool_call>",
            TextToolTagKind::Gemma4 => GEMMA4_TOOL_CLOSE,
        };
        if let Some(end_idx) = rest.find(close_tag) {
            cursor = &rest[end_idx + close_tag.len()..];
        } else {
            cursor = "";
            break;
        }
    }
    out.push_str(cursor);
    out.trim().to_string()
}

/// Stateful streaming filter that suppresses XML `<tool_call ...>...</tool_call>` and Gemma 4
/// `<|tool_call>...<tool_call|>` blocks from live token deltas before they are forwarded to
/// SSE / chat UI, while passing normal prose through with minimal buffering.
#[derive(Debug, Default)]
pub struct XmlToolCallStreamFilter {
    active_close_tag: Option<&'static str>,
    pending: String,
}

impl XmlToolCallStreamFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, delta: &str) -> String {
        const XML_CLOSE_TAG: &str = "</tool_call>";

        self.pending.push_str(delta);
        let mut emit = String::new();

        loop {
            if let Some(close_tag) = self.active_close_tag {
                if let Some(end_idx) = self.pending.find(close_tag) {
                    self.pending.drain(..end_idx + close_tag.len());
                    self.active_close_tag = None;
                } else {
                    // Keep only enough tail to match a split close tag across deltas.
                    let keep = close_tag.len().saturating_sub(1);
                    if self.pending.len() > keep {
                        let cut = self.pending.len() - keep;
                        let safe_cut = floor_char_boundary(&self.pending, cut);
                        self.pending.drain(..safe_cut);
                    }
                    break;
                }
            } else if let Some((start_idx, kind)) = find_next_tool_open(&self.pending) {
                emit.push_str(&self.pending[..start_idx]);
                match kind {
                    TextToolTagKind::Xml => {
                        self.pending.drain(..start_idx + 10);
                        self.active_close_tag = Some(XML_CLOSE_TAG);
                    }
                    TextToolTagKind::Gemma4 => {
                        self.pending.drain(..start_idx + GEMMA4_TOOL_OPEN.len());
                        self.active_close_tag = Some(GEMMA4_TOOL_CLOSE);
                    }
                }
            } else {
                // Hold back any trailing suffix that could be the start of an XML or Gemma 4 tool call.
                let hold = trailing_prefix_len(&self.pending, "<tool_call>")
                    .max(trailing_prefix_len(&self.pending, "<tool_call "))
                    .max(trailing_prefix_len(&self.pending, GEMMA4_TOOL_OPEN));
                let safe_emit = self.pending.len().saturating_sub(hold);
                if safe_emit > 0 {
                    emit.push_str(&self.pending[..safe_emit]);
                    self.pending.drain(..safe_emit);
                }
                break;
            }
        }

        emit
    }

    pub fn flush(&mut self) -> String {
        if self.active_close_tag.is_some() {
            self.pending.clear();
            String::new()
        } else {
            std::mem::take(&mut self.pending)
        }
    }
}

fn trailing_prefix_len(text: &str, needle: &str) -> usize {
    let max_check = text.len().min(needle.len().saturating_sub(1));
    for len in (1..=max_check).rev() {
        let start = text.len() - len;
        if text.is_char_boundary(start) && needle.starts_with(&text[start..]) {
            return len;
        }
    }
    0
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn extract_xml_attr(attrs: &str, key: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let pat = format!("{key}={quote}");
        if let Some(idx) = attrs.find(&pat) {
            let rest = &attrs[idx + pat.len()..];
            if let Some(end) = rest.find(quote) {
                let val = rest[..end].trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_xml_tool_call_formats_and_strips_tags() {
        let raw = r#"Let me search first.
<tool_call name="grep_search">{"query": "OrchestratorEngine", "path": "crates"}</tool_call>
<tool_call>{"name": "read_file", "arguments": {"path": "Cargo.toml", "start_line": 1}}</tool_call>
Done planning."#;

        let calls = parse_xml_tool_calls(raw);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "grep_search");
        assert_eq!(calls[0].arguments["query"], "OrchestratorEngine");
        assert_eq!(calls[1].name, "read_file");
        assert_eq!(calls[1].arguments["path"], "Cargo.toml");

        let stripped = strip_xml_tool_calls(raw);
        assert!(stripped.contains("Let me search first."));
        assert!(stripped.contains("Done planning."));
        assert!(!stripped.contains("<tool_call"));

        // Subsequent turns must get distinct tool_call IDs.
        let next_calls =
            parse_xml_tool_calls(r#"<tool_call name="read_file">{"path":"a.rs"}</tool_call>"#);
        assert_eq!(next_calls.len(), 1);
        assert_ne!(next_calls[0].id, calls[0].id);
        assert_ne!(next_calls[0].id, calls[1].id);
    }

    #[test]
    fn stream_filter_suppresses_split_xml_tool_calls_and_preserves_prose() {
        let mut filter = XmlToolCallStreamFilter::new();
        let chunks = [
            "Checking ",
            "a < b now.\n<tool",
            "_call name=\"read_file\">",
            "{\"path\":\"lib.rs\"}</tool",
            "_call>\nAll set!",
        ];
        let mut out = String::new();
        for c in chunks {
            out.push_str(&filter.push(c));
        }
        out.push_str(&filter.flush());
        assert_eq!(out, "Checking a < b now.\n\nAll set!");
    }

    #[test]
    fn parses_and_strips_gemma4_native_tool_calls() {
        let raw = concat!(
            "I will start by reading the rest of `script.js`.<channel|>",
            "<|tool_call>call:read_file{end_line:289,path:<|\"|>games/2048/script.js<|\"|>,start_line:132}<tool_call|>"
        );

        let calls = parse_xml_tool_calls(raw);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "games/2048/script.js");
        assert_eq!(calls[0].arguments["start_line"], 132);
        assert_eq!(calls[0].arguments["end_line"], 289);

        let stripped = strip_xml_tool_calls(raw);
        assert_eq!(
            stripped,
            "I will start by reading the rest of `script.js`.<channel|>"
        );
    }

    #[test]
    fn parses_gemma4_nested_values_special_chars_and_mixed_order() {
        let raw = concat!(
            "<|tool_call>call:default_api:edit_file{",
            "path:<|\"|>games/foo/script.js<|\"|>,",
            "replacement:<|\"|>if (x) { return \"ok: 1, 2\"; }\n// done<|\"|>,",
            "dry_run:false,",
            "tags:[<|\"|>a<|\"|>,2,true],",
            "meta:{nested:<|\"|>v<|\"|>,count:3}",
            "}<tool_call|>\n",
            "<tool_call name=\"grep_search\">{\"query\": \"hitWall\"}</tool_call>"
        );

        let calls = parse_xml_tool_calls(raw);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "edit_file");
        assert_eq!(calls[0].arguments["path"], "games/foo/script.js");
        assert_eq!(
            calls[0].arguments["replacement"],
            "if (x) { return \"ok: 1, 2\"; }\n// done"
        );
        assert_eq!(calls[0].arguments["dry_run"], false);
        assert_eq!(
            calls[0].arguments["tags"],
            serde_json::json!(["a", 2, true])
        );
        assert_eq!(
            calls[0].arguments["meta"],
            serde_json::json!({"nested": "v", "count": 3})
        );
        assert_eq!(calls[1].name, "grep_search");
        assert_eq!(calls[1].arguments["query"], "hitWall");
    }

    #[test]
    fn stream_filter_suppresses_split_gemma4_tool_calls() {
        let mut filter = XmlToolCallStreamFilter::new();
        let chunks = [
            "Reading ",
            "file.<|tool",
            "_call>call:read_file{path:<|\"|>a.js<|\"|>,start_line:1}<tool_call",
            "|> Done!",
        ];
        let mut out = String::new();
        for c in chunks {
            out.push_str(&filter.push(c));
        }
        out.push_str(&filter.flush());
        assert_eq!(out, "Reading file. Done!");
    }

    #[test]
    fn parses_unclosed_xml_tool_call_with_raw_newlines_in_json() {
        let raw = "I will start by writing test_script.py.\n\n<tool_call name=\"file\">{\"action\":\"write\", \"path\":\"test_script.py\", \"content\":\"# header\n\nimport sys\n\nprint('ok')\"}";
        assert!(contains_tool_call_markup(raw));
        let calls = parse_xml_tool_calls(raw);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "file");
        assert_eq!(calls[0].arguments["action"], "write");
        assert_eq!(calls[0].arguments["path"], "test_script.py");
        assert_eq!(
            calls[0].arguments["content"],
            "# header\n\nimport sys\n\nprint('ok')"
        );
    }

    #[test]
    fn malformed_xml_tool_call_json_reports_error_instead_of_empty_object() {
        let raw = "<tool_call name=\"file\">{not valid json at all}</tool_call>";
        let calls = parse_xml_tool_calls(raw);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "file");
        assert!(
            calls[0].malformed_args_error().is_some(),
            "malformed JSON must populate MALFORMED_TOOL_ARGS_ERROR_KEY instead of {{}}"
        );
    }

    #[test]
    fn parses_unclosed_gemma4_tool_call_with_equals_syntax() {
        let raw = "<|tool_call>call:file{action=\"write\",path=\"test.py\",content=\"assert 2 + 3 == 5\\n\"\n>";
        assert!(contains_tool_call_markup(raw));
        let calls = parse_xml_tool_calls(raw);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "file");
        assert_eq!(calls[0].arguments["action"], "write");
        assert_eq!(calls[0].arguments["path"], "test.py");
        assert_eq!(calls[0].arguments["content"], "assert 2 + 3 == 5\n");
    }
}
