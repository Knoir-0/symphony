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
import java.util.Calendar

/**
 * Symphony Android Foreground Service (`PLAN.md` §2, §5, §10 & Phase 5 item 2):
 *
 * - Maintains a persistent, non-intrusive foreground status notification synchronized with
 *   Symphony's 3-mode Share Compute model (`On` / `Idle` / `Off`), live compute & guardrail state,
 *   and instant one-tap mode / **"Stop Task"** controls.
 * - Monitors `ACTION_SCREEN_OFF`, `ACTION_SCREEN_ON`, `BatteryManager` (AC/USB/Wireless charging,
 *   level, tenths-of-°C battery temperature), `PowerManager.isInteractive`, `ThermalStatus`, and
 *   `onTrimMemory`.
 * - Enforces strict lock discipline: holds `WakeLock` + `WifiLock` + `MulticastLock` ONLY while
 *   sharing is enabled, within schedule, power/screen guardrails pass, and thermals/memory are safe.
 * - Fires sub-500ms preemption interrupts (`LiteRtLmEngine.emergencyAbortAndUnload()` + JNI push)
 *   the instant a hard guardrail triggers.
 */
class SymphonyMeshForegroundService : Service() {
    companion object {
        const val CHANNEL_ID = "symphony_mesh_fgs"
        const val NOTIFICATION_ID = 4741

        const val ACTION_START_DEFAULT = "dev.knoir.symphony.action.START_DEFAULT"
        const val ACTION_SYNC_STATE = "dev.knoir.symphony.action.SYNC_STATE"
        const val ACTION_SET_SHARE_MODE = "dev.knoir.symphony.action.SET_SHARE_MODE"
        const val ACTION_TOGGLE_SHARE = "dev.knoir.symphony.action.TOGGLE_SHARE"
        const val ACTION_YIELD_NOW = "dev.knoir.symphony.action.YIELD_NOW"

        const val EXTRA_STATE_JSON = "extra_state_json"
        const val EXTRA_SHARE_MODE = "extra_share_mode"

        private const val PREFS_NAME = "symphony_fgs_policy"
        private const val PREF_SHARE_ENABLED = "share_enabled"
        private const val PREF_MAX_BATTERY_TEMP_C = "max_battery_temp_c"
        private const val PREF_SCREEN_GUARD = "screen_guard"
        private const val PREF_REQUIRE_AC_POWER = "require_ac_power"
        private const val PREF_MIN_BATTERY_PCT = "min_battery_pct_when_unplugged"
        private const val PREF_SHARE_WHILE_ACTIVE = "share_while_active"
        private const val PREF_SCHEDULE_ENABLED = "schedule_enabled"
        private const val PREF_SCHEDULE_START_HOUR = "schedule_start_hour"
        private const val PREF_SCHEDULE_END_HOUR = "schedule_end_hour"
        private const val PREF_SCHEDULE_DAYS = "schedule_days"

        /** Brief grace window so Rust can flush `YieldEvent` over Wi-Fi before locks drop. */
        private const val LOCK_RELEASE_GRACE_MS = 300L

        @Volatile
        private var activeInstance: SymphonyMeshForegroundService? = null

        fun isPersistedShareEnabled(context: Context): Boolean {
            val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            return prefs.getBoolean(PREF_SHARE_ENABLED, true)
        }

        fun dispatchStateJsonIfRunning(stateJson: String): Boolean {
            val svc = activeInstance ?: return false
            if (!svc.serviceRunning) return false
            svc.mainHandler.post {
                if (svc.serviceRunning) {
                    svc.applyStateJson(stateJson)
                    svc.evaluateGuardsAndPublish(emergencyWake = false)
                }
            }
            return true
        }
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
    private var maxBatteryTempC: Float = 40.0f
    private var screenGuard: Boolean = true
    private var requireAcPower: Boolean = true
    private var minBatteryPctWhenUnplugged: Int = 80
    private var shareWhileActive: Boolean = false
    private var scheduleEnabled: Boolean = false
    private var scheduleStartHour: Int = 9
    private var scheduleEndHour: Int = 17
    private var scheduleDays: Set<Int> = setOf(1, 2, 3, 4, 5)

    private var lifecycleState: String = "ACTIVE_USER"
    private var isServingPeer: Boolean = false
    private var isActiveLocal: Boolean = false
    private var thermalThrottled: Boolean = false
    private var throttleTargetTps: Float? = null
    private var thermalCooldownRemainingSecs: Int = 0
    private var onlinePeersCount: Int = 0
    private var loadedModelName: String? = null
    private var customStatusLine: String? = null

    private var screenInteractive: Boolean = true
    private var screenOffSinceEpochMs: Long? = null
    private var onAcCharging: Boolean = false
    private var batteryPct: Int = 85
    private var batteryTempC: Float = 31.0f
    private var osThermalStatus: Int = PowerManager.THERMAL_STATUS_NONE
    private var memoryPressure: Boolean = false
    private var lastNotificationPresentation: NotificationPresentation? = null
    @Volatile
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
                    if (!shareEnabled && !isActiveLocal && !lockController.isWakeLockHeld) {
                        return
                    }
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
        activeInstance = this
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        activeInstance = this
        serviceRunning = true
        when (intent?.action) {
            ACTION_SYNC_STATE -> {
                intent.getStringExtra(EXTRA_STATE_JSON)?.let { applyStateJson(it) }
            }
            ACTION_SET_SHARE_MODE -> {
                val mode = intent.getStringExtra(EXTRA_SHARE_MODE)?.lowercase()
                applyShareModeFromAction(mode)
            }
            ACTION_TOGGLE_SHARE -> {
                val nextMode = if (shareEnabled) "off" else if (shareWhileActive) "on" else "idle"
                applyShareModeFromAction(nextMode)
            }
            ACTION_YIELD_NOW -> {
                isServingPeer = false
                lifecycleState = "YIELDING"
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
        return if (shareEnabled || isActiveLocal) START_STICKY else START_NOT_STICKY
    }

    private fun applyShareModeFromAction(mode: String?) {
        val wasServing = isServingPeer
        when (mode) {
            "on" -> {
                shareEnabled = true
                shareWhileActive = true
                screenGuard = false
            }
            "idle" -> {
                shareEnabled = true
                shareWhileActive = false
                screenGuard = true
            }
            "off" -> {
                shareEnabled = false
                isServingPeer = false
                lifecycleState = "ACTIVE_USER"
            }
            else -> return
        }
        persistPolicy()
        val shouldEvict = SymphonyNativeBridge.notifySharingModeFromNotification(mode)
        if (mode == "off") {
            if (shouldEvict || wasServing) {
                LiteRtLmEngine.emergencyAbortAndUnload()
            }
            if (!isActiveLocal) {
                lockController.releaseAll()
                stopSelf()
            }
        }
    }

    private fun applyStateJson(rawJson: String) {
        if (rawJson.isBlank()) return
        try {
            val obj = JSONObject(rawJson)
            val wasServing = isServingPeer
            if (obj.has("share_enabled")) {
                shareEnabled = obj.optBoolean("share_enabled", shareEnabled)
            }
            if (obj.has("share_while_active")) {
                shareWhileActive = obj.optBoolean("share_while_active", shareWhileActive)
            }
            if (obj.has("screen_guard")) {
                screenGuard = obj.optBoolean("screen_guard", screenGuard)
            }
            if (obj.has("require_ac_power")) {
                requireAcPower = obj.optBoolean("require_ac_power", requireAcPower)
            }
            if (obj.has("min_battery_pct_when_unplugged")) {
                minBatteryPctWhenUnplugged =
                    obj.optInt("min_battery_pct_when_unplugged", minBatteryPctWhenUnplugged)
            }
            if (obj.has("max_battery_temp_celsius")) {
                maxBatteryTempC =
                    obj.optDouble("max_battery_temp_celsius", maxBatteryTempC.toDouble()).toFloat()
            }
            if (obj.has("schedule_enabled")) {
                scheduleEnabled = obj.optBoolean("schedule_enabled", scheduleEnabled)
            }
            if (obj.has("schedule_start_hour")) {
                scheduleStartHour = obj.optInt("schedule_start_hour", scheduleStartHour)
            }
            if (obj.has("schedule_end_hour")) {
                scheduleEndHour = obj.optInt("schedule_end_hour", scheduleEndHour)
            }
            if (obj.has("schedule_days")) {
                val arr = obj.optJSONArray("schedule_days")
                if (arr != null) {
                    val days = mutableSetOf<Int>()
                    for (i in 0 until arr.length()) {
                        val d = arr.optInt(i, -1)
                        if (d in 0..6) {
                            days.add(d)
                        }
                    }
                    scheduleDays = days
                }
            }
            if (obj.has("lifecycle_state")) {
                lifecycleState = obj.optString("lifecycle_state", lifecycleState)
            }
            if (obj.has("is_serving_peer")) {
                isServingPeer = obj.optBoolean("is_serving_peer", isServingPeer)
            }
            if (obj.has("is_active_local")) {
                isActiveLocal = obj.optBoolean("is_active_local", isActiveLocal)
            }
            if (obj.has("thermal_throttled")) {
                thermalThrottled = obj.optBoolean("thermal_throttled", thermalThrottled)
            }
            if (obj.has("throttle_target_tok_per_sec")) {
                throttleTargetTps = if (obj.isNull("throttle_target_tok_per_sec")) {
                    null
                } else {
                    obj.optDouble("throttle_target_tok_per_sec", 8.0).toFloat()
                }
            }
            if (obj.has("thermal_cooldown_remaining_secs")) {
                thermalCooldownRemainingSecs =
                    obj.optInt("thermal_cooldown_remaining_secs", 0).coerceAtLeast(0)
            }
            if (obj.has("online_peers_count")) {
                onlinePeersCount = obj.optInt("online_peers_count", onlinePeersCount).coerceAtLeast(0)
            }
            if (obj.has("loaded_model_name")) {
                loadedModelName = if (obj.isNull("loaded_model_name")) {
                    null
                } else {
                    obj.optString("loaded_model_name").takeIf { it.isNotBlank() }
                }
            }
            if (obj.has("status_line")) {
                customStatusLine = if (obj.isNull("status_line")) {
                    null
                } else {
                    obj.optString("status_line").takeIf { it.isNotBlank() }
                }
            }
            persistPolicy()
            if (!shareEnabled) {
                isServingPeer = false
                if (wasServing) {
                    LiteRtLmEngine.emergencyAbortAndUnload()
                }
            }
        } catch (_: Throwable) {
        }
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        // NOTE: TRIM_MEMORY_UI_HIDDEN (20) and TRIM_MEMORY_BACKGROUND (40) are numerically
        // greater than TRIM_MEMORY_RUNNING_CRITICAL (15), so NEVER use `>=` against
        // TRIM_MEMORY_RUNNING_CRITICAL — only treat genuine critical/complete memory trims
        // as memory pressure.
        val isCriticalTrim =
            level == ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL ||
                level >= ComponentCallbacks2.TRIM_MEMORY_COMPLETE
        if (isCriticalTrim) {
            memoryPressure = true
            evaluateGuardsAndPublish(emergencyWake = true)
        }
    }

    override fun onDestroy() {
        serviceRunning = false
        if (activeInstance === this) {
            activeInstance = null
        }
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
        scheduleEnabled = prefs.getBoolean(PREF_SCHEDULE_ENABLED, scheduleEnabled)
        scheduleStartHour = prefs.getInt(PREF_SCHEDULE_START_HOUR, scheduleStartHour)
        scheduleEndHour = prefs.getInt(PREF_SCHEDULE_END_HOUR, scheduleEndHour)
        val rawDays = prefs.getString(PREF_SCHEDULE_DAYS, null)
        if (rawDays != null) {
            scheduleDays = rawDays
                .split(',')
                .mapNotNull { it.trim().toIntOrNull() }
                .filter { it in 0..6 }
                .toSet()
        }
    }

    private fun persistPolicy() {
        getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE).edit()
            .putBoolean(PREF_SHARE_ENABLED, shareEnabled)
            .putFloat(PREF_MAX_BATTERY_TEMP_C, maxBatteryTempC)
            .putBoolean(PREF_SCREEN_GUARD, screenGuard)
            .putBoolean(PREF_REQUIRE_AC_POWER, requireAcPower)
            .putInt(PREF_MIN_BATTERY_PCT, minBatteryPctWhenUnplugged)
            .putBoolean(PREF_SHARE_WHILE_ACTIVE, shareWhileActive)
            .putBoolean(PREF_SCHEDULE_ENABLED, scheduleEnabled)
            .putInt(PREF_SCHEDULE_START_HOUR, scheduleStartHour)
            .putInt(PREF_SCHEDULE_END_HOUR, scheduleEndHour)
            .putString(PREF_SCHEDULE_DAYS, scheduleDays.sorted().joinToString(","))
            .apply()
    }

    private fun isCurrentlyWithinSchedule(): Boolean {
        if (!scheduleEnabled) return true
        val cal = Calendar.getInstance()
        val weekday = (cal.get(Calendar.DAY_OF_WEEK) - Calendar.SUNDAY + 7) % 7
        val hour = cal.get(Calendar.HOUR_OF_DAY)
        return IdleLockPolicy.isWithinSchedule(
            scheduleEnabled = scheduleEnabled,
            startHour = scheduleStartHour,
            endHour = scheduleEndHour,
            scheduleDays = scheduleDays,
            localWeekday = weekday,
            localHour = hour,
        )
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

        val withinSchedule = isCurrentlyWithinSchedule()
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
            withinSchedule = withinSchedule,
        )

        val wasHoldingLocks = lockController.isWakeLockHeld || lockController.isWifiLockHeld

        if (shouldHold) {
            mainHandler.removeCallbacks(deferredLockRelease)
            lockController.reconcileLocks(true)
            publishNotificationIfChanged()
            publishBridgeSnapshot(freeMemMb)
            return
        }

        // 1. Notify Rust FIRST while WakeLock/WifiLock are still held and BEFORE unloading
        //    weights so `IdlePreemptionEngine` synchronously cancels any active idle-shared
        //    PreemptionHandle and flushes a graceful `YieldEvent` back to the Conductor.
        val rustRequestedEvict = publishBridgeSnapshot(freeMemMb)

        // 2. Enforce `<500ms` mobile RAM reclamation ONLY when Rust confirms an idle-shared
        //    subtask or background-warmed model is being preempted, or under genuine OS critical
        //    memory pressure (never evicting an active foreground on-device chat on a non-critical
        //    trim while ample RAM remains).
        val hardOomPressure = memoryPressure && (!isActiveLocal || memInfo.lowMemory || freeMemMb < 512L)
        if (rustRequestedEvict || hardOomPressure) {
            if (LiteRtLmEngine.isModelLoaded()) {
                val evictReason = if (hardOomPressure) {
                    "Android critical memory pressure (${freeMemMb} MB free) unloaded the local model"
                } else {
                    "Android idle preemption unloaded the shared model"
                }
                LiteRtLmEngine.emergencyAbortAndUnload(evictReason)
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

        publishNotificationIfChanged()
    }

    private fun publishNotificationIfChanged() {
        if (!serviceRunning) return
        val (presentation, notif) = buildStatusNotificationWithPresentation()
        if (presentation != lastNotificationPresentation) {
            lastNotificationPresentation = presentation
            notificationManager.notify(NOTIFICATION_ID, notif)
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
            "Symphony Compute & Mesh",
            NotificationManager.IMPORTANCE_LOW
        ).apply {
            description =
                "Live compute sharing status, mesh availability, and quick controls."
            setShowBadge(false)
        }
        notificationManager.createNotificationChannel(channel)
    }

    private fun pendingIntentForAction(kind: NotificationActionKind): PendingIntent {
        val (requestCode, intent) = when (kind) {
            NotificationActionKind.SET_ON -> 101 to Intent(
                this,
                SymphonyMeshForegroundService::class.java
            ).apply {
                action = ACTION_SET_SHARE_MODE
                putExtra(EXTRA_SHARE_MODE, "on")
            }
            NotificationActionKind.SET_IDLE -> 102 to Intent(
                this,
                SymphonyMeshForegroundService::class.java
            ).apply {
                action = ACTION_SET_SHARE_MODE
                putExtra(EXTRA_SHARE_MODE, "idle")
            }
            NotificationActionKind.SET_OFF -> 103 to Intent(
                this,
                SymphonyMeshForegroundService::class.java
            ).apply {
                action = ACTION_SET_SHARE_MODE
                putExtra(EXTRA_SHARE_MODE, "off")
            }
            NotificationActionKind.STOP_TASK -> 104 to Intent(
                this,
                SymphonyMeshForegroundService::class.java
            ).apply {
                action = ACTION_YIELD_NOW
            }
        }
        return PendingIntent.getService(
            this,
            requestCode,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
    }

    private fun buildStatusNotification(): Notification {
        val (presentation, notif) = buildStatusNotificationWithPresentation()
        lastNotificationPresentation = presentation
        return notif
    }

    private fun buildStatusNotificationWithPresentation(): Pair<NotificationPresentation, Notification> {
        val launchIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val contentPending = PendingIntent.getActivity(
            this,
            100,
            launchIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val snapshot = NotificationSnapshot(
            shareEnabled = shareEnabled,
            shareWhileActive = shareWhileActive,
            screenGuard = screenGuard,
            requireAcPower = requireAcPower,
            minBatteryPctWhenUnplugged = minBatteryPctWhenUnplugged,
            maxBatteryTempC = maxBatteryTempC,
            scheduleEnabled = scheduleEnabled,
            scheduleStartHour = scheduleStartHour,
            scheduleEndHour = scheduleEndHour,
            scheduleDays = scheduleDays,
            withinSchedule = isCurrentlyWithinSchedule(),
            lifecycleState = lifecycleState,
            isServingPeer = isServingPeer,
            isActiveLocal = isActiveLocal,
            thermalThrottled = thermalThrottled,
            throttleTargetTps = throttleTargetTps,
            thermalCooldownRemainingSecs = thermalCooldownRemainingSecs,
            onlinePeersCount = onlinePeersCount,
            loadedModelName = loadedModelName,
            wakeLockHeld = lockController.isWakeLockHeld,
            screenInteractive = screenInteractive,
            onAcCharging = onAcCharging,
            batteryPct = batteryPct,
            batteryTempC = batteryTempC,
            osThermalStatus = osThermalStatus,
            memoryPressure = memoryPressure,
            customStatusLine = customStatusLine,
        )

        val presentation = NotificationPresentation.build(snapshot)

        val builder = NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_symphony)
            .setContentTitle(presentation.title)
            .setContentText(presentation.body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(presentation.body))
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .setContentIntent(contentPending)

        for (actionSpec in presentation.actions) {
            builder.addAction(0, actionSpec.label, pendingIntentForAction(actionSpec.kind))
        }

        return presentation to builder.build()
    }
}
