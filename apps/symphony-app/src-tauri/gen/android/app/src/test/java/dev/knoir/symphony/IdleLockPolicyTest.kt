package dev.knoir.symphony

import org.junit.Assert.assertEquals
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

        // Outside schedule -> must release locks immediately even when plugged in & screen off!
        assertFalse(
            IdleLockPolicy.shouldHoldIdleLocks(
                shareEnabled = true,
                onAcCharging = true,
                screenInteractive = false,
                memoryPressure = false,
                batteryTempC = 34.5f,
                maxBatteryTempC = 40.0f,
                osThermalStatus = 0,
                withinSchedule = false,
            )
        )
    }

    @Test
    fun scheduleEvaluationHandlesDaytimeOvernightAndEmptyDays() {
        val weekdays = setOf(1, 2, 3, 4, 5) // Mon..Fri

        // Schedule disabled -> always within schedule
        assertTrue(IdleLockPolicy.isWithinSchedule(false, 9, 17, emptySet(), 0, 3))

        // Daytime window Mon 10:00 -> inside; Mon 17:00 -> outside; Sun 10:00 -> outside
        assertTrue(IdleLockPolicy.isWithinSchedule(true, 9, 17, weekdays, 1, 10))
        assertFalse(IdleLockPolicy.isWithinSchedule(true, 9, 17, weekdays, 1, 17))
        assertFalse(IdleLockPolicy.isWithinSchedule(true, 9, 17, weekdays, 0, 10))

        // Overnight window 22:00..06:00 on Mon..Fri:
        // Friday 23:00 -> inside; Saturday 02:00 (from Friday's window) -> inside; Monday 02:00 (Sunday wasn't active) -> outside
        assertTrue(IdleLockPolicy.isWithinSchedule(true, 22, 6, weekdays, 5, 23))
        assertTrue(IdleLockPolicy.isWithinSchedule(true, 22, 6, weekdays, 6, 2))
        assertFalse(IdleLockPolicy.isWithinSchedule(true, 22, 6, weekdays, 1, 2))

        // Empty days -> never within schedule
        assertFalse(IdleLockPolicy.isWithinSchedule(true, 9, 17, emptySet(), 1, 12))
    }

    @Test
    fun notificationPresentationCoversAllStatesAndThreeModeActions() {
        val base = NotificationSnapshot(
            shareEnabled = true,
            shareWhileActive = false,
            screenGuard = true,
            requireAcPower = true,
            minBatteryPctWhenUnplugged = 80,
            maxBatteryTempC = 40.0f,
            onlinePeersCount = 2,
            onAcCharging = true,
            screenInteractive = false,
            batteryPct = 92,
            batteryTempC = 32.5f,
            wakeLockHeld = true,
            lifecycleState = "IDLE_ELIGIBLE",
        )

        // 1. Ready to share (Idle mode) -> Always On / Turn Off
        val readyIdle = NotificationPresentation.build(base)
        assertEquals("Symphony · Ready to share", readyIdle.title)
        assertTrue(readyIdle.body.contains("Screen off"))
        assertTrue(readyIdle.body.contains("2 peers online"))
        assertEquals(
            listOf(NotificationActionKind.SET_ON, NotificationActionKind.SET_OFF),
            readyIdle.actions.map { it.kind },
        )

        // 2. Ready to share (Always On + warm model) -> Idle / Turn Off
        val readyOn = NotificationPresentation.build(
            base.copy(
                shareWhileActive = true,
                screenGuard = false,
                lifecycleState = "MODEL_WARM",
                loadedModelName = "Gemma 4",
            )
        )
        assertEquals("Symphony · Ready to share", readyOn.title)
        assertTrue(readyOn.body.contains("Always on"))
        assertTrue(readyOn.body.contains("Warm · Gemma 4"))
        assertEquals(
            listOf(NotificationActionKind.SET_IDLE, NotificationActionKind.SET_OFF),
            readyOn.actions.map { it.kind },
        )

        // 3. Sharing Off -> Idle / Always On
        val off = NotificationPresentation.build(
            base.copy(shareEnabled = false, wakeLockHeld = false, lifecycleState = "ACTIVE_USER")
        )
        assertEquals("Symphony · Sharing off", off.title)
        assertEquals("Compute sharing is off · 2 peers online", off.body)
        assertEquals(
            listOf(NotificationActionKind.SET_IDLE, NotificationActionKind.SET_ON),
            off.actions.map { it.kind },
        )

        // 4. Serving peer (with thermal pacing) -> Stop Task / Turn Off
        val serving = NotificationPresentation.build(
            base.copy(
                lifecycleState = "COMPUTING",
                isServingPeer = true,
                thermalThrottled = true,
                throttleTargetTps = 10.5f,
            )
        )
        assertEquals("Symphony · Serving peer", serving.title)
        assertTrue(serving.body.contains("Paced 10.5 tok/s"))
        assertEquals(
            listOf(NotificationActionKind.STOP_TASK, NotificationActionKind.SET_OFF),
            serving.actions.map { it.kind },
        )

        // 5. Active local inference
        val local = NotificationPresentation.build(
            base.copy(
                isActiveLocal = true,
                loadedModelName = "Gemma 4 E2B",
            )
        )
        assertEquals("Symphony · Active local", local.title)
        assertTrue(local.body.contains("Gemma 4 E2B"))

        // 6. Memory pressure while plugged in (must NOT say unplugged!)
        val lowMem = NotificationPresentation.build(
            base.copy(memoryPressure = true, wakeLockHeld = false)
        )
        assertEquals("Symphony · Low memory", lowMem.title)
        assertTrue(lowMem.body.contains("memory is low"))

        // 7. Outside schedule
        val scheduled = NotificationPresentation.build(
            base.copy(
                scheduleEnabled = true,
                scheduleStartHour = 22,
                scheduleEndHour = 6,
                withinSchedule = false,
                wakeLockHeld = false,
            )
        )
        assertEquals("Symphony · Outside schedule", scheduled.title)
        assertTrue(scheduled.body.contains("10 PM–6 AM"))

        // 8. Thermal cooldown countdown
        val cooldown = NotificationPresentation.build(
            base.copy(thermalCooldownRemainingSecs = 18, wakeLockHeld = false)
        )
        assertEquals("Symphony · Cooling down (32.5°C)", cooldown.title)
        assertEquals("Thermal cooldown active (18s left)", cooldown.body)

        // 9. Yielding
        val yielding = NotificationPresentation.build(base.copy(lifecycleState = "YIELDING"))
        assertEquals("Symphony · Stopping task", yielding.title)
        assertTrue(yielding.body.contains("<500ms"))
    }
}
