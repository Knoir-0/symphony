//! Linux native D-Bus notification bridge (`org.freedesktop.Notifications` + Flatpak portal
//! `org.freedesktop.portal.Notification` via pure-Rust `zbus`).

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use zbus::zvariant::{OwnedValue, Value};
use zbus::{Connection, MatchRule, MessageStream};

use super::{
    dispatch_platform_interaction, NotificationInteraction, NotificationPermissionState,
    OsNotificationPayload, PlatformNotificationBackend, ACTION_DEFAULT_TAP,
};

#[derive(Default)]
struct LinuxIdMap {
    key_to_id: HashMap<String, u32>,
    id_to_key: HashMap<u32, String>,
}

pub(crate) struct LinuxNotificationBackend {
    is_flatpak: bool,
    ids: Arc<Mutex<LinuxIdMap>>,
    conn_ready: Arc<Mutex<Option<Connection>>>,
}

impl LinuxNotificationBackend {
    pub(crate) fn new() -> Self {
        let is_flatpak = Path::new("/.flatpak-info").is_file();
        let ids = Arc::new(Mutex::new(LinuxIdMap::default()));
        let conn_ready = Arc::new(Mutex::new(None));

        let ids_bg = Arc::clone(&ids);
        let conn_bg = Arc::clone(&conn_ready);
        tauri::async_runtime::spawn(async move {
            let Ok(conn) = Connection::session().await else {
                return;
            };
            if let Ok(mut g) = conn_bg.lock() {
                *g = Some(conn.clone());
            }
            if is_flatpak {
                Self::listen_portal_signals(conn).await;
            } else {
                Self::listen_fdo_signals(conn, ids_bg).await;
            }
        });

        Self {
            is_flatpak,
            ids,
            conn_ready,
        }
    }

    async fn listen_fdo_signals(conn: Connection, ids: Arc<Mutex<LinuxIdMap>>) {
        let Ok(rule) = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.Notifications")
            .and_then(|b| b.member("ActionInvoked"))
            .map(|b| b.build())
        else {
            return;
        };
        let Ok(mut stream) = MessageStream::for_match_rule(rule, &conn, None).await else {
            return;
        };
        while let Some(Ok(msg)) = stream.next().await {
            if let Ok((nid, action_key)) = msg.body().deserialize::<(u32, String)>() {
                let maybe_key = ids.lock().ok().and_then(|m| m.id_to_key.get(&nid).cloned());
                if let Some(key) = maybe_key {
                    dispatch_platform_interaction(NotificationInteraction {
                        key,
                        action_id: action_key,
                        navigation: None,
                        approval_id: None,
                        goal_id: None,
                    });
                }
            }
        }
    }

    async fn listen_portal_signals(conn: Connection) {
        let Ok(rule) = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.portal.Notification")
            .and_then(|b| b.member("ActionInvoked"))
            .map(|b| b.build())
        else {
            return;
        };
        let Ok(mut stream) = MessageStream::for_match_rule(rule, &conn, None).await else {
            return;
        };
        while let Some(Ok(msg)) = stream.next().await {
            if let Ok((id, action, _params)) = msg
                .body()
                .deserialize::<(String, String, Vec<OwnedValue>)>()
            {
                dispatch_platform_interaction(NotificationInteraction {
                    key: id,
                    action_id: action,
                    navigation: None,
                    approval_id: None,
                    goal_id: None,
                });
            }
        }
    }

    fn connection(&self) -> Option<Connection> {
        self.conn_ready.lock().ok().and_then(|g| g.clone())
    }
}

