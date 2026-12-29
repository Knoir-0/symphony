//! Linux pure-Rust D-Bus notification dispatcher (`zbus` over Tokio):
//! - Automatically detects Flatpak (`/.flatpak-info`) and uses `org.freedesktop.portal.Notification`
//!   (`AddNotification` / `RemoveNotification` / `ActionInvoked` signal) so sandboxed Flatpak
//!   builds work cleanly with zero extra permissions.
//! - Outside Flatpak, uses the standard Desktop Notifications spec (`org.freedesktop.Notifications`:
//!   `Notify` with `default`, `approve_once`, `approve_session`, `deny` actions, `ActionInvoked`
//!   signal, and `CloseNotification` for cross-device dismissal).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use futures_util::StreamExt;
use zbus::zvariant::{Array, Dict, OwnedValue, Type, Value};
use zbus::{Connection, MatchRule, MessageStream};

use super::{
    handle_os_notification_callback, OsNotificationCallback, OsNotificationDispatch,
    OsNotificationPermissionDto, OsNotificationPermissionStatus, ACTION_APPROVE_ONCE,
    ACTION_APPROVE_SESSION, ACTION_DEFAULT, ACTION_DENY,
};

#[derive(Debug, Clone)]
struct TrackedNotification {
    os_tag: String,
    notification_id: String,
    deep_link_json: String,
    approval_id: Option<String>,
    freedesktop_id: Option<u32>,
}

struct LinuxNotificationState {
    by_tag: Mutex<HashMap<String, TrackedNotification>>,
    by_fdo_id: Mutex<HashMap<u32, String>>,
    started: OnceLock<()>,
}

impl LinuxNotificationState {
    fn new() -> Self {
        Self {
            by_tag: Mutex::new(HashMap::new()),
            by_fdo_id: Mutex::new(HashMap::new()),
            started: OnceLock::new(),
        }
    }
}

static LINUX_STATE: OnceLock<LinuxNotificationState> = OnceLock::new();

fn linux_state() -> &'static LinuxNotificationState {
    LINUX_STATE.get_or_init(LinuxNotificationState::new)
}

fn is_flatpak() -> bool {
    Path::new("/.flatpak-info").exists()
}

pub fn init_linux_notifications() {
    if linux_state().started.set(()).is_err() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let Ok(conn) = Connection::session().await else {
            return;
        };

        if is_flatpak() {
            let Ok(rule) = MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface("org.freedesktop.portal.Notification")
                .and_then(|b| b.member("ActionInvoked"))
                .map(|b| b.build())
            else {
                return;
            };
            if let Ok(mut stream) = MessageStream::for_match_rule(rule, &conn, Some(64)).await {
                while let Some(Ok(msg)) = stream.next().await {
                    if let Ok((notif_id, action, _params)) =
                        msg.body()
                            .deserialize::<(String, String, Vec<OwnedValue>)>()
                    {
                        dispatch_tracked_callback(&notif_id, &action);
                    }
                }
            }
        } else {
            let Ok(rule) = MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface("org.freedesktop.Notifications")
                .and_then(|b| b.member("ActionInvoked"))
                .map(|b| b.build())
            else {
                return;
            };
            if let Ok(mut stream) = MessageStream::for_match_rule(rule, &conn, Some(64)).await {
                while let Some(Ok(msg)) = stream.next().await {
                    if let Ok((fdo_id, action)) = msg.body().deserialize::<(u32, String)>() {
                        let tag = linux_state()
                            .by_fdo_id
                            .lock()
                            .ok()
                            .and_then(|g| g.get(&fdo_id).cloned());
                        if let Some(os_tag) = tag {
                            dispatch_tracked_callback(&os_tag, &action);
                        }
                    }
                }
            }
        }
    });
}

fn dispatch_tracked_callback(os_tag: &str, action: &str) {
    let tracked = linux_state()
        .by_tag
        .lock()
        .ok()
        .and_then(|g| g.get(os_tag).cloned());
    let action_id = if action == "app.open" || action == "default" {
        ACTION_DEFAULT.to_string()
    } else {
        action.strip_prefix("app.").unwrap_or(action).to_string()
    };

    handle_os_notification_callback(OsNotificationCallback {
        action_id,
        os_tag: os_tag.to_string(),
        notification_id: tracked.as_ref().map(|t| t.notification_id.clone()),
        deep_link_json: tracked.as_ref().map(|t| t.deep_link_json.clone()),
        approval_id: tracked.and_then(|t| t.approval_id),
    });
}

pub async fn get_permission_status() -> OsNotificationPermissionDto {
    let available = Connection::session().await.is_ok();
    OsNotificationPermissionDto {
        status: if available {
            OsNotificationPermissionStatus::Granted
        } else {
            OsNotificationPermissionStatus::Denied
        },
        can_request: false,
        can_open_settings: false,
        note: if !available {
            Some("Session D-Bus notification service is unreachable.".into())
        } else if is_flatpak() {
            Some("Using XDG Desktop Portal notifications inside Flatpak.".into())
        } else {
            None
        },
    }
}

pub fn open_system_settings() -> Result<(), String> {
    Ok(())
}

