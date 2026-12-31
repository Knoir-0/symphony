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
 * Native Android OS alert notifications (distinct from the ongoing Foreground Service status
 * notification in [SymphonyMeshForegroundService]).
 *
 * Security & privacy invariants:
 * - Marks every alert `VISIBILITY_PRIVATE` with a redacted `publicVersion` so Android's system
 *   lock-screen privacy settings automatically hide sensitive snippets while locked.
 * - Sets `setAuthenticationRequired(true)` on privileged inline actions (`Approve once`, `Deny`),
 *   supported on API 31+ (matching `minSdkVersion = 31`).
 * - Uses `FLAG_IMMUTABLE` on all `PendingIntent`s and delivers action intents exclusively to the
 *   unexported internal [SymphonyNotificationActionReceiver].
 */
object SymphonyNotifications {
    private const val TAG = "SymphonyNotifications"

    const val CHANNEL_NEEDS_INPUT = "symphony_needs_input"
    const val CHANNEL_CHAT_TURNS = "symphony_chat_turns"
    const val CHANNEL_AUTOMATIONS = "symphony_automations"
    const val CHANNEL_DOWNLOADS = "symphony_downloads"

    const val ACTION_NOTIFICATION_TAP = "dev.knoir.symphony.action.NOTIFICATION_TAP"
    const val ACTION_NOTIFICATION_BUTTON = "dev.knoir.symphony.action.NOTIFICATION_BUTTON"

    const val EXTRA_KEY = "symphony_notif_key"
    const val EXTRA_ACTION_ID = "symphony_notif_action_id"
    const val EXTRA_NAV_JSON = "symphony_notif_nav_json"
    const val EXTRA_APPROVAL_ID = "symphony_notif_approval_id"
    const val EXTRA_GOAL_ID = "symphony_notif_goal_id"

    private const val NOTIF_TAG_ID = 4800

    fun ensureChannels(context: Context) {
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val channels = listOf(
            NotificationChannel(
                CHANNEL_NEEDS_INPUT,
                "Needs your input",
                NotificationManager.IMPORTANCE_HIGH,
            ).apply {
                description = "Permission approval requests and agent clarifying questions."
                lockscreenVisibility = NotificationCompat.VISIBILITY_PRIVATE
            },
            NotificationChannel(
                CHANNEL_CHAT_TURNS,
                "Chat turns",
                NotificationManager.IMPORTANCE_DEFAULT,
            ).apply {
                description = "Orchestrate chat replies and turn failures."
                lockscreenVisibility = NotificationCompat.VISIBILITY_PRIVATE
            },
            NotificationChannel(
                CHANNEL_AUTOMATIONS,
                "Scheduled automations",
                NotificationManager.IMPORTANCE_DEFAULT,
            ).apply {
                description = "Scheduled background automation completions and failures."
                lockscreenVisibility = NotificationCompat.VISIBILITY_PRIVATE
            },
            NotificationChannel(
                CHANNEL_DOWNLOADS,
                "Model downloads",
                NotificationManager.IMPORTANCE_DEFAULT,
            ).apply {
                description = "Local model download completions and failures."
                lockscreenVisibility = NotificationCompat.VISIBILITY_PRIVATE
            },
        )
        channels.forEach { nm.createNotificationChannel(it) }
    }

