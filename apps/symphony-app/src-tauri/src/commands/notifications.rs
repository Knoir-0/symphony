use symphony_core::{
    NotificationCategory, NotificationDeepLink, NotificationPreferences, NotificationRecord,
    NotificationSeverity, NotificationSummary, NotificationUpsertInput,
};
use tauri::{AppHandle, State};
use uuid::Uuid;

use crate::commands::log_cmd_err;
use crate::events::NotificationNavigatePayload;
use crate::notifications::{
    broadcast_notifications_updated, dismiss_os_notifications, get_os_permission_status,
    open_os_settings, publish_notification, request_os_permission, NotificationFocusContext,
    OsNotificationPermissionDto,
};
use crate::AppCoreState;

#[tauri::command]
pub async fn list_notifications(
    limit: Option<usize>,
    state: State<'_, AppCoreState>,
) -> Result<Vec<NotificationRecord>, String> {
    state
        .embedded_runtime
        .store()
        .list_notifications(limit.unwrap_or(100))
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))
}

#[tauri::command]
pub async fn get_notification_summary(
    state: State<'_, AppCoreState>,
) -> Result<NotificationSummary, String> {
    state
        .embedded_runtime
        .store()
        .notification_summary()
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))
}

#[tauri::command]
pub async fn mark_notification_read(
    id: String,
    app: AppHandle,
    state: State<'_, AppCoreState>,
) -> Result<Option<NotificationRecord>, String> {
    let parsed = Uuid::parse_str(&id).map_err(|e| format!("invalid notification UUID: {e}"))?;
    let updated = state
        .embedded_runtime
        .store()
        .mark_notification_read(parsed)
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))?;
    if let Some(ref rec) = updated {
        dismiss_os_notifications(std::slice::from_ref(&rec.os_tag));
    }
    broadcast_notifications_updated(&app, None);
    Ok(updated)
}

#[tauri::command]
pub async fn mark_all_notifications_read(
    include_pending: Option<bool>,
    app: AppHandle,
    state: State<'_, AppCoreState>,
) -> Result<NotificationSummary, String> {
    let tags = state
        .embedded_runtime
        .store()
        .mark_all_notifications_read(include_pending.unwrap_or(false))
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))?;
    dismiss_os_notifications(&tags);
    broadcast_notifications_updated(&app, None);
    state
        .embedded_runtime
        .store()
        .notification_summary()
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))
}

#[tauri::command]
pub async fn clear_resolved_notifications(
    app: AppHandle,
    state: State<'_, AppCoreState>,
) -> Result<usize, String> {
    let removed = state
        .embedded_runtime
        .store()
        .clear_resolved_notifications()
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))?;
    broadcast_notifications_updated(&app, None);
    Ok(removed)
}

#[tauri::command]
pub async fn delete_notification(
    id: String,
    app: AppHandle,
    state: State<'_, AppCoreState>,
) -> Result<NotificationSummary, String> {
    let parsed = Uuid::parse_str(&id).map_err(|e| format!("invalid notification UUID: {e}"))?;
    let tag = state
        .embedded_runtime
        .store()
        .delete_notification(parsed)
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))?;
    if let Some(t) = tag {
        dismiss_os_notifications(&[t]);
    }
    broadcast_notifications_updated(&app, None);
    state
        .embedded_runtime
        .store()
        .notification_summary()
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))
}

#[tauri::command]
pub async fn get_notification_preferences(
    state: State<'_, AppCoreState>,
) -> Result<NotificationPreferences, String> {
    state
        .embedded_runtime
        .node_config()
        .map(|c| c.notifications)
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))
}

#[tauri::command]
pub async fn update_notification_preferences(
    preferences: NotificationPreferences,
    state: State<'_, AppCoreState>,
) -> Result<NotificationPreferences, String> {
    let updated = state
        .embedded_runtime
        .update_node_config(|cfg| {
            cfg.notifications = preferences.clone();
        })
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))?;
    Ok(updated.notifications)
}

#[tauri::command]
pub async fn update_notification_focus_context(
    context: NotificationFocusContext,
    app: AppHandle,
    state: State<'_, AppCoreState>,
) -> Result<(), String> {
    let active_goal_id = context
        .active_goal_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok());
    let focused_on_orchestrate = context.window_focused && context.active_section == "orchestrate";
    state.notification_hub.update_focus_context(context);

    // Focusing an active thread automatically marks its turn notifications read & dismisses OS banners.
    if focused_on_orchestrate {
        if let Some(gid) = active_goal_id {
            if let Ok(tags) = state
                .embedded_runtime
                .store()
                .mark_goal_turn_notifications_read(gid)
            {
                if !tags.is_empty() {
                    dismiss_os_notifications(&tags);
                    broadcast_notifications_updated(&app, None);
                }
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn take_pending_notification_navigation(
    state: State<'_, AppCoreState>,
) -> Result<Option<NotificationNavigatePayload>, String> {
    Ok(state.notification_hub.take_pending_navigation())
}

#[tauri::command]
pub async fn get_os_notification_permission() -> Result<OsNotificationPermissionDto, String> {
    Ok(get_os_permission_status().await)
}

#[tauri::command]
pub async fn request_os_notification_permission() -> Result<OsNotificationPermissionDto, String> {
    Ok(request_os_permission().await)
}

#[tauri::command]
pub async fn open_os_notification_settings() -> Result<(), String> {
    open_os_settings()
}

#[tauri::command]
pub async fn send_test_notification(app: AppHandle) -> Result<NotificationRecord, String> {
    let tag = format!("test:{}", Uuid::now_v7());
    publish_notification(
        &app,
        NotificationUpsertInput {
            dedupe_key: tag.clone(),
            category: NotificationCategory::MeshAlert,
            severity: NotificationSeverity::Info,
            title: "Symphony notifications are working".into(),
            subtitle: Some("Test Alert".into()),
            body: "Background alerts, inline permission actions, and cross-device dismissal are active on this device.".into(),
            command_preview: None,
            deep_link: NotificationDeepLink::Inbox,
            goal_id: None,
            approval_id: None,
            os_tag: tag,
            source_node_name: None,
            requires_action: false,
            mark_read_immediately: false,
        },
        true,
    )
    .ok_or_else(|| "failed to create test notification".to_string())
}
