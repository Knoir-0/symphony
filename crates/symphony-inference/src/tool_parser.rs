use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

static NEXT_XML_CALL_ID: AtomicU64 = AtomicU64::new(1);

/// A single structured tool call requested by an LLM (either via native OpenAI `tool_calls`
/// or via XML `<tool_call>` fallback for 3B–8B local GGUFs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    pub arguments: Value,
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

/// OpenAI-compatible multi-turn message supporting `system`, `user`, `assistant` (with `tool_calls`),
/// and `tool` (with `tool_call_id`), plus optional multimodal `content_parts` that serialize as
/// OpenAI-compatible `"content": [...]` arrays when present.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentChatMessage {
    pub role: String,
    pub content: Option<String>,
    pub content_parts: Option<Vec<ContentPart>>,
    pub tool_call_id: Option<String>,
    pub tool_calls: Option<Vec<Value>>,
}

#[derive(Serialize, Deserialize)]
struct AgentChatMessageWire {
    role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content: Option<MessageContent>,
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
        AgentChatMessageWire {
            role: self.role.clone(),
            content,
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
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: Some(content.into()),
            content_parts: None,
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
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn assistant_with_tool_calls(content: Option<String>, calls: &[ToolCallRequest]) -> Self {
        let serialized_calls: Vec<Value> = calls
            .iter()
            .map(|c| {
                serde_json::json!({
                    "id": c.id,
                    "type": "function",
                    "function": {
                        "name": c.name,
                        "arguments": serde_json::to_string(&c.arguments).unwrap_or_else(|_| "{}".into()),
                    }
                })
            })
            .collect();
        Self {
            role: "assistant".into(),
            content,
            content_parts: None,
            tool_call_id: None,
            tool_calls: Some(serialized_calls),
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, output: impl Into<String>) -> Self {
        Self {
            role: "tool".into(),
            content: Some(output.into()),
            content_parts: None,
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

/// Parses XML `<tool_call>` blocks emitted by smaller local GGUFs (3B–8B) or Qwen/Hermes templates.
///
/// Supports both:
/// 1. `<tool_call name="grep_search">{"query": "foo"}</tool_call>`
/// 2. `<tool_call>{"name": "grep_search", "arguments": {"query": "foo"}}</tool_call>`
pub fn parse_xml_tool_calls(content: &str) -> Vec<ToolCallRequest> {
    let mut calls = Vec::new();
    let mut cursor = content;

    while let Some(start_idx) = cursor.find("<tool_call") {
        let after_open = &cursor[start_idx + 10..];
        let Some(gt_idx) = after_open.find('>') else {
            break;
        };
        let attrs = &after_open[..gt_idx];
        let body_start = &after_open[gt_idx + 1..];
        let Some(end_idx) = body_start.find("</tool_call>") else {
            break;
        };
        let body = body_start[..end_idx].trim();

        let attr_name = extract_xml_attr(attrs, "name");
        if let Some(name) = attr_name {
            let args =
                serde_json::from_str::<Value>(body).unwrap_or_else(|_| serde_json::json!({}));
            let seq = NEXT_XML_CALL_ID.fetch_add(1, Ordering::Relaxed);
            calls.push(ToolCallRequest {
                id: format!("xml_call_{seq}"),
                name,
                arguments: args,
            });
        } else if let Ok(val) = serde_json::from_str::<Value>(body) {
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
                let seq = NEXT_XML_CALL_ID.fetch_add(1, Ordering::Relaxed);
                calls.push(ToolCallRequest {
                    id: format!("xml_call_{seq}"),
                    name: name.to_string(),
                    arguments: parsed_args,
                });
            }
        }

        cursor = &body_start[end_idx + 12..];
    }

    calls
}

/// Removes `<tool_call>...</tool_call>` blocks from assistant text for clean UI rendering.
pub fn strip_xml_tool_calls(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut cursor = content;
    while let Some(start_idx) = cursor.find("<tool_call") {
        out.push_str(&cursor[..start_idx]);
        let rest = &cursor[start_idx..];
        if let Some(end_idx) = rest.find("</tool_call>") {
            cursor = &rest[end_idx + 12..];
        } else {
            cursor = "";
            break;
        }
    }
    out.push_str(cursor);
    out.trim().to_string()
}

/// Stateful streaming filter that suppresses `<tool_call ...>...</tool_call>` blocks from
/// live token deltas before they are forwarded to SSE / chat UI, while passing normal prose
/// through with minimal buffering.
#[derive(Debug, Default)]
pub struct XmlToolCallStreamFilter {
    in_tool_call: bool,
    pending: String,
}

impl XmlToolCallStreamFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, delta: &str) -> String {
        const OPEN_TAG: &str = "<tool_call";
        const CLOSE_TAG: &str = "</tool_call>";

        self.pending.push_str(delta);
        let mut emit = String::new();

        loop {
            if self.in_tool_call {
                if let Some(end_idx) = self.pending.find(CLOSE_TAG) {
                    self.pending.drain(..end_idx + CLOSE_TAG.len());
                    self.in_tool_call = false;
                } else {
                    // Keep only enough tail to match a split `</tool_call>` across deltas.
                    let keep = CLOSE_TAG.len().saturating_sub(1);
                    if self.pending.len() > keep {
                        let cut = self.pending.len() - keep;
                        let safe_cut = floor_char_boundary(&self.pending, cut);
                        self.pending.drain(..safe_cut);
                    }
                    break;
                }
            } else if let Some(start_idx) = self.pending.find(OPEN_TAG) {
                emit.push_str(&self.pending[..start_idx]);
                self.pending.drain(..start_idx + OPEN_TAG.len());
                self.in_tool_call = true;
            } else {
                // Hold back any trailing suffix that could be the start of `<tool_call`.
                let hold = trailing_prefix_len(&self.pending, OPEN_TAG);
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
        if self.in_tool_call {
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
}
