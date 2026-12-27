//! Isolated, provider- and model-specific API compatibility workarounds.
//!
//! Each helper in this module encapsulates a temporary divergence from standard
//! OpenAI / Anthropic / Gemini wire formats so it can be cleanly removed once
//! upstream APIs converge:
//!
//! 1. **OpenAI reasoning models (`o1`, `o3`, `o4-*`, `gpt-5`)**: reject `max_tokens`
//!    and custom `temperature`, requiring `max_completion_tokens` instead.
//! 2. **Gemini via OpenAI-compatible gateways (OpenRouter, Gemini OpenAI compat)**:
//!    carries `thought_signature` under `tool_calls[].extra_content.google.thought_signature`,
//!    while strict OpenAI-compatible servers reject unknown `tool_calls` fields.
//! 3. **DeepSeek Reasoner (`deepseek-reasoner`)**: requires `reasoning_content` to be
//!    echoed back on assistant messages that contain `tool_calls`.
//! 4. **Gemini `functionDeclarations[].parameters`**: rejects standard JSON Schema
//!    keywords like `$schema` and `additionalProperties`.

use serde_json::{json, Map, Value};

use crate::supervisor::ChatCompletionOptions;
use crate::tool_parser::AgentChatMessage;

// ---------------------------------------------------------------------------
// 1. OpenAI reasoning-model parameter adaptation
// ---------------------------------------------------------------------------

/// Returns true for OpenAI reasoning model families (`o1`, `o3`, `o4-*`, `gpt-5*`)
/// that reject `max_tokens` and non-default `temperature`.
pub(crate) fn is_openai_reasoning_model(upstream_model: &str) -> bool {
    let lower = upstream_model.trim().to_ascii_lowercase();
    let bare = lower.rsplit('/').next().unwrap_or(&lower);
    bare == "o1"
        || bare.starts_with("o1-")
        || bare == "o3"
        || bare.starts_with("o3-")
        || bare == "o4"
        || bare.starts_with("o4-")
        || bare == "gpt-5"
        || bare.starts_with("gpt-5-")
        || bare.starts_with("gpt-5.")
}

/// Applies `temperature` and token-limit fields to an OpenAI-compatible chat payload,
/// switching to `max_completion_tokens` and omitting `temperature` for OpenAI reasoning models.
pub(crate) fn apply_openai_sampling_params(
    payload: &mut Value,
    upstream_model: &str,
    options: &ChatCompletionOptions,
) {
    if is_openai_reasoning_model(upstream_model) {
        if let Some(max_tok) = options.max_tokens {
            payload["max_completion_tokens"] = json!(max_tok);
        }
        return;
    }
    if let Some(temp) = options.temperature {
        payload["temperature"] = json!(temp);
    }
    if let Some(max_tok) = options.max_tokens {
        payload["max_tokens"] = json!(max_tok);
    }
}

// ---------------------------------------------------------------------------
// 2 & 3. OpenAI-compatible gateway tool-call & reasoning_content quirks
// ---------------------------------------------------------------------------

