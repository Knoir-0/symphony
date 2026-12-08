use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A single structured tool call requested by an LLM (either via native OpenAI `tool_calls`
/// or via XML `<tool_call>` fallback for 3B–8B local GGUFs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// OpenAI-compatible multi-turn message supporting `system`, `user`, `assistant` (with `tool_calls`),
/// and `tool` (with `tool_call_id`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentChatMessage {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<Value>>,
}

impl AgentChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: Some(content.into()),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: Some(content.into()),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".into(),
            content: Some(content.into()),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn assistant_with_tool_calls(
        content: Option<String>,
        calls: &[ToolCallRequest],
    ) -> Self {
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
            tool_call_id: None,
            tool_calls: Some(serialized_calls),
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, output: impl Into<String>) -> Self {
        Self {
            role: "tool".into(),
            content: Some(output.into()),
            tool_call_id: Some(tool_call_id.into()),
            tool_calls: None,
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
    let mut seq = 0usize;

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
            let args = serde_json::from_str::<Value>(body).unwrap_or_else(|_| serde_json::json!({}));
            seq += 1;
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
                seq += 1;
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
    }
}
