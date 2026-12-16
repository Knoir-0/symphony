import CoreImage
import Foundation
import MLXLMCommon

/// Parsed subset of OpenAI `/v1/chat/completions` request fields used by Symphony.
struct ChatCompletionRequest: @unchecked Sendable {
    let model: String
    let messages: [[String: any Sendable]]
    let images: [UserInput.Image]
    let tools: [[String: any Sendable]]?
    let stream: Bool
    let temperature: Float?
    let topP: Float?
    let maxTokens: Int?
    let enableThinking: Bool?
    let reasoningEffort: String?
    let reasoningBudget: Int?
    let stop: [String]
}

enum RequestParseError: Error, LocalizedError {
    case invalidJSON(String)
    case missingMessages

    var errorDescription: String? {
        switch self {
        case .invalidJSON(let detail):
            return "invalid JSON request: \(detail)"
        case .missingMessages:
            return "request missing non-empty 'messages' array"
        }
    }
}

func parseChatCompletionRequest(from data: Data) throws -> ChatCompletionRequest {
    guard let raw = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
        throw RequestParseError.invalidJSON("body must be a JSON object")
    }
    guard let rawMessages = raw["messages"] as? [[String: Any]], !rawMessages.isEmpty else {
        throw RequestParseError.missingMessages
    }

    var normalizedMessages: [[String: any Sendable]] = []
    var extractedImages: [UserInput.Image] = []

    for msg in rawMessages {
        var outMsg: [String: any Sendable] = [:]
        if let role = msg["role"] as? String {
            outMsg["role"] = role
        }
        if let name = msg["name"] as? String {
            outMsg["name"] = name
        }
        if let toolCallId = msg["tool_call_id"] as? String {
            outMsg["tool_call_id"] = toolCallId
        }
        if let toolCalls = msg["tool_calls"] {
            outMsg["tool_calls"] = toSendable(toolCalls)
        }

        if let textContent = msg["content"] as? String {
            outMsg["content"] = textContent
        } else if let parts = msg["content"] as? [[String: Any]] {
            var textFragments: [String] = []
            for part in parts {
                let kind = part["type"] as? String ?? ""
                if kind == "text", let text = part["text"] as? String {
                    textFragments.append(text)
                } else if kind == "image_url",
                          let imageUrlObj = part["image_url"] as? [String: Any],
                          let urlStr = imageUrlObj["url"] as? String
                {
                    if let img = decodeImageUrl(urlStr) {
                        extractedImages.append(img)
                    }
                }
            }
            outMsg["content"] = textFragments.joined(separator: "\n")
        } else if msg["content"] == nil || msg["content"] is NSNull {
            outMsg["content"] = ""
        }

        normalizedMessages.append(outMsg)
    }

    let tools: [[String: any Sendable]]?
    if let rawTools = raw["tools"] as? [[String: Any]], !rawTools.isEmpty {
        tools = rawTools.map { dict in
            var sendableDict: [String: any Sendable] = [:]
            for (k, v) in dict {
                sendableDict[k] = toSendable(v)
            }
            return sendableDict
        }
    } else {
        tools = nil
    }

    let model = (raw["model"] as? String) ?? "local-mlx"
    let stream = (raw["stream"] as? Bool) ?? false
    let temperature = (raw["temperature"] as? NSNumber)?.floatValue
    let topP = (raw["top_p"] as? NSNumber)?.floatValue
    let maxTokens = (raw["max_tokens"] as? NSNumber)?.intValue
        ?? (raw["max_completion_tokens"] as? NSNumber)?.intValue

    var enableThinking: Bool? = nil
    if let kwargs = raw["chat_template_kwargs"] as? [String: Any],
       let flag = kwargs["enable_thinking"] as? Bool
    {
        enableThinking = flag
    }
    let reasoningEffort = raw["reasoning_effort"] as? String
    let reasoningBudget = (raw["reasoning_budget"] as? NSNumber)?.intValue

    var stop: [String] = []
    if let s = raw["stop"] as? String {
        stop = [s]
    } else if let arr = raw["stop"] as? [String] {
        stop = arr
    }

    return ChatCompletionRequest(
        model: model,
        messages: normalizedMessages,
        images: extractedImages,
        tools: tools,
        stream: stream,
        temperature: temperature,
        topP: topP,
        maxTokens: maxTokens,
        enableThinking: enableThinking,
        reasoningEffort: reasoningEffort,
        reasoningBudget: reasoningBudget,
        stop: stop
    )
}

private func decodeImageUrl(_ urlStr: String) -> UserInput.Image? {
    if urlStr.hasPrefix("data:") {
        guard let commaIdx = urlStr.firstIndex(of: ",") else { return nil }
        let base64 = String(urlStr[urlStr.index(after: commaIdx)...])
        guard let data = Data(base64Encoded: base64, options: .ignoreUnknownCharacters),
              let ciImage = CIImage(data: data)
        else {
            return nil
        }
        return .ciImage(ciImage)
    }
    if let url = URL(string: urlStr), url.isFileURL {
        return .url(url)
    }
    return nil
}

private func toSendable(_ value: Any) -> any Sendable {
    switch value {
    case let s as String:
        return s
    case let b as Bool:
        return b
    case let i as Int:
        return i
    case let d as Double:
        return d
    case let n as NSNumber:
        return n.doubleValue
    case let arr as [Any]:
        return arr.map { toSendable($0) }
    case let dict as [String: Any]:
        var out: [String: any Sendable] = [:]
        for (k, v) in dict {
            out[k] = toSendable(v)
        }
        return out
    default:
        return ""
    }
}

