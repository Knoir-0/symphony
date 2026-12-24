package dev.knoir.symphony

import android.Manifest
import android.app.ActivityManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import org.json.JSONObject
import java.util.Locale

/**
 * Symphony Android Foreground Service (`PLAN.md` §2, §5, §10 & Phase 5 item 2):
 *
 * - Maintains a persistent, non-intrusive foreground status notification with instant
 *   **"Pause Sharing" / "Resume Sharing"** and **"Stop Task"** controls.
 * - Monitors `ACTION_SCREEN_OFF`, `ACTION_SCREEN_ON`, `BatteryManager` (AC/USB/Wireless charging,
 *   level, tenths-of-°C battery temperature), `PowerManager.isInteractive`, `ThermalStatus`, and
 *   `onTrimMemory`.
 * - Enforces strict lock discipline: holds `WakeLock` + `WifiLock` + `MulticastLock` ONLY while
 *   `shareEnabled && onAcCharging && !screenInteractive && batteryTempC <= 40.0°C`.
 * - Fires sub-500ms preemption interrupts (`LiteRtLmEngine.emergencyAbortAndUnload()` + JNI push)
 *   the instant the user wakes the screen, unplugs the charger, or battery crosses `40.0°C`.
 */
class SymphonyMeshForegroundService : Service() {
    companion object {
        const val CHANNEL_ID = "symphony_mesh_fgs"
        const val NOTIFICATION_ID = 4741

        const val ACTION_START_DEFAULT = "dev.knoir.symphony.action.START_DEFAULT"
        const val ACTION_SYNC_POLICY = "dev.knoir.symphony.action.SYNC_POLICY"
        const val ACTION_TOGGLE_SHARE = "dev.knoir.symphony.action.TOGGLE_SHARE"
        const val ACTION_YIELD_NOW = "dev.knoir.symphony.action.YIELD_NOW"

        const val EXTRA_SHARE_ENABLED = "extra_share_enabled"
        const val EXTRA_IS_COMPUTING = "extra_is_computing"
        const val EXTRA_MAX_BATTERY_TEMP_C = "extra_max_battery_temp_c"
        const val EXTRA_SCREEN_GUARD = "extra_screen_guard"
        const val EXTRA_REQUIRE_AC_POWER = "extra_require_ac_power"
        const val EXTRA_MIN_BATTERY_PCT = "extra_min_battery_pct"
        const val EXTRA_SHARE_WHILE_ACTIVE = "extra_share_while_active"
        const val EXTRA_STATUS_LINE = "extra_status_line"

        private const val PREFS_NAME = "symphony_fgs_policy"
        private const val PREF_SHARE_ENABLED = "share_enabled"
        private const val PREF_MAX_BATTERY_TEMP_C = "max_battery_temp_c"
        private const val PREF_SCREEN_GUARD = "screen_guard"
        private const val PREF_REQUIRE_AC_POWER = "require_ac_power"
        private const val PREF_MIN_BATTERY_PCT = "min_battery_pct_when_unplugged"
        private const val PREF_SHARE_WHILE_ACTIVE = "share_while_active"

        /** Brief grace window so Rust can flush `YieldEvent` over Wi-Fi before locks drop. */
        private const val LOCK_RELEASE_GRACE_MS = 300L
    }

    private lateinit var powerManager: PowerManager
    private lateinit var activityManager: ActivityManager
    private lateinit var notificationManager: NotificationManager
    private lateinit var lockController: IdleLockController
    private val mainHandler = Handler(Looper.getMainLooper())
    private val deferredLockRelease = Runnable {
        lockController.releaseAll()
        if (serviceRunning) {
            notificationManager.notify(NOTIFICATION_ID, buildStatusNotification())
        }
        publishBridgeSnapshot()
    }

    private var shareEnabled: Boolean = true
    private var isComputing: Boolean = false
    private var maxBatteryTempC: Float = 40.0f
    private var screenGuard: Boolean = true
    private var requireAcPower: Boolean = true
    private var minBatteryPctWhenUnplugged: Int = 80
    private var shareWhileActive: Boolean = false
    private var customStatusLine: String? = null

