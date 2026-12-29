package dev.knoir.symphony

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Handles inline Android notification action buttons (`Approve Once`, `Allow Session`, `Deny`)
 * without forcing the WebView Activity into the foreground.
 */
class SymphonyNotificationActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != SymphonyAlertNotifier.ACTION_INLINE_DECISION) return
        val actionId = intent.getStringExtra(SymphonyAlertNotifier.EXTRA_ACTION_ID) ?: return
        val osTag = intent.getStringExtra(SymphonyAlertNotifier.EXTRA_OS_TAG) ?: return
        val notificationId = intent.getStringExtra(SymphonyAlertNotifier.EXTRA_NOTIFICATION_ID) ?: ""
        val deepLinkJson = intent.getStringExtra(SymphonyAlertNotifier.EXTRA_DEEP_LINK_JSON) ?: ""
        val approvalId = intent.getStringExtra(SymphonyAlertNotifier.EXTRA_APPROVAL_ID) ?: ""

        SymphonyAlertNotifier.dismiss(context, osTag)

        val pendingResult = goAsync()
        Thread {
            try {
                SymphonyNativeBridge.initialize(context.applicationContext)
                SymphonyNativeBridge.notifyNotificationAction(
                    actionId = actionId,
                    osTag = osTag,
                    notificationId = notificationId,
                    deepLinkJson = deepLinkJson,
                    approvalId = approvalId,
                )
            } finally {
                pendingResult.finish()
            }
        }.start()
    }
}
