package dev.knoir.symphony

import android.content.Context
import android.net.wifi.WifiManager
import android.os.PowerManager
import java.util.Locale

/**
 * Pure policy & Android lock discipline controller (`PLAN.md` Phase 5 item 2):
 *
 * `PARTIAL_WAKE_LOCK`, `WIFI_MODE_FULL_LOW_LATENCY`, and `MulticastLock` are acquired
 * **strictly if and only if**:
 *   1. `shareEnabled == true`
 *   2. `withinSchedule == true` (when a sharing schedule is enabled)
 *   3. `onAcCharging == true` (or unplugged sharing allowed with `batteryPct >= minBatteryPctWhenUnplugged`)
 *   4. `shareWhileActive == true` or `!screenGuard` or `screenInteractive == false` (screen is OFF)
 *   5. `!memoryPressure`
 *   6. `batteryTempC <= maxBatteryTempC` (default `40.0°C`)
 *   7. `osThermalStatus < PowerManager.THERMAL_STATUS_SEVERE` (`3`)
 *
 * The instant any condition fails, all locks are released so Symphony never drains battery
 * while unplugged, outside schedule, or while the user is interacting with their phone in Idle mode.
 */
object IdleLockPolicy {
    const val THERMAL_SEVERE_CODE = 3

    /**
     * Evaluates whether `(localWeekday, localHour)` falls within the configured sharing schedule,
     * where `localWeekday` is `0 = Sunday ..= 6 = Saturday` and `localHour` is `0..=23`.
     * Overnight windows (`startHour > endHour`) attribute post-midnight hours (`localHour < endHour`)
     * to the preceding weekday on which the window began.
     */
    fun isWithinSchedule(
        scheduleEnabled: Boolean,
        startHour: Int,
        endHour: Int,
        scheduleDays: Set<Int>,
        localWeekday: Int,
        localHour: Int,
    ): Boolean {
        if (!scheduleEnabled) {
            return true
        }
        val day = ((localWeekday % 7) + 7) % 7
        val start = ((startHour % 24) + 24) % 24
        val end = ((endHour % 24) + 24) % 24
        val hour = ((localHour % 24) + 24) % 24
        return when {
            start == end -> scheduleDays.contains(day)
            start < end -> scheduleDays.contains(day) && hour in start until end
            hour >= start -> scheduleDays.contains(day)
            hour < end -> scheduleDays.contains((day + 6) % 7)
            else -> false
        }
    }

    fun shouldHoldIdleLocks(
        shareEnabled: Boolean,
        onAcCharging: Boolean,
        screenInteractive: Boolean,
        memoryPressure: Boolean,
        batteryTempC: Float,
        maxBatteryTempC: Float,
        osThermalStatus: Int,
        screenGuard: Boolean = true,
        requireAcPower: Boolean = true,
        minBatteryPctWhenUnplugged: Int = 80,
        batteryPct: Int = 100,
        shareWhileActive: Boolean = false,
        withinSchedule: Boolean = true,
    ): Boolean {
        if (!shareEnabled || memoryPressure || !withinSchedule) {
            return false
        }
        if (!onAcCharging && (requireAcPower || batteryPct < minBatteryPctWhenUnplugged)) {
            return false
        }
        if (!shareWhileActive && screenGuard && screenInteractive) {
            return false
        }
        if (batteryTempC > maxBatteryTempC) {
            return false
        }
        return osThermalStatus < THERMAL_SEVERE_CODE
    }
}

enum class NotificationActionKind {
    SET_ON,
    SET_IDLE,
    SET_OFF,
    STOP_TASK,
}

data class NotificationActionSpec(
    val kind: NotificationActionKind,
    val label: String,
)

data class NotificationSnapshot(
    val shareEnabled: Boolean,
    val shareWhileActive: Boolean,
    val screenGuard: Boolean,
    val requireAcPower: Boolean,
    val minBatteryPctWhenUnplugged: Int,
    val maxBatteryTempC: Float,
    val scheduleEnabled: Boolean = false,
    val scheduleStartHour: Int = 9,
    val scheduleEndHour: Int = 17,
    val scheduleDays: Set<Int> = setOf(1, 2, 3, 4, 5),
    val withinSchedule: Boolean = true,
    val lifecycleState: String = "ACTIVE_USER",
    val isServingPeer: Boolean = false,
    val isActiveLocal: Boolean = false,
    val thermalThrottled: Boolean = false,
    val throttleTargetTps: Float? = null,
    val thermalCooldownRemainingSecs: Int = 0,
    val onlinePeersCount: Int = 0,
    val loadedModelName: String? = null,
    val wakeLockHeld: Boolean = false,
    val screenInteractive: Boolean = true,
    val onAcCharging: Boolean = false,
    val batteryPct: Int = 85,
    val batteryTempC: Float = 31.0f,
    val osThermalStatus: Int = 0,
    val memoryPressure: Boolean = false,
    val customStatusLine: String? = null,
)

