use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{json, Value};
use symphony_core::domain::{
    ExternalProviderConfig, ExternalProviderModel, ExternalProviderProtocol,
    ExternalProviderTestResult, ThinkingLevel,
};
use symphony_core::{Result, SymphonyError};

use crate::provider_quirks::{
    apply_openai_sampling_params, extract_openai_tool_call_thought_signature,
    prepare_openai_messages, sanitize_gemini_schema,
};
use crate::supervisor::{ChatCompletionOptions, ToolChatCompletionOutput};
use crate::tool_parser::{AgentChatMessage, ContentPart, ToolCallRequest};

#[derive(Default)]
struct StreamedToolCall {
    id: String,
    name: String,
    raw_args: String,
    thought_signature: Option<String>,
}

const ANTHROPIC_API_VERSION: &str = "2023-06-01";
const CONNECT_TIMEOUT_SECS: u64 = 15;
const TEST_TIMEOUT_SECS: u64 = 20;

static NEXT_SYNTHETIC_CALL_ID: AtomicU64 = AtomicU64::new(1);

fn next_synthetic_call_id(prefix: &str) -> String {
    let seq = NEXT_SYNTHETIC_CALL_ID.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{seq}")
}

fn build_http_client(timeout_secs: Option<u64>) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
        .user_agent("Symphony/0.1");
    if let Some(secs) = timeout_secs {
        builder = builder.timeout(Duration::from_secs(secs));
    }
    builder
        .build()
        .map_err(|e| SymphonyError::Inference(format!("failed to build HTTP client: {e}")))
}

/// Normalizes a user-provided provider base URL (trims whitespace and trailing slashes).
pub fn normalize_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(SymphonyError::Validation(
            "provider base_url must not be empty".into(),
        ));
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(SymphonyError::Validation(
            "provider base_url must start with http:// or https://".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Generates a filesystem- and identifier-safe slug from a provider display name.
pub fn slugify_provider_id(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 32 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        format!(
            "provider-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..6]
        )
    } else {
        trimmed
    }
}

/// Tests connectivity and discovers available models for an external AI provider.
pub async fn test_provider_connection(
    protocol: ExternalProviderProtocol,
    base_url: &str,
    api_key: Option<&str>,
) -> ExternalProviderTestResult {
    let started = Instant::now();
    let normalized = match normalize_base_url(base_url) {
        Ok(u) => u,
        Err(e) => {
            return ExternalProviderTestResult {
                ok: false,
                latency_ms: 0,
                discovered_models: Vec::new(),
                error: Some(e.to_string()),
            };
        }
    };

    let client = match build_http_client(Some(TEST_TIMEOUT_SECS)) {
        Ok(c) => c,
        Err(e) => {
            return ExternalProviderTestResult {
                ok: false,
                latency_ms: 0,
                discovered_models: Vec::new(),
                error: Some(e.to_string()),
            };
        }
    };

    let clean_key = api_key.map(str::trim).filter(|k| !k.is_empty());

    let res = match protocol {
        ExternalProviderProtocol::Anthropic => {
            let url = if normalized.ends_with("/v1") {
                format!("{normalized}/models?limit=100")
            } else {
                format!("{normalized}/v1/models?limit=100")
            };
            let mut req = client
                .get(&url)
                .header("anthropic-version", ANTHROPIC_API_VERSION);
            if let Some(key) = clean_key {
                req = req.header("x-api-key", key);
            }
            req.send().await
        }
        ExternalProviderProtocol::Gemini => {
            let url = format!("{normalized}/models?pageSize=200");
            let mut req = client.get(&url);
            if let Some(key) = clean_key {
                req = req.header("x-goog-api-key", key);
            }
            req.send().await
        }
        ExternalProviderProtocol::OpenAiCompatible => {
            let url = format!("{normalized}/models");
            let mut req = client.get(&url);
            if let Some(key) = clean_key {
                req = req.bearer_auth(key);
            }
            req.send().await
        }
    };

    let latency_ms = started.elapsed().as_millis() as u64;
    let resp = match res {
        Ok(r) => r,
        Err(e) => {
            return ExternalProviderTestResult {
                ok: false,
                latency_ms,
                discovered_models: Vec::new(),
                error: Some(format!("connection failed: {e}")),
            };
        }
    };

    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail =
            extract_error_message(&body).unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        return ExternalProviderTestResult {
            ok: false,
            latency_ms,
            discovered_models: Vec::new(),
            error: Some(format!("HTTP {} · {detail}", status.as_u16())),
        };
    }

    let discovered_models = parse_discovered_models(protocol, &body);
    ExternalProviderTestResult {
        ok: true,
        latency_ms,
        discovered_models,
        error: None,
    }
}

fn extract_error_message(body: &str) -> Option<String> {
    let val: Value = serde_json::from_str(body).ok()?;
    val.get("error")
        .and_then(|e| {
            e.get("message")
                .and_then(Value::as_str)
                .or_else(|| e.as_str())
        })
        .or_else(|| val.get("message").and_then(Value::as_str))
        .map(|s| s.trim().chars().take(180).collect())
}

fn cap_supported(caps: &Value, keys: &[&str]) -> Option<bool> {
    for key in keys {
        if let Some(val) = caps.get(*key) {
            if let Some(b) = val.as_bool() {
                return Some(b);
            }
            if let Some(b) = val.get("supported").and_then(Value::as_bool) {
                return Some(b);
            }
        }
    }
    None
}

fn parse_discovered_models(
    protocol: ExternalProviderProtocol,
    body: &str,
) -> Vec<ExternalProviderModel> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();

    match protocol {
        ExternalProviderProtocol::Gemini => {
            if let Some(arr) = val.get("models").and_then(Value::as_array) {
                for item in arr {
                    let methods = item
                        .get("supportedGenerationMethods")
                        .and_then(Value::as_array);
                    let supports_chat = methods.map_or(true, |m| {
                        m.iter().any(|v| v.as_str() == Some("generateContent"))
                    });
                    if !supports_chat {
                        continue;
                    }
                    let Some(raw_name) = item.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let id = raw_name.strip_prefix("models/").unwrap_or(raw_name);
                    let lower = id.to_ascii_lowercase();
                    // Only expose tool-calling chat models; skip embedding, media, and non-tool families.
                    if lower.contains("embedding")
                        || lower.contains("aqa")
                        || lower.contains("imagen")
                        || lower.contains("veo")
                        || lower.contains("lyria")
                        || lower.contains("tts")
                        || lower.contains("gemma")
                        || lower.contains("robotics")
                    {
                        continue;
                    }
                    let label = item
                        .get("displayName")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(id)
                        .to_string();
                    let ctx = item
                        .get("inputTokenLimit")
                        .and_then(Value::as_u64)
                        .map(|n| n.min(u32::MAX as u64) as u32);
                    let supports_vision = lower.starts_with("gemini-");
                    let supports_reasoning = item
                        .get("thinking")
                        .and_then(Value::as_bool)
                        .unwrap_or_else(|| {
                            lower.contains("thinking")
                                || lower.contains("2.5")
                                || lower.contains("gemini-3")
                                || lower.contains("gemini-4")
                        });
                    let thinking_levels =
                        Some(infer_gemini_thinking_levels(id, supports_reasoning));
                    out.push(ExternalProviderModel {
                        id: id.to_string(),
                        label,
                        context_length: ctx,
                        enabled: false,
                        supports_vision,
                        supports_tools: true,
                        supports_reasoning,
                        thinking_levels,
                        available: true,
                    });
                }
            }
        }
        ExternalProviderProtocol::Anthropic => {
            if let Some(arr) = val.get("data").and_then(Value::as_array) {
                for item in arr {
                    let Some(id) = item.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Some(lifecycle) = item.get("lifecycle").and_then(Value::as_str) {
                        if !lifecycle.eq_ignore_ascii_case("active") {
                            continue;
                        }
                    }
                    let caps = item.get("capabilities");
                    let supports_tools = caps
                        .and_then(|c| cap_supported(c, &["tool_use", "tools"]))
                        .unwrap_or(true);
                    if !supports_tools {
                        continue;
                    }
                    let supports_vision = caps
                        .and_then(|c| cap_supported(c, &["image_input", "vision"]))
                        .unwrap_or(true);
                    let supports_reasoning = caps
                        .and_then(|c| cap_supported(c, &["thinking", "reasoning"]))
                        .unwrap_or(false);
                    let label = item
                        .get("display_name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(id)
                        .to_string();
                    let ctx = item
                        .get("max_input_tokens")
                        .and_then(Value::as_u64)
                        .map(|n| n.min(u32::MAX as u64) as u32);
                    let thinking_levels =
                        Some(infer_anthropic_thinking_levels(id, supports_reasoning));
                    out.push(ExternalProviderModel {
                        id: id.to_string(),
                        label,
                        context_length: ctx,
                        enabled: false,
                        supports_vision,
                        supports_tools: true,
                        supports_reasoning,
                        thinking_levels,
                        available: true,
                    });
                }
            }
        }
        ExternalProviderProtocol::OpenAiCompatible => {
            if let Some(arr) = val.get("data").and_then(Value::as_array) {
                for item in arr {
                    let Some(id) = item.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let lower = id.to_ascii_lowercase();
                    // Skip obvious non-chat / non-tool models.
                    if lower.contains("embedding")
                        || lower.contains("whisper")
                        || lower.contains("tts-")
                        || lower.contains("tts/")
                        || lower.contains("dall-e")
                        || lower.contains("moderation")
                        || lower.contains("guard")
                        || lower.contains("shield")
                        || lower.contains("rerank")
                        || lower.contains("playai")
                        || lower.contains("orpheus")
                    {
                        continue;
                    }

                    let supported_params =
                        item.get("supported_parameters").and_then(Value::as_array);
                    let caps = item.get("capabilities");

                    let supports_tools = if let Some(params) = supported_params {
                        params.iter().any(|p| {
                            matches!(p.as_str(), Some("tools" | "tool_choice" | "functions"))
                        })
                    } else if let Some(c) = caps {
                        cap_supported(c, &["tools", "tool_use", "function_calling"]).unwrap_or(true)
                    } else {
                        true
                    };
                    if !supports_tools {
                        continue;
                    }

                    let supports_reasoning = if let Some(params) = supported_params {
                        params
                            .iter()
                            .any(|p| matches!(p.as_str(), Some("reasoning" | "include_reasoning")))
                    } else if let Some(c) = caps {
                        cap_supported(c, &["reasoning", "thinking"]).unwrap_or(false)
                    } else {
                        lower.contains("r1")
                            || lower.contains("qwq")
                            || lower.contains("thinking")
                            || lower.contains("reasoning")
                    };

                    let supports_vision = item
                        .get("architecture")
                        .and_then(|arch| {
                            arch.get("input_modalities")
                                .and_then(Value::as_array)
                                .map(|mods| mods.iter().any(|m| m.as_str() == Some("image")))
                                .or_else(|| {
                                    arch.get("modality")
                                        .and_then(Value::as_str)
                                        .map(|m| m.to_ascii_lowercase().contains("image"))
                                })
                        })
                        .or_else(|| caps.and_then(|c| cap_supported(c, &["vision", "image_input"])))
                        .unwrap_or(false);

                    let ctx = item
                        .get("context_length")
                        .and_then(Value::as_u64)
                        .or_else(|| {
                            item.get("top_provider")
                                .and_then(|tp| tp.get("context_length"))
                                .and_then(Value::as_u64)
                        })
                        .or_else(|| item.get("context_window").and_then(Value::as_u64))
                        .or_else(|| item.get("max_model_len").and_then(Value::as_u64))
                        .map(|n| n.min(u32::MAX as u64) as u32);

                    let label = item
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(id)
                        .to_string();

                    let thinking_levels =
                        Some(infer_openai_compat_thinking_levels(id, supports_reasoning));
                    out.push(ExternalProviderModel {
                        id: id.to_string(),
                        label,
                        context_length: ctx,
                        enabled: false,
                        supports_vision,
                        supports_tools: true,
                        supports_reasoning,
                        thinking_levels,
                        available: true,
                    });
                }
            }
        }
    }

    out
}