impl PlatformNotificationBackend for LinuxNotificationBackend {
    fn permission_state(&self) -> NotificationPermissionState {
        if self.connection().is_some() || std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
            NotificationPermissionState::Granted
        } else {
            NotificationPermissionState::Unsupported
        }
    }

    fn request_permission(&self) -> NotificationPermissionState {
        self.permission_state()
    }

    fn open_os_settings(&self) -> Result<(), String> {
        for (bin, args) in [
            ("gnome-control-center", &["notifications"][..]),
            ("systemsettings", &["kcm_notifications"][..]),
            ("systemsettings5", &["kcm_notifications"][..]),
        ] {
            if Command::new(bin).args(args).spawn().is_ok() {
                return Ok(());
            }
        }
        Err(
            "Open your desktop environment's Notification Settings to manage Symphony alerts."
                .into(),
        )
    }

    fn deliver(&self, payload: &OsNotificationPayload) -> Result<(), String> {
        let payload_clone = payload.clone();
        let is_flatpak = self.is_flatpak;
        let ids = Arc::clone(&self.ids);
        let conn_opt = self.connection();

        tauri::async_runtime::spawn(async move {
            let conn = match conn_opt {
                Some(c) => c,
                None => match Connection::session().await {
                    Ok(c) => c,
                    Err(_) => return,
                },
            };

            if is_flatpak {
                let mut map: HashMap<&str, Value<'_>> = HashMap::new();
                map.insert("title", Value::from(payload_clone.title.as_str()));
                map.insert("body", Value::from(payload_clone.body.as_str()));
                map.insert(
                    "priority",
                    Value::from(if payload_clone.high_priority {
                        "high"
                    } else {
                        "normal"
                    }),
                );
                map.insert("default-action", Value::from(ACTION_DEFAULT_TAP));

                if !payload_clone.actions.is_empty() {
                    let mut buttons: Vec<HashMap<&str, Value<'_>>> = Vec::new();
                    for act in &payload_clone.actions {
                        let mut b: HashMap<&str, Value<'_>> = HashMap::new();
                        b.insert("label", Value::from(act.title.as_str()));
                        b.insert("action", Value::from(act.id.as_str()));
                        buttons.push(b);
                    }
                    map.insert("buttons", Value::from(buttons));
                }

                let _ = conn
                    .call_method(
                        Some("org.freedesktop.portal.Desktop"),
                        "/org/freedesktop/portal/desktop",
                        Some("org.freedesktop.portal.Notification"),
                        "AddNotification",
                        &(payload_clone.key.as_str(), map),
                    )
                    .await;
                return;
            }

            let replaces_id = ids
                .lock()
                .ok()
                .and_then(|m| m.key_to_id.get(&payload_clone.key).copied())
                .unwrap_or(0);

            let mut actions: Vec<String> = vec![ACTION_DEFAULT_TAP.into(), "Open".into()];
            for act in &payload_clone.actions {
                actions.push(act.id.clone());
                actions.push(act.title.clone());
            }

            let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
            hints.insert("desktop-entry", Value::from("dev.knoir.symphony"));
            hints.insert(
                "urgency",
                Value::from(if payload_clone.high_priority {
                    2u8
                } else {
                    1u8
                }),
            );

            if let Ok(reply) = conn
                .call_method(
                    Some("org.freedesktop.Notifications"),
                    "/org/freedesktop/Notifications",
                    Some("org.freedesktop.Notifications"),
                    "Notify",
                    &(
                        "Symphony",
                        replaces_id,
                        "dev.knoir.symphony",
                        payload_clone.title.as_str(),
                        payload_clone.body.as_str(),
                        actions,
                        hints,
                        -1i32,
                    ),
                )
                .await
            {
                if let Ok(assigned_id) = reply.body().deserialize::<u32>() {
                    if let Ok(mut map) = ids.lock() {
                        if let Some(old_id) =
                            map.key_to_id.insert(payload_clone.key.clone(), assigned_id)
                        {
                            if old_id != assigned_id {
                                map.id_to_key.remove(&old_id);
                            }
                        }
                        map.id_to_key.insert(assigned_id, payload_clone.key.clone());
                    }
                }
            }
        });
        Ok(())
    }

    fn withdraw(&self, key: &str) {
        let key_owned = key.to_string();
        let is_flatpak = self.is_flatpak;
        let ids = Arc::clone(&self.ids);
        let conn_opt = self.connection();

        tauri::async_runtime::spawn(async move {
            let conn = match conn_opt {
                Some(c) => c,
                None => match Connection::session().await {
                    Ok(c) => c,
                    Err(_) => return,
                },
            };

            if is_flatpak {
                let _ = conn
                    .call_method(
                        Some("org.freedesktop.portal.Desktop"),
                        "/org/freedesktop/portal/desktop",
                        Some("org.freedesktop.portal.Notification"),
                        "RemoveNotification",
                        &(key_owned.as_str(),),
                    )
                    .await;
                return;
            }

            let maybe_id = ids.lock().ok().and_then(|mut m| {
                let id = m.key_to_id.remove(&key_owned)?;
                m.id_to_key.remove(&id);
                Some(id)
            });
            if let Some(nid) = maybe_id {
                let _ = conn
                    .call_method(
                        Some("org.freedesktop.Notifications"),
                        "/org/freedesktop/Notifications",
                        Some("org.freedesktop.Notifications"),
                        "CloseNotification",
                        &(nid,),
                    )
                    .await;
            }
        });
    }
}
