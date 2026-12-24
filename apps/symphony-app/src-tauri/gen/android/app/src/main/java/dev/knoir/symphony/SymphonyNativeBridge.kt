package dev.knoir.symphony

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.PowerManager
import android.provider.Settings
import android.util.Log
import androidx.core.content.ContextCompat
import java.lang.ref.WeakReference

/**
 * Bidirectional JNI bridge between Kotlin (`MainActivity` & `SymphonyMeshForegroundService`)
 * and Rust (`libsymphony_app_lib.so` -> `android_bridge.rs`).
 */
object SymphonyNativeBridge {
    private const val TAG = "SymphonyNativeBridge"

    @Volatile
    private var appContext: Context? = null

    @Volatile
    private var activityRef: WeakReference<MainActivity>? = null

    @Volatile
    private var rustAttached: Boolean = false

    @JvmStatic
    private external fun nativeRegisterAppContext(
        filesDir: String,
        keystoreStore: SymphonyKeystoreStore,
    )

    @JvmStatic
    private external fun nativePushTelemetryJson(telemetryJson: String): Boolean

    @JvmStatic
    private external fun nativeSetShareEnabledFromNotification(enabled: Boolean): Boolean

    @JvmStatic
    private external fun nativeTriggerEmergencyYield(): Boolean

    @JvmStatic
    external fun nativeOnLiteRtToken(callbackHandle: Long, tokenDelta: String)

    @Synchronized
    fun initialize(context: Context) {
        val appCtx = context.applicationContext
        appContext = appCtx
        LiteRtLmEngine.initialize(appCtx)

        if (!rustAttached) {
            try {
                System.loadLibrary("symphony_app_lib")
                val keystore = SymphonyKeystoreStore(appCtx)
                nativeRegisterAppContext(appCtx.filesDir.absolutePath, keystore)
                rustAttached = true
            } catch (err: Throwable) {
                Log.w(TAG, "Rust native bridge attach deferred: ${err.message}")
            }
        }
    }

    fun pushTelemetryJson(json: String): Boolean {
        if (!rustAttached) return false
        return try {
            nativePushTelemetryJson(json)
        } catch (err: Throwable) {
            Log.w(TAG, "pushTelemetryJson failed: ${err.message}")
            false
        }
    }

    fun notifyShareToggleFromNotification(enabled: Boolean): Boolean {
        if (!rustAttached) return false
        return try {
            nativeSetShareEnabledFromNotification(enabled)
        } catch (err: Throwable) {
            Log.w(TAG, "notifyShareToggleFromNotification failed: ${err.message}")
            false
        }
    }

    fun notifyEmergencyYield() {
        val shouldEvict = if (rustAttached) {
            try {
                nativeTriggerEmergencyYield()
            } catch (err: Throwable) {
                Log.w(TAG, "notifyEmergencyYield failed: ${err.message}")
                true
            }
        } else {
            true
        }
        if (shouldEvict) {
            LiteRtLmEngine.emergencyAbortAndUnload()
        }
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`sync_kotlin_foreground_service`)
    fun onRustSyncServicePolicy(
        serviceEnabled: Boolean,
        shareEnabled: Boolean,
        isComputing: Boolean,
        maxBatteryTempC: Float,
        screenGuard: Boolean,
        requireAcPower: Boolean,
        minBatteryPctWhenUnplugged: Int,
        shareWhileActive: Boolean,
        statusLine: String,
    ) {
        val ctx = appContext ?: return
        if (serviceEnabled) {
            val intent = Intent(ctx, SymphonyMeshForegroundService::class.java).apply {
                action = SymphonyMeshForegroundService.ACTION_SYNC_POLICY
                putExtra(SymphonyMeshForegroundService.EXTRA_SHARE_ENABLED, shareEnabled)
                putExtra(SymphonyMeshForegroundService.EXTRA_IS_COMPUTING, isComputing)
                putExtra(SymphonyMeshForegroundService.EXTRA_MAX_BATTERY_TEMP_C, maxBatteryTempC)
                putExtra(SymphonyMeshForegroundService.EXTRA_SCREEN_GUARD, screenGuard)
                putExtra(SymphonyMeshForegroundService.EXTRA_REQUIRE_AC_POWER, requireAcPower)
                putExtra(
                    SymphonyMeshForegroundService.EXTRA_MIN_BATTERY_PCT,
                    minBatteryPctWhenUnplugged,
                )
                putExtra(SymphonyMeshForegroundService.EXTRA_SHARE_WHILE_ACTIVE, shareWhileActive)
                putExtra(SymphonyMeshForegroundService.EXTRA_STATUS_LINE, statusLine)
            }
            try {
                ContextCompat.startForegroundService(ctx, intent)
            } catch (err: Throwable) {
                Log.w(TAG, "startForegroundService rejected by OS state: ${err.message}")
            }
        } else {
            ctx.stopService(Intent(ctx, SymphonyMeshForegroundService::class.java))
        }
    }