const MODEL_UNAVAILABLE_MARKER: &str = "is no longer available on";

fn is_model_unavailable_http_error(status: reqwest::StatusCode, body: &str, detail: &str) -> bool {
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::GONE {
        return true;
    }
    if status == reqwest::StatusCode::BAD_REQUEST {
        let combined = format!(
            "{} {}",
            body.to_ascii_lowercase(),
            detail.to_ascii_lowercase()
        );
        return combined.contains("model_not_found")
            || combined.contains("not_found_error")
            || combined.contains("model not found")
            || combined.contains("is not found")
            || combined.contains("does not exist")
            || combined.contains("no longer available")
            || combined.contains("no longer supported")
            || combined.contains("has been deprecated")
            || combined.contains("decommissioned")
            || combined.contains("unknown model");
    }
    false
}

fn format_provider_http_error(
    provider_name: &str,
    upstream_model: &str,
    status: reqwest::StatusCode,
    body: &str,
    detail: &str,
) -> SymphonyError {
    if is_model_unavailable_http_error(status, body, detail) {
        SymphonyError::Inference(format!(
            "Model '{upstream_model}' {MODEL_UNAVAILABLE_MARKER} {provider_name} (HTTP {}: {detail}). Choose a replacement model.",
            status.as_u16()
        ))
    } else {
        SymphonyError::Inference(format!(
            "{provider_name} returned HTTP {}: {detail}",
            status.as_u16()
        ))
    }
}

/// Returns true when an inference error indicates the upstream provider removed or retired the requested model.
pub fn is_model_unavailable_error(err: &SymphonyError) -> bool {
    err.to_string().contains(MODEL_UNAVAILABLE_MARKER)
}

/// Streams a chat completion (with optional tool calling) from an external AI provider.
pub async fn stream_provider_chat<F>(
    provider: &ExternalProviderConfig,
    api_key: Option<&str>,
    upstream_model: &str,
    messages: &[AgentChatMessage],
    tools: &[Value],
    options: &ChatCompletionOptions,
    on_delta: F,
) -> Result<ToolChatCompletionOutput>
where
    F: FnMut(&str),
{
    match provider.protocol {
        ExternalProviderProtocol::OpenAiCompatible => {
            stream_openai_chat(
                provider,
                api_key,
                upstream_model,
                messages,
                tools,
                options,
                on_delta,
            )
            .await
        }
        ExternalProviderProtocol::Anthropic => {
            stream_anthropic_chat(
                provider,
                api_key,
                upstream_model,
                messages,
                tools,
                options,
                on_delta,
            )
            .await
        }
        ExternalProviderProtocol::Gemini => {
            stream_gemini_chat(
                provider,
                api_key,
                upstream_model,
                messages,
                tools,
                options,
                on_delta,
            )
            .await
        }
    }
}