data class NotificationPresentation(
    val title: String,
    val body: String,
    val actions: List<NotificationActionSpec>,
) {
    companion object {
        fun formatHour(hour: Int): String {
            val norm = ((hour % 24) + 24) % 24
            return when {
                norm == 0 -> "12 AM"
                norm == 12 -> "12 PM"
                norm < 12 -> "$norm AM"
                else -> "${norm - 12} PM"
            }
        }

        private fun formatPeersLabel(onlinePeersCount: Int): String = when {
            onlinePeersCount <= 0 -> "No peers online"
            onlinePeersCount == 1 -> "1 peer online"
            else -> "$onlinePeersCount peers online"
        }

        fun build(snapshot: NotificationSnapshot): NotificationPresentation {
            val tempFmt = String.format(Locale.US, "%.1f°C", snapshot.batteryTempC)
            val maxTempFmt = String.format(Locale.US, "%.0f°C", snapshot.maxBatteryTempC)
            val isYielding = snapshot.lifecycleState == "YIELDING"
            val isServingPeer = snapshot.shareEnabled &&
                (snapshot.isServingPeer || snapshot.lifecycleState == "COMPUTING")
            val isCoolingDown =
                snapshot.batteryTempC > snapshot.maxBatteryTempC ||
                    snapshot.osThermalStatus >= IdleLockPolicy.THERMAL_SEVERE_CODE ||
                    snapshot.thermalCooldownRemainingSecs > 0
            val powerAllowed =
                snapshot.onAcCharging ||
                    (!snapshot.requireAcPower && snapshot.batteryPct >= snapshot.minBatteryPctWhenUnplugged)
            val screenBlocked =
                snapshot.screenInteractive && snapshot.screenGuard && !snapshot.shareWhileActive

            val peersLabel = formatPeersLabel(snapshot.onlinePeersCount)
            val peersPrefix = if (snapshot.onlinePeersCount > 0) "$peersLabel · " else ""
            val modeLabel = if (snapshot.shareWhileActive) "Always on" else "Screen off"
            val modelSuffix = snapshot.loadedModelName
                ?.trim()
                ?.takeIf { it.isNotEmpty() }
                ?.let { " · $it" }
                .orEmpty()

            val headline = when {
                isYielding -> "Stopping task"
                isServingPeer -> "Serving peer"
                snapshot.isActiveLocal -> "Active local"
                !snapshot.shareEnabled -> "Sharing off"
                snapshot.memoryPressure -> "Low memory"
                isCoolingDown -> "Cooling down ($tempFmt)"
                snapshot.scheduleEnabled && !snapshot.withinSchedule -> "Outside schedule"
                !powerAllowed -> "Waiting for power"
                screenBlocked -> "Waiting for screen off"
                snapshot.thermalThrottled -> "Thermal pacing"
                snapshot.wakeLockHeld ||
                    snapshot.lifecycleState == "IDLE_ELIGIBLE" ||
                    snapshot.lifecycleState == "MODEL_WARM" -> "Ready to share"
                else -> "Ready to share"
            }

            val defaultBody = when {
                isYielding ->
                    "Handing control back (<500ms)..."
                isServingPeer -> {
                    val pacing = if (snapshot.thermalThrottled) {
                        val tps = String.format(Locale.US, "%.1f", snapshot.throttleTargetTps ?: 8.0f)
                        " · Paced $tps tok/s"
                    } else {
                        ""
                    }
                    "Running a mesh task$pacing · $peersPrefix${snapshot.batteryPct}% · $tempFmt"
                }
                snapshot.isActiveLocal ->
                    "Running on-device task$modelSuffix · ${snapshot.batteryPct}% · $tempFmt"
                !snapshot.shareEnabled ->
                    "Compute sharing is off · $peersLabel"
                snapshot.memoryPressure ->
                    "Paused while device memory is low"
                isCoolingDown -> {
                    if (snapshot.thermalCooldownRemainingSecs > 0) {
                        "Thermal cooldown active (${snapshot.thermalCooldownRemainingSecs}s left)"
                    } else {
                        "Paused until device cools below $maxTempFmt"
                    }
                }
                snapshot.scheduleEnabled && !snapshot.withinSchedule -> {
                    if (snapshot.scheduleDays.isEmpty()) {
                        "No scheduled days selected · $peersLabel"
                    } else {
                        val start = formatHour(snapshot.scheduleStartHour)
                        val end = formatHour(snapshot.scheduleEndHour)
                        "Sharing window: $start–$end · $peersLabel"
                    }
                }
                !powerAllowed -> {
                    if (snapshot.requireAcPower) {
                        "Plug in to share compute (${snapshot.batteryPct}%)"
                    } else {
                        "Battery ${snapshot.batteryPct}% (min ${snapshot.minBatteryPctWhenUnplugged}% to share unplugged)"
                    }
                }
                screenBlocked ->
                    "Idle mode · starts when screen turns off (${snapshot.batteryPct}%)"
                snapshot.thermalThrottled -> {
                    val tps = String.format(Locale.US, "%.1f", snapshot.throttleTargetTps ?: 8.0f)
                    "Paced to $tps tok/s due to temperature ($tempFmt)"
                }
                else -> {
                    val warmSuffix = if (snapshot.lifecycleState == "MODEL_WARM") {
                        if (modelSuffix.isNotEmpty()) " · Warm$modelSuffix" else " · Model warm"
                    } else {
                        ""
                    }
                    "$modeLabel$warmSuffix · $peersPrefix${snapshot.batteryPct}% · $tempFmt"
                }
            }

            val body = snapshot.customStatusLine?.takeIf { it.isNotBlank() } ?: defaultBody

            val actions = when {
                isServingPeer -> listOf(
                    NotificationActionSpec(NotificationActionKind.STOP_TASK, "Stop Task"),
                    NotificationActionSpec(NotificationActionKind.SET_OFF, "Turn Off"),
                )
                !snapshot.shareEnabled -> listOf(
                    NotificationActionSpec(NotificationActionKind.SET_IDLE, "Idle"),
                    NotificationActionSpec(NotificationActionKind.SET_ON, "Always On"),
                )
                snapshot.shareWhileActive -> listOf(
                    NotificationActionSpec(NotificationActionKind.SET_IDLE, "Idle"),
                    NotificationActionSpec(NotificationActionKind.SET_OFF, "Turn Off"),
                )
                else -> listOf(
                    NotificationActionSpec(NotificationActionKind.SET_ON, "Always On"),
                    NotificationActionSpec(NotificationActionKind.SET_OFF, "Turn Off"),
                )
            }

            return NotificationPresentation(
                title = "Symphony · $headline",
                body = body,
                actions = actions,
            )
        }
    }
}

