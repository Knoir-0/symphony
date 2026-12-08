package dev.knoir.symphony

import android.util.Log

/**
 * JNI wrapper around `libsymphony_llama_jni.so` (`PLAN.md` §2 & Phase 5).
 *
 * Allows the Kotlin Foreground Service to inspect mobile Vulkan / ARM64 NEON backend capability
 * and trigger immediate (`<500ms`) atomic decode cancellation + RAM weight unload on
 * `ACTION_SCREEN_ON`, charger disconnect, battery temp >40°C, or `onTrimMemory`.
 */
object LlamaJniBridge {
    private const val TAG = "LlamaJniBridge"
    @Volatile
    var nativeLoaded: Boolean = false
        private set

    init {
        try {
            System.loadLibrary("symphony_llama_jni")
            nativeLoaded = true
        } catch (err: UnsatisfiedLinkError) {
            Log.w(TAG, "libsymphony_llama_jni.so not loaded yet: ${err.message}")
        }
    }

    @JvmStatic
    private external fun nativeProbeBackend(): String

    @JvmStatic
    private external fun nativeIsModelLoaded(): Boolean

    @JvmStatic
    private external fun nativeAbortActiveDecode()

    @JvmStatic
    private external fun nativeUnloadModel(): Boolean

    fun probeBackendTag(): String {
        if (!nativeLoaded) return "cpu_neon:ARM64 NEON"
        return try {
            nativeProbeBackend()
        } catch (_: Throwable) {
            "cpu_neon:ARM64 NEON"
        }
    }

    fun isModelLoaded(): Boolean {
        if (!nativeLoaded) return false
        return try {
            nativeIsModelLoaded()
        } catch (_: Throwable) {
            false
        }
    }

    fun emergencyAbortAndUnload() {
        if (!nativeLoaded) return
        try {
            nativeAbortActiveDecode()
            nativeUnloadModel()
        } catch (err: Throwable) {
            Log.w(TAG, "emergencyAbortAndUnload error: ${err.message}")
        }
    }
}
