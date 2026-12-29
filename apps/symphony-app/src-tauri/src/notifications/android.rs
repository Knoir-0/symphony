//! Android OS notification bridge delegating through [`crate::android_bridge`] into Kotlin
//! (`SymphonyNativeBridge` -> `SymphonyAlertNotifier` / `SymphonyNotificationActionReceiver`).

use super::{OsNotificationDispatch, OsNotificationPermissionDto, OsNotificationPermissionStatus};

pub fn init_android_notifications() {
    crate::android_bridge::ensure_android_alert_channels();
}

pub fn get_permission_status() -> OsNotificationPermissionDto {
    let granted = crate::android_bridge::are_android_notifications_enabled();
    OsNotificationPermissionDto {
        status: if granted {
            OsNotificationPermissionStatus::Granted
        } else {
            OsNotificationPermissionStatus::Denied
        },
        can_request: !granted,
        can_open_settings: true,
        note: if granted {
            None
        } else {
            Some("Enable Android notifications for Symphony to receive background alerts.".into())
        },
    }
}

pub fn request_permission() -> OsNotificationPermissionDto {
    crate::android_bridge::request_android_notification_permission();
    get_permission_status()
}

pub fn open_system_settings() -> Result<(), String> {
    crate::android_bridge::open_android_notification_settings()
}

pub fn dispatch_notification(payload: OsNotificationDispatch) {
    if let Ok(json) = serde_json::to_string(&payload) {
        crate::android_bridge::dispatch_android_alert_notification(&json);
    }
}

pub fn dismiss_notifications(tags: &[String]) {
    for tag in tags {
        crate::android_bridge::dismiss_android_alert_notification(tag);
    }
}

pub fn update_badge_count(_count: usize) {
    // Android launcher badges are driven automatically by active channel notifications.
}