struct ChatTemplateCaps: Sendable {
    let chatTemplate: String?
    let supportsEnableThinking: Bool
    let supportsReasoningEffort: Bool
    /// Effort strings explicitly referenced as quoted literals in the Jinja template.
    let templateEffortLevels: [String]
    /// Effort strings advertised to Symphony's `/props` parser (`ThinkingLevel::from_llama_effort_str`).
    let advertisedEffortLevels: [String]
}

/// Inspects `chat_template.jinja` / `tokenizer_config.json` to detect thinking and reasoning-effort
/// template capabilities without hardcoding effort tiers that a model's Jinja template rejects.
func inspectChatTemplateCaps(modelDir: URL) -> ChatTemplateCaps {
    var chatTemplate: String? = nil
    let jinjaURL = modelDir.appendingPathComponent("chat_template.jinja")
    if let raw = try? String(contentsOf: jinjaURL, encoding: .utf8), !raw.isEmpty {
        chatTemplate = raw
    }

    let tokConfigURL = modelDir.appendingPathComponent("tokenizer_config.json")
    if chatTemplate == nil,
       let data = try? Data(contentsOf: tokConfigURL),
       let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
       let tmpl = obj["chat_template"] as? String
    {
        chatTemplate = tmpl
    }

    let supportsEnableThinking = chatTemplate?.contains("enable_thinking") ?? false
    let supportsReasoningEffort = chatTemplate?.contains("reasoning_effort") ?? false

    var templateEffortLevels: [String] = []
    var advertisedEffortLevels: [String] = []
    if supportsReasoningEffort, let tmpl = chatTemplate {
        let knownEfforts = ["none", "minimal", "low", "medium", "high", "xhigh", "max"]
        for level in knownEfforts {
            if tmpl.contains("'\(level)'") || tmpl.contains("\"\(level)\"") {
                templateEffortLevels.append(level)
            }
        }
        advertisedEffortLevels = templateEffortLevels.count >= 2
            ? templateEffortLevels
            : ["low", "medium", "high"]
        if supportsEnableThinking && !advertisedEffortLevels.contains("none") {
            advertisedEffortLevels.insert("none", at: 0)
        }
    }

    return ChatTemplateCaps(
        chatTemplate: chatTemplate,
        supportsEnableThinking: supportsEnableThinking,
        supportsReasoningEffort: supportsReasoningEffort,
        templateEffortLevels: templateEffortLevels,
        advertisedEffortLevels: advertisedEffortLevels
    )
}

/// Builds a `llama-server`-compatible `/props` payload for `parse_thinking_levels_from_props`.
func buildModelPropsJSON(
    templateCaps: ChatTemplateCaps,
    modelId: String,
    contextLength: Int
) -> Data {
    var caps: [String: Any] = [
        "supports_enable_thinking": templateCaps.supportsEnableThinking,
        "supports_reasoning_effort": templateCaps.supportsReasoningEffort,
    ]
    if templateCaps.supportsReasoningEffort && !templateCaps.advertisedEffortLevels.isEmpty {
        caps["reasoning_effort_levels"] = templateCaps.advertisedEffortLevels
    }

    var props: [String: Any] = [
        "backend": "mlx",
        "model_alias": modelId,
        "default_generation_settings": [
            "n_ctx": contextLength
        ],
        "chat_template_caps": caps,
    ]
    if let chatTemplate = templateCaps.chatTemplate {
        props["chat_template"] = chatTemplate
    }

    return (try? JSONSerialization.data(withJSONObject: props)) ?? Data("{}".utf8)
}

func encodeSSEChunk(_ payload: [String: Any]) -> Data {
    guard let json = try? JSONSerialization.data(withJSONObject: payload),
          let str = String(data: json, encoding: .utf8)
    else {
        return Data()
    }
    return Data("data: \(str)\n\n".utf8)
}

func makeDeltaChunk(
    id: String,
    created: Int,
    model: String,
    content: String? = nil,
    reasoningContent: String? = nil,
    toolCalls: [[String: Any]]? = nil,
    finishReason: String? = nil
) -> [String: Any] {
    var delta: [String: Any] = [:]
    if let content {
        delta["content"] = content
    }
    if let reasoningContent {
        delta["reasoning_content"] = reasoningContent
    }
    if let toolCalls {
        delta["tool_calls"] = toolCalls
    }
    return [
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [
            [
                "index": 0,
                "delta": delta,
                "finish_reason": finishReason.map { $0 as Any } ?? NSNull(),
            ]
        ],
    ]
}

func makeUsageAndTimingsChunk(
    id: String,
    created: Int,
    model: String,
    promptTokens: Int,
    cachedTokens: Int,
    completionTokens: Int,
    promptMs: Double,
    generateMs: Double,
    tokensPerSecond: Double
) -> [String: Any] {
    let totalPrompt = promptTokens + cachedTokens
    return [
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [],
        "usage": [
            "prompt_tokens": totalPrompt,
            "completion_tokens": completionTokens,
            "total_tokens": totalPrompt + completionTokens,
            "prompt_tokens_details": [
                "cached_tokens": cachedTokens
            ],
        ],
        "timings": [
            "prompt_n": promptTokens,
            "cache_n": cachedTokens,
            "prompt_ms": promptMs,
            "predicted_n": completionTokens,
            "predicted_ms": generateMs,
            "predicted_per_second": tokensPerSecond,
        ],
    ]
}
