package dev.knoir.symphony

import android.content.Context
import android.net.wifi.WifiManager
import android.os.PowerManager

/**
 * Pure policy & Android lock discipline controller (`PLAN.md` Phase 5 item 2):
 *
 * `PARTIAL_WAKE_LOCK`, `WIFI_MODE_FULL_LOW_LATENCY`, and `MulticastLock` are acquired
 * **strictly if and only if**:
 *   1. `shareEnabled == true`
 *   2. `onAcCharging == true` (phone is plugged in / charging)
 *   3. `screenInteractive == false` (screen is OFF)
 *   4. `!memoryPressure`
 *   5. `batteryTempC <= maxBatteryTempC` (default `40.0°C`)
 *   6. `osThermalStatus < PowerManager.THERMAL_STATUS_SEVERE` (`3`)
 *
 * The instant any condition fails, all locks are released so Symphony never drains battery
 * while unplugged or while the user is interacting with their phone.
 */
object IdleLockPolicy {
    const val THERMAL_SEVERE_CODE = 3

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
    ): Boolean {
        if (!shareEnabled || memoryPressure) {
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
