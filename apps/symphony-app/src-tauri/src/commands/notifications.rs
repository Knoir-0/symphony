use symphony_core::config::NotificationConfig;
use tauri::State;

use crate::commands::log_cmd_err;
use crate::notifications::{NotificationNavigationTarget, NotificationPermissionState};
use crate::AppCoreState;

#[tauri::command]
pub async fn get_notification_settings(
    state: State<'_, AppCoreState>,
) -> Result<NotificationConfig, String> {
    state
        .embedded_runtime
        .node_config()
        .map(|cfg| cfg.notifications)
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))
}

#[tauri::command]
pub async fn update_notification_settings(
    config: NotificationConfig,
    state: State<'_, AppCoreState>,
) -> Result<NotificationConfig, String> {
    let updated = state
        .embedded_runtime
        .update_node_config(|cfg| {
            cfg.notifications = config.clone();
        })
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))?;
    Ok(updated.notifications)
}

#[tauri::command]
pub async fn get_notification_permission_state(
    state: State<'_, AppCoreState>,
) -> Result<NotificationPermissionState, String> {
    Ok(state
        .notifications()
        .map(|n| n.permission_state())
        .unwrap_or(NotificationPermissionState::Unsupported))
}

#[tauri::command]
pub async fn request_notification_permission(
    state: State<'_, AppCoreState>,
) -> Result<NotificationPermissionState, String> {
    let Some(coord) = state.notifications() else {
        return Ok(NotificationPermissionState::Unsupported);
    };
    tokio::task::spawn_blocking(move || coord.request_permission())
        .await
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))
}

#[tauri::command]
pub async fn open_os_notification_settings(state: State<'_, AppCoreState>) -> Result<(), String> {
    let Some(coord) = state.notifications() else {
        return Err("Notification coordinator unavailable".into());
    };
    coord
        .open_os_settings()
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))
}

#[tauri::command]
pub async fn send_test_notification(state: State<'_, AppCoreState>) -> Result<(), String> {
    let Some(coord) = state.notifications() else {
        return Err("Notification coordinator unavailable".into());
    };
    coord
        .send_test_notification()
        .map_err(|e| log_cmd_err("symphony_app::notifications", e))
}

#[tauri::command]
pub async fn consume_pending_notification_navigation(
    state: State<'_, AppCoreState>,
) -> Result<Option<NotificationNavigationTarget>, String> {
    Ok(state
        .notifications()
        .and_then(|n| n.consume_pending_navigation()))
}
