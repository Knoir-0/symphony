package dev.knoir.symphony

import android.app.ActivityManager
import android.content.Context
import android.util.Log
import com.google.ai.edge.litertlm.Backend
import com.google.ai.edge.litertlm.Content
import com.google.ai.edge.litertlm.Contents
import com.google.ai.edge.litertlm.Conversation
import com.google.ai.edge.litertlm.ConversationConfig
import com.google.ai.edge.litertlm.Engine
import com.google.ai.edge.litertlm.EngineConfig
import com.google.ai.edge.litertlm.InputData
import com.google.ai.edge.litertlm.Message
import com.google.ai.edge.litertlm.MessageCallback
import com.google.ai.edge.litertlm.ResponseCallback
import com.google.ai.edge.litertlm.SamplerConfig
import com.google.ai.edge.litertlm.Session
import com.google.ai.edge.litertlm.SessionConfig
import com.google.ai.edge.litertlm.ThinkingConfig
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

/**
 * In-process Google LiteRT-LM engine for Android 12+ (`arm64-v8a`).
 *
 * Replaces `llama.cpp` on Android with native NPU -> GPU -> CPU (XNNPACK) hardware delegation,
 * streaming chat/session decode, thermal token pacing, and `<500ms` atomic preemption/eviction.
 */
object LiteRtLmEngine {
    private const val TAG = "LiteRtLmEngine"

