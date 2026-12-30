//! Cross-platform NotificationHub: aggregates mesh, automation, download, and runtime events,
//! applies per-device preferences and focus suppression, reconciles cross-device OS dismissals,
//! updates Dock/tray/launcher badges, and routes inline OS actions (`Approve Once`, `Allow for Session`,
//! `Deny`) and deep-link taps.

#[cfg(target_os = "android")]
pub mod android;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use symphony_core::domain::{AutomationRunStatus, MessageRole, QuestionStatus};
use symphony_core::error_log::{list_error_logs, ErrorLogLevel};
use symphony_core::permissions::PermissionApprovalStatus;
use symphony_core::{
    NotificationCategory, NotificationDeepLink, NotificationRecord, NotificationResolution,
    NotificationSeverity, NotificationUpsertInput,
};
use symphony_daemon::scheduler::AutomationEvent;
use symphony_inference::DownloadEvent;
use symphony_mesh::{MeshLiveChatEvent, MeshManager, PeerLifecycleEvent};
use tauri::{AppHandle, Emitter, Manager};
use uuid::Uuid;

use crate::events::{
    NotificationNavigatePayload, NotificationsUpdatedPayload, NOTIFICATIONS_UPDATED_EVENT,
    NOTIFICATION_NAVIGATE_EVENT,
};
use crate::AppCoreState;

pub const ACTION_APPROVE_ONCE: &str = "approve_once";
pub const ACTION_APPROVE_SESSION: &str = "approve_session";
pub const ACTION_DENY: &str = "deny";
pub const ACTION_DEFAULT: &str = "default";

/// Active UI focus context reported by the frontend and OS window lifecycle hooks.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NotificationFocusContext {
    #[serde(default)]
    pub window_focused: bool,
    #[serde(default)]
    pub active_section: String,
    #[serde(default)]
    pub active_goal_id: Option<String>,
    #[serde(default)]
    pub active_automation_id: Option<String>,
}

