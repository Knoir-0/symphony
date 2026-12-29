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
    private external fun nativeSetSharingModeFromNotification(mode: String): Boolean

    @JvmStatic
    private external fun nativeTriggerEmergencyYield(): Boolean

    @JvmStatic
    private external fun nativeSetAppForeground(inForeground: Boolean)

    @JvmStatic
    private external fun nativeHandleNotificationAction(
        actionId: String,
        osTag: String,
        notificationId: String,
        deepLinkJson: String,
        approvalId: String,
    )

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

    fun notifySharingModeFromNotification(mode: String): Boolean {
        if (!rustAttached) return false
        return try {
            nativeSetSharingModeFromNotification(mode)
        } catch (err: Throwable) {
            Log.w(TAG, "notifySharingModeFromNotification failed: ${err.message}")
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

    fun notifyAppForegroundChanged(inForeground: Boolean) {
        if (!rustAttached) return
        try {
            nativeSetAppForeground(inForeground)
        } catch (err: Throwable) {
            Log.w(TAG, "notifyAppForegroundChanged failed: ${err.message}")
        }
    }

    fun notifyNotificationAction(
        actionId: String,
        osTag: String,
        notificationId: String,
        deepLinkJson: String,
        approvalId: String,
    ) {
        if (!rustAttached) return
        try {
            nativeHandleNotificationAction(
                actionId,
                osTag,
                notificationId,
                deepLinkJson,
                approvalId,
            )
        } catch (err: Throwable) {
            Log.w(TAG, "notifyNotificationAction failed: ${err.message}")
        }
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`ensure_android_alert_channels`)
    fun ensureAlertChannels() {
        val ctx = appContext ?: return
        SymphonyAlertNotifier.ensureChannels(ctx)
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`are_android_notifications_enabled`)
    fun areNotificationsEnabled(): Boolean {
        val ctx = appContext ?: return false
        return SymphonyAlertNotifier.areNotificationsEnabled(ctx)
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`request_android_notification_permission`)
    fun requestNotificationPermission() {
        activityRef?.get()?.requestNotificationPermissionFromBridge()
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`open_android_notification_settings`)
    fun openNotificationSettings(): Boolean {
        val ctx = appContext ?: return false
        return SymphonyAlertNotifier.openNotificationSettings(ctx)
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`dispatch_android_alert_notification`)
    fun dispatchAlertNotification(payloadJson: String) {
        val ctx = appContext ?: return
        SymphonyAlertNotifier.dispatch(ctx, payloadJson)
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`dismiss_android_alert_notification`)
    fun dismissAlertNotification(osTag: String) {
        val ctx = appContext ?: return
        SymphonyAlertNotifier.dismiss(ctx, osTag)
    }

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`sync_kotlin_foreground_service_state`)
    fun onRustSyncServiceStateJson(
        serviceEnabled: Boolean,
        stateJson: String,
    ) {
        val ctx = appContext ?: return
        if (!serviceEnabled) {
            ctx.stopService(Intent(ctx, SymphonyMeshForegroundService::class.java))
            return
        }
        if (SymphonyMeshForegroundService.dispatchStateJsonIfRunning(stateJson)) {
            return
        }
        val intent = Intent(ctx, SymphonyMeshForegroundService::class.java).apply {
            action = SymphonyMeshForegroundService.ACTION_SYNC_STATE
            putExtra(SymphonyMeshForegroundService.EXTRA_STATE_JSON, stateJson)
        }
        try {
            ContextCompat.startForegroundService(ctx, intent)
        } catch (err: Throwable) {
            Log.w(TAG, "startForegroundService rejected by OS state: ${err.message}")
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

    @JvmStatic
    @Suppress("unused") // Invoked from Rust (`open_android_external_url`)
    fun openExternalUrl(url: String): Boolean {
        val ctx = activityRef?.get() ?: appContext ?: return false
        return try {
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            ctx.startActivity(intent)
            true
        } catch (err: Throwable) {
            Log.w(TAG, "Opening external URL failed: ${err.message}")
            false
        }
    }
}
