import Foundation
import MLX
import MLXLLM
import MLXLMCommon
import MLXVLM

struct ServerConfig: Sendable {
    let modelDir: URL
    let modelId: String
    let host: String
    let port: UInt16
    let contextLength: Int
    let kvBits: Int?
    let kvGroupSize: Int
    let gpuCacheLimitMB: Int?
}

struct CompletionSummary: @unchecked Sendable {
    let content: String
    let reasoning: String
    let toolCalls: [[String: Any]]
    let finishReason: String
    let promptTokens: Int
    let cachedTokens: Int
    let completionTokens: Int
    let promptMs: Double
    let generateMs: Double
    let tokensPerSecond: Double
}

/// Safe because `MlxEngine` actor serializes all calls touching `ModelContainer` and KV caches.
private final class KVCacheBox: @unchecked Sendable {
    let caches: [KVCache]
    init(_ caches: [KVCache]) {
        self.caches = caches
    }
}

/// Actor owning the loaded MLX `ModelContainer` and single-slot prefix KV cache.
actor MlxEngine {
    private let config: ServerConfig
    private let container: ModelContainer
    private let templateCaps: ChatTemplateCaps
    private let propsData: Data

    // Single-slot in-memory prompt prefix KV cache for multi-turn agentic reuse.
    private var cachedPromptTokens: [Int] = []
    private var cachedKV: KVCacheBox? = nil

    private init(
        config: ServerConfig,
        container: ModelContainer,
        templateCaps: ChatTemplateCaps,
        propsData: Data
    ) {
        self.config = config
        self.container = container
        self.templateCaps = templateCaps
        self.propsData = propsData
    }

    static func load(config: ServerConfig) async throws -> MlxEngine {
        // Ensure both LLM and VLM factories are registered before loading.
        _ = LLMModelFactory.shared
        _ = VLMModelFactory.shared

        if let cacheMB = config.gpuCacheLimitMB, cacheMB > 0 {
            Memory.cacheLimit = cacheMB * 1024 * 1024
        }

        let loader = LocalTokenizerLoader()
        let start = Date()
        fputs("[symphony-mlx-server] loading model from \(config.modelDir.path)...\n", stderr)
        let container = try await loadModelContainer(from: config.modelDir, using: loader)
        let elapsed = Date().timeIntervalSince(start)
        fputs(
            String(format: "[symphony-mlx-server] model ready in %.2fs\n", elapsed),
            stderr
        )

        let templateCaps = inspectChatTemplateCaps(modelDir: config.modelDir)
        let propsData = buildModelPropsJSON(
            templateCaps: templateCaps,
            modelId: config.modelId,
            contextLength: config.contextLength
        )
        return MlxEngine(
            config: config,
            container: container,
            templateCaps: templateCaps,
            propsData: propsData
        )
    }

    func getPropsData() -> Data {
        propsData
    }

    /// Streams generation events for a single `/v1/chat/completions` request.
    /// `onSSE` is called synchronously with serialized `data: ...\n\n` frames when streaming.
    func runChatCompletion(
        request: ChatCompletionRequest,
        completionId: String,
        created: Int,
        onSSE: (@Sendable (Data) -> Void)?
    ) async throws -> CompletionSummary {
        var additionalContext: [String: any Sendable] = [:]
        if let enableThinking = request.enableThinking {
            additionalContext["enable_thinking"] = enableThinking
        }
        if let effort = request.reasoningEffort {
            let normalized = effort.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            if normalized == "none"
                && templateCaps.supportsEnableThinking
                && !templateCaps.templateEffortLevels.contains("none")
            {
                additionalContext["enable_thinking"] = false
            } else {
                additionalContext["reasoning_effort"] = effort
            }
        }
        let finalAdditionalContext: [String: any Sendable]? =
            additionalContext.isEmpty ? nil : additionalContext

        let priorTokens = self.cachedPromptTokens
        let priorKVBox = self.cachedKV
        let hasMedia = !request.images.isEmpty
        let kvBits = config.kvBits
        let kvGroupSize = config.kvGroupSize

        let result: (summary: CompletionSummary, nextTokens: [Int], nextKV: KVCacheBox?) =
            try await container.perform { context in
                let userInput = UserInput(
                    messages: request.messages,
                    images: request.images,
                    tools: request.tools,
                    additionalContext: finalAdditionalContext
                )

                let finalParams = GenerateParameters(
                    maxTokens: request.maxTokens ?? 2048,
                    kvBits: kvBits,
                    kvGroupSize: kvGroupSize,
                    temperature: request.temperature ?? 0.6,
                    topP: request.topP ?? 0.95
                )
                var components = GenerationComponents()
                if let budget = request.reasoningBudget, budget >= 0,
                   let reasoningConfig = context.configuration.reasoningConfig
                {
                    if let budgeted = try? components.applyingThinkingBudget(
                        ThinkingBudgetConfiguration(maximumTokenCount: budget),
                        reasoning: reasoningConfig,
                        tokenizer: context.tokenizer
                    ) {
                        components = budgeted
                    }
                }

                let lmInput = try await context.processor.prepare(input: userInput)
                let fullPromptTokens = lmInput.text.tokens.asArray(Int.self)

                // Reconcile prefix KV cache for text-only turns (no new media, no custom mask).
                var activeCache: [KVCache]
                var inputToFeed = lmInput
                var cachedCount = 0

                if !hasMedia, lmInput.image == nil, lmInput.video == nil, lmInput.audio == nil,
                   lmInput.text.mask == nil, let existingKV = priorKVBox?.caches, !priorTokens.isEmpty
                {
                    let common = longestCommonPrefix(priorTokens, fullPromptTokens)
                    // Keep at least 1 token to feed so prefill/decode runs cleanly.
                    let reusable = min(common, max(0, fullPromptTokens.count - 1))
                    if reusable > 0 && reusable == priorTokens.count {
                        activeCache = existingKV
                        cachedCount = reusable
                        let suffix = Array(fullPromptTokens[reusable...])
                        inputToFeed = LMInput(tokens: MLXArray(suffix))
                    } else if reusable > 0 && existingKV.allSatisfy(\.isTrimmable) {
                        let trimCount = priorTokens.count - reusable
                        let trimmed = existingKV.map { $0.trim(trimCount) }
                        if trimmed.allSatisfy({ $0 == trimCount }) {
                            activeCache = existingKV
                            cachedCount = reusable
                            let suffix = Array(fullPromptTokens[reusable...])
                            inputToFeed = LMInput(tokens: MLXArray(suffix))
                        } else {
                            activeCache = try context.model.newCache(parameters: finalParams)
                        }
                    } else {
                        activeCache = try context.model.newCache(parameters: finalParams)
                    }
                } else {
                    activeCache = try context.model.newCache(parameters: finalParams)
                }

                let stream = try generate(
                    input: inputToFeed,
                    cache: activeCache,
                    parameters: finalParams,
                    context: context,
                    components: components,
                    tools: request.tools
                )

                var fullContent = ""
                var fullReasoning = ""
                var collectedToolCalls: [[String: Any]] = []
                var toolCallIndex = 0
                var completionInfo: GenerateCompletionInfo? = nil

                for await event in stream {
                    if Task.isCancelled {
                        break
                    }
                    switch event {
                    case .chunk(let text):
                        if !text.isEmpty {
                            fullContent.append(text)
                            if let onSSE {
                                let chunk = makeDeltaChunk(
                                    id: completionId,
                                    created: created,
                                    model: request.model,
                                    content: text
                                )
                                onSSE(encodeSSEChunk(chunk))
                            }
                        }
                    case .reasoning(let text):
                        if !text.isEmpty {
                            fullReasoning.append(text)
                            if let onSSE {
                                let chunk = makeDeltaChunk(
                                    id: completionId,
                                    created: created,
                                    model: request.model,
                                    reasoningContent: text
                                )
                                onSSE(encodeSSEChunk(chunk))
                            }
                        }
                    case .toolCall(let call):
                        let argsDict = call.function.arguments.mapValues { $0.anyValue }
                        let argsData = (try? JSONSerialization.data(withJSONObject: argsDict))
                            ?? Data("{}".utf8)
                        let argsStr = String(data: argsData, encoding: .utf8) ?? "{}"
                        let callId = call.id ?? "call_\(toolCallIndex)_\(UUID().uuidString.prefix(8))"
                        let wireCall: [String: Any] = [
                            "index": toolCallIndex,
                            "id": callId,
                            "type": "function",
                            "function": [
                                "name": call.function.name,
                                "arguments": argsStr,
                            ],
                        ]
                        toolCallIndex += 1
                        collectedToolCalls.append(wireCall)
                        if let onSSE {
                            let chunk = makeDeltaChunk(
                                id: completionId,
                                created: created,
                                model: request.model,
                                toolCalls: [wireCall]
                            )
                            onSSE(encodeSSEChunk(chunk))
                        }
                    case .info(let info):
                        completionInfo = info
                    case .rejectedToolCall, .steering:
                        break
                    }
                }

                let finishReason: String
                if !collectedToolCalls.isEmpty {
                    finishReason = "tool_calls"
                } else if let info = completionInfo, info.stopReason == .length {
                    finishReason = "length"
                } else {
                    finishReason = "stop"
                }

                let promptTokens = completionInfo?.promptTokenCount ?? (fullPromptTokens.count - cachedCount)
                let completionTokens = completionInfo?.generationTokenCount ?? 0
                let promptMs = (completionInfo?.promptTime ?? 0) * 1000.0
                let generateMs = (completionInfo?.generateTime ?? 0) * 1000.0
                let tps = completionInfo?.tokensPerSecond ?? 0.0

                if let onSSE {
                    let finishChunk = makeDeltaChunk(
                        id: completionId,
                        created: created,
                        model: request.model,
                        finishReason: finishReason
                    )
                    onSSE(encodeSSEChunk(finishChunk))

                    let usageChunk = makeUsageAndTimingsChunk(
                        id: completionId,
                        created: created,
                        model: request.model,
                        promptTokens: promptTokens,
                        cachedTokens: cachedCount,
                        completionTokens: completionTokens,
                        promptMs: promptMs,
                        generateMs: generateMs,
                        tokensPerSecond: tps
                    )
                    onSSE(encodeSSEChunk(usageChunk))
                    onSSE(Data("data: [DONE]\n\n".utf8))
                }

                let summary = CompletionSummary(
                    content: fullContent,
                    reasoning: fullReasoning,
                    toolCalls: collectedToolCalls,
                    finishReason: finishReason,
                    promptTokens: promptTokens,
                    cachedTokens: cachedCount,
                    completionTokens: completionTokens,
                    promptMs: promptMs,
                    generateMs: generateMs,
                    tokensPerSecond: tps
                )

                // Preserve prefix cache if not cancelled and text-only.
                let nextTokens: [Int]
                let nextKV: KVCacheBox?
                if !Task.isCancelled, !hasMedia, lmInput.image == nil, lmInput.video == nil,
                   lmInput.audio == nil
                {
                    nextTokens = fullPromptTokens
                    nextKV = KVCacheBox(activeCache)
                } else {
                    nextTokens = []
                    nextKV = nil
                }

                return (summary, nextTokens, nextKV)
            }

        self.cachedPromptTokens = result.nextTokens
        self.cachedKV = result.nextKV
        return result.summary
    }
}

private func longestCommonPrefix(_ a: [Int], _ b: [Int]) -> Int {
    let limit = min(a.count, b.count)
    var i = 0
    while i < limit && a[i] == b[i] {
        i += 1
    }
    return i
}