/// Extracts a Gemini `thought_signature` carried on an OpenAI-compatible streamed
/// `delta.tool_calls[]` item (e.g. Gemini OpenAI-compat or OpenRouter).
pub(crate) fn extract_openai_tool_call_thought_signature(tc: &Value) -> Option<String> {
    tc.pointer("/extra_content/google/thought_signature")
        .or_else(|| tc.get("thought_signature"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn expects_gemini_extra_content(base_url: &str, upstream_model: &str) -> bool {
    let model_lower = upstream_model.to_ascii_lowercase();
    let url_lower = base_url.to_ascii_lowercase();
    model_lower.contains("gemini")
        || url_lower.contains("generativelanguage.googleapis.com")
        || url_lower.contains("openrouter.ai")
}

fn expects_deepseek_reasoning_content(upstream_model: &str) -> bool {
    let lower = upstream_model.to_ascii_lowercase();
    lower.contains("deepseek-reasoner")
}

/// Returns true for OpenAI-compatible endpoints/models that accept `reasoning_content` on
/// assistant messages (DeepSeek, OpenRouter, Qwen/DashScope, and local/LAN servers such as
/// llama-server, vLLM, Ollama, or LM Studio). Strict cloud endpoints like `api.openai.com`
/// reject unknown fields on `messages[]`.
fn supports_openai_reasoning_content(base_url: &str, upstream_model: &str) -> bool {
    let model_lower = upstream_model.to_ascii_lowercase();
    let url_lower = base_url.to_ascii_lowercase();
    expects_deepseek_reasoning_content(upstream_model)
        || model_lower.contains("deepseek")
        || model_lower.contains("qwen")
        || url_lower.contains("deepseek.com")
        || url_lower.contains("openrouter.ai")
        || url_lower.contains("dashscope")
        || url_lower.contains("localhost")
        || url_lower.contains("127.0.0.1")
        || url_lower.contains("[::1]")
        || url_lower.contains(".local")
        || url_lower.contains("192.168.")
        || url_lower.contains("10.")
}

/// Splits `<think>...</think>` blocks out of assistant content for providers
/// (such as DeepSeek Reasoner) that require `reasoning_content` as a separate field.
fn split_think_blocks(content: &str) -> (Option<String>, String) {
    let mut reasoning_parts = Vec::new();
    let mut visible = String::with_capacity(content.len());
    let mut rest = content;

    while let Some(start) = rest.find("<think>") {
        visible.push_str(&rest[..start]);
        let after_open = &rest[start + 7..];
        if let Some(end) = after_open.find("</think>") {
            let chunk = after_open[..end].trim();
            if !chunk.is_empty() {
                reasoning_parts.push(chunk.to_string());
            }
            rest = &after_open[end + 8..];
        } else {
            let chunk = after_open.trim();
            if !chunk.is_empty() {
                reasoning_parts.push(chunk.to_string());
            }
            rest = "";
            break;
        }
    }
    visible.push_str(rest);

    let reasoning = if reasoning_parts.is_empty() {
        None
    } else {
        Some(reasoning_parts.join("\n"))
    };
    (reasoning, visible.trim().to_string())
}

/// Serializes `AgentChatMessage`s for an OpenAI-compatible endpoint:
/// - Always strips the internal `tool_calls[].thought_signature` key so strict
///   OpenAI-compatible servers never reject unknown fields.
/// - Re-attaches `extra_content.google.thought_signature` when targeting Gemini
///   via an OpenAI-compatible gateway.
/// - Extracts `<think>...</think>` into `reasoning_content` on assistant tool-call
///   turns when targeting `deepseek-reasoner`.
pub(crate) fn prepare_openai_messages(
    base_url: &str,
    upstream_model: &str,
    messages: &[AgentChatMessage],
) -> Vec<Value> {
    let attach_gemini_sig = expects_gemini_extra_content(base_url, upstream_model);
    let needs_deepseek_reasoning = expects_deepseek_reasoning_content(upstream_model);
    let accepts_reasoning_field = supports_openai_reasoning_content(base_url, upstream_model);

    messages
        .iter()
        .filter_map(|msg| serde_json::to_value(msg).ok())
        .map(|mut val| {
            let Some(obj) = val.as_object_mut() else {
                return val;
            };
            let is_assistant = obj.get("role").and_then(Value::as_str) == Some("assistant");
            let has_tool_calls = obj
                .get("tool_calls")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());

            if let Some(tcs) = obj.get_mut("tool_calls").and_then(Value::as_array_mut) {
                for tc in tcs {
                    if let Some(tc_obj) = tc.as_object_mut() {
                        if let Some(sig) = tc_obj
                            .remove("thought_signature")
                            .and_then(|v| v.as_str().map(str::to_string))
                            .filter(|s| !s.is_empty())
                        {
                            if attach_gemini_sig {
                                tc_obj.insert(
                                    "extra_content".into(),
                                    json!({
                                        "google": {
                                            "thought_signature": sig
                                        }
                                    }),
                                );
                            }
                        }
                    }
                }
            }

            if is_assistant && !accepts_reasoning_field {
                if let Some(rc) = obj
                    .remove("reasoning_content")
                    .and_then(|v| v.as_str().map(str::to_string))
                    .filter(|s| !s.trim().is_empty())
                {
                    let has_content = obj
                        .get("content")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                        || obj
                            .get("content")
                            .and_then(Value::as_array)
                            .is_some_and(|a| !a.is_empty());
                    if !has_content && !has_tool_calls {
                        obj.insert(
                            "content".into(),
                            Value::String(format!("[Interrupted reasoning]\n{rc}")),
                        );
                    }
                }
            }

            if is_assistant && has_tool_calls && needs_deepseek_reasoning {
                let existing_rc = obj
                    .get("reasoning_content")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if let Some(text) = obj
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                {
                    let (reasoning, visible) = split_think_blocks(&text);
                    let merged_rc = match (existing_rc, reasoning) {
                        (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => format!("{a}\n{b}"),
                        (Some(a), _) if !a.is_empty() => a,
                        (_, Some(b)) => b,
                        _ => String::new(),
                    };
                    obj.insert("reasoning_content".into(), Value::String(merged_rc));
                    if visible.is_empty() {
                        obj.remove("content");
                    } else {
                        obj.insert("content".into(), Value::String(visible));
                    }
                } else if !obj.contains_key("reasoning_content") {
                    obj.insert("reasoning_content".into(), Value::String(String::new()));
                }
            }

            val
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 4. Gemini JSON Schema sanitization
// ---------------------------------------------------------------------------

const GEMINI_UNSUPPORTED_SCHEMA_KEYS: &[&str] = &[
    "$schema",
    "$id",
    "$comment",
    "additionalProperties",
    "propertyNames",
    "patternProperties",
    "exclusiveMinimum",
    "exclusiveMaximum",
];

/// Recursively strips JSON Schema keywords that Gemini's `functionDeclarations[].parameters`
/// proto rejects (e.g. `$schema`, `additionalProperties`), and normalizes `const` to `enum`.
pub(crate) fn sanitize_gemini_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if GEMINI_UNSUPPORTED_SCHEMA_KEYS.contains(&k.as_str()) {
                    continue;
                }
                if k == "const" {
                    out.entry("enum".to_string())
                        .or_insert_with(|| Value::Array(vec![v.clone()]));
                    continue;
                }
                if k == "properties" {
                    if let Value::Object(props) = v {
                        let sanitized_props = props
                            .iter()
                            .map(|(pk, pv)| (pk.clone(), sanitize_gemini_schema(pv)))
                            .collect();
                        out.insert(k.clone(), Value::Object(sanitized_props));
                        continue;
                    }
                }
                let sanitized_val = match k.as_str() {
                    "items" | "anyOf" | "oneOf" | "allOf" => sanitize_gemini_schema(v),
                    _ => v.clone(),
                };
                out.insert(k.clone(), sanitized_val);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sanitize_gemini_schema).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_parser::ToolCallRequest;

    #[test]
    fn detects_openai_reasoning_models_and_adapts_params() {
        assert!(is_openai_reasoning_model("o1"));
        assert!(is_openai_reasoning_model("o3-mini"));
        assert!(is_openai_reasoning_model("openai/o4-mini"));
        assert!(is_openai_reasoning_model("gpt-5"));
        assert!(is_openai_reasoning_model("openai/gpt-5-mini"));
        assert!(!is_openai_reasoning_model("gpt-4o"));
        assert!(!is_openai_reasoning_model("anthropic/claude-sonnet-4"));

        let opts = ChatCompletionOptions {
            temperature: Some(0.2),
            max_tokens: Some(2048),
            ..Default::default()
        };

        let mut reasoning_payload = json!({});
        apply_openai_sampling_params(&mut reasoning_payload, "o3-mini", &opts);
        assert_eq!(reasoning_payload["max_completion_tokens"], 2048);
        assert!(reasoning_payload.get("max_tokens").is_none());
        assert!(reasoning_payload.get("temperature").is_none());

        let mut standard_payload = json!({});
        apply_openai_sampling_params(&mut standard_payload, "gpt-4o", &opts);
        assert_eq!(standard_payload["max_tokens"], 2048);
        assert!((standard_payload["temperature"].as_f64().unwrap() - 0.2).abs() < 1e-6);
        assert!(standard_payload.get("max_completion_tokens").is_none());
    }

    #[test]
    fn prepares_openai_messages_for_strict_vs_gemini_gateway_and_deepseek() {
        let tc = ToolCallRequest {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: json!({"path": "README.md"}),
            thought_signature: Some("sig_abc123".into()),
        };
        let msgs = vec![AgentChatMessage::assistant_with_tool_calls(
            Some("<think>Need to inspect README</think>Checking file.".into()),
            &[tc],
        )];

        // Strict OpenAI endpoint: strips internal thought_signature, does not add extra_content.
        let openai_msgs = prepare_openai_messages("https://api.openai.com/v1", "gpt-4o", &msgs);
        let tc_obj = &openai_msgs[0]["tool_calls"][0];
        assert!(tc_obj.get("thought_signature").is_none());
        assert!(tc_obj.get("extra_content").is_none());

        // OpenRouter / Gemini gateway: moves thought_signature into extra_content.google.
        let or_msgs = prepare_openai_messages(
            "https://openrouter.ai/api/v1",
            "google/gemini-2.5-pro",
            &msgs,
        );
        let or_tc = &or_msgs[0]["tool_calls"][0];
        assert!(or_tc.get("thought_signature").is_none());
        assert_eq!(
            or_tc.pointer("/extra_content/google/thought_signature"),
            Some(&json!("sig_abc123"))
        );

        // DeepSeek Reasoner: splits <think> into reasoning_content on assistant tool turns.
        let ds_msgs =
            prepare_openai_messages("https://api.deepseek.com/v1", "deepseek-reasoner", &msgs);
        assert_eq!(ds_msgs[0]["reasoning_content"], "Need to inspect README");
        assert_eq!(ds_msgs[0]["content"], "Checking file.");
    }

    #[test]
    fn prepares_reasoning_content_safely_for_strict_openai_vs_reasoning_endpoints() {
        let msgs = vec![
            AgentChatMessage::assistant_with_reasoning(
                Some("Visible answer.".into()),
                Some("Internal chain of thought".into()),
            ),
            AgentChatMessage::assistant_with_reasoning(
                None,
                Some("Partial thought before user interrupted".into()),
            ),
        ];

        // Local/OpenRouter/Qwen endpoints keep `reasoning_content` intact.
        let local = prepare_openai_messages("http://127.0.0.1:8080/v1", "qwen4-35b", &msgs);
        assert_eq!(local[0]["reasoning_content"], "Internal chain of thought");
        assert_eq!(local[0]["content"], "Visible answer.");
        assert_eq!(
            local[1]["reasoning_content"],
            "Partial thought before user interrupted"
        );
        assert!(local[1].get("content").is_none());

        // Strict OpenAI strips `reasoning_content` when content exists, and preserves
        // think-only interrupted turns in `content` so the turn is never dropped or empty.
        let strict = prepare_openai_messages("https://api.openai.com/v1", "gpt-4o", &msgs);
        assert!(strict[0].get("reasoning_content").is_none());
        assert_eq!(strict[0]["content"], "Visible answer.");
        assert!(strict[1].get("reasoning_content").is_none());
        assert_eq!(
            strict[1]["content"],
            "[Interrupted reasoning]\nPartial thought before user interrupted"
        );
    }

    #[test]
    fn sanitizes_gemini_json_schema_recursively() {
        let raw = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "mode": {
                    "type": "string",
                    "const": "fast"
                },
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "name": { "type": "string" }
                        }
                    }
                }
            },
            "required": ["mode"]
        });

        let cleaned = sanitize_gemini_schema(&raw);
        assert!(cleaned.get("$schema").is_none());
        assert!(cleaned.get("additionalProperties").is_none());
        assert_eq!(
            cleaned.pointer("/properties/mode/enum"),
            Some(&json!(["fast"]))
        );
        assert!(cleaned.pointer("/properties/mode/const").is_none());
        assert!(cleaned
            .pointer("/properties/items/items/additionalProperties")
            .is_none());
        assert_eq!(
            cleaned.pointer("/properties/items/items/properties/name/type"),
            Some(&json!("string"))
        );
    }
}
