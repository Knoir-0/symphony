package dev.knoir.symphony

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class IdleLockPolicyTest {
    @Test
    fun holdsWakeAndWifiLocksStrictlyWhenChargingScreenOffAndBelowThermalCeiling() {
        // Ideal overnight state: plugged in, screen off, 34.5C <= 40.0C, nominal thermal
        assertTrue(
            IdleLockPolicy.shouldHoldIdleLocks(
                shareEnabled = true,
                onAcCharging = true,
                screenInteractive = false,
                memoryPressure = false,
                batteryTempC = 34.5f,
                maxBatteryTempC = 40.0f,
                osThermalStatus = 0,
            )
        )

        // Screen turns ON with Screen Guard enabled -> must release locks immediately!
        assertFalse(
            IdleLockPolicy.shouldHoldIdleLocks(
                shareEnabled = true,
                onAcCharging = true,
                screenInteractive = true,
                memoryPressure = false,
                batteryTempC = 34.5f,
                maxBatteryTempC = 40.0f,
                osThermalStatus = 0,
            )
        )

        // Screen turns ON with Screen Guard disabled -> locks remain held while charging & cool!
        assertTrue(
            IdleLockPolicy.shouldHoldIdleLocks(
                shareEnabled = true,
                onAcCharging = true,
                screenInteractive = true,
                memoryPressure = false,
                batteryTempC = 34.5f,
                maxBatteryTempC = 40.0f,
                osThermalStatus = 0,
                screenGuard = false,
            )
        )

        // Charger unplugged -> must release locks immediately!
        assertFalse(
            IdleLockPolicy.shouldHoldIdleLocks(
                shareEnabled = true,
                onAcCharging = false,
                screenInteractive = false,
                memoryPressure = false,
                batteryTempC = 34.5f,
                maxBatteryTempC = 40.0f,
                osThermalStatus = 0,
            )
        )

        // Battery exceeds 40.0C ceiling -> must release locks immediately!
        assertFalse(
            IdleLockPolicy.shouldHoldIdleLocks(
                shareEnabled = true,
                onAcCharging = true,
                screenInteractive = false,
                memoryPressure = false,
                batteryTempC = 40.4f,
                maxBatteryTempC = 40.0f,
                osThermalStatus = 0,
            )
        )

        // OS ThermalStatus SEVERE (3) -> must release locks immediately!
        assertFalse(
            IdleLockPolicy.shouldHoldIdleLocks(
                shareEnabled = true,
                onAcCharging = true,
                screenInteractive = false,
                memoryPressure = false,
                batteryTempC = 37.0f,
                maxBatteryTempC = 40.0f,
                osThermalStatus = 3,
            )
        )

        // Unplugged sharing enabled (`requireAcPower = false`) with battery >= threshold -> holds locks!
        assertTrue(
            IdleLockPolicy.shouldHoldIdleLocks(
                shareEnabled = true,
                onAcCharging = false,
                screenInteractive = false,
                memoryPressure = false,
                batteryTempC = 34.5f,
                maxBatteryTempC = 40.0f,
                osThermalStatus = 0,
                screenGuard = true,
                requireAcPower = false,
                minBatteryPctWhenUnplugged = 80,
                batteryPct = 95,
            )
        )

        // Unplugged sharing enabled (`requireAcPower = false`) but battery < threshold -> releases locks!
        assertFalse(
            IdleLockPolicy.shouldHoldIdleLocks(
                shareEnabled = true,
                onAcCharging = false,
                screenInteractive = false,
                memoryPressure = false,
                batteryTempC = 34.5f,
                maxBatteryTempC = 40.0f,
                osThermalStatus = 0,
                screenGuard = true,
                requireAcPower = false,
                minBatteryPctWhenUnplugged = 80,
                batteryPct = 70,
            )
        )

        // Dedicated `shareWhileActive = true` holds locks even while screen is interactive!
        assertTrue(
            IdleLockPolicy.shouldHoldIdleLocks(
                shareEnabled = true,
                onAcCharging = false,
                screenInteractive = true,
                memoryPressure = false,
                batteryTempC = 34.5f,
                maxBatteryTempC = 40.0f,
                osThermalStatus = 0,
                screenGuard = true,
                requireAcPower = false,
                minBatteryPctWhenUnplugged = 80,
                batteryPct = 100,
                shareWhileActive = true,
            )
        )
    }
}
