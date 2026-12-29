package dev.knoir.symphony

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import org.json.JSONObject

/**
 * Manages Symphony's user-facing Android alert notification channels (strictly separate from the
 * silent Foreground Service status channel `symphony_mesh_fgs`), inline permission approval
 * actions (`Approve Once`, `Allow for Session`, `Deny`), tap-to-open deep linking, and
 * cross-device programmatic dismissal by `os_tag`.
 */
object SymphonyAlertNotifier {
    private const val TAG = "SymphonyAlertNotifier"

    const val CHANNEL_APPROVALS = "symphony_approvals"
    const val CHANNEL_ACTIVITY = "symphony_activity"
    const val CHANNEL_ALERTS = "symphony_alerts"

    const val ALERT_NOTIFICATION_ID = 4742

    const val ACTION_TAP_OPEN = "dev.knoir.symphony.action.NOTIFICATION_TAP_OPEN"
    const val ACTION_INLINE_DECISION = "dev.knoir.symphony.action.NOTIFICATION_INLINE_DECISION"

    const val EXTRA_ACTION_ID = "extra_action_id"
    const val EXTRA_OS_TAG = "extra_os_tag"
    const val EXTRA_NOTIFICATION_ID = "extra_notification_id"
    const val EXTRA_DEEP_LINK_JSON = "extra_deep_link_json"
    const val EXTRA_APPROVAL_ID = "extra_approval_id"

    fun ensureChannels(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return

        val approvals = NotificationChannel(
            CHANNEL_APPROVALS,
            "Approvals & Questions",
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = "High-priority alerts when an agent requires permission or asks a clarifying question."
            setShowBadge(true)
        }

        val activity = NotificationChannel(
            CHANNEL_ACTIVITY,
            "Agent Activity & Downloads",
            NotificationManager.IMPORTANCE_DEFAULT,
        ).apply {
            description = "Completed agent replies, automation runs, and verified model downloads."
            setShowBadge(true)
        }

        val alerts = NotificationChannel(
            CHANNEL_ALERTS,
            "Mesh & Runtime Alerts",
            NotificationManager.IMPORTANCE_DEFAULT,
        ).apply {
            description = "Critical runtime errors and disrupted peer disconnects."
            setShowBadge(true)
        }

        nm.createNotificationChannels(listOf(approvals, activity, alerts))
    }

    fun areNotificationsEnabled(context: Context): Boolean {
        if (!NotificationManagerCompat.from(context).areNotificationsEnabled()) {
            return false
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            return ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.POST_NOTIFICATIONS,
            ) == PackageManager.PERMISSION_GRANTED
        }
        return true
    }

    fun openNotificationSettings(context: Context): Boolean {
        return try {
            val intent = Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).apply {
                putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
            true
        } catch (err: Throwable) {
            Log.w(TAG, "Failed to open Android notification settings: ${err.message}")
            false
        }
    }

    fun dispatch(context: Context, payloadJson: String) {
        ensureChannels(context)
        if (!areNotificationsEnabled(context)) return

        try {
            val obj = JSONObject(payloadJson)
            val id = obj.optString("id", "")
            val osTag = obj.optString("os_tag", id.ifEmpty { "symphony_alert" })
            val category = obj.optString("category", "mesh_alert")
            val title = obj.optString("title", "Symphony")
            val body = obj.optString("body", "")
            val deepLinkJson = obj.optString("deep_link_json", "{\"kind\":\"inbox\"}")
            val approvalId = obj.optString("approval_id", "")
            val supportsApprovalActions = obj.optBoolean("supports_approval_actions", false)
            val badgeCount = obj.optInt("badge_count", 1).coerceAtLeast(1)

            val channelId = when (category) {
                "approval", "question" -> CHANNEL_APPROVALS
                "mesh_alert" -> CHANNEL_ALERTS
                else -> CHANNEL_ACTIVITY
            }
            val priority = when (category) {
                "approval", "question" -> NotificationCompat.PRIORITY_HIGH
                else -> NotificationCompat.PRIORITY_DEFAULT
            }

            val tapIntent = Intent(context, MainActivity::class.java).apply {
                action = ACTION_TAP_OPEN
                addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
                putExtra(EXTRA_ACTION_ID, "default")
                putExtra(EXTRA_OS_TAG, osTag)
                putExtra(EXTRA_NOTIFICATION_ID, id)
                putExtra(EXTRA_DEEP_LINK_JSON, deepLinkJson)
                putExtra(EXTRA_APPROVAL_ID, approvalId)
            }
            val baseReqCode = (osTag.hashCode() and 0x0fffffff)
            val tapPending = PendingIntent.getActivity(
                context,
                baseReqCode,
                tapIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )

            val builder = NotificationCompat.Builder(context, channelId)
                .setSmallIcon(R.mipmap.ic_launcher)
                .setContentTitle(title)
                .setContentText(body)
                .setStyle(NotificationCompat.BigTextStyle().bigText(body))
                .setContentIntent(tapPending)
                .setAutoCancel(true)
                .setPriority(priority)
                .setNumber(badgeCount)
                .setCategory(
                    if (category == "approval" || category == "question") {
                        NotificationCompat.CATEGORY_MESSAGE
                    } else {
                        NotificationCompat.CATEGORY_STATUS
                    }
                )

            if (supportsApprovalActions && approvalId.isNotBlank()) {
                val actions = listOf(
                    Triple("approve_once", "Approve Once", 1),
                    Triple("approve_session", "Allow Session", 2),
                    Triple("deny", "Deny", 3),
                )
                for ((actionId, label, offset) in actions) {
                    val actionIntent = Intent(context, SymphonyNotificationActionReceiver::class.java).apply {
                        action = ACTION_INLINE_DECISION
                        putExtra(EXTRA_ACTION_ID, actionId)
                        putExtra(EXTRA_OS_TAG, osTag)
                        putExtra(EXTRA_NOTIFICATION_ID, id)
                        putExtra(EXTRA_DEEP_LINK_JSON, deepLinkJson)
                        putExtra(EXTRA_APPROVAL_ID, approvalId)
                    }
                    val pi = PendingIntent.getBroadcast(
                        context,
                        baseReqCode + offset,
                        actionIntent,
                        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                    )
                    builder.addAction(0, label, pi)
                }
            }

            NotificationManagerCompat.from(context)
                .notify(osTag, ALERT_NOTIFICATION_ID, builder.build())
        } catch (err: Throwable) {
            Log.w(TAG, "Failed to dispatch Android alert notification: ${err.message}")
        }
    }

    fun dismiss(context: Context, osTag: String) {
        if (osTag.isBlank()) return
        try {
            NotificationManagerCompat.from(context).cancel(osTag, ALERT_NOTIFICATION_ID)
        } catch (err: Throwable) {
            Log.w(TAG, "Failed to dismiss Android alert notification '$osTag': ${err.message}")
        }
    }
}