class IdleLockController(context: Context) {
    private val appContext = context.applicationContext
    private val powerManager = appContext.getSystemService(Context.POWER_SERVICE) as PowerManager
    private val wifiManager = appContext.getSystemService(Context.WIFI_SERVICE) as WifiManager

    private val wakeLock: PowerManager.WakeLock = powerManager
        .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "symphony:idle_compute_wakelock")
        .apply { setReferenceCounted(false) }

    private val wifiLock: WifiManager.WifiLock = wifiManager
        .createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "symphony:mesh_wifilock")
        .apply { setReferenceCounted(false) }

    private val multicastLock: WifiManager.MulticastLock = wifiManager
        .createMulticastLock("symphony:mdns_multicast")
        .apply { setReferenceCounted(false) }

    private var wakeLockRenewedAtMs: Long = 0L

    @Synchronized
    fun reconcileLocks(shouldHold: Boolean) {
        if (shouldHold) {
            val nowMs = System.currentTimeMillis()
            // Bounded 6-hour safety timeout; refresh periodically on battery broadcasts so
            // overnight screen-off sessions never drop their wake lock mid-compute.
            if (!wakeLock.isHeld || (nowMs - wakeLockRenewedAtMs) >= 30 * 60 * 1000L) {
                wakeLock.acquire(6 * 60 * 60 * 1000L)
                wakeLockRenewedAtMs = nowMs
            }
            if (!wifiLock.isHeld) {
                wifiLock.acquire()
            }
            if (!multicastLock.isHeld) {
                multicastLock.acquire()
            }
        } else {
            releaseAll()
        }
    }

    @Synchronized
    fun releaseAll() {
        if (multicastLock.isHeld) {
            multicastLock.release()
        }
        if (wifiLock.isHeld) {
            wifiLock.release()
        }
        if (wakeLock.isHeld) {
            wakeLock.release()
        }
        wakeLockRenewedAtMs = 0L
    }

    val isWakeLockHeld: Boolean
        @Synchronized get() = wakeLock.isHeld

    val isWifiLockHeld: Boolean
        @Synchronized get() = wifiLock.isHeld

    val isMulticastLockHeld: Boolean
        @Synchronized get() = multicastLock.isHeld
}