async fn stream_openai_chat<F>(
    provider: &ExternalProviderConfig,
    api_key: Option<&str>,
    upstream_model: &str,
    messages: &[AgentChatMessage],
    tools: &[Value],
    options: &ChatCompletionOptions,
    mut on_delta: F,
) -> Result<ToolChatCompletionOutput>
where
    F: FnMut(&str),
{
    let base = normalize_base_url(&provider.base_url)?;
    let url = format!("{base}/chat/completions");
    let client = build_http_client(None)?;

    let openai_messages = prepare_openai_messages(&base, upstream_model, messages);
    let mut payload = json!({
        "model": upstream_model,
        "messages": openai_messages,
        "stream": true,
    });
    if !tools.is_empty() {
        payload["tools"] = json!(tools);
        payload["tool_choice"] = json!("auto");
    }
    apply_openai_sampling_params(&mut payload, upstream_model, options);
    apply_openai_thinking_level(
        &mut payload,
        provider,
        upstream_model,
        options.thinking_level,
    );

    let mut req = client.post(&url).json(&payload);
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.bearer_auth(key);
    }

    let started = Instant::now();
    let resp = send_cancellable(req, options.cancel_token.as_ref()).await?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let detail = extract_error_message(&body).unwrap_or_else(|| body.clone());
        return Err(format_provider_http_error(
            &provider.name,
            upstream_model,
            status,
            &body,
            &detail,
        ));
    }

    let mut content = String::new();
    let mut in_reasoning = false;
    let mut tool_acc: BTreeMap<usize, StreamedToolCall> = BTreeMap::new();
    let mut tokens_generated: u32 = 0;
    let mut prompt_tokens: Option<u32> = None;
    let mut first_token_ms: Option<u64> = None;
    let mut truncated = false;

    let mut line_buf = String::new();
    let mut byte_stream = resp.bytes_stream();

    while let Some(chunk_res) =
        next_chunk_cancellable(&mut byte_stream, options.cancel_token.as_ref()).await?
    {
        let chunk =
            chunk_res.map_err(|e| SymphonyError::Inference(format!("stream read error: {e}")))?;
        line_buf.push_str(&String::from_utf8_lossy(&chunk));

        while let Some(pos) = line_buf.find('\n') {
            let line = line_buf[..pos].trim().to_string();
            line_buf.drain(..=pos);
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                break;
            }
            if let Ok(evt) = serde_json::from_str::<Value>(data) {
                parse_openai_sse_chunk(
                    &evt,
                    started,
                    &mut first_token_ms,
                    &mut content,
                    &mut in_reasoning,
                    &mut tool_acc,
                    &mut tokens_generated,
                    &mut prompt_tokens,
                    &mut truncated,
                    &mut on_delta,
                )?;
            }
        }
    }

    if in_reasoning {
        content.push_str("</think>");
        on_delta("</think>");
    }

    let tool_calls = finalize_openai_tool_calls(tool_acc);
    let elapsed_secs = started.elapsed().as_secs_f32().max(0.001);
    if tokens_generated == 0 && !content.is_empty() {
        tokens_generated = (content.len() as u32 / 4).max(1);
    }

    Ok(ToolChatCompletionOutput {
        content,
        tool_calls,
        tokens_generated,
        tok_per_sec: tokens_generated as f32 / elapsed_secs,
        model_id: symphony_core::domain::format_external_model_id(&provider.id, upstream_model),
        prompt_tokens,
        cached_prompt_tokens: None,
        prefill_ms: first_token_ms,
        truncated,
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_openai_sse_chunk<F: FnMut(&str)>(
    evt: &Value,
    started: Instant,
    first_token_ms: &mut Option<u64>,
    content: &mut String,
    in_reasoning: &mut bool,
    tool_acc: &mut BTreeMap<usize, StreamedToolCall>,
    tokens_generated: &mut u32,
    prompt_tokens: &mut Option<u32>,
    truncated: &mut bool,
    on_delta: &mut F,
) -> Result<()> {
    if let Some(err_val) = evt.get("error").filter(|v| !v.is_null()) {
        let detail = err_val
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err_val.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("upstream stream error");
        return Err(SymphonyError::Inference(format!("stream error: {detail}")));
    }

    if let Some(usage) = evt.get("usage") {
        if let Some(ct) = usage.get("completion_tokens").and_then(Value::as_u64) {
            *tokens_generated = ct as u32;
        }
        if let Some(pt) = usage.get("prompt_tokens").and_then(Value::as_u64) {
            *prompt_tokens = Some(pt as u32);
            let cached = usage
                .pointer("/prompt_tokens_details/cached_tokens")
                .or_else(|| usage.get("prompt_cache_hit_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if cached > 0 {
                tracing::debug!(
                    prompt_tokens = pt,
                    cached_tokens = cached,
                    "OpenAI-compatible prompt cache hit"
                );
            }
        }
    }

    let Some(choice) = evt.get("choices").and_then(|c| c.get(0)) else {
        return Ok(());
    };
    if choice.get("finish_reason").and_then(Value::as_str) == Some("length") {
        *truncated = true;
    }

    let Some(delta) = choice.get("delta") else {
        return Ok(());
    };

    if let Some(reasoning) = delta
        .get("reasoning_content")
        .or_else(|| delta.get("reasoning"))
        .and_then(Value::as_str)
    {
        if !reasoning.is_empty() {
            if first_token_ms.is_none() {
                *first_token_ms = Some(started.elapsed().as_millis() as u64);
            }
            if !*in_reasoning {
                *in_reasoning = true;
                content.push_str("<think>");
                on_delta("<think>");
            }
            content.push_str(reasoning);
            on_delta(reasoning);
        }
    }

    if let Some(text) = delta.get("content").and_then(Value::as_str) {
        if !text.is_empty() {
            if first_token_ms.is_none() {
                *first_token_ms = Some(started.elapsed().as_millis() as u64);
            }
            if *in_reasoning {
                *in_reasoning = false;
                content.push_str("</think>");
                on_delta("</think>");
            }
            content.push_str(text);
            on_delta(text);
        }
    }

    if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
        for tc in tcs {
            let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let entry = tool_acc.entry(idx).or_insert_with(|| StreamedToolCall {
                id: next_synthetic_call_id(&format!("call_{idx}")),
                ..Default::default()
            });
            if let Some(id) = tc.get("id").and_then(Value::as_str) {
                if !id.is_empty() {
                    entry.id = id.to_string();
                }
            }
            if let Some(sig) = extract_openai_tool_call_thought_signature(tc) {
                entry.thought_signature = Some(sig);
            }
            if let Some(func) = tc.get("function") {
                if let Some(name) = func.get("name").and_then(Value::as_str) {
                    entry.name.push_str(name);
                }
                if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                    entry.raw_args.push_str(args);
                }
            }
        }
    }
    Ok(())
}

fn finalize_openai_tool_calls(tool_acc: BTreeMap<usize, StreamedToolCall>) -> Vec<ToolCallRequest> {
    tool_acc
        .into_values()
        .filter(|tc| !tc.name.trim().is_empty())
        .map(|tc| {
            let arguments = if tc.raw_args.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(&tc.raw_args).unwrap_or_else(|e| {
                    json!({
                        crate::tool_parser::MALFORMED_TOOL_ARGS_ERROR_KEY: format!("invalid JSON arguments: {e}")
                    })
                })
            };
            ToolCallRequest {
                id: tc.id,
                name: tc.name,
                arguments,
                thought_signature: tc.thought_signature,
            }
        })
        .collect()
}

/// Attaches Anthropic ephemeral prompt-caching breakpoints (`cache_control`) to up to
/// 4 stable prefix boundaries: last tool definition, system prompt block, and the last
/// two user turns (so turn N reads turn N-1's cache and writes turn N's cache).
fn build_anthropic_chat_payload(
    provider: &ExternalProviderConfig,
    upstream_model: &str,
    messages: &[AgentChatMessage],
    tools: &[Value],
    options: &ChatCompletionOptions,
) -> Value {
    let (system_prompt, mut anthropic_msgs) = convert_messages_to_anthropic(messages);

    // Mark the last block of up to the two most recent `user` turns as ephemeral cache
    // breakpoints so multi-turn agent loops hit the prior turn's cache and extend it.
    let user_indices: Vec<usize> = anthropic_msgs
        .iter()
        .enumerate()
        .filter_map(|(idx, m)| {
            (m.get("role").and_then(Value::as_str) == Some("user")).then_some(idx)
        })
        .collect();
    for &uidx in user_indices.iter().rev().take(2) {
        if let Some(last_block) = anthropic_msgs[uidx]
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .and_then(|arr| arr.last_mut())
            .and_then(Value::as_object_mut)
        {
            last_block.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
        }
    }

    let mut payload = json!({
        "model": upstream_model,
        "max_tokens": options.max_tokens.unwrap_or(4096),
        "messages": anthropic_msgs,
        "stream": true,
    });
    if !system_prompt.is_empty() {
        payload["system"] = json!([{
            "type": "text",
            "text": system_prompt,
            "cache_control": { "type": "ephemeral" },
        }]);
    }
    if let Some(temp) = options.temperature {
        payload["temperature"] = json!(temp);
    }
    apply_anthropic_thinking_level(
        &mut payload,
        provider,
        upstream_model,
        options.thinking_level,
    );
    if !tools.is_empty() {
        let mut converted_tools: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                let func = t.get("function")?;
                Some(json!({
                    "name": func.get("name")?.as_str()?,
                    "description": func.get("description").and_then(Value::as_str).unwrap_or(""),
                    "input_schema": func.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                }))
            })
            .collect();
        if let Some(last_tool) = converted_tools.last_mut().and_then(Value::as_object_mut) {
            last_tool.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
        }
        if !converted_tools.is_empty() {
            payload["tools"] = json!(converted_tools);
        }
    }
    payload
}

