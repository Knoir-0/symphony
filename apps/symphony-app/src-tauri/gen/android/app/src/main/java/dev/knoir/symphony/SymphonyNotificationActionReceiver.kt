package dev.knoir.symphony

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Internal unexported receiver for inline OS notification buttons (`Approve once`, `Deny`,
 * `Mark read`). Registered with `android:exported="false"` in `AndroidManifest.xml` so external
 * applications cannot forge approval or read-state broadcasts.
 */
class SymphonyNotificationActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != SymphonyNotifications.ACTION_NOTIFICATION_BUTTON) return
        val key = intent.getStringExtra(SymphonyNotifications.EXTRA_KEY).orEmpty()
        val actionId = intent.getStringExtra(SymphonyNotifications.EXTRA_ACTION_ID).orEmpty()
        if (key.isBlank() || actionId.isBlank()) return

        val navJson = intent.getStringExtra(SymphonyNotifications.EXTRA_NAV_JSON).orEmpty()
        val approvalId = intent.getStringExtra(SymphonyNotifications.EXTRA_APPROVAL_ID).orEmpty()
        val goalId = intent.getStringExtra(SymphonyNotifications.EXTRA_GOAL_ID).orEmpty()

        // Immediately withdraw locally for crisp feedback while Rust resolves & broadcasts mesh withdrawal.
        SymphonyNotifications.cancelNotification(context.applicationContext, key)

        val pendingResult = goAsync()
        Thread({
            try {
                SymphonyNativeBridge.initialize(context.applicationContext)
                SymphonyNativeBridge.notifyNotificationInteraction(
                    key = key,
                    actionId = actionId,
                    navigationJson = navJson,
                    approvalId = approvalId,
                    goalId = goalId,
                )
            } finally {
                pendingResult.finish()
            }
        }, "symphony-notif-action").start()
    }
}