    fun getPermissionState(context: Context): String {
        val nmCompat = NotificationManagerCompat.from(context)
        if (!nmCompat.areNotificationsEnabled()) {
            return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                val granted = ContextCompat.checkSelfPermission(
                    context,
                    Manifest.permission.POST_NOTIFICATIONS,
                ) == PackageManager.PERMISSION_GRANTED
                if (granted) "denied" else "not_determined"
            } else {
                "denied"
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val granted = ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.POST_NOTIFICATIONS,
            ) == PackageManager.PERMISSION_GRANTED
            return if (granted) "granted" else "denied"
        }
        return "granted"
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
            Log.w(TAG, "Failed opening Android notification settings: ${err.message}")
            false
        }
    }

    fun showNotification(context: Context, payloadJson: String): Boolean {
        return try {
            if (getPermissionState(context) != "granted") {
                return false
            }
            ensureChannels(context)
            val obj = JSONObject(payloadJson)
            val key = obj.optString("key", "").trim()
            if (key.isEmpty()) return false

            val category = obj.optString("category", "chat_turns")
            val channelId = when (category) {
                "needs_input" -> CHANNEL_NEEDS_INPUT
                "automations" -> CHANNEL_AUTOMATIONS
                "model_downloads" -> CHANNEL_DOWNLOADS
                else -> CHANNEL_CHAT_TURNS
            }
            val title = obj.optString("title", "Symphony")
            val body = obj.optString("body", "")
            val publicBody = obj.optString("public_body", "New update").ifBlank { "New update" }
            val highPriority = obj.optBoolean("high_priority", false)
            val navJson = obj.optJSONObject("navigation")?.toString().orEmpty()
            val approvalId = if (obj.isNull("approval_id")) "" else obj.optString("approval_id", "")
            val goalId = if (obj.isNull("goal_id")) "" else obj.optString("goal_id", "")

            val reqCodeBase = (key.hashCode() and 0x0FFF_FFFF)

            val tapIntent = Intent(context, MainActivity::class.java).apply {
                action = ACTION_NOTIFICATION_TAP
                addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_NEW_TASK)
                putExtra(EXTRA_KEY, key)
                putExtra(EXTRA_ACTION_ID, "default")
                putExtra(EXTRA_NAV_JSON, navJson)
                putExtra(EXTRA_APPROVAL_ID, approvalId)
                putExtra(EXTRA_GOAL_ID, goalId)
            }
            val tapPendingIntent = PendingIntent.getActivity(
                context,
                reqCodeBase,
                tapIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )

            val publicVersion = NotificationCompat.Builder(context, channelId)
                .setSmallIcon(R.mipmap.ic_launcher)
                .setContentTitle("Symphony")
                .setContentText(publicBody)
                .setAutoCancel(true)
                .build()

            val builder = NotificationCompat.Builder(context, channelId)
                .setSmallIcon(R.mipmap.ic_launcher)
                .setContentTitle(title)
                .setContentText(body)
                .setStyle(NotificationCompat.BigTextStyle().bigText(body))
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                .setPublicVersion(publicVersion)
                .setAutoCancel(true)
                .setContentIntent(tapPendingIntent)
                .setPriority(
                    if (highPriority) {
                        NotificationCompat.PRIORITY_HIGH
                    } else {
                        NotificationCompat.PRIORITY_DEFAULT
                    },
                )

            val actionsArr = obj.optJSONArray("actions")
            if (actionsArr != null) {
                for (i in 0 until actionsArr.length()) {
                    val act = actionsArr.optJSONObject(i) ?: continue
                    val actId = act.optString("id", "").trim()
                    val actTitle = act.optString("title", "").trim()
                    if (actId.isEmpty() || actTitle.isEmpty()) continue
                    val authRequired = act.optBoolean("auth_required", false)

                    val actionIntent = Intent(context, SymphonyNotificationActionReceiver::class.java).apply {
                        action = ACTION_NOTIFICATION_BUTTON
                        putExtra(EXTRA_KEY, key)
                        putExtra(EXTRA_ACTION_ID, actId)
                        putExtra(EXTRA_NAV_JSON, navJson)
                        putExtra(EXTRA_APPROVAL_ID, approvalId)
                        putExtra(EXTRA_GOAL_ID, goalId)
                    }
                    val actionPi = PendingIntent.getBroadcast(
                        context,
                        reqCodeBase + 1 + i,
                        actionIntent,
                        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                    )
                    val actionBuilder = NotificationCompat.Action.Builder(0, actTitle, actionPi)
                        .setAuthenticationRequired(authRequired)
                    builder.addAction(actionBuilder.build())
                }
            }

            val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            nm.notify(key, NOTIF_TAG_ID, builder.build())
            true
        } catch (err: Throwable) {
            Log.w(TAG, "Failed posting Android notification: ${err.message}")
            false
        }
    }

    fun cancelNotification(context: Context, key: String) {
        if (key.isBlank()) return
        try {
            val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            nm.cancel(key, NOTIF_TAG_ID)
        } catch (err: Throwable) {
            Log.w(TAG, "Failed cancelling Android notification: ${err.message}")
        }
    }
}