    fun attachActivity(activity: MainActivity) {
        activityRef = WeakReference(activity)
    }

    fun detachActivity(activity: MainActivity) {
        if (activityRef?.get() === activity) {
            activityRef = null
        }
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`pick_android_local_model_file`)
    fun pickLocalModelFile(): String {
        val activity = activityRef?.get()
            ?: return "ERR:Android activity is not active to open the file picker"
        return activity.pickAndStageLocalModelFile()
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`pick_android_saf_folder`)
    fun pickScopedFolder(): String {
        val activity = activityRef?.get()
            ?: return "ERR:Android activity is not active to open the folder picker"
        return activity.pickScopedFolder()
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`AndroidSafWorkspaceProvider`)
    fun safFolderDisplayName(treeUri: String): String {
        val ctx = appContext ?: return ""
        return SymphonySafBridge.resolveTreeDisplayName(ctx, Uri.parse(treeUri)).orEmpty()
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`AndroidSafWorkspaceProvider`)
    fun safListDir(treeUri: String, relPath: String, maxDepth: Int): String {
        val ctx = appContext ?: return "ERR:Android app context unavailable"
        return SymphonySafBridge.listDir(ctx, treeUri, relPath, maxDepth)
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`AndroidSafWorkspaceProvider`)
    fun safFindFiles(treeUri: String, pattern: String, maxResults: Int): String {
        val ctx = appContext ?: return "ERR:Android app context unavailable"
        return SymphonySafBridge.findFiles(ctx, treeUri, pattern, maxResults)
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`AndroidSafWorkspaceProvider`)
    fun safReadFileBase64(treeUri: String, relPath: String, maxBytes: Int): String {
        val ctx = appContext ?: return "ERR:Android app context unavailable"
        return SymphonySafBridge.readFileBase64(ctx, treeUri, relPath, maxBytes)
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`AndroidSafWorkspaceProvider`)
    fun safGrepSearch(
        treeUri: String,
        query: String,
        pathFilter: String,
        fileGlob: String,
        contextLines: Int,
        caseSensitive: Boolean,
        maxMatches: Int,
    ): String {
        val ctx = appContext ?: return "ERR:Android app context unavailable"
        return SymphonySafBridge.grepSearch(
            ctx,
            treeUri,
            query,
            pathFilter,
            fileGlob,
            contextLines,
            caseSensitive,
            maxMatches,
        )
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`AndroidSafWorkspaceProvider`)
    fun safWriteFileBase64(treeUri: String, relPath: String, contentBase64: String): String {
        val ctx = appContext ?: return "ERR:Android app context unavailable"
        return SymphonySafBridge.writeFileBase64(ctx, treeUri, relPath, contentBase64)
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`AndroidSafWorkspaceProvider`)
    fun safDeleteFile(treeUri: String, relPath: String): String {
        val ctx = appContext ?: return "ERR:Android app context unavailable"
        return SymphonySafBridge.deleteFile(ctx, treeUri, relPath)
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`AndroidSafWorkspaceProvider`)
    fun safMoveFile(treeUri: String, srcRelPath: String, destRelPath: String): String {
        val ctx = appContext ?: return "ERR:Android app context unavailable"
        return SymphonySafBridge.moveFile(ctx, treeUri, srcRelPath, destRelPath)
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`launch_android_battery_exemption_prompt`)
    fun requestBatteryOptimizationExemption(): Boolean {
        val ctx = appContext ?: return false
        val pm = ctx.getSystemService(Context.POWER_SERVICE) as PowerManager
        if (pm.isIgnoringBatteryOptimizations(ctx.packageName)) {
            return true
        }
        return try {
            val intent = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS).apply {
                data = Uri.parse("package:${ctx.packageName}")
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            ctx.startActivity(intent)
            true
        } catch (err: Throwable) {
            Log.w(TAG, "Battery optimization exemption intent failed: ${err.message}")
            false
        }
    }
}