/// Platform OS notification permission status surfaced in `Settings -> Notifications`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsNotificationPermissionStatus {
    Granted,
    Denied,
    NotDetermined,
    UnsupportedUnbundled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsNotificationPermissionDto {
    pub status: OsNotificationPermissionStatus,
    pub can_request: bool,
    pub can_open_settings: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Payload handed to the platform-specific OS dispatcher.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsNotificationDispatch {
    pub id: String,
    pub os_tag: String,
    pub category: NotificationCategory,
    pub severity: NotificationSeverity,
    pub title: String,
    pub subtitle: Option<String>,
    pub body: String,
    pub deep_link_json: String,
    pub approval_id: Option<String>,
    pub supports_approval_actions: bool,
    pub badge_count: usize,
}

/// Callback event emitted from macOS/Linux/Android OS notification centers.
#[derive(Debug, Clone)]
pub struct OsNotificationCallback {
    pub action_id: String,
    pub os_tag: String,
    pub notification_id: Option<String>,
    pub deep_link_json: Option<String>,
    pub approval_id: Option<String>,
}

static GLOBAL_APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();

pub fn register_global_app_handle(app: &AppHandle) {
    let _ = GLOBAL_APP_HANDLE.set(app.clone());
}

pub fn global_app_handle() -> Option<AppHandle> {
    GLOBAL_APP_HANDLE.get().cloned()
}

/// Shared runtime state for the notification hub held on [`AppCoreState`].
pub struct NotificationHubState {
    focus: Mutex<NotificationFocusContext>,
    pending_navigation: Mutex<Option<NotificationNavigatePayload>>,
    seen_error_ids: Mutex<HashSet<String>>,
    alert_debounce: Mutex<HashMap<String, Instant>>,
    seen_approval_ids: Mutex<HashSet<Uuid>>,
    seen_question_batches: Mutex<HashSet<String>>,
}

impl Default for NotificationHubState {
    fn default() -> Self {
        Self {
            focus: Mutex::new(NotificationFocusContext {
                window_focused: true,
                active_section: "orchestrate".into(),
                active_goal_id: None,
                active_automation_id: None,
            }),
            pending_navigation: Mutex::new(None),
            seen_error_ids: Mutex::new(HashSet::new()),
            alert_debounce: Mutex::new(HashMap::new()),
            seen_approval_ids: Mutex::new(HashSet::new()),
            seen_question_batches: Mutex::new(HashSet::new()),
        }
    }
}

impl NotificationHubState {
    pub fn set_window_focused(&self, focused: bool) {
        if let Ok(mut guard) = self.focus.lock() {
            guard.window_focused = focused;
        }
    }

    pub fn update_focus_context(&self, ctx: NotificationFocusContext) {
        if let Ok(mut guard) = self.focus.lock() {
            guard.active_section = ctx.active_section;
            guard.active_goal_id = ctx.active_goal_id;
            guard.active_automation_id = ctx.active_automation_id;
            // Preserve native window_focused unless explicitly set false/true by caller
            guard.window_focused = ctx.window_focused;
        }
    }

    pub fn focus_snapshot(&self) -> NotificationFocusContext {
        self.focus.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set_pending_navigation(&self, nav: NotificationNavigatePayload) {
        if let Ok(mut guard) = self.pending_navigation.lock() {
            *guard = Some(nav);
        }
    }

    pub fn take_pending_navigation(&self) -> Option<NotificationNavigatePayload> {
        self.pending_navigation
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    fn should_emit_debounced(&self, key: &str, window: Duration) -> bool {
        let Ok(mut guard) = self.alert_debounce.lock() else {
            return true;
        };
        let now = Instant::now();
        if let Some(prev) = guard.get(key) {
            if now.duration_since(*prev) < window {
                return false;
            }
        }
        guard.insert(key.to_string(), now);
        // Keep map bounded
        if guard.len() > 256 {
            guard.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(600));
        }
        true
    }

    fn mark_approval_seen(&self, id: Uuid) -> bool {
        self.seen_approval_ids
            .lock()
            .map(|mut g| g.insert(id))
            .unwrap_or(true)
    }

    fn mark_question_batch_seen(&self, key: String) -> bool {
        self.seen_question_batches
            .lock()
            .map(|mut g| g.insert(key))
            .unwrap_or(true)
    }

    fn seed_existing_error_ids(&self) {
        if let Ok(mut guard) = self.seen_error_ids.lock() {
            for entry in list_error_logs() {
                guard.insert(entry.id);
            }
        }
    }

    fn take_new_error_entries(&self) -> Vec<symphony_core::ErrorLogEntry> {
        let Ok(mut guard) = self.seen_error_ids.lock() else {
            return Vec::new();
        };
        let mut fresh = Vec::new();
        for entry in list_error_logs() {
            if guard.insert(entry.id.clone()) {
                fresh.push(entry);
            }
        }
        fresh
    }
}

/// Initializes platform OS notification delegates/channels and registers the global handle.
pub fn init_platform_notifications(app: &AppHandle) {
    register_global_app_handle(app);

    if let Some(state) = app.try_state::<AppCoreState>() {
        state.notification_hub.seed_existing_error_ids();
    }

    #[cfg(target_os = "macos")]
    macos::init_macos_notifications();

    #[cfg(target_os = "linux")]
    linux::init_linux_notifications();

    #[cfg(target_os = "android")]
    android::init_android_notifications();

    refresh_os_badge(app);
}

/// Checks OS notification permission status for the active platform.
pub async fn get_os_permission_status() -> OsNotificationPermissionDto {
    #[cfg(target_os = "macos")]
    {
        macos::get_permission_status().await
    }
    #[cfg(target_os = "linux")]
    {
        linux::get_permission_status().await
    }
    #[cfg(target_os = "android")]
    {
        android::get_permission_status()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    {
        OsNotificationPermissionDto {
            status: OsNotificationPermissionStatus::Granted,
            can_request: false,
            can_open_settings: false,
            note: None,
        }
    }
}

/// Prompts the user for OS notification permission where supported.
pub async fn request_os_permission() -> OsNotificationPermissionDto {
    #[cfg(target_os = "macos")]
    {
        macos::request_permission().await
    }
    #[cfg(target_os = "linux")]
    {
        linux::get_permission_status().await
    }
    #[cfg(target_os = "android")]
    {
        android::request_permission()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    {
        get_os_permission_status().await
    }
}

/// Opens the OS system notification settings screen for Symphony.
pub fn open_os_settings() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        macos::open_system_settings()
    }
    #[cfg(target_os = "linux")]
    {
        linux::open_system_settings()
    }
    #[cfg(target_os = "android")]
    {
        android::open_system_settings()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    {
        Ok(())
    }
}

/// Dismisses one or more delivered OS notifications by their `os_tag`s.
pub fn dismiss_os_notifications(tags: &[String]) {
    if tags.is_empty() {
        return;
    }
    #[cfg(target_os = "macos")]
    macos::dismiss_notifications(tags);

    #[cfg(target_os = "linux")]
    linux::dismiss_notifications(tags);

    #[cfg(target_os = "android")]
    android::dismiss_notifications(tags);
}

/// Dispatches a native OS notification banner for the active platform.
fn dispatch_os_notification(payload: OsNotificationDispatch) {
    #[cfg(target_os = "macos")]
    macos::dispatch_notification(payload);

    #[cfg(target_os = "linux")]
    linux::dispatch_notification(payload);

    #[cfg(target_os = "android")]
    android::dispatch_notification(payload);

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    let _ = payload;
}

/// Updates the platform app icon badge / tray tooltip to reflect current unread & pending counts.
pub fn refresh_os_badge(app: &AppHandle) {
    let Some(state) = app.try_state::<AppCoreState>() else {
        return;
    };
    let summary = state
        .embedded_runtime
        .store()
        .notification_summary()
        .unwrap_or_default();
    let badge_count = summary.unread;

    #[cfg(desktop)]
    {
        if let Some(window) = app.get_webview_window("main") {
            let count = if badge_count > 0 {
                Some(badge_count as i64)
            } else {
                None
            };
            let _ = window.set_badge_count(count);
        }
        if let Some(tray) = app.tray_by_id("symphony-tray") {
            let tooltip = if summary.pending_actions > 0 {
                format!(
                    "Symphony — {} pending action{}, {} unread",
                    summary.pending_actions,
                    if summary.pending_actions == 1 {
                        ""
                    } else {
                        "s"
                    },
                    summary.unread
                )
            } else if summary.unread > 0 {
                format!("Symphony — {} unread", summary.unread)
            } else {
                "Symphony".to_string()
            };
            let _ = tray.set_tooltip(Some(tooltip));
        }
    }

    #[cfg(target_os = "android")]
    android::update_badge_count(badge_count);
}

/// Emits `symphony://notifications-updated` and refreshes the OS badge.
pub fn broadcast_notifications_updated(app: &AppHandle, latest_toast: Option<NotificationRecord>) {
    let Some(state) = app.try_state::<AppCoreState>() else {
        return;
    };
    let summary = state
        .embedded_runtime
        .store()
        .notification_summary()
        .unwrap_or_default();
    let _ = app.emit(
        NOTIFICATIONS_UPDATED_EVENT,
        NotificationsUpdatedPayload {
            summary,
            latest_toast,
        },
    );
    refresh_os_badge(app);
}

/// Checks whether the user is currently focused directly on the notification's target view/item.
fn is_viewing_exact_target(
    focus: &NotificationFocusContext,
    deep_link: &NotificationDeepLink,
) -> bool {
    if !focus.window_focused {
        return false;
    }
    match deep_link {
        NotificationDeepLink::Goal { goal_id } => {
            focus.active_section == "orchestrate"
                && focus.active_goal_id.as_deref() == Some(goal_id.as_str())
        }
        NotificationDeepLink::Automation { automation_id, .. } => {
            focus.active_section == "automate"
                && focus.active_automation_id.as_deref() == Some(automation_id.as_str())
        }
        NotificationDeepLink::Models { .. } => focus.active_section == "models",
        NotificationDeepLink::Mesh { .. } => focus.active_section == "mesh",
        NotificationDeepLink::ErrorLog => focus.active_section == "settings",
        NotificationDeepLink::Inbox => focus.active_section == "inbox",
    }
}

/// Core ingest funnel: persists a notification, applies focus suppression & per-device preferences,
/// and either dispatches an OS banner (when unfocused) or emits an in-app toast (when focused on
/// another view).
pub fn publish_notification(
    app: &AppHandle,
    mut input: NotificationUpsertInput,
    force_os_banner: bool,
) -> Option<NotificationRecord> {
    let state = app.try_state::<AppCoreState>()?;
    let focus = state.notification_hub.focus_snapshot();
    let prefs = state
        .embedded_runtime
        .node_config()
        .map(|c| c.notifications)
        .unwrap_or_default();

    let viewing_target = is_viewing_exact_target(&focus, &input.deep_link);
    if viewing_target && !input.requires_action {
        input.mark_read_immediately = true;
    }

    let record = state
        .embedded_runtime
        .store()
        .upsert_notification(&input)
        .ok()?;

    let prefs_allow = prefs.allows_category(record.category, record.severity);
    let summary = state
        .embedded_runtime
        .store()
        .notification_summary()
        .unwrap_or_default();

    let should_send_os =
        force_os_banner || (!focus.window_focused && prefs_allow && !viewing_target);
    let should_show_in_app_toast =
        !force_os_banner && focus.window_focused && !viewing_target && prefs_allow;

    if should_send_os {
        let deep_link_json = serde_json::to_string(&record.deep_link)
            .unwrap_or_else(|_| r#"{"kind":"inbox"}"#.into());
        dispatch_os_notification(OsNotificationDispatch {
            id: record.id.to_string(),
            os_tag: record.os_tag.clone(),
            category: record.category,
            severity: record.severity,
            title: record.title.clone(),
            subtitle: record.subtitle.clone(),
            body: record.body.clone(),
            deep_link_json,
            approval_id: record.approval_id.map(|u| u.to_string()),
            supports_approval_actions: record.category == NotificationCategory::Approval
                && record.requires_action
                && record.approval_id.is_some(),
            badge_count: summary.unread,
        });
    }

    broadcast_notifications_updated(
        app,
        if should_show_in_app_toast {
            Some(record.clone())
        } else {
            None
        },
    );

    Some(record)
}

/// Handles an action or tap originating from a native macOS, Linux, or Android OS notification.
pub fn handle_os_notification_callback(cb: OsNotificationCallback) {
    let Some(app) = global_app_handle() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        match cb.action_id.as_str() {
            ACTION_APPROVE_ONCE | ACTION_APPROVE_SESSION | ACTION_DENY => {
                let Some(state) = app.try_state::<AppCoreState>() else {
                    return;
                };
                let approval_uuid = cb
                    .approval_id
                    .as_deref()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .or_else(|| {
                        cb.os_tag
                            .strip_prefix("approval:")
                            .and_then(|s| Uuid::parse_str(s).ok())
                    });
                let Some(approval_id) = approval_uuid else {
                    return;
                };
                let (perm_status, resolution) = match cb.action_id.as_str() {
                    ACTION_APPROVE_ONCE => (
                        PermissionApprovalStatus::ApprovedOnce,
                        NotificationResolution::ApprovedOnce,
                    ),
                    ACTION_APPROVE_SESSION => (
                        PermissionApprovalStatus::ApprovedSession,
                        NotificationResolution::ApprovedSession,
                    ),
                    _ => (
                        PermissionApprovalStatus::Denied,
                        NotificationResolution::Denied,
                    ),
                };

                if let Ok(mesh) = state.ensure_embedded_mesh().await {
                    let _ = mesh
                        .resolve_permission_approval(approval_id, perm_status)
                        .await;
                }
                if let Ok(tags) = state
                    .embedded_runtime
                    .store()
                    .resolve_approval_notification(approval_id, resolution)
                {
                    dismiss_os_notifications(&tags);
                }
                dismiss_os_notifications(std::slice::from_ref(&cb.os_tag));
                broadcast_notifications_updated(&app, None);
            }
            _ => {
                // Default tap: bring window to foreground and navigate to the deep link.
                #[cfg(desktop)]
                crate::show_main_window(&app);

                let deep_link = cb
                    .deep_link_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<NotificationDeepLink>(raw).ok())
                    .unwrap_or(NotificationDeepLink::Inbox);

                if let Some(state) = app.try_state::<AppCoreState>() {
                    if let Some(id_str) = cb.notification_id.as_deref() {
                        if let Ok(uid) = Uuid::parse_str(id_str) {
                            let _ = state.embedded_runtime.store().mark_notification_read(uid);
                        }
                    }
                    let nav = NotificationNavigatePayload {
                        notification_id: cb.notification_id.clone(),
                        deep_link: deep_link.clone(),
                    };
                    state.notification_hub.set_pending_navigation(nav.clone());
                    let _ = app.emit(NOTIFICATION_NAVIGATE_EVENT, nav);
                }
                dismiss_os_notifications(std::slice::from_ref(&cb.os_tag));
                broadcast_notifications_updated(&app, None);
            }
        }
    });
}

/// Reconciles pending & resolved permission approvals and clarifying questions for a goal.
/// Returns `true` if the goal currently has any pending approval or clarifying question.
pub fn reconcile_goal_interactive_notifications(app: &AppHandle, goal_id: Uuid) -> bool {
    let Some(state) = app.try_state::<AppCoreState>() else {
        return false;
    };
    let store = state.embedded_runtime.store();
    let goal_title = store
        .get_goal(goal_id)
        .ok()
        .flatten()
        .map(|g| g.title)
        .unwrap_or_else(|| "Chat".into());
    let local_node_name = state
        .embedded_runtime
        .node_config()
        .ok()
        .map(|c| c.display_name);

    let mut has_pending_interactive = false;
    let mut dismissed_tags: Vec<String> = Vec::new();

    // 1. Permission approvals
    if let Ok(approvals) = store.list_permission_approvals(goal_id) {
        for approval in approvals {
            match approval.status {
                PermissionApprovalStatus::Pending => {
                    has_pending_interactive = true;
                    if state.notification_hub.mark_approval_seen(approval.id) {
                        let cmd_preview = extract_command_preview(&approval.arguments);
                        let body = if approval.reason.trim().is_empty() {
                            approval.summary.clone()
                        } else {
                            format!("{} — {}", approval.summary, approval.reason)
                        };
                        publish_notification(
                            app,
                            NotificationUpsertInput {
                                dedupe_key: format!("approval:{}", approval.id),
                                category: NotificationCategory::Approval,
                                severity: NotificationSeverity::Warning,
                                title: format!("Permission required: {}", approval.tool_name),
                                subtitle: Some(goal_title.clone()),
                                body: truncate_preview(&body, 220),
                                command_preview: cmd_preview,
                                deep_link: NotificationDeepLink::Goal {
                                    goal_id: goal_id.to_string(),
                                },
                                goal_id: Some(goal_id),
                                approval_id: Some(approval.id),
                                os_tag: format!("approval:{}", approval.id),
                                source_node_name: local_node_name.clone(),
                                requires_action: true,
                                mark_read_immediately: false,
                            },
                            false,
                        );
                    }
                }
                resolved => {
                    let res = map_approval_resolution(resolved);
                    if let Ok(tags) = store.resolve_approval_notification(approval.id, res) {
                        dismissed_tags.extend(tags);
                    }
                }
            }
        }
    }

    // 2. Clarifying questions
    if let Ok(questions) = store.list_questions_for_goal(goal_id) {
        let pending_qs: Vec<_> = questions
            .iter()
            .filter(|q| q.status == QuestionStatus::Pending)
            .collect();
        if !pending_qs.is_empty() {
            has_pending_interactive = true;
            let batch_id = pending_qs[0].batch_id;
            let batch_key = format!("question:{goal_id}:{batch_id}");
            if state
                .notification_hub
                .mark_question_batch_seen(batch_key.clone())
            {
                let first_q = pending_qs[0].question.clone();
                let count = pending_qs.len();
                let title = if count > 1 {
                    format!("Agent asked {count} clarifying questions")
                } else {
                    "Clarifying question from agent".to_string()
                };
                publish_notification(
                    app,
                    NotificationUpsertInput {
                        dedupe_key: batch_key.clone(),
                        category: NotificationCategory::Question,
                        severity: NotificationSeverity::Warning,
                        title,
                        subtitle: Some(goal_title.clone()),
                        body: truncate_preview(&first_q, 220),
                        command_preview: None,
                        deep_link: NotificationDeepLink::Goal {
                            goal_id: goal_id.to_string(),
                        },
                        goal_id: Some(goal_id),
                        approval_id: None,
                        os_tag: batch_key,
                        source_node_name: local_node_name.clone(),
                        requires_action: true,
                        mark_read_immediately: false,
                    },
                    false,
                );
            }
        } else if !questions.is_empty() {
            let resolution = if questions
                .iter()
                .any(|q| q.status == QuestionStatus::Answered)
            {
                NotificationResolution::Answered
            } else {
                NotificationResolution::Dismissed
            };
            if let Ok(tags) = store.resolve_goal_question_notifications(goal_id, resolution) {
                dismissed_tags.extend(tags);
            }
        }
    }

    if !dismissed_tags.is_empty() {
        dismiss_os_notifications(&dismissed_tags);
        broadcast_notifications_updated(app, None);
    }

    has_pending_interactive
}

/// Processes a `MeshLiveChatEvent` for notification creation and cross-device dismissal.
pub fn on_mesh_live_chat_event(app: &AppHandle, evt: &MeshLiveChatEvent) {
    match evt {
        MeshLiveChatEvent::BundleSynced { goal_id } => {
            reconcile_goal_interactive_notifications(app, *goal_id);
        }
        MeshLiveChatEvent::ReadStateUpdated { goal_id, .. } => {
            if let Some(state) = app.try_state::<AppCoreState>() {
                if let Ok(tags) = state
                    .embedded_runtime
                    .store()
                    .mark_goal_turn_notifications_read(*goal_id)
                {
                    if !tags.is_empty() {
                        dismiss_os_notifications(&tags);
                        broadcast_notifications_updated(app, None);
                    }
                }
            }
        }
        MeshLiveChatEvent::TurnFinished { goal_id, error } => {
            // Reconcile approvals/questions first so a question turn doesn't double-notify.
            let has_pending_interactive = reconcile_goal_interactive_notifications(app, *goal_id);
            if has_pending_interactive && error.is_none() {
                return;
            }
            // Ignore benign user-initiated cancellations.
            if let Some(err) = error {
                let lower = err.to_ascii_lowercase();
                if lower.contains("cancelled") || lower.contains("canceled") {
                    return;
                }
            }
            let Some(state) = app.try_state::<AppCoreState>() else {
                return;
            };
            let store = state.embedded_runtime.store();
            let goal_title = store
                .get_goal(*goal_id)
                .ok()
                .flatten()
                .map(|g| g.title)
                .unwrap_or_else(|| "Chat".into());

            let (title, body, severity) = if let Some(err) = error {
                (
                    format!("Agent turn failed: {goal_title}"),
                    truncate_preview(err, 220),
                    NotificationSeverity::Error,
                )
            } else {
                let excerpt = store
                    .list_messages_for_goal(*goal_id)
                    .ok()
                    .and_then(|msgs| {
                        msgs.into_iter()
                            .rev()
                            .find(|m| {
                                matches!(
                                    m.sender_role,
                                    MessageRole::Conductor | MessageRole::Worker
                                ) && !m.content.trim().is_empty()
                            })
                            .map(|m| m.content)
                    })
                    .unwrap_or_else(|| "Assistant finished responding.".into());
                (
                    format!("Reply ready: {goal_title}"),
                    truncate_preview(&excerpt, 200),
                    NotificationSeverity::Info,
                )
            };

            publish_notification(
                app,
                NotificationUpsertInput {
                    dedupe_key: format!("turn:{goal_id}"),
                    category: NotificationCategory::AgentTurn,
                    severity,
                    title,
                    subtitle: Some(goal_title),
                    body,
                    command_preview: None,
                    deep_link: NotificationDeepLink::Goal {
                        goal_id: goal_id.to_string(),
                    },
                    goal_id: Some(*goal_id),
                    approval_id: None,
                    os_tag: format!("turn:{goal_id}"),
                    source_node_name: None,
                    requires_action: false,
                    mark_read_immediately: false,
                },
                false,
            );
        }
        _ => {}
    }
}

/// Processes an `AutomationEvent` when a scheduled run finishes.
pub fn on_automation_event(app: &AppHandle, evt: &AutomationEvent) {
    let AutomationEvent::RunFinished {
        automation_id,
        run_id,
        status,
        ..
    } = evt
    else {
        return;
    };

    if *status == AutomationRunStatus::Cancelled {
        return;
    }

    let Some(state) = app.try_state::<AppCoreState>() else {
        return;
    };
    let store = state.embedded_runtime.store();
    let auto_name = store
        .get_automation(*automation_id)
        .ok()
        .flatten()
        .map(|a| a.name)
        .unwrap_or_else(|| "Automation".into());
    let run = store
        .list_automation_runs(Some(*automation_id), 20)
        .ok()
        .and_then(|runs| runs.into_iter().find(|r| r.id == *run_id));

    let (severity, title, body) = match status {
        AutomationRunStatus::Failed => (
            NotificationSeverity::Error,
            format!("Automation failed: {auto_name}"),
            truncate_preview(
                run.as_ref()
                    .and_then(|r| r.error_text.as_deref())
                    .unwrap_or("Scheduled automation encountered an error."),
                220,
            ),
        ),
        _ => (
            NotificationSeverity::Success,
            format!("Automation completed: {auto_name}"),
            truncate_preview(
                run.as_ref()
                    .and_then(|r| r.output_preview.as_deref())
                    .unwrap_or("Scheduled automation finished successfully."),
                220,
            ),
        ),
    };

    publish_notification(
        app,
        NotificationUpsertInput {
            dedupe_key: format!("automation:{run_id}"),
            category: NotificationCategory::Automation,
            severity,
            title,
            subtitle: Some(auto_name),
            body,
            command_preview: None,
            deep_link: NotificationDeepLink::Automation {
                automation_id: automation_id.to_string(),
                run_id: Some(run_id.to_string()),
            },
            goal_id: run.and_then(|r| r.goal_id),
            approval_id: None,
            os_tag: format!("automation:{run_id}"),
            source_node_name: None,
            requires_action: false,
            mark_read_immediately: false,
        },
        false,
    );
}

/// Processes a terminal model download event (`Completed` or `Failed`).
pub fn on_download_event(app: &AppHandle, evt: &DownloadEvent) {
    match evt {
        DownloadEvent::Completed {
            model_id,
            display_name,
            source_peer,
            ..
        } => {
            let body = if let Some(peer) = source_peer {
                format!("Pulled from LAN peer {peer} and passed SHA-256 verification.")
            } else {
                "Download completed and passed SHA-256 verification.".to_string()
            };
            publish_notification(
                app,
                NotificationUpsertInput {
                    dedupe_key: format!("download:{model_id}"),
                    category: NotificationCategory::ModelDownload,
                    severity: NotificationSeverity::Success,
                    title: format!("Model ready: {display_name}"),
                    subtitle: source_peer
                        .as_ref()
                        .map(|p| format!("LAN Peer · {p}"))
                        .or_else(|| Some("Local Catalog".into())),
                    body,
                    command_preview: None,
                    deep_link: NotificationDeepLink::Models {
                        model_id: Some(model_id.clone()),
                    },
                    goal_id: None,
                    approval_id: None,
                    os_tag: format!("download:{model_id}"),
                    source_node_name: source_peer.clone(),
                    requires_action: false,
                    mark_read_immediately: false,
                },
                false,
            );
        }
        DownloadEvent::Failed {
            model_id,
            display_name,
            error,
        } => {
            publish_notification(
                app,
                NotificationUpsertInput {
                    dedupe_key: format!("download:{model_id}"),
                    category: NotificationCategory::ModelDownload,
                    severity: NotificationSeverity::Error,
                    title: format!("Model download failed: {display_name}"),
                    subtitle: Some("Models".into()),
                    body: truncate_preview(error, 220),
                    command_preview: None,
                    deep_link: NotificationDeepLink::Models {
                        model_id: Some(model_id.clone()),
                    },
                    goal_id: None,
                    approval_id: None,
                    os_tag: format!("download:{model_id}"),
                    source_node_name: None,
                    requires_action: false,
                    mark_read_immediately: false,
                },
                false,
            );
        }
    }
}

/// Processes a peer lifecycle disconnect event (notifying only when active work was disrupted,
/// debounced per peer to prevent Wi-Fi flap spam).
pub fn on_peer_lifecycle_event(app: &AppHandle, evt: &PeerLifecycleEvent) {
    let PeerLifecycleEvent::PeerDisconnected {
        node_id,
        display_name,
        had_active_work,
    } = evt;
    if !had_active_work {
        return;
    }
    let Some(state) = app.try_state::<AppCoreState>() else {
        return;
    };
    let debounce_key = format!("peer_disconnect:{}", node_id.as_str());
    if !state
        .notification_hub
        .should_emit_debounced(&debounce_key, Duration::from_secs(60))
    {
        return;
    }
    publish_notification(
        app,
        NotificationUpsertInput {
            dedupe_key: debounce_key.clone(),
            category: NotificationCategory::MeshAlert,
            severity: NotificationSeverity::Warning,
            title: format!("Peer disconnected: {display_name}"),
            subtitle: Some("mTLS Mesh".into()),
            body: format!(
                "{display_name} went offline while running remote work. Active tasks will be re-queued."
            ),
            command_preview: None,
            deep_link: NotificationDeepLink::Mesh {
                peer_node_id: Some(node_id.as_str().to_string()),
            },
            goal_id: None,
            approval_id: None,
            os_tag: debounce_key,
            source_node_name: Some(display_name.clone()),
            requires_action: false,
            mark_read_immediately: false,
        },
        false,
    );
}

/// Processes newly recorded global error log entries, forwarding curated critical runtime errors.
pub fn on_error_log_updated(app: &AppHandle) {
    let Some(state) = app.try_state::<AppCoreState>() else {
        return;
    };
    let fresh = state.notification_hub.take_new_error_entries();
    for entry in fresh {
        if entry.level != ErrorLogLevel::Error {
            continue;
        }
        // Only surface critical runtime/daemon/inference/scheduler errors; skip benign probe/cancel chatter.
        let src_lower = entry.source.to_ascii_lowercase();
        let is_critical_source = src_lower.contains("supervisor")
            || src_lower.contains("daemon")
            || src_lower.contains("scheduler")
            || src_lower.contains("inference")
            || src_lower.contains("runtime");
        if !is_critical_source {
            continue;
        }
        let msg_lower = entry.message.to_ascii_lowercase();
        if msg_lower.contains("cancelled") || msg_lower.contains("canceled") {
            continue;
        }
        let debounce_key = format!("runtime_err:{}:{}", entry.source, entry.message);
        if !state
            .notification_hub
            .should_emit_debounced(&debounce_key, Duration::from_secs(60))
        {
            continue;
        }
        let tag = format!("runtime_err:{}", entry.id);
        publish_notification(
            app,
            NotificationUpsertInput {
                dedupe_key: tag.clone(),
                category: NotificationCategory::MeshAlert,
                severity: NotificationSeverity::Error,
                title: "Runtime error".to_string(),
                subtitle: Some(entry.source.clone()),
                body: truncate_preview(&entry.message, 220),
                command_preview: None,
                deep_link: NotificationDeepLink::ErrorLog,
                goal_id: None,
                approval_id: None,
                os_tag: tag,
                source_node_name: None,
                requires_action: false,
                mark_read_immediately: false,
            },
            false,
        );
    }
}

/// Spawns background listeners for model download events and peer disconnect events.
pub fn attach_notification_streams(app: &AppHandle, mesh: &MeshManager) {
    let Some(state) = app.try_state::<AppCoreState>() else {
        return;
    };

    let mut dl_rx = state.embedded_runtime.downloader().subscribe_events();
    let dl_app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match dl_rx.recv().await {
                Ok(evt) => on_download_event(&dl_app, &evt),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let mut peer_rx = mesh.subscribe_peer_events();
    let peer_app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match peer_rx.recv().await {
                Ok(evt) => on_peer_lifecycle_event(&peer_app, &evt),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    // Seed any already-pending approvals/questions from SQLite on startup without firing OS spam.
    let store = state.embedded_runtime.store();
    if let Ok(goal_ids) = store.list_pending_approval_goal_ids() {
        for gid in goal_ids {
            if let Ok(approvals) = store.list_permission_approvals(gid) {
                for a in approvals {
                    if a.status == PermissionApprovalStatus::Pending {
                        let _ = state.notification_hub.mark_approval_seen(a.id);
                    }
                }
            }
        }
    }
}

fn map_approval_resolution(status: PermissionApprovalStatus) -> NotificationResolution {
    match status {
        PermissionApprovalStatus::ApprovedOnce => NotificationResolution::ApprovedOnce,
        PermissionApprovalStatus::ApprovedSession | PermissionApprovalStatus::ApprovedWorkspace => {
            NotificationResolution::ApprovedSession
        }
        PermissionApprovalStatus::Denied => NotificationResolution::Denied,
        PermissionApprovalStatus::Pending => NotificationResolution::Dismissed,
    }
}

fn extract_command_preview(args: &serde_json::Value) -> Option<String> {
    let obj = args.as_object()?;
    if let Some(arr) = obj.get("argv").and_then(|v| v.as_array()) {
        let joined: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
        if !joined.is_empty() {
            return Some(truncate_preview(&joined.join(" "), 240));
        }
    }
    for key in ["command", "cmd", "script", "path", "url"] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(truncate_preview(trimmed, 240));
            }
        }
    }
    None
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= max_chars {
        compact
    } else {
        let mut out: String = compact.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Ensures `Arc` import isn't unused on non-Linux platforms if needed later.
#[allow(dead_code)]
fn _keep_arc_type(_: Option<Arc<()>>) {}