pub fn dispatch_notification(payload: OsNotificationDispatch) {
    init_linux_notifications();

    let tracked = TrackedNotification {
        os_tag: payload.os_tag.clone(),
        notification_id: payload.id.clone(),
        deep_link_json: payload.deep_link_json.clone(),
        approval_id: payload.approval_id.clone(),
        freedesktop_id: None,
    };
    let existing_fdo_id = linux_state()
        .by_tag
        .lock()
        .ok()
        .and_then(|g| g.get(&payload.os_tag).and_then(|t| t.freedesktop_id));
    if let Ok(mut guard) = linux_state().by_tag.lock() {
        guard.insert(payload.os_tag.clone(), tracked);
    }

    tauri::async_runtime::spawn(async move {
        let Ok(conn) = Connection::session().await else {
            return;
        };

        if is_flatpak() {
            let mut notif: HashMap<&str, Value<'_>> = HashMap::new();
            notif.insert("title", Value::from(payload.title.as_str()));
            notif.insert("body", Value::from(payload.body.as_str()));
            notif.insert("default-action", Value::from("app.open"));
            let priority = match payload.severity {
                symphony_core::NotificationSeverity::Error => "urgent",
                symphony_core::NotificationSeverity::Warning => "high",
                _ => "normal",
            };
            notif.insert("priority", Value::from(priority));

            if payload.supports_approval_actions {
                let mut buttons = Array::new(<HashMap<&str, Value<'_>> as Type>::SIGNATURE);
                for (label, act) in [
                    ("Approve Once", "app.approve_once"),
                    ("Allow for Session", "app.approve_session"),
                    ("Deny", "app.deny"),
                ] {
                    let mut btn: HashMap<&str, Value<'_>> = HashMap::new();
                    btn.insert("label", Value::from(label));
                    btn.insert("action", Value::from(act));
                    let _ = buttons.append(Value::Dict(Dict::from(btn)));
                }
                notif.insert("buttons", Value::Array(buttons));
            }

            let _ = conn
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.portal.Notification"),
                    "AddNotification",
                    &(payload.os_tag.as_str(), notif),
                )
                .await;
        } else {
            let replaces_id: u32 = existing_fdo_id.unwrap_or(0);
            let mut actions: Vec<&str> = vec!["default", "Open Symphony"];
            if payload.supports_approval_actions {
                actions.extend_from_slice(&[
                    ACTION_APPROVE_ONCE,
                    "Approve Once",
                    ACTION_APPROVE_SESSION,
                    "Allow for Session",
                    ACTION_DENY,
                    "Deny",
                ]);
            }
            let urgency: u8 = match payload.severity {
                symphony_core::NotificationSeverity::Error => 2,
                symphony_core::NotificationSeverity::Warning => 1,
                _ => 1,
            };
            let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
            hints.insert("urgency", Value::from(urgency));
            hints.insert("desktop-entry", Value::from("dev.knoir.symphony"));

            let reply = conn
                .call_method(
                    Some("org.freedesktop.Notifications"),
                    "/org/freedesktop/Notifications",
                    Some("org.freedesktop.Notifications"),
                    "Notify",
                    &(
                        "Symphony",
                        replaces_id,
                        "dev.knoir.symphony",
                        payload.title.as_str(),
                        payload.body.as_str(),
                        actions,
                        hints,
                        -1i32,
                    ),
                )
                .await;

            if let Ok(msg) = reply {
                if let Ok(fdo_id) = msg.body().deserialize::<u32>() {
                    if let Ok(mut guard) = linux_state().by_tag.lock() {
                        if let Some(entry) = guard.get_mut(&payload.os_tag) {
                            entry.freedesktop_id = Some(fdo_id);
                        }
                    }
                    if let Ok(mut guard) = linux_state().by_fdo_id.lock() {
                        guard.insert(fdo_id, payload.os_tag);
                    }
                }
            }
        }
    });
}

pub fn dismiss_notifications(tags: &[String]) {
    if tags.is_empty() {
        return;
    }
    let tags_owned: Vec<String> = tags.to_vec();
    tauri::async_runtime::spawn(async move {
        let Ok(conn) = Connection::session().await else {
            return;
        };
        for tag in tags_owned {
            let fdo_id = linux_state()
                .by_tag
                .lock()
                .ok()
                .and_then(|mut g| g.remove(&tag))
                .and_then(|t| t.freedesktop_id);
            if is_flatpak() {
                let _ = conn
                    .call_method(
                        Some("org.freedesktop.portal.Desktop"),
                        "/org/freedesktop/portal/desktop",
                        Some("org.freedesktop.portal.Notification"),
                        "RemoveNotification",
                        &(tag.as_str(),),
                    )
                    .await;
            } else if let Some(id) = fdo_id {
                if let Ok(mut guard) = linux_state().by_fdo_id.lock() {
                    guard.remove(&id);
                }
                let _ = conn
                    .call_method(
                        Some("org.freedesktop.Notifications"),
                        "/org/freedesktop/Notifications",
                        Some("org.freedesktop.Notifications"),
                        "CloseNotification",
                        &(id,),
                    )
                    .await;
            }
        }
    });
}