async fn stream_anthropic_chat<F>(
    provider: &ExternalProviderConfig,
    api_key: Option<&str>,
    upstream_model: &str,
    messages: &[AgentChatMessage],
    tools: &[Value],
    options: &ChatCompletionOptions,
    mut on_delta: F,
) -> Result<ToolChatCompletionOutput>
where
    F: FnMut(&str),
{
    let base = normalize_base_url(&provider.base_url)?;
    let url = if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    };
    let client = build_http_client(None)?;
    let payload = build_anthropic_chat_payload(provider, upstream_model, messages, tools, options);

    let mut req = client
        .post(&url)
        .header("anthropic-version", ANTHROPIC_API_VERSION)
        .json(&payload);
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.header("x-api-key", key);
    }

    let started = Instant::now();
    let resp = send_cancellable(req, options.cancel_token.as_ref()).await?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let detail = extract_error_message(&body).unwrap_or_else(|| body.clone());
        return Err(format_provider_http_error(
            &provider.name,
            upstream_model,
            status,
            &body,
            &detail,
        ));
    }

    let mut content = String::new();
    let mut tool_acc: BTreeMap<usize, StreamedToolCall> = BTreeMap::new();
    let mut tokens_generated: u32 = 0;
    let mut prompt_tokens: Option<u32> = None;
    let mut first_token_ms: Option<u64> = None;
    let mut truncated = false;

    let mut line_buf = String::new();
    let mut byte_stream = resp.bytes_stream();

    while let Some(chunk_res) =
        next_chunk_cancellable(&mut byte_stream, options.cancel_token.as_ref()).await?
    {
        let chunk =
            chunk_res.map_err(|e| SymphonyError::Inference(format!("stream read error: {e}")))?;
        line_buf.push_str(&String::from_utf8_lossy(&chunk));

        while let Some(pos) = line_buf.find('\n') {
            let line = line_buf[..pos].trim().to_string();
            line_buf.drain(..=pos);
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            if let Ok(evt) = serde_json::from_str::<Value>(data) {
                parse_anthropic_sse_chunk(
                    &evt,
                    started,
                    &mut first_token_ms,
                    &mut content,
                    &mut tool_acc,
                    &mut tokens_generated,
                    &mut prompt_tokens,
                    &mut truncated,
                    &mut on_delta,
                )?;
            }
        }
    }

    let tool_calls = finalize_openai_tool_calls(tool_acc);
    let elapsed_secs = started.elapsed().as_secs_f32().max(0.001);
    if tokens_generated == 0 && !content.is_empty() {
        tokens_generated = (content.len() as u32 / 4).max(1);
    }

    Ok(ToolChatCompletionOutput {
        content,
        tool_calls,
        tokens_generated,
        tok_per_sec: tokens_generated as f32 / elapsed_secs,
        model_id: symphony_core::domain::format_external_model_id(&provider.id, upstream_model),
        prompt_tokens,
        cached_prompt_tokens: None,
        prefill_ms: first_token_ms,
        truncated,
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_anthropic_sse_chunk<F: FnMut(&str)>(
    evt: &Value,
    started: Instant,
    first_token_ms: &mut Option<u64>,
    content: &mut String,
    tool_acc: &mut BTreeMap<usize, StreamedToolCall>,
    tokens_generated: &mut u32,
    prompt_tokens: &mut Option<u32>,
    truncated: &mut bool,
    on_delta: &mut F,
) -> Result<()> {
    let evt_type = evt.get("type").and_then(Value::as_str).unwrap_or("");
    match evt_type {
        "error" => {
            let detail = evt
                .pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| evt.pointer("/error/type").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Anthropic stream error");
            return Err(SymphonyError::Inference(format!("stream error: {detail}")));
        }
        "message_start" => {
            if let Some(usage) = evt.pointer("/message/usage") {
                let base_in = usage
                    .get("input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let cache_read = usage
                    .get("cache_read_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let cache_create = usage
                    .get("cache_creation_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let total_in = base_in
                    .saturating_add(cache_read)
                    .saturating_add(cache_create);
                if total_in > 0 {
                    *prompt_tokens = Some(total_in as u32);
                }
                if cache_read > 0 || cache_create > 0 {
                    tracing::debug!(
                        input_tokens = base_in,
                        cache_read_input_tokens = cache_read,
                        cache_creation_input_tokens = cache_create,
                        total_prompt_tokens = total_in,
                        "Anthropic prompt cache usage"
                    );
                }
            }
        }
        "content_block_start" => {
            let idx = evt.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(block) = evt.get("content_block") {
                if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                    let id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("toolu_0")
                        .to_string();
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    tool_acc.insert(
                        idx,
                        StreamedToolCall {
                            id,
                            name,
                            raw_args: String::new(),
                            thought_signature: None,
                        },
                    );
                }
            }
        }
        "content_block_delta" => {
            let idx = evt.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(delta) = evt.get("delta") {
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                if first_token_ms.is_none() {
                                    *first_token_ms = Some(started.elapsed().as_millis() as u64);
                                }
                                content.push_str(text);
                                on_delta(text);
                            }
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                            if let Some(entry) = tool_acc.get_mut(&idx) {
                                entry.raw_args.push_str(partial);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "message_delta" => {
            if evt.pointer("/delta/stop_reason").and_then(Value::as_str) == Some("max_tokens") {
                *truncated = true;
            }
            if let Some(out) = evt.pointer("/usage/output_tokens").and_then(Value::as_u64) {
                *tokens_generated = out as u32;
            }
        }
        _ => {}
    }
    Ok(())
}

fn push_anthropic_turn(out: &mut Vec<Value>, role: &str, mut blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.get("role").and_then(Value::as_str) == Some(role) {
            if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut) {
                arr.append(&mut blocks);
                return;
            }
        }
    }
    out.push(json!({ "role": role, "content": blocks }));
}

fn convert_messages_to_anthropic(messages: &[AgentChatMessage]) -> (String, Vec<Value>) {
    let mut system_parts = Vec::new();
    let mut out = Vec::new();

    for msg in messages {
        if msg.role == "system" {
            if let Some(text) = msg.content.as_deref() {
                if !text.trim().is_empty() {
                    system_parts.push(text.trim().to_string());
                }
            }
            continue;
        }

        if msg.role == "tool" {
            let tool_use_id = msg.tool_call_id.as_deref().unwrap_or("toolu_0");
            let text = msg.content.as_deref().unwrap_or("");
            push_anthropic_turn(
                &mut out,
                "user",
                vec![json!({
                    "type": "tool_result",
                    "tool_use_id": tool_use_id,
                    "content": text,
                })],
            );
            continue;
        }

        let role = if msg.role == "assistant" {
            "assistant"
        } else {
            "user"
        };

        let mut blocks: Vec<Value> = Vec::new();
        if let Some(parts) = &msg.content_parts {
            for p in parts {
                match p {
                    ContentPart::Text { text } if !text.is_empty() => {
                        blocks.push(json!({ "type": "text", "text": text }));
                    }
                    ContentPart::ImageUrl { image_url } => {
                        if let Some((media_type, data)) = parse_data_url(&image_url.url) {
                            blocks.push(json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": media_type,
                                    "data": data,
                                }
                            }));
                        }
                    }
                    _ => {}
                }
            }
        } else if let Some(text) = msg.content.as_deref() {
            if !text.is_empty() {
                blocks.push(json!({ "type": "text", "text": text }));
            }
        }

        if let Some(tcs) = &msg.tool_calls {
            for tc in tcs {
                let id = tc.get("id").and_then(Value::as_str).unwrap_or("toolu_0");
                let name = tc
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let input = tc
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or_else(|| json!({}));
                blocks.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": input,
                }));
            }
        }

        if blocks.is_empty() && role == "assistant" {
            if let Some(rc) = msg
                .reasoning_content
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                blocks.push(json!({
                    "type": "text",
                    "text": format!("[Interrupted reasoning]\n{rc}"),
                }));
            }
        }

        push_anthropic_turn(&mut out, role, blocks);
    }

    (system_parts.join("\n\n"), out)
}

fn infer_gemini_thinking_levels(model_id: &str, supports_reasoning: bool) -> Vec<ThinkingLevel> {
    if !supports_reasoning {
        return Vec::new();
    }
    let lower = model_id.to_ascii_lowercase();
    if lower.contains("gemini-3") || lower.contains("gemini-4") {
        if lower.contains("pro") {
            vec![
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
            ]
        } else {
            vec![
                ThinkingLevel::Off,
                ThinkingLevel::Minimal,
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
            ]
        }
    } else if lower.contains("pro") {
        vec![
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
        ]
    } else {
        vec![
            ThinkingLevel::Off,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
        ]
    }
}

fn infer_anthropic_thinking_levels(model_id: &str, supports_reasoning: bool) -> Vec<ThinkingLevel> {
    if !supports_reasoning {
        return Vec::new();
    }
    let lower = model_id.to_ascii_lowercase();
    if lower.contains("claude-opus-4")
        || lower.contains("claude-sonnet-4")
        || lower.contains("claude-4")
    {
        vec![
            ThinkingLevel::Off,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::Max,
        ]
    } else {
        vec![
            ThinkingLevel::Off,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
        ]
    }
}

fn infer_openai_compat_thinking_levels(
    model_id: &str,
    supports_reasoning: bool,
) -> Vec<ThinkingLevel> {
    if !supports_reasoning {
        return Vec::new();
    }
    let lower = model_id.to_ascii_lowercase();
    let short = lower.rsplit('/').next().unwrap_or(&lower);
    // Models with fixed always-on reasoning and no user effort parameter.
    if short.contains("deepseek-reasoner")
        || short.contains("deepseek-r1")
        || short.starts_with("qwq")
    {
        return Vec::new();
    }
    if short.starts_with("gpt-5.2") || short.starts_with("gpt-5.3") || short.starts_with("gpt-5.4")
    {
        return vec![
            ThinkingLevel::Off,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::Xhigh,
        ];
    }
    if short.starts_with("gpt-5") {
        return vec![
            ThinkingLevel::Minimal,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
        ];
    }
    if short.starts_with("o1") || short.starts_with("o3") || short.starts_with("o4") {
        return vec![
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
        ];
    }
    if short.starts_with("claude-") {
        return infer_anthropic_thinking_levels(short, true);
    }
    if short.starts_with("gemini-") {
        return infer_gemini_thinking_levels(short, true);
    }
    if short.starts_with("qwen3") || short.starts_with("qwen4") || short.starts_with("gemma-4") {
        return vec![ThinkingLevel::Off, ThinkingLevel::On];
    }
    vec![
        ThinkingLevel::Off,
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
    ]
}

fn provider_model_thinking_levels(
    provider: &ExternalProviderConfig,
    upstream_model: &str,
) -> Option<Vec<ThinkingLevel>> {
    if let Some(model) = provider
        .models
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(upstream_model))
    {
        if let Some(ref levels) = model.thinking_levels {
            return Some(levels.clone());
        }
        return Some(match provider.protocol {
            ExternalProviderProtocol::Gemini => {
                infer_gemini_thinking_levels(&model.id, model.supports_reasoning)
            }
            ExternalProviderProtocol::Anthropic => {
                infer_anthropic_thinking_levels(&model.id, model.supports_reasoning)
            }
            ExternalProviderProtocol::OpenAiCompatible => {
                infer_openai_compat_thinking_levels(&model.id, model.supports_reasoning)
            }
        });
    }
    None
}

fn apply_openai_thinking_level(
    payload: &mut Value,
    provider: &ExternalProviderConfig,
    upstream_model: &str,
    level: Option<ThinkingLevel>,
) {
    let Some(level) = level else {
        return;
    };
    let supported = provider_model_thinking_levels(provider, upstream_model);
    let effective = level.resolve_for_supported(supported.as_deref());
    if effective == ThinkingLevel::Auto {
        return;
    }
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    if let Some(levels) = supported.as_deref() {
        if levels.is_empty() {
            return;
        }
        if !levels.iter().any(|l| l.is_effort_tier()) {
            // Binary-only reasoning toggle (e.g. OpenRouter Qwen/Gemma).
            obj.insert(
                "reasoning".into(),
                json!({ "enabled": effective == ThinkingLevel::On }),
            );
            return;
        }
    }
    if let Some(effort) = effective.reasoning_effort() {
        obj.insert("reasoning_effort".into(), json!(effort));
    }
}