    private var screenInteractive: Boolean = true
    private var screenOffSinceEpochMs: Long? = null
    private var onAcCharging: Boolean = false
    private var batteryPct: Int = 85
    private var batteryTempC: Float = 31.0f
    private var osThermalStatus: Int = PowerManager.THERMAL_STATUS_NONE
    private var memoryPressure: Boolean = false
    private var serviceRunning: Boolean = false

    private val systemEventsReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            when (intent?.action) {
                Intent.ACTION_SCREEN_OFF -> {
                    screenInteractive = false
                    if (screenOffSinceEpochMs == null) {
                        screenOffSinceEpochMs = System.currentTimeMillis()
                    }
                    evaluateGuardsAndPublish(emergencyWake = false)
                }
                Intent.ACTION_SCREEN_ON, Intent.ACTION_USER_PRESENT -> {
                    screenInteractive = true
                    screenOffSinceEpochMs = null
                    evaluateGuardsAndPublish(emergencyWake = screenGuard && !shareWhileActive)
                }
                Intent.ACTION_POWER_DISCONNECTED -> {
                    onAcCharging = false
                    val powerBlocked = requireAcPower || batteryPct < minBatteryPctWhenUnplugged
                    evaluateGuardsAndPublish(emergencyWake = powerBlocked)
                }
                Intent.ACTION_POWER_CONNECTED -> {
                    onAcCharging = true
                    evaluateGuardsAndPublish(emergencyWake = false)
                }
                Intent.ACTION_BATTERY_CHANGED -> {
                    applyBatteryIntent(intent)
                    val powerBlocked =
                        !onAcCharging && (requireAcPower || batteryPct < minBatteryPctWhenUnplugged)
                    val overTemp = batteryTempC > maxBatteryTempC || powerBlocked
                    evaluateGuardsAndPublish(emergencyWake = overTemp)
                }
            }
        }
    }

    private val thermalListener = PowerManager.OnThermalStatusChangedListener { status ->
        osThermalStatus = status
        val severe = status >= PowerManager.THERMAL_STATUS_SEVERE
        evaluateGuardsAndPublish(emergencyWake = severe)
    }

    override fun onCreate() {
        super.onCreate()
        SymphonyNativeBridge.initialize(applicationContext)
        powerManager = getSystemService(Context.POWER_SERVICE) as PowerManager
        activityManager = getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
        notificationManager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        lockController = IdleLockController(applicationContext)

        ensureNotificationChannel()
        restorePersistedPolicy()

        screenInteractive = powerManager.isInteractive
        if (!screenInteractive) {
            screenOffSinceEpochMs = System.currentTimeMillis()
        }
        osThermalStatus = powerManager.currentThermalStatus

        // Read sticky battery state immediately on service creation.
        val stickyBat = registerReceiver(
            systemEventsReceiver,
            IntentFilter().apply {
                addAction(Intent.ACTION_SCREEN_OFF)
                addAction(Intent.ACTION_SCREEN_ON)
                addAction(Intent.ACTION_USER_PRESENT)
                addAction(Intent.ACTION_POWER_CONNECTED)
                addAction(Intent.ACTION_POWER_DISCONNECTED)
                addAction(Intent.ACTION_BATTERY_CHANGED)
            }
        )
        if (stickyBat != null) {
            applyBatteryIntent(stickyBat)
        }

        powerManager.addThermalStatusListener(mainExecutor, thermalListener)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        serviceRunning = true
        when (intent?.action) {
            ACTION_SYNC_POLICY -> {
                val wasComputing = isComputing
                shareEnabled = intent.getBooleanExtra(EXTRA_SHARE_ENABLED, shareEnabled)
                isComputing = intent.getBooleanExtra(EXTRA_IS_COMPUTING, isComputing)
                maxBatteryTempC = intent.getFloatExtra(EXTRA_MAX_BATTERY_TEMP_C, maxBatteryTempC)
                screenGuard = intent.getBooleanExtra(EXTRA_SCREEN_GUARD, screenGuard)
                requireAcPower = intent.getBooleanExtra(EXTRA_REQUIRE_AC_POWER, requireAcPower)
                minBatteryPctWhenUnplugged =
                    intent.getIntExtra(EXTRA_MIN_BATTERY_PCT, minBatteryPctWhenUnplugged)
                shareWhileActive =
                    intent.getBooleanExtra(EXTRA_SHARE_WHILE_ACTIVE, shareWhileActive)
                customStatusLine = intent.getStringExtra(EXTRA_STATUS_LINE)
                persistPolicy()
                if (!shareEnabled) {
                    isComputing = false
                    val shouldEvict = SymphonyNativeBridge.notifyShareToggleFromNotification(false)
                    if (shouldEvict || wasComputing) {
                        LiteRtLmEngine.emergencyAbortAndUnload()
                    }
                }
            }
            ACTION_TOGGLE_SHARE -> {
                val wasComputing = isComputing
                shareEnabled = !shareEnabled
                if (!shareEnabled) {
                    isComputing = false
                }
                persistPolicy()
                val shouldEvict = SymphonyNativeBridge.notifyShareToggleFromNotification(shareEnabled)
                if (!shareEnabled && (shouldEvict || wasComputing)) {
                    LiteRtLmEngine.emergencyAbortAndUnload()
                }
            }
            ACTION_YIELD_NOW -> {
                isComputing = false
                SymphonyNativeBridge.notifyEmergencyYield()
            }
        }

        val notif = buildStatusNotification()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(
                NOTIFICATION_ID,
                notif,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
            )
        } else {
            startForeground(NOTIFICATION_ID, notif)
        }

        evaluateGuardsAndPublish(emergencyWake = false)
        return START_STICKY
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (level >= ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL ||
            level >= ComponentCallbacks2.TRIM_MEMORY_COMPLETE
        ) {
            memoryPressure = true
            evaluateGuardsAndPublish(emergencyWake = true)
        }
    }

    override fun onDestroy() {
        serviceRunning = false
        mainHandler.removeCallbacks(deferredLockRelease)
        try {
            unregisterReceiver(systemEventsReceiver)
        } catch (_: Throwable) {
        }
        try {
            powerManager.removeThermalStatusListener(thermalListener)
        } catch (_: Throwable) {
        }
        publishBridgeSnapshot()
        LiteRtLmEngine.emergencyAbortAndUnload()
        lockController.releaseAll()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun restorePersistedPolicy() {
        val prefs = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        shareEnabled = prefs.getBoolean(PREF_SHARE_ENABLED, shareEnabled)
        maxBatteryTempC = prefs.getFloat(PREF_MAX_BATTERY_TEMP_C, maxBatteryTempC)
        screenGuard = prefs.getBoolean(PREF_SCREEN_GUARD, screenGuard)
        requireAcPower = prefs.getBoolean(PREF_REQUIRE_AC_POWER, requireAcPower)
        minBatteryPctWhenUnplugged =
            prefs.getInt(PREF_MIN_BATTERY_PCT, minBatteryPctWhenUnplugged)
        shareWhileActive = prefs.getBoolean(PREF_SHARE_WHILE_ACTIVE, shareWhileActive)
    }

    private fun persistPolicy() {
        getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE).edit()
            .putBoolean(PREF_SHARE_ENABLED, shareEnabled)
            .putFloat(PREF_MAX_BATTERY_TEMP_C, maxBatteryTempC)
            .putBoolean(PREF_SCREEN_GUARD, screenGuard)
            .putBoolean(PREF_REQUIRE_AC_POWER, requireAcPower)
            .putInt(PREF_MIN_BATTERY_PCT, minBatteryPctWhenUnplugged)
            .putBoolean(PREF_SHARE_WHILE_ACTIVE, shareWhileActive)
            .apply()
    }

    private fun applyBatteryIntent(intent: Intent) {
        val plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0)
        val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
        onAcCharging = plugged != 0 ||
            status == BatteryManager.BATTERY_STATUS_CHARGING ||
            status == BatteryManager.BATTERY_STATUS_FULL

        val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
        val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100)
        if (level >= 0 && scale > 0) {
            batteryPct = ((level * 100) / scale).coerceIn(0, 100)
        }

        val rawTenthsC = intent.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 310)
        if (rawTenthsC > 0) {
            batteryTempC = rawTenthsC / 10.0f
        }
    }

    private fun evaluateGuardsAndPublish(emergencyWake: Boolean) {
        val memInfo = ActivityManager.MemoryInfo()
        activityManager.getMemoryInfo(memInfo)
        val freeMemMb = (memInfo.availMem / (1024L * 1024L)).coerceAtLeast(256L)
        if (!memInfo.lowMemory && freeMemMb > 1024L) {
            memoryPressure = false
        } else if (memInfo.lowMemory) {
            memoryPressure = true
        }

        val shouldHold = IdleLockPolicy.shouldHoldIdleLocks(
            shareEnabled = shareEnabled,
            onAcCharging = onAcCharging,
            screenInteractive = screenInteractive,
            memoryPressure = memoryPressure,
            batteryTempC = batteryTempC,
            maxBatteryTempC = maxBatteryTempC,
            osThermalStatus = osThermalStatus,
            screenGuard = screenGuard,
            requireAcPower = requireAcPower,
            minBatteryPctWhenUnplugged = minBatteryPctWhenUnplugged,
            batteryPct = batteryPct,
            shareWhileActive = shareWhileActive,
        )

        val wasHoldingLocks = lockController.isWakeLockHeld || lockController.isWifiLockHeld

        if (shouldHold) {
            mainHandler.removeCallbacks(deferredLockRelease)
            lockController.reconcileLocks(true)
            if (serviceRunning) {
                notificationManager.notify(NOTIFICATION_ID, buildStatusNotification())
            }
            publishBridgeSnapshot(freeMemMb)
            return
        }

        // 1. Notify Rust FIRST while WakeLock/WifiLock are still held and BEFORE unloading
        //    weights so `IdlePreemptionEngine` synchronously cancels any active idle-shared
        //    PreemptionHandle and flushes a graceful `YieldEvent` back to the Conductor.
        val rustRequestedEvict = publishBridgeSnapshot(freeMemMb)

        // 2. Enforce `<500ms` mobile RAM reclamation ONLY when Rust confirms an idle-shared
        //    subtask or background-warmed model is being preempted (or under OS critical memory
        //    pressure), never evicting a user's active foreground on-device chat.
        if (rustRequestedEvict || memoryPressure) {
            if (LiteRtLmEngine.isModelLoaded()) {
                LiteRtLmEngine.emergencyAbortAndUnload()
            }
        }

        // 3. Release idle locks after a brief grace window when transitioning out of active idle
        //    compute so the outgoing `YieldEvent` SSE/mTLS frame finishes flushing over Wi-Fi.
        mainHandler.removeCallbacks(deferredLockRelease)
        if (emergencyWake && wasHoldingLocks) {
            mainHandler.postDelayed(deferredLockRelease, LOCK_RELEASE_GRACE_MS)
        } else {
            lockController.reconcileLocks(false)
        }

        if (serviceRunning) {
            notificationManager.notify(NOTIFICATION_ID, buildStatusNotification())
        }
    }

    private fun publishBridgeSnapshot(cachedFreeMemMb: Long? = null): Boolean {
        val freeMemMb = cachedFreeMemMb ?: run {
            val mi = ActivityManager.MemoryInfo()
            activityManager.getMemoryInfo(mi)
            (mi.availMem / (1024L * 1024L)).coerceAtLeast(256L)
        }

        val notifGranted = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.POST_NOTIFICATIONS
            ) == PackageManager.PERMISSION_GRANTED
        } else {
            true
        }

        val payload = JSONObject().apply {
            put("bridge_connected", true)
            put("service_running", serviceRunning)
            put("notification_visible", serviceRunning)
            put("wake_lock_held", lockController.isWakeLockHeld)
            put("wifi_lock_held", lockController.isWifiLockHeld)
            put("multicast_lock_held", lockController.isMulticastLockHeld)
            put(
                "ignoring_battery_optimizations",
                powerManager.isIgnoringBatteryOptimizations(packageName)
            )
            put("notifications_permission_granted", notifGranted)
            put("screen_interactive", screenInteractive)
            if (screenOffSinceEpochMs != null && !screenInteractive) {
                put("screen_off_since_epoch_ms", screenOffSinceEpochMs)
            } else {
                put("screen_off_since_epoch_ms", JSONObject.NULL)
            }
            put("on_ac_charging", onAcCharging)
            put("battery_pct", batteryPct)
            put("battery_temp_c", batteryTempC.toDouble())
            put("os_thermal_status", osThermalStatus)
            put("free_mem_mb", freeMemMb)
            put("memory_pressure", memoryPressure)
            put("jni_llama_backend", LiteRtLmEngine.probeBackendTag())
            put("updated_at_epoch_ms", System.currentTimeMillis())
        }
        return SymphonyNativeBridge.pushTelemetryJson(payload.toString())
    }

    private fun ensureNotificationChannel() {
        val channel = NotificationChannel(
            CHANNEL_ID,
            "Symphony Background Sharing",
            NotificationManager.IMPORTANCE_LOW
        ).apply {
            description =
                "Shows whether this device is sharing computing power with your other Symphony devices."
            setShowBadge(false)
        }
        notificationManager.createNotificationChannel(channel)
    }

    private fun buildStatusNotification(): Notification {
        val launchIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val contentPending = PendingIntent.getActivity(
            this,
            100,
            launchIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val toggleIntent = Intent(this, SymphonyMeshForegroundService::class.java).apply {
            action = ACTION_TOGGLE_SHARE
        }
        val togglePending = PendingIntent.getService(
            this,
            101,
            toggleIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val yieldIntent = Intent(this, SymphonyMeshForegroundService::class.java).apply {
            action = ACTION_YIELD_NOW
        }
        val yieldPending = PendingIntent.getService(
            this,
            102,
            yieldIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val tempFmt = String.format(Locale.US, "%.1f°C", batteryTempC)
        val isCoolingDown =
            batteryTempC > maxBatteryTempC || osThermalStatus >= PowerManager.THERMAL_STATUS_SEVERE

        val powerAllowed =
            onAcCharging || (!requireAcPower && batteryPct >= minBatteryPctWhenUnplugged)
        val screenBlocked = screenInteractive && screenGuard && !shareWhileActive

        val stateHeadline = when {
            isComputing && shareEnabled -> "Sharing Compute Now"
            !shareEnabled -> "Sharing Paused"
            isCoolingDown -> "Cooling Down ($tempFmt)"
            lockController.isWakeLockHeld -> "Ready to Share"
            powerAllowed && screenBlocked -> "Waiting for Screen Off"
            !onAcCharging && !requireAcPower -> "Standby (Battery < ${minBatteryPctWhenUnplugged}%)"
            else -> "Standby (Unplugged)"
        }

        val defaultBodyText = when {
            isComputing && shareEnabled ->
                "Helping another Symphony device run a task ($batteryPct% · $tempFmt)."
            !shareEnabled ->
                "Compute sharing is paused. Tap Resume Sharing to help your other devices."
            isCoolingDown ->
                "Paused temporarily to keep your device cool ($tempFmt)."
            lockController.isWakeLockHeld ->
                "Connected and ready to help your other devices ($batteryPct% · $tempFmt)."
            powerAllowed && screenBlocked ->
                "Sharing starts automatically when your screen turns off ($batteryPct%)."
            !onAcCharging && !requireAcPower ->
                "Battery is at $batteryPct% (minimum ${minBatteryPctWhenUnplugged}% configured for unplugged sharing)."
            else ->
                "Plug in your device to share compute with your other devices ($batteryPct%)."
        }

        val bodyText = customStatusLine?.takeIf { it.isNotBlank() } ?: defaultBodyText

        val builder = NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_symphony)
            .setContentTitle("Symphony · $stateHeadline")
            .setContentText(bodyText)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .setContentIntent(contentPending)
            .addAction(
                0,
                if (shareEnabled) "Pause Sharing" else "Resume Sharing",
                togglePending
            )

        if (isComputing) {
            builder.addAction(0, "Stop Task", yieldPending)
        }

        return builder.build()
    }
}