    private val engineLock = Any()
    private val unloadExecutor = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "symphony-litert-unload").apply { isDaemon = true }
    }

    @Volatile
    private var appContext: Context? = null

    @Volatile
    private var nativeLibraryDir: String = ""

    @Volatile
    private var cacheDirPath: String? = null

    @Volatile
    private var engine: Engine? = null

    @Volatile
    private var loadedModelPath: String? = null

    @Volatile
    private var loadedMaxTokens: Int = 0

    @Volatile
    private var loadedAcceleratorPref: String = "auto"

    @Volatile
    private var loadedCpuThreads: Int = 0

    @Volatile
    private var activeBackendTag: String = "npu:LiteRT-LM (NPU/GPU/CPU)"

    private data class CachedConversation(
        val conversation: Conversation,
        val systemHash: String,
        val configKey: String,
        val committedTurns: List<Pair<String, String>>,
    )

    private var cachedConversation: CachedConversation? = null

    private val abortRequested = AtomicBoolean(false)
    private val abortReason = AtomicReference<String?>(null)
    private val liveMinTokenIntervalMs = AtomicLong(0L)
    private val activeCancelRef = AtomicReference<(() -> Unit)?>(null)

    fun initialize(context: Context) {
        val appCtx = context.applicationContext
        appContext = appCtx
        nativeLibraryDir = appCtx.applicationInfo.nativeLibraryDir ?: ""
        cacheDirPath = appCtx.cacheDir?.absolutePath
        Log.i(TAG, "LiteRT-LM initialized (nativeLibraryDir=$nativeLibraryDir)")
    }

    @JvmStatic
    fun probeBackendTag(): String = activeBackendTag

    @JvmStatic
    fun isModelLoaded(): Boolean = engine != null && loadedModelPath != null

    @JvmStatic
    fun loadedContextLength(): Int = if (isModelLoaded()) loadedMaxTokens else 0

    @JvmStatic
    fun setLiveMinTokenIntervalMs(intervalMs: Long) {
        liveMinTokenIntervalMs.set(intervalMs.coerceAtLeast(0L))
    }

    @JvmStatic
    fun abortActiveDecode() {
        abortActiveDecodeWithReason(null)
    }

    fun abortActiveDecodeWithReason(reason: String?) {
        if (!reason.isNullOrBlank()) {
            abortReason.compareAndSet(null, reason)
        }
        abortRequested.set(true)
        try {
            activeCancelRef.get()?.invoke()
        } catch (err: Throwable) {
            Log.w(TAG, "abortActiveDecode cancelProcess failed: ${err.message}")
        }
    }

    private fun queryAvailMemMb(): Long? {
        val ctx = appContext ?: return null
        return try {
            val am = ctx.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager ?: return null
            val mi = ActivityManager.MemoryInfo()
            am.getMemoryInfo(mi)
            mi.availMem / (1024L * 1024L)
        } catch (_: Throwable) {
            null
        }
    }

    /**
     * Loads a `.litertlm` model file, automatically probing NPU -> GPU -> CPU (XNNPACK)
     * or pinning to a requested accelerator (`"auto"`, `"gpu"`, `"cpu"`).
     * Returns an empty string `""` on success, or an error description on failure.
     */
    @JvmStatic
    fun loadModel(modelPath: String, contextLength: Int, cpuThreads: Int): String =
        loadModel(modelPath, contextLength, cpuThreads, "auto")

    @JvmStatic
    fun loadModel(
        modelPath: String,
        contextLength: Int,
        cpuThreads: Int,
        acceleratorPref: String,
    ): String {
        val file = File(modelPath)
        if (!file.isFile) {
            return "model file not found: $modelPath"
        }

        val normalizedAccel = acceleratorPref.trim().lowercase(Locale.ROOT).let {
            if (it == "gpu" || it == "cpu") it else "auto"
        }

        synchronized(engineLock) {
            val availMb = queryAvailMemMb()
            val liveMemCap = when {
                availMb == null -> 32768
                availMb < 2048L -> 4096
                availMb < 3072L -> 8192
                availMb < 4608L -> 16384
                else -> 32768
            }
            val requestedMaxTokens = contextLength.coerceIn(512, liveMemCap)
            val threads = cpuThreads.coerceIn(1, 8)
            if (availMb != null && requestedMaxTokens < contextLength) {
                Log.i(
                    TAG,
                    "Capping LiteRT-LM requested context from $contextLength to $requestedMaxTokens due to live availMem=${availMb}MB",
                )
            }
            if (loadedModelPath == modelPath &&
                engine != null &&
                loadedMaxTokens == requestedMaxTokens &&
                loadedAcceleratorPref == normalizedAccel &&
                loadedCpuThreads == threads
            ) {
                return ""
            }
            closeEngineLocked()
            abortRequested.set(false)
            abortReason.set(null)

            val candidates = buildBackendCandidates(threads, normalizedAccel)
            val tokenCandidates = buildList {
                add(requestedMaxTokens)
                for (tier in listOf(32768, 16384, 8192, 4096, 2048)) {
                    if (tier < requestedMaxTokens) {
                        add(tier)
                    }
                }
            }
            val errors = mutableListOf<String>()

            for ((backend, tag) in candidates) {
                for (maxTokens in tokenCandidates) {
                    var candidateEngine: Engine? = null
                    try {
                        val config = EngineConfig(
                            modelPath = modelPath,
                            backend = backend,
                            maxNumTokens = maxTokens,
                            cacheDir = cacheDirPath,
                        )
                        candidateEngine = Engine(config)
                        candidateEngine.initialize()
                        engine = candidateEngine
                        loadedModelPath = modelPath
                        loadedMaxTokens = maxTokens
                        loadedAcceleratorPref = normalizedAccel
                        loadedCpuThreads = threads
                        activeBackendTag = tag
                        if (maxTokens < requestedMaxTokens) {
                            Log.i(
                                TAG,
                                "Loaded LiteRT-LM model $modelPath on $tag (stepped down maxTokens=$maxTokens from requested=$requestedMaxTokens)",
                            )
                        } else {
                            Log.i(TAG, "Loaded LiteRT-LM model $modelPath on $tag (maxTokens=$maxTokens)")
                        }
                        return ""
                    } catch (err: Throwable) {
                        val msg = "${backend.name}@$maxTokens: ${err.message ?: err.javaClass.simpleName}"
                        Log.w(TAG, "LiteRT-LM backend attempt failed ($msg)")
                        errors.add(msg)
                        try {
                            candidateEngine?.close()
                        } catch (_: Throwable) {
                        }
                    }
                }
            }

            return "LiteRT-LM failed to load model on all backends: ${errors.joinToString("; ")}"
        }
    }

    @JvmStatic
    fun unloadModel(): Boolean {
        abortActiveDecode()
        synchronized(engineLock) {
            closeEngineLocked()
            return true
        }
    }

    @JvmStatic
    fun clearConversationCache() {
        synchronized(engineLock) {
            closeCachedConversationLocked()
        }
    }

    /**
     * Non-blocking emergency abort + async weight eviction safe to call from the Android main
     * thread (`ACTION_SCREEN_ON`, `onTrimMemory`, thermal yield) without risking ANR.
     */
    fun emergencyAbortAndUnload(reason: String = "Android preemption or memory pressure evicted the loaded model") {
        abortActiveDecodeWithReason(reason)
        unloadExecutor.execute {
            synchronized(engineLock) {
                closeEngineLocked()
            }
        }
    }

    /**
     * Runs a structured multi-turn chat completion using LiteRT-LM's native `Conversation` API
     * (preserving the `.litertlm` model's native chat template, thinking mode, and streaming).
     *
     * Returns a JSON object:
     * `{"ok":true,"tokens":N,"tok_per_sec":R,"aborted":false}` or
     * `{"ok":false,"error":"...","aborted":bool}`.
     */
    @JvmStatic
    fun generateChatStreaming(
        messagesJson: String,
        temperature: Float,
        maxTokens: Int,
        thinkingMode: Int,
        thoughtBudgetTokens: Int,
        minTokenIntervalMs: Long,
        callbackHandle: Long,
        cacheConversation: Boolean = true,
    ): String {
        val (activeEngine, activeModelPath) = synchronized(engineLock) {
            engine to loadedModelPath
        }
        if (activeEngine == null || activeModelPath == null) {
            return errorJson("no LiteRT-LM model loaded", aborted = false)
        }

        val parsed = try {
            JSONArray(messagesJson)
        } catch (err: Throwable) {
            return errorJson("invalid messages JSON: ${err.message}", aborted = false)
        }

        val systemParts = mutableListOf<String>()
        val historyMessages = mutableListOf<Message>()
        val historyPairs = mutableListOf<Pair<String, String>>()
        var lastUserPrompt: String? = null

        for (i in 0 until parsed.length()) {
            val obj = parsed.optJSONObject(i) ?: continue
            val role = obj.optString("role", "user").lowercase()
            val content = obj.optString("content", "")
            when (role) {
                "system" -> if (content.isNotBlank()) systemParts.add(content)
                "assistant", "model" -> {
                    if (lastUserPrompt != null) {
                        historyMessages.add(Message.user(lastUserPrompt))
                        historyPairs.add("user" to lastUserPrompt)
                        lastUserPrompt = null
                    }
                    historyMessages.add(Message.model(content))
                    historyPairs.add("model" to normalizeModelTurnForCache(content))
                }
                else -> {
                    if (content.isNotBlank()) {
                        lastUserPrompt = if (lastUserPrompt.isNullOrBlank()) {
                            content
                        } else {
                            "$lastUserPrompt\n\n$content"
                        }
                    }
                }
            }
        }

        val finalPrompt = lastUserPrompt ?: "Continue."
        val systemText = systemParts.joinToString("\n\n")
        val systemInstruction = if (systemText.isNotEmpty()) {
            Contents.of(systemText)
        } else {
            null
        }
        val systemHash = sha256Hex(systemText)

        val clampedTemp = temperature.toDouble().coerceIn(0.0, 2.0)
        val configKey = "$activeModelPath|t=${"%.3f".format(Locale.US, clampedTemp)}|topK=40|topP=0.95"
        val sampler = SamplerConfig(
            topK = 40,
            topP = 0.95,
            temperature = clampedTemp,
        )
        val convConfig = ConversationConfig(
            systemInstruction = systemInstruction,
            initialMessages = historyMessages,
            samplerConfig = sampler,
        )
        val thinkingConfig = when {
            thinkingMode == 0 -> ThinkingConfig(enableThinking = false)
            thinkingMode > 0 && thoughtBudgetTokens > 0 ->
                ThinkingConfig(enableThinking = true, thinkingTokenBudget = thoughtBudgetTokens)
            thinkingMode > 0 -> ThinkingConfig(enableThinking = true)
            else -> null
        }

        abortRequested.set(false)
        abortReason.set(null)
        liveMinTokenIntervalMs.set(minTokenIntervalMs.coerceAtLeast(0L))

        val startNanos = System.nanoTime()
        val tokenChunks = AtomicInteger(0)
        val assistantReply = StringBuffer()
        val streamError = AtomicReference<String?>(null)
        val latch = CountDownLatch(1)

        var conversation: Conversation? = null
        try {
            val reused = if (cacheConversation) {
                synchronized(engineLock) {
                    val cached = cachedConversation
                    if (cached != null &&
                        cached.conversation.isAlive &&
                        cached.systemHash == systemHash &&
                        cached.configKey == configKey &&
                        cached.committedTurns == historyPairs
                    ) {
                        cachedConversation = null
                        cached.conversation
                    } else {
                        closeCachedConversationLocked()
                        null
                    }
                }
            } else {
                null
            }
            conversation = if (reused != null) {
                Log.d(TAG, "Reusing warm LiteRT-LM Conversation (${historyPairs.size} cached history turns)")
                reused
            } else {
                activeEngine.createConversation(convConfig)
            }
            val convRef = conversation
            activeCancelRef.set {
                try {
                    if (convRef.isAlive) {
                        convRef.cancelProcess()
                    }
                } catch (_: Throwable) {
                }
            }

            if (abortRequested.get()) {
                return errorJson("aborted before decode start", aborted = true)
            }

            val callback = object : MessageCallback {
                override fun onMessage(message: Message) {
                    if (abortRequested.get()) {
                        try {
                            convRef.cancelProcess()
                        } catch (_: Throwable) {
                        }
                        return
                    }
                    val delta = extractText(message)
                    if (delta.isNotEmpty()) {
                        assistantReply.append(delta)
                        tokenChunks.incrementAndGet()
                        if (callbackHandle != 0L) {
                            SymphonyNativeBridge.nativeOnLiteRtToken(callbackHandle, delta)
                        }
                        paceTokenIfNeeded()
                    }
                }

                override fun onDone() {
                    latch.countDown()
                }

                override fun onError(throwable: Throwable) {
                    streamError.set(throwable.message ?: throwable.javaClass.simpleName)
                    latch.countDown()
                }
            }

            convRef.sendMessageAsync(
                contents = Contents.of(finalPrompt),
                callback = callback,
                maxOutputToken = if (maxTokens > 0) maxTokens else null,
                thinkingConfig = thinkingConfig,
            )

            latch.await()
        } catch (err: Throwable) {
            streamError.set(err.message ?: err.javaClass.simpleName)
        } finally {
            activeCancelRef.set(null)
            val convToHandle = conversation
            val canKeepWarm = cacheConversation &&
                !abortRequested.get() &&
                streamError.get() == null &&
                convToHandle != null &&
                convToHandle.isAlive
            if (canKeepWarm && convToHandle != null) {
                val nextTurns = historyPairs + listOf(
                    "user" to finalPrompt,
                    "model" to normalizeModelTurnForCache(assistantReply.toString()),
                )
                var closeOrphan = false
                synchronized(engineLock) {
                    if (engine === activeEngine && loadedModelPath == activeModelPath) {
                        closeCachedConversationLocked()
                        cachedConversation = CachedConversation(
                            conversation = convToHandle,
                            systemHash = systemHash,
                            configKey = configKey,
                            committedTurns = nextTurns,
                        )
                    } else {
                        closeOrphan = true
                    }
                }
                if (closeOrphan) {
                    try {
                        convToHandle.close()
                    } catch (_: Throwable) {
                    }
                }
            } else if (convToHandle != null) {
                try {
                    if (convToHandle.isAlive) {
                        convToHandle.close()
                    }
                } catch (_: Throwable) {
                }
            }
        }

        val elapsedSec = ((System.nanoTime() - startNanos) / 1_000_000_000.0).coerceAtLeast(0.001)
        val tokens = tokenChunks.get()
        val tokPerSec = tokens / elapsedSec
        val aborted = abortRequested.get()
        val errMsg = streamError.get()

        return if (aborted) {
            JSONObject().apply {
                put("ok", true)
                put("tokens", tokens)
                put("tok_per_sec", tokPerSec)
                put("aborted", true)
                abortReason.get()?.let { put("error", it) }
            }.toString()
        } else if (errMsg != null) {
            errorJson(errMsg, aborted = false)
        } else {
            JSONObject().apply {
                put("ok", true)
                put("tokens", tokens)
                put("tok_per_sec", tokPerSec)
                put("aborted", false)
            }.toString()
        }
    }

    /**
     * Raw prompt streaming fallback via LiteRT-LM `Session` API.
     */
    @JvmStatic
    fun generatePromptStreaming(
        prompt: String,
        temperature: Float,
        minTokenIntervalMs: Long,
        callbackHandle: Long,
    ): String {
        val activeEngine = synchronized(engineLock) {
            closeCachedConversationLocked()
            engine
        }
            ?: return errorJson("no LiteRT-LM model loaded", aborted = false)

        val sampler = SamplerConfig(
            topK = 40,
            topP = 0.95,
            temperature = temperature.toDouble().coerceIn(0.0, 2.0),
        )
        abortRequested.set(false)
        abortReason.set(null)
        liveMinTokenIntervalMs.set(minTokenIntervalMs.coerceAtLeast(0L))

        val startNanos = System.nanoTime()
        val tokenChunks = AtomicInteger(0)
        val streamError = AtomicReference<String?>(null)
        val latch = CountDownLatch(1)

        var session: Session? = null
        try {
            session = activeEngine.createSession(SessionConfig(samplerConfig = sampler))
            val sessionRef = session
            activeCancelRef.set {
                try {
                    if (sessionRef.isAlive) {
                        sessionRef.cancelProcess()
                    }
                } catch (_: Throwable) {
                }
            }

            if (abortRequested.get()) {
                return errorJson("aborted before decode start", aborted = true)
            }

            val callback = object : ResponseCallback {
                override fun onNext(response: String) {
                    if (abortRequested.get()) {
                        try {
                            sessionRef.cancelProcess()
                        } catch (_: Throwable) {
                        }
                        return
                    }
                    if (response.isNotEmpty()) {
                        tokenChunks.incrementAndGet()
                        if (callbackHandle != 0L) {
                            SymphonyNativeBridge.nativeOnLiteRtToken(callbackHandle, response)
                        }
                        paceTokenIfNeeded()
                    }
                }

                override fun onDone() {
                    latch.countDown()
                }

                override fun onError(throwable: Throwable) {
                    streamError.set(throwable.message ?: throwable.javaClass.simpleName)
                    latch.countDown()
                }
            }

            sessionRef.generateContentStream(listOf(InputData.Text(prompt)), callback)
            latch.await()
        } catch (err: Throwable) {
            streamError.set(err.message ?: err.javaClass.simpleName)
        } finally {
            activeCancelRef.set(null)
            try {
                if (session != null && session.isAlive) {
                    session.close()
                }
            } catch (_: Throwable) {
            }
        }

        val elapsedSec = ((System.nanoTime() - startNanos) / 1_000_000_000.0).coerceAtLeast(0.001)
        val tokens = tokenChunks.get()
        val tokPerSec = tokens / elapsedSec
        val aborted = abortRequested.get()
        val errMsg = streamError.get()

        return if (aborted) {
            JSONObject().apply {
                put("ok", true)
                put("tokens", tokens)
                put("tok_per_sec", tokPerSec)
                put("aborted", true)
                abortReason.get()?.let { put("error", it) }
            }.toString()
        } else if (errMsg != null) {
            errorJson(errMsg, aborted = false)
        } else {
            JSONObject().apply {
                put("ok", true)
                put("tokens", tokens)
                put("tok_per_sec", tokPerSec)
                put("aborted", false)
            }.toString()
        }
    }

    private fun buildBackendCandidates(
        cpuThreads: Int,
        acceleratorPref: String = "auto",
    ): List<Pair<Backend, String>> {
        val list = mutableListOf<Pair<Backend, String>>()
        when (acceleratorPref) {
            "gpu" -> {
                list.add(Backend.GPU() to "vulkan:LiteRT-LM GPU")
            }
            "cpu" -> {
                list.add(Backend.CPU(threadCount = cpuThreads) to "cpu_neon:LiteRT-LM CPU (XNNPACK)")
            }
            else -> {
                if (nativeLibraryDir.isNotBlank()) {
                    list.add(Backend.NPU(nativeLibraryDir = nativeLibraryDir) to "npu:LiteRT-LM NPU")
                }
                list.add(Backend.GPU() to "vulkan:LiteRT-LM GPU")
                list.add(Backend.CPU(threadCount = cpuThreads) to "cpu_neon:LiteRT-LM CPU (XNNPACK)")
            }
        }
        return list
    }

    private fun closeCachedConversationLocked() {
        val cached = cachedConversation
        cachedConversation = null
        if (cached != null) {
            try {
                if (cached.conversation.isAlive) {
                    cached.conversation.close()
                }
            } catch (err: Throwable) {
                Log.w(TAG, "LiteRT-LM conversation close warning: ${err.message}")
            }
        }
    }

    private fun closeEngineLocked() {
        closeCachedConversationLocked()
        val current = engine
        engine = null
        loadedModelPath = null
        loadedMaxTokens = 0
        if (current != null) {
            try {
                current.close()
            } catch (err: Throwable) {
                Log.w(TAG, "LiteRT-LM engine close warning: ${err.message}")
            }
        }
    }

    private fun sha256Hex(input: String): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(input.toByteArray(Charsets.UTF_8))
        val sb = StringBuilder(digest.size * 2)
        for (b in digest) {
            sb.append(String.format(Locale.US, "%02x", b))
        }
        return sb.toString()
    }

    /**
     * Strips `<think>...</think>` and `<|channel>thought...<channel|>` reasoning blocks
     * (matching Rust's `strip_think_blocks_for_history`) so warm `Conversation` cache keys still
     * match when `agent_loop` strips reasoning tokens before sending the next turn.
     */
    private fun normalizeModelTurnForCache(raw: String): String {
        if (raw.isEmpty()) return ""
        val lower = raw.lowercase(Locale.US)
        val tagPairs = arrayOf(
            "<think>" to "</think>",
            "<|channel>thought" to "<channel|>",
        )
        val visible = StringBuilder(raw.length)
        var cursor = 0

        var earliestOpen = -1
        for ((openTag, _) in tagPairs) {
            val pos = lower.indexOf(openTag)
            if (pos >= 0 && (earliestOpen < 0 || pos < earliestOpen)) {
                earliestOpen = pos
            }
        }
        var earliestClose = -1
        var earliestCloseLen = 0
        for ((_, closeTag) in tagPairs) {
            val pos = lower.indexOf(closeTag)
            if (pos >= 0 && (earliestClose < 0 || pos < earliestClose)) {
                earliestClose = pos
                earliestCloseLen = closeTag.length
            }
        }
        if (earliestClose >= 0 && (earliestOpen < 0 || earliestClose < earliestOpen)) {
            cursor = earliestClose + earliestCloseLen
        }

        var unclosed = false
        while (cursor < raw.length) {
            var nextStart = -1
            var nextOpenLen = 0
            var nextCloseTag = ""
            for ((openTag, closeTag) in tagPairs) {
                val pos = lower.indexOf(openTag, cursor)
                if (pos >= 0 && (nextStart < 0 || pos < nextStart)) {
                    nextStart = pos
                    nextOpenLen = openTag.length
                    nextCloseTag = closeTag
                }
            }
            if (nextStart < 0) break
            visible.append(raw, cursor, nextStart)
            val afterOpen = nextStart + nextOpenLen
            val closePos = lower.indexOf(nextCloseTag, afterOpen)
            if (closePos >= 0) {
                cursor = closePos + nextCloseTag.length
            } else {
                unclosed = true
                break
            }
        }
        if (!unclosed && cursor < raw.length) {
            visible.append(raw, cursor, raw.length)
        }
        return visible.toString().trim()
    }

    private fun extractText(message: Message): String {
        val sb = StringBuilder()
        for (item in message.contents.contents) {
            if (item is Content.Text) {
                sb.append(item.text)
            }
        }
        return sb.toString()
    }

    private fun paceTokenIfNeeded() {
        val intervalMs = liveMinTokenIntervalMs.get()
        if (intervalMs > 0L && !abortRequested.get()) {
            try {
                Thread.sleep(intervalMs)
            } catch (_: InterruptedException) {
            }
        }
    }

    private fun errorJson(message: String, aborted: Boolean): String =
        JSONObject().apply {
            put("ok", false)
            put("error", message)
            put("aborted", aborted)
        }.toString()
}