fn apply_anthropic_thinking_level(
    payload: &mut Value,
    provider: &ExternalProviderConfig,
    upstream_model: &str,
    level: Option<ThinkingLevel>,
) {
    let Some(level) = level else {
        return;
    };
    let supported = provider_model_thinking_levels(provider, upstream_model);
    let effective = level.resolve_for_supported(supported.as_deref());
    if matches!(effective, ThinkingLevel::Auto | ThinkingLevel::Off) {
        return;
    }
    let budget: u32 = match effective {
        ThinkingLevel::Minimal => 1024,
        ThinkingLevel::Low => 2048,
        ThinkingLevel::Medium | ThinkingLevel::On => 8192,
        ThinkingLevel::High => 16384,
        ThinkingLevel::Max | ThinkingLevel::Xhigh => 32768,
        ThinkingLevel::Auto | ThinkingLevel::Off => return,
    };
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    // Anthropic requires `max_tokens > thinking.budget_tokens` and disallows custom `temperature`.
    let current_max = obj
        .get("max_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(4096) as u32;
    if current_max <= budget {
        obj.insert("max_tokens".into(), json!(budget.saturating_add(4096)));
    }
    obj.remove("temperature");
    obj.insert(
        "thinking".into(),
        json!({ "type": "enabled", "budget_tokens": budget }),
    );
}

fn gemini_model_supports_reasoning(
    provider: &ExternalProviderConfig,
    upstream_model: &str,
) -> bool {
    if let Some(model) = provider
        .models
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(upstream_model))
    {
        return model.supports_reasoning;
    }
    let lower = upstream_model.to_ascii_lowercase();
    lower.contains("thinking")
        || lower.contains("2.5")
        || lower.contains("gemini-3")
        || lower.contains("gemini-4")
}

fn build_gemini_generation_config(
    provider: &ExternalProviderConfig,
    upstream_model: &str,
    options: &ChatCompletionOptions,
) -> serde_json::Map<String, Value> {
    let mut gen_cfg = serde_json::Map::new();
    if let Some(temp) = options.temperature {
        gen_cfg.insert("temperature".into(), json!(temp));
    }
    if let Some(max_tok) = options.max_tokens {
        gen_cfg.insert("maxOutputTokens".into(), json!(max_tok));
    }
    if !gemini_model_supports_reasoning(provider, upstream_model) {
        return gen_cfg;
    }
    let supported = provider_model_thinking_levels(provider, upstream_model);
    let effective = options
        .thinking_level
        .unwrap_or(ThinkingLevel::Auto)
        .resolve_for_supported(supported.as_deref());
    if effective == ThinkingLevel::Off {
        return gen_cfg;
    }
    let lower = upstream_model.to_ascii_lowercase();
    let mut thinking_cfg = serde_json::Map::new();
    thinking_cfg.insert("includeThoughts".into(), json!(true));
    if lower.contains("gemini-3") || lower.contains("gemini-4") {
        let level_str = match effective {
            ThinkingLevel::Minimal => Some("MINIMAL"),
            ThinkingLevel::Low => Some("LOW"),
            ThinkingLevel::Medium => Some("MEDIUM"),
            ThinkingLevel::High | ThinkingLevel::Xhigh | ThinkingLevel::Max => Some("HIGH"),
            ThinkingLevel::Auto | ThinkingLevel::Off | ThinkingLevel::On => None,
        };
        if let Some(lvl) = level_str {
            thinking_cfg.insert("thinkingLevel".into(), json!(lvl));
        }
    } else {
        let budget = match effective {
            ThinkingLevel::Minimal => Some(512),
            ThinkingLevel::Low => Some(1024),
            ThinkingLevel::Medium => Some(4096),
            ThinkingLevel::High | ThinkingLevel::Xhigh | ThinkingLevel::Max => Some(16384),
            ThinkingLevel::Auto | ThinkingLevel::Off | ThinkingLevel::On => None,
        };
        if let Some(b) = budget {
            thinking_cfg.insert("thinkingBudget".into(), json!(b));
        }
    }
    gen_cfg.insert("thinkingConfig".into(), Value::Object(thinking_cfg));
    gen_cfg
}

async fn stream_gemini_chat<F>(
    provider: &ExternalProviderConfig,
    api_key: Option<&str>,
    upstream_model: &str,
    messages: &[AgentChatMessage],
    tools: &[Value],
    options: &ChatCompletionOptions,
    mut on_delta: F,
) -> Result<ToolChatCompletionOutput>
where
    F: FnMut(&str),
{
    let base = normalize_base_url(&provider.base_url)?;
    let url = format!("{base}/models/{upstream_model}:streamGenerateContent?alt=sse");
    let client = build_http_client(None)?;

    let (system_prompt, contents) = convert_messages_to_gemini(messages);
    let mut payload = json!({ "contents": contents });
    if !system_prompt.is_empty() {
        payload["systemInstruction"] = json!({
            "parts": [{ "text": system_prompt }]
        });
    }
    let gen_cfg = build_gemini_generation_config(provider, upstream_model, options);
    if !gen_cfg.is_empty() {
        payload["generationConfig"] = Value::Object(gen_cfg);
    }
    if !tools.is_empty() {
        let decls: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                let func = t.get("function")?;
                let raw_params = func
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                Some(json!({
                    "name": func.get("name")?.as_str()?,
                    "description": func.get("description").and_then(Value::as_str).unwrap_or(""),
                    "parameters": sanitize_gemini_schema(&raw_params),
                }))
            })
            .collect();
        if !decls.is_empty() {
            payload["tools"] = json!([{ "functionDeclarations": decls }]);
        }
    }

    let mut req = client.post(&url).json(&payload);
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.header("x-goog-api-key", key);
    }

    let started = Instant::now();
    let resp = send_cancellable(req, options.cancel_token.as_ref()).await?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let detail = extract_error_message(&body).unwrap_or_else(|| body.clone());
        return Err(format_provider_http_error(
            &provider.name,
            upstream_model,
            status,
            &body,
            &detail,
        ));
    }

    let mut content = String::new();
    let mut in_reasoning = false;
    let mut tool_calls: Vec<ToolCallRequest> = Vec::new();
    let mut tokens_generated: u32 = 0;
    let mut prompt_tokens: Option<u32> = None;
    let mut first_token_ms: Option<u64> = None;
    let mut truncated = false;

    let mut line_buf = String::new();
    let mut byte_stream = resp.bytes_stream();

    while let Some(chunk_res) =
        next_chunk_cancellable(&mut byte_stream, options.cancel_token.as_ref()).await?
    {
        let chunk =
            chunk_res.map_err(|e| SymphonyError::Inference(format!("stream read error: {e}")))?;
        line_buf.push_str(&String::from_utf8_lossy(&chunk));

        while let Some(pos) = line_buf.find('\n') {
            let line = line_buf[..pos].trim().to_string();
            line_buf.drain(..=pos);
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            if let Ok(evt) = serde_json::from_str::<Value>(data) {
                parse_gemini_sse_chunk(
                    &evt,
                    started,
                    &mut first_token_ms,
                    &mut content,
                    &mut in_reasoning,
                    &mut tool_calls,
                    &mut tokens_generated,
                    &mut prompt_tokens,
                    &mut truncated,
                    &mut on_delta,
                )?;
            }
        }
    }

    if in_reasoning {
        content.push_str("</think>");
        on_delta("</think>");
    }

    let elapsed_secs = started.elapsed().as_secs_f32().max(0.001);
    if tokens_generated == 0 && !content.is_empty() {
        tokens_generated = (content.len() as u32 / 4).max(1);
    }

    Ok(ToolChatCompletionOutput {
        content,
        tool_calls,
        tokens_generated,
        tok_per_sec: tokens_generated as f32 / elapsed_secs,
        model_id: symphony_core::domain::format_external_model_id(&provider.id, upstream_model),
        prompt_tokens,
        cached_prompt_tokens: None,
        prefill_ms: first_token_ms,
        truncated,
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_gemini_sse_chunk<F: FnMut(&str)>(
    evt: &Value,
    started: Instant,
    first_token_ms: &mut Option<u64>,
    content: &mut String,
    in_reasoning: &mut bool,
    tool_calls: &mut Vec<ToolCallRequest>,
    tokens_generated: &mut u32,
    prompt_tokens: &mut Option<u32>,
    truncated: &mut bool,
    on_delta: &mut F,
) -> Result<()> {
    if let Some(err_val) = evt.get("error").filter(|v| !v.is_null()) {
        let detail = err_val
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err_val.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Gemini stream error");
        return Err(SymphonyError::Inference(format!("stream error: {detail}")));
    }

    if let Some(usage) = evt.get("usageMetadata") {
        if let Some(ct) = usage.get("candidatesTokenCount").and_then(Value::as_u64) {
            *tokens_generated = ct as u32;
        }
        if let Some(pt) = usage.get("promptTokenCount").and_then(Value::as_u64) {
            *prompt_tokens = Some(pt as u32);
            let cached = usage
                .get("cachedContentTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if cached > 0 {
                tracing::debug!(
                    prompt_tokens = pt,
                    cached_content_tokens = cached,
                    "Gemini implicit prompt cache hit"
                );
            }
        }
    }

    let Some(cand) = evt.get("candidates").and_then(|c| c.get(0)) else {
        return Ok(());
    };
    if cand.get("finishReason").and_then(Value::as_str) == Some("MAX_TOKENS") {
        *truncated = true;
    }
    if let Some(parts) = cand.pointer("/content/parts").and_then(Value::as_array) {
        for part in parts {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    if first_token_ms.is_none() {
                        *first_token_ms = Some(started.elapsed().as_millis() as u64);
                    }
                    let is_thought = part
                        .get("thought")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if is_thought {
                        if !*in_reasoning {
                            *in_reasoning = true;
                            content.push_str("<think>");
                            on_delta("<think>");
                        }
                    } else if *in_reasoning {
                        *in_reasoning = false;
                        content.push_str("</think>");
                        on_delta("</think>");
                    }
                    content.push_str(text);
                    on_delta(text);
                }
            }
            if let Some(fc) = part.get("functionCall") {
                if *in_reasoning {
                    *in_reasoning = false;
                    content.push_str("</think>");
                    on_delta("</think>");
                }
                if let Some(name) = fc.get("name").and_then(Value::as_str) {
                    let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                    let thought_signature = part
                        .get("thoughtSignature")
                        .or_else(|| part.get("thought_signature"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let call_id = fc
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| next_synthetic_call_id("gemini_call"));
                    tool_calls.push(ToolCallRequest {
                        id: call_id,
                        name: name.to_string(),
                        arguments: args,
                        thought_signature,
                    });
                }
            }
        }
    }
    Ok(())
}

fn push_gemini_turn(out: &mut Vec<Value>, role: &str, mut parts: Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.get("role").and_then(Value::as_str) == Some(role) {
            if let Some(arr) = last.get_mut("parts").and_then(Value::as_array_mut) {
                arr.append(&mut parts);
                return;
            }
        }
    }
    out.push(json!({ "role": role, "parts": parts }));
}

