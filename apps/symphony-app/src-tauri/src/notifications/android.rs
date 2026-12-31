//! Android native `NotificationCompat` notification bridge via JNI (`android_bridge.rs`).

use crate::android_bridge;

use super::{NotificationPermissionState, OsNotificationPayload, PlatformNotificationBackend};

pub(crate) struct AndroidNotificationBackend;

impl AndroidNotificationBackend {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl PlatformNotificationBackend for AndroidNotificationBackend {
    fn permission_state(&self) -> NotificationPermissionState {
        match android_bridge::android_get_notification_permission_state().as_str() {
            "granted" => NotificationPermissionState::Granted,
            "denied" => NotificationPermissionState::Denied,
            "not_determined" => NotificationPermissionState::NotDetermined,
            _ => NotificationPermissionState::Unsupported,
        }
    }

    fn request_permission(&self) -> NotificationPermissionState {
        android_bridge::android_request_notification_permission();
        self.permission_state()
    }

    fn open_os_settings(&self) -> Result<(), String> {
        android_bridge::android_open_notification_settings()
    }

    fn deliver(&self, payload: &OsNotificationPayload) -> Result<(), String> {
        let json = serde_json::to_string(payload)
            .map_err(|e| format!("failed to serialize notification payload: {e}"))?;
        android_bridge::android_show_notification(&json)
    }

    fn withdraw(&self, key: &str) {
        android_bridge::android_cancel_notification(key);
    }
}