fn convert_messages_to_gemini(messages: &[AgentChatMessage]) -> (String, Vec<Value>) {
    let mut system_parts = Vec::new();
    let mut out = Vec::new();
    let mut call_id_to_name: HashMap<String, String> = HashMap::new();

    for msg in messages {
        if msg.role == "system" {
            if let Some(text) = msg.content.as_deref() {
                if !text.trim().is_empty() {
                    system_parts.push(text.trim().to_string());
                }
            }
            continue;
        }

        if msg.role == "tool" {
            let name = msg
                .tool_call_id
                .as_deref()
                .and_then(|id| call_id_to_name.get(id).map(String::as_str))
                .or(msg.tool_call_id.as_deref())
                .unwrap_or("tool");
            let text = msg.content.as_deref().unwrap_or("");
            push_gemini_turn(
                &mut out,
                "user",
                vec![json!({
                    "functionResponse": {
                        "name": name,
                        "response": { "output": text }
                    }
                })],
            );
            continue;
        }

        let role = if msg.role == "assistant" {
            "model"
        } else {
            "user"
        };
        let mut parts: Vec<Value> = Vec::new();

        if let Some(cparts) = &msg.content_parts {
            for p in cparts {
                match p {
                    ContentPart::Text { text } if !text.is_empty() => {
                        parts.push(json!({ "text": text }));
                    }
                    ContentPart::ImageUrl { image_url } => {
                        if let Some((mime_type, data)) = parse_data_url(&image_url.url) {
                            parts.push(json!({
                                "inlineData": { "mimeType": mime_type, "data": data }
                            }));
                        }
                    }
                    _ => {}
                }
            }
        } else if let Some(text) = msg.content.as_deref() {
            if !text.is_empty() {
                parts.push(json!({ "text": text }));
            }
        }

        if let Some(tcs) = &msg.tool_calls {
            for tc in tcs {
                let name = tc
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(id) = tc.get("id").and_then(Value::as_str) {
                    if !id.is_empty() && !name.is_empty() {
                        call_id_to_name.insert(id.to_string(), name.to_string());
                    }
                }
                let args = tc
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or_else(|| json!({}));
                let mut part = json!({
                    "functionCall": { "name": name, "args": args }
                });
                if let Some(sig) = tc
                    .get("thought_signature")
                    .or_else(|| tc.pointer("/extra_content/google/thought_signature"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    part["thoughtSignature"] = Value::String(sig.to_string());
                }
                parts.push(part);
            }
        }

        if parts.is_empty() && role == "model" {
            if let Some(rc) = msg
                .reasoning_content
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(json!({ "text": format!("[Interrupted reasoning]\n{rc}") }));
            }
        }

        push_gemini_turn(&mut out, role, parts);
    }

    (system_parts.join("\n\n"), out)
}

fn parse_data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.strip_suffix(";base64").unwrap_or(meta);
    if mime.is_empty() || data.is_empty() {
        return None;
    }
    Some((mime, data))
}

async fn send_cancellable(
    req: reqwest::RequestBuilder,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<reqwest::Response> {
    if let Some(token) = cancel {
        tokio::select! {
            _ = token.cancelled() => Err(SymphonyError::Inference("generation cancelled".into())),
            res = req.send() => res.map_err(|e| SymphonyError::Inference(format!("provider request failed: {e}"))),
        }
    } else {
        req.send()
            .await
            .map_err(|e| SymphonyError::Inference(format!("provider request failed: {e}")))
    }
}

async fn next_chunk_cancellable<S, T>(
    stream: &mut S,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<Option<T>>
where
    S: futures_util::Stream<Item = T> + Unpin,
{
    if let Some(token) = cancel {
        tokio::select! {
            _ = token.cancelled() => Err(SymphonyError::Inference("generation cancelled".into())),
            item = stream.next() => Ok(item),
        }
    } else {
        Ok(stream.next().await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_sse_text_and_tool_calls() {
        let mut content = String::new();
        let mut in_reasoning = false;
        let mut tool_acc = BTreeMap::new();
        let mut tokens = 0;
        let mut prompt_tokens = None;
        let mut first_ms = None;
        let mut truncated = false;
        let mut streamed = String::new();

        let evt1 = json!({
            "choices": [{ "delta": { "content": "Hello " }, "finish_reason": null }]
        });
        let evt2 = json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_abc",
                        "function": { "name": "read_file", "arguments": "{\"path\":" }
                    }]
                },
                "finish_reason": null
            }]
        });
        let evt3 = json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "function": { "arguments": "\"README.md\"}" }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "prompt_tokens": 12, "completion_tokens": 8 }
        });

        let started = Instant::now();
        for evt in [&evt1, &evt2, &evt3] {
            parse_openai_sse_chunk(
                evt,
                started,
                &mut first_ms,
                &mut content,
                &mut in_reasoning,
                &mut tool_acc,
                &mut tokens,
                &mut prompt_tokens,
                &mut truncated,
                &mut |d| streamed.push_str(d),
            )
            .expect("openai sse chunk");
        }

        assert_eq!(content, "Hello ");
        assert_eq!(streamed, "Hello ");
        assert_eq!(tokens, 8);
        assert_eq!(prompt_tokens, Some(12));
        let calls = finalize_openai_tool_calls(tool_acc);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_abc");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "README.md");
    }

    #[test]
    fn parses_anthropic_sse_text_and_tool_use() {
        let mut content = String::new();
        let mut tool_acc = BTreeMap::new();
        let mut tokens = 0;
        let mut prompt_tokens = None;
        let mut first_ms = None;
        let mut truncated = false;
        let mut streamed = String::new();
        let started = Instant::now();

        let events = [
            json!({ "type": "message_start", "message": { "usage": { "input_tokens": 42 } } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Checking file." } }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "list_dir" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"dir\":\".\"}" } }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 19 } }),
        ];

        for evt in &events {
            parse_anthropic_sse_chunk(
                evt,
                started,
                &mut first_ms,
                &mut content,
                &mut tool_acc,
                &mut tokens,
                &mut prompt_tokens,
                &mut truncated,
                &mut |d| streamed.push_str(d),
            )
            .expect("anthropic sse chunk");
        }

        assert_eq!(content, "Checking file.");
        assert_eq!(prompt_tokens, Some(42));
        assert_eq!(tokens, 19);
        let calls = finalize_openai_tool_calls(tool_acc);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "list_dir");
        assert_eq!(calls[0].arguments["dir"], ".");
    }

    #[test]
    fn parses_gemini_sse_text_and_function_call() {
        let mut content = String::new();
        let mut in_reasoning = false;
        let mut tool_calls = Vec::new();
        let mut tokens = 0;
        let mut prompt_tokens = None;
        let mut first_ms = None;
        let mut truncated = false;
        let mut streamed = String::new();
        let started = Instant::now();

        let evt = json!({
            "candidates": [{
                "content": {
                    "parts": [
                        { "text": "Thinking about search", "thought": true },
                        { "text": "Done." },
                        {
                            "functionCall": { "name": "grep_search", "args": { "query": "foo" } },
                            "thoughtSignature": "sig_gemini_xyz"
                        }
                    ]
                },
                "finishReason": "STOP"
            }],
            "usageMetadata": { "promptTokenCount": 10, "candidatesTokenCount": 5 }
        });

        parse_gemini_sse_chunk(
            &evt,
            started,
            &mut first_ms,
            &mut content,
            &mut in_reasoning,
            &mut tool_calls,
            &mut tokens,
            &mut prompt_tokens,
            &mut truncated,
            &mut |d| streamed.push_str(d),
        )
        .expect("gemini sse chunk");

        assert_eq!(content, "<think>Thinking about search</think>Done.");
        assert_eq!(tokens, 5);
        assert_eq!(prompt_tokens, Some(10));
        assert_eq!(tool_calls.len(), 1);
        assert_eq!(tool_calls[0].name, "grep_search");
        assert_eq!(tool_calls[0].arguments["query"], "foo");
        assert_eq!(
            tool_calls[0].thought_signature.as_deref(),
            Some("sig_gemini_xyz")
        );
    }

    #[test]
    fn converts_gemini_multi_tool_history_with_thought_signature_and_merged_responses() {
        let calls = vec![
            ToolCallRequest {
                id: "gemini_call_1".into(),
                name: "read_file".into(),
                arguments: json!({ "path": "a.rs" }),
                thought_signature: Some("sig_turn_1".into()),
            },
            ToolCallRequest {
                id: "gemini_call_2".into(),
                name: "grep_search".into(),
                arguments: json!({ "query": "foo" }),
                thought_signature: None,
            },
        ];
        let messages = vec![
            AgentChatMessage::system("Be concise."),
            AgentChatMessage::user("Inspect the repo"),
            AgentChatMessage::assistant_with_tool_calls(None, &calls),
            AgentChatMessage::tool_result("gemini_call_1", "contents of a.rs"),
            AgentChatMessage::tool_result("gemini_call_2", "matches for foo"),
        ];

        let (sys, contents) = convert_messages_to_gemini(&messages);
        assert_eq!(sys, "Be concise.");
        // user -> model -> single merged user turn with both functionResponse parts
        assert_eq!(contents.len(), 3);
        assert_eq!(contents[1]["role"], "model");
        assert_eq!(contents[1]["parts"][0]["thoughtSignature"], "sig_turn_1");
        assert!(contents[1]["parts"][1].get("thoughtSignature").is_none());

        assert_eq!(contents[2]["role"], "user");
        let resp_parts = contents[2]["parts"].as_array().expect("parts array");
        assert_eq!(resp_parts.len(), 2);
        assert_eq!(resp_parts[0]["functionResponse"]["name"], "read_file");
        assert_eq!(resp_parts[1]["functionResponse"]["name"], "grep_search");
    }

    #[test]
    fn merges_parallel_anthropic_tool_results_into_single_user_turn() {
        let calls = vec![
            ToolCallRequest {
                id: "toolu_1".into(),
                name: "read_file".into(),
                arguments: json!({ "path": "a.rs" }),
                thought_signature: None,
            },
            ToolCallRequest {
                id: "toolu_2".into(),
                name: "list_dir".into(),
                arguments: json!({ "dir": "." }),
                thought_signature: None,
            },
        ];
        let messages = vec![
            AgentChatMessage::user("Check files"),
            AgentChatMessage::assistant_with_tool_calls(None, &calls),
            AgentChatMessage::tool_result("toolu_1", "file a"),
            AgentChatMessage::tool_result("toolu_2", "dir listing"),
        ];

        let (_, out) = convert_messages_to_anthropic(&messages);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["role"], "user");
        assert_eq!(out[1]["role"], "assistant");
        assert_eq!(out[2]["role"], "user");
        let blocks = out[2]["content"].as_array().expect("content array");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["tool_use_id"], "toolu_1");
        assert_eq!(blocks[1]["tool_use_id"], "toolu_2");
    }

    #[test]
    fn surfaces_mid_stream_sse_errors_for_openai_anthropic_and_gemini() {
        let started = Instant::now();
        let mut first_ms = None;
        let mut content = String::new();
        let mut in_reasoning = false;
        let mut tool_acc = BTreeMap::new();
        let mut tool_calls = Vec::new();
        let mut tokens = 0;
        let mut prompt_tokens = None;
        let mut truncated = false;

        let openai_err = json!({ "error": { "message": "upstream rate limit" } });
        let err = parse_openai_sse_chunk(
            &openai_err,
            started,
            &mut first_ms,
            &mut content,
            &mut in_reasoning,
            &mut tool_acc,
            &mut tokens,
            &mut prompt_tokens,
            &mut truncated,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(err.to_string().contains("upstream rate limit"));

        let anthropic_err = json!({
            "type": "error",
            "error": { "type": "overloaded_error", "message": "Overloaded" }
        });
        let err = parse_anthropic_sse_chunk(
            &anthropic_err,
            started,
            &mut first_ms,
            &mut content,
            &mut tool_acc,
            &mut tokens,
            &mut prompt_tokens,
            &mut truncated,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(err.to_string().contains("Overloaded"));

        let gemini_err = json!({ "error": { "message": "quota exceeded" } });
        let err = parse_gemini_sse_chunk(
            &gemini_err,
            started,
            &mut first_ms,
            &mut content,
            &mut in_reasoning,
            &mut tool_calls,
            &mut tokens,
            &mut prompt_tokens,
            &mut truncated,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(err.to_string().contains("quota exceeded"));
    }

    #[test]
    fn parses_openrouter_capabilities_and_filters_non_tool_models() {
        let body = json!({
            "data": [
                {
                    "id": "anthropic/claude-sonnet-4.5",
                    "name": "Anthropic: Claude Sonnet 4.5",
                    "context_length": 200000,
                    "architecture": {
                        "modality": "text+image->text",
                        "input_modalities": ["text", "image"]
                    },
                    "supported_parameters": ["temperature", "tools", "reasoning"]
                },
                {
                    "id": "some/text-only-no-tools",
                    "name": "No Tools Model",
                    "context_length": 32000,
                    "architecture": { "input_modalities": ["text"] },
                    "supported_parameters": ["temperature", "max_tokens"]
                }
            ]
        })
        .to_string();

        let models = parse_discovered_models(ExternalProviderProtocol::OpenAiCompatible, &body);
        assert_eq!(models.len(), 1);
        let m = &models[0];
        assert_eq!(m.id, "anthropic/claude-sonnet-4.5");
        assert_eq!(m.label, "Anthropic: Claude Sonnet 4.5");
        assert_eq!(m.context_length, Some(200_000));
        assert!(m.supports_tools);
        assert!(m.supports_vision);
        assert!(m.supports_reasoning);
        assert!(m.available);
        assert!(!m.enabled);
    }

    #[test]
    fn parses_anthropic_capabilities_and_skips_inactive() {
        let body = json!({
            "data": [
                {
                    "id": "claude-sonnet-4-5",
                    "display_name": "Claude Sonnet 4.5",
                    "lifecycle": "active",
                    "max_input_tokens": 1000000,
                    "capabilities": {
                        "image_input": { "supported": true },
                        "thinking": { "supported": true }
                    }
                },
                {
                    "id": "claude-old-retired",
                    "display_name": "Claude Old",
                    "lifecycle": "retired",
                    "max_input_tokens": 100000
                }
            ]
        })
        .to_string();

        let models = parse_discovered_models(ExternalProviderProtocol::Anthropic, &body);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "claude-sonnet-4-5");
        assert_eq!(models[0].context_length, Some(1_000_000));
        assert!(models[0].supports_vision);
        assert!(models[0].supports_reasoning);
        assert!(models[0].supports_tools);
    }

    #[test]
    fn parses_gemini_capabilities_and_filters_non_tool_models() {
        let body = json!({
            "models": [
                {
                    "name": "models/gemini-2.5-pro",
                    "displayName": "Gemini 2.5 Pro",
                    "inputTokenLimit": 1048576,
                    "thinking": true,
                    "supportedGenerationMethods": ["generateContent", "countTokens"]
                },
                {
                    "name": "models/gemma-3-27b-it",
                    "displayName": "Gemma 3 27B",
                    "inputTokenLimit": 131072,
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/text-embedding-004",
                    "displayName": "Text Embedding",
                    "inputTokenLimit": 2048,
                    "supportedGenerationMethods": ["embedContent"]
                }
            ]
        })
        .to_string();

        let models = parse_discovered_models(ExternalProviderProtocol::Gemini, &body);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gemini-2.5-pro");
        assert_eq!(models[0].context_length, Some(1_048_576));
        assert!(models[0].supports_vision);
        assert!(models[0].supports_reasoning);
        assert!(models[0].supports_tools);
    }

    #[test]
    fn gemini_synthetic_tool_call_ids_are_unique_across_turns() {
        let evt = json!({
            "candidates": [{
                "content": {
                    "parts": [{
                        "functionCall": { "name": "read_file", "args": { "path": "a.rs" } }
                    }]
                }
            }]
        });

        let mut turn1_calls = Vec::new();
        let mut turn2_calls = Vec::new();
        let started = Instant::now();
        for calls in [&mut turn1_calls, &mut turn2_calls] {
            let mut content = String::new();
            let mut in_reasoning = false;
            let mut tokens = 0;
            let mut prompt_tokens = None;
            let mut first_ms = None;
            let mut truncated = false;
            parse_gemini_sse_chunk(
                &evt,
                started,
                &mut first_ms,
                &mut content,
                &mut in_reasoning,
                calls,
                &mut tokens,
                &mut prompt_tokens,
                &mut truncated,
                &mut |_| {},
            )
            .expect("gemini sse chunk");
        }

        assert_eq!(turn1_calls.len(), 1);
        assert_eq!(turn2_calls.len(), 1);
        assert_ne!(
            turn1_calls[0].id, turn2_calls[0].id,
            "synthetic Gemini call IDs must not collide across turns"
        );
    }

    #[test]
    fn gemini_generation_config_includes_thoughts_for_reasoning_models() {
        let now = chrono::Utc::now();
        let provider = ExternalProviderConfig {
            id: "google-gemini".into(),
            name: "Google Gemini".into(),
            preset: "gemini".into(),
            protocol: ExternalProviderProtocol::Gemini,
            base_url: "https://generativelanguage.googleapis.com/v1beta".into(),
            key_mask: None,
            has_api_key: true,
            enabled: true,
            status: symphony_core::domain::ExternalProviderStatus::Connected,
            last_error: None,
            latency_ms: None,
            models: vec![
                ExternalProviderModel {
                    id: "gemini-4-neon".into(),
                    label: "Gemini 4 Neon".into(),
                    context_length: Some(1_048_576),
                    enabled: true,
                    supports_vision: true,
                    supports_tools: true,
                    supports_reasoning: true,
                    thinking_levels: None,
                    available: true,
                },
                ExternalProviderModel {
                    id: "gemini-2.0-flash".into(),
                    label: "Gemini 2.0 Flash".into(),
                    context_length: Some(1_048_576),
                    enabled: true,
                    supports_vision: true,
                    supports_tools: true,
                    supports_reasoning: false,
                    thinking_levels: None,
                    available: true,
                },
            ],
            created_at: now,
            updated_at: now,
        };

        let auto_opts = ChatCompletionOptions::default();
        let reasoning_cfg = build_gemini_generation_config(&provider, "gemini-4-neon", &auto_opts);
        assert_eq!(
            reasoning_cfg.get("thinkingConfig"),
            Some(&json!({ "includeThoughts": true }))
        );

        let off_opts = ChatCompletionOptions::default().with_thinking(Some(ThinkingLevel::Off));
        let off_cfg = build_gemini_generation_config(&provider, "gemini-4-neon", &off_opts);
        assert!(off_cfg.get("thinkingConfig").is_none());

        let high_opts = ChatCompletionOptions::default().with_thinking(Some(ThinkingLevel::High));
        let high_cfg = build_gemini_generation_config(&provider, "gemini-4-neon", &high_opts);
        assert_eq!(
            high_cfg.get("thinkingConfig"),
            Some(&json!({ "includeThoughts": true, "thinkingLevel": "HIGH" }))
        );

        let non_reasoning_cfg =
            build_gemini_generation_config(&provider, "gemini-2.0-flash", &auto_opts);
        assert!(non_reasoning_cfg.get("thinkingConfig").is_none());
    }

    #[test]
    fn external_provider_thinking_levels_and_payload_mapping() {
        assert_eq!(
            infer_openai_compat_thinking_levels("gpt-5.4", true),
            vec![
                ThinkingLevel::Off,
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
                ThinkingLevel::Xhigh,
            ]
        );
        assert!(infer_openai_compat_thinking_levels("deepseek-reasoner", true).is_empty());
        assert_eq!(
            infer_openai_compat_thinking_levels("qwen/qwen3-32b", true),
            vec![ThinkingLevel::Off, ThinkingLevel::On]
        );
        assert_eq!(
            infer_anthropic_thinking_levels("claude-opus-4-6", true),
            vec![
                ThinkingLevel::Off,
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
                ThinkingLevel::Max,
            ]
        );

        let now = chrono::Utc::now();
        let openai_provider = ExternalProviderConfig {
            id: "openai".into(),
            name: "OpenAI".into(),
            preset: "openai".into(),
            protocol: ExternalProviderProtocol::OpenAiCompatible,
            base_url: "https://api.openai.com/v1".into(),
            key_mask: None,
            has_api_key: true,
            enabled: true,
            status: symphony_core::domain::ExternalProviderStatus::Connected,
            last_error: None,
            latency_ms: None,
            models: vec![ExternalProviderModel {
                id: "gpt-5.4".into(),
                label: "GPT-5.4".into(),
                context_length: Some(400_000),
                enabled: true,
                supports_vision: true,
                supports_tools: true,
                supports_reasoning: true,
                thinking_levels: Some(vec![
                    ThinkingLevel::Off,
                    ThinkingLevel::Low,
                    ThinkingLevel::Medium,
                    ThinkingLevel::High,
                    ThinkingLevel::Xhigh,
                ]),
                available: true,
            }],
            created_at: now,
            updated_at: now,
        };
        let mut oai_payload = json!({ "model": "gpt-5.4" });
        apply_openai_thinking_level(
            &mut oai_payload,
            &openai_provider,
            "gpt-5.4",
            Some(ThinkingLevel::Xhigh),
        );
        assert_eq!(oai_payload["reasoning_effort"], "xhigh");

        let anthropic_provider = ExternalProviderConfig {
            id: "anthropic".into(),
            name: "Anthropic".into(),
            preset: "anthropic".into(),
            protocol: ExternalProviderProtocol::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            key_mask: None,
            has_api_key: true,
            enabled: true,
            status: symphony_core::domain::ExternalProviderStatus::Connected,
            last_error: None,
            latency_ms: None,
            models: vec![ExternalProviderModel {
                id: "claude-opus-4-6".into(),
                label: "Claude Opus 4.6".into(),
                context_length: Some(200_000),
                enabled: true,
                supports_vision: true,
                supports_tools: true,
                supports_reasoning: true,
                thinking_levels: Some(vec![
                    ThinkingLevel::Off,
                    ThinkingLevel::Low,
                    ThinkingLevel::Medium,
                    ThinkingLevel::High,
                    ThinkingLevel::Max,
                ]),
                available: true,
            }],
            created_at: now,
            updated_at: now,
        };
        let mut ant_payload =
            json!({ "model": "claude-opus-4-6", "max_tokens": 4096, "temperature": 0.7 });
        apply_anthropic_thinking_level(
            &mut ant_payload,
            &anthropic_provider,
            "claude-opus-4-6",
            Some(ThinkingLevel::Max),
        );
        assert_eq!(ant_payload["thinking"]["type"], "enabled");
        assert_eq!(ant_payload["thinking"]["budget_tokens"], 32768);
        assert!(ant_payload["max_tokens"].as_u64().unwrap() > 32768);
        assert!(ant_payload.get("temperature").is_none());
    }

    #[test]
    fn anthropic_payload_adds_ephemeral_cache_control_breakpoints_within_limit() {
        let now = chrono::Utc::now();
        let provider = ExternalProviderConfig {
            id: "anthropic".into(),
            name: "Anthropic".into(),
            preset: "anthropic".into(),
            protocol: ExternalProviderProtocol::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            key_mask: None,
            has_api_key: true,
            enabled: true,
            status: symphony_core::domain::ExternalProviderStatus::Connected,
            last_error: None,
            latency_ms: None,
            models: vec![],
            created_at: now,
            updated_at: now,
        };
        let messages = vec![
            AgentChatMessage::system("You are a helpful coding assistant."),
            AgentChatMessage::user("Turn 1 prompt"),
            AgentChatMessage::assistant("Turn 1 reply"),
            AgentChatMessage::user("Turn 2 prompt"),
            AgentChatMessage::assistant("Turn 2 reply"),
            AgentChatMessage::user("Turn 3 prompt"),
        ];
        let tools = vec![
            json!({"type": "function", "function": {"name": "read_file", "description": "Read", "parameters": {"type": "object"}}}),
            json!({"type": "function", "function": {"name": "edit_file", "description": "Edit", "parameters": {"type": "object"}}}),
        ];

        let payload = build_anthropic_chat_payload(
            &provider,
            "claude-sonnet-4-5",
            &messages,
            &tools,
            &ChatCompletionOptions::new(),
        );

        // System block has ephemeral cache_control.
        assert_eq!(
            payload["system"][0]["cache_control"],
            json!({ "type": "ephemeral" })
        );
        // Only the last tool has ephemeral cache_control.
        assert!(payload["tools"][0].get("cache_control").is_none());
        assert_eq!(
            payload["tools"][1]["cache_control"],
            json!({ "type": "ephemeral" })
        );
        // Only the last two user turns (indices 2 and 4 in converted messages) have cache_control.
        let msgs = payload["messages"].as_array().unwrap();
        assert!(msgs[0]["content"][0].get("cache_control").is_none());
        assert_eq!(
            msgs[2]["content"][0]["cache_control"],
            json!({ "type": "ephemeral" })
        );
        assert_eq!(
            msgs[4]["content"][0]["cache_control"],
            json!({ "type": "ephemeral" })
        );
    }

    #[test]
    fn anthropic_sse_message_start_sums_cached_and_uncached_prompt_tokens() {
        let mut content = String::new();
        let mut tool_acc = BTreeMap::new();
        let mut tokens = 0;
        let mut prompt_tokens = None;
        let mut first_token_ms = None;
        let mut truncated = false;
        let evt = json!({
            "type": "message_start",
            "message": {
                "usage": {
                    "input_tokens": 120,
                    "cache_read_input_tokens": 18_500,
                    "cache_creation_input_tokens": 400
                }
            }
        });
        parse_anthropic_sse_chunk(
            &evt,
            Instant::now(),
            &mut first_token_ms,
            &mut content,
            &mut tool_acc,
            &mut tokens,
            &mut prompt_tokens,
            &mut truncated,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(prompt_tokens, Some(19_020));
    }
}
