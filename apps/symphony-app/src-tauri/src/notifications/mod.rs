//! Native cross-platform OS notification coordinator & platform backends (macOS, Linux, Android).
//!
//! Responsibilities:
//! - Enforces per-device opt-in preferences from `NodeConfig::notifications`.
//! - Suppresses OS alerts while Symphony is focused/foregrounded on this device.
//! - Deduplicates scheduled automation runs against `TurnFinished` chat events so the same run
//!   never notifies twice (while allowing subsequent manual user turns in that thread to notify).
//! - Routes inline OS actions (`Approve once`, `Deny`, `Mark read`) through existing mTLS/store
//!   guards and broadcasts deterministic withdrawal keys across paired `ComputeAndWorkspaces` peers.

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use symphony_core::config::{NotificationConfig, NotificationOutcomeScope};
use symphony_core::domain::{AutomationRunStatus, MessageRole, QuestionStatus};
use symphony_core::error_log::{record_error_log, ErrorLogLevel};
use symphony_core::permissions::PermissionApprovalStatus;
use symphony_daemon::scheduler::AutomationEvent;
use symphony_inference::ModelDownloadOutcomeEvent;
use symphony_mesh::MeshLiveChatEvent;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::events::NOTIFICATION_NAVIGATE_EVENT;
use crate::AppCoreState;

const LIVE_ITEM_RECENCY_SECS: i64 = 180;
const MAX_PREVIEW_CHARS: usize = 140;

pub const ACTION_DEFAULT_TAP: &str = "default";
pub const ACTION_APPROVE_ONCE: &str = "approve_once";
pub const ACTION_DENY: &str = "deny";
pub const ACTION_MARK_READ: &str = "mark_read";

/// OS-level notification authorization status on the local device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationPermissionState {
    Granted,
    Denied,
    NotDetermined,
    Unsupported,
}

/// High-level notification category (maps to Android channels, macOS categories, and settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationCategoryKind {
    NeedsInput,
    ChatTurns,
    Automations,
    ModelDownloads,
    Test,
}

/// Deep-link target emitted to the frontend when the user taps/clicks an OS notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationNavigationTarget {
    pub section: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

/// Inline OS notification button specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsNotificationAction {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub destructive: bool,
    #[serde(default)]
    pub auth_required: bool,
}

/// Cross-platform payload dispatched to the local OS notification backend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsNotificationPayload {
    pub key: String,
    pub category: NotificationCategoryKind,
    pub title: String,
    pub body: String,
    pub public_body: String,
    #[serde(default)]
    pub actions: Vec<OsNotificationAction>,
    pub navigation: NotificationNavigationTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<String>,
    #[serde(default)]
    pub high_priority: bool,
}

/// Interaction callback fired by a native platform backend when the user taps a notification or
/// clicks an inline OS action button.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationInteraction {
    pub key: String,
    pub action_id: String,
    #[serde(default)]
    pub navigation: Option<NotificationNavigationTarget>,
    #[serde(default)]
    pub approval_id: Option<String>,
    #[serde(default)]
    pub goal_id: Option<String>,
}

/// Thin per-platform native notification bridge.
pub(crate) trait PlatformNotificationBackend: Send + Sync {
    fn permission_state(&self) -> NotificationPermissionState;
    fn request_permission(&self) -> NotificationPermissionState;
    fn open_os_settings(&self) -> Result<(), String>;
    fn deliver(&self, payload: &OsNotificationPayload) -> Result<(), String>;
    fn withdraw(&self, key: &str);
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
struct UnsupportedPlatformBackend;

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
impl PlatformNotificationBackend for UnsupportedPlatformBackend {
    fn permission_state(&self) -> NotificationPermissionState {
        NotificationPermissionState::Unsupported
    }
    fn request_permission(&self) -> NotificationPermissionState {
        NotificationPermissionState::Unsupported
    }
    fn open_os_settings(&self) -> Result<(), String> {
        Err("OS notifications are not supported on this platform".into())
    }
    fn deliver(&self, _payload: &OsNotificationPayload) -> Result<(), String> {
        Err("OS notifications are not supported on this platform".into())
    }
    fn withdraw(&self, _key: &str) {}
}

static INTERACTION_TX: OnceLock<mpsc::UnboundedSender<NotificationInteraction>> = OnceLock::new();

pub(crate) fn dispatch_platform_interaction(interaction: NotificationInteraction) {
    if let Some(tx) = INTERACTION_TX.get() {
        let _ = tx.send(interaction);
    }
}

pub fn approval_notification_key(approval_id: Uuid) -> String {
    format!("approval:{approval_id}")
}

pub fn question_notification_key(batch_id: Uuid) -> String {
    format!("question:{batch_id}")
}

pub fn goal_notification_key(goal_id: Uuid) -> String {
    format!("goal:{goal_id}")
}

pub fn automation_run_notification_key(run_id: Uuid) -> String {
    format!("automation_run:{run_id}")
}

pub fn download_notification_key(model_id: &str) -> String {
    format!("download:{model_id}")
}

fn is_mesh_withdrawal_key(key: &str) -> bool {
    key.starts_with("approval:")
        || key.starts_with("question:")
        || key.starts_with("goal:")
        || key.starts_with("automation_run:")
}

/// Strips reasoning tags, markdown syntax, and control characters, collapsing whitespace into a
/// clean single-line notification preview.
pub fn sanitize_notification_preview(raw: &str, max_chars: usize) -> String {
    // Strip `<think>...</think>` blocks (including unclosed trailing `<think>`).
    let mut no_think = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<think>") {
        no_think.push_str(&rest[..start]);
        let after = &rest[start + "<think>".len()..];
        if let Some(end) = after.find("</think>") {
            rest = &after[end + "</think>".len()..];
        } else {
            rest = "";
            break;
        }
    }
    no_think.push_str(rest);

    // Collapse code fences and basic markdown formatting tokens into readable text.
    let mut cleaned = String::with_capacity(no_think.len());
    let mut in_whitespace = true;
    for line in no_think.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            continue;
        }
        let stripped = trimmed
            .trim_start_matches(['#', '>', '-', '*', '•', ' '])
            .replace("**", "")
            .replace("__", "")
            .replace('`', "");
        for ch in stripped.chars() {
            if ch.is_control() || ch.is_whitespace() {
                if !in_whitespace {
                    cleaned.push(' ');
                    in_whitespace = true;
                }
            } else {
                cleaned.push(ch);
                in_whitespace = false;
            }
        }
        if !in_whitespace {
            cleaned.push(' ');
            in_whitespace = true;
        }
    }

    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let count = trimmed.chars().count();
    if count <= max_chars || max_chars < 4 {
        return trimmed.to_string();
    }
    let mut truncated: String = trimmed.chars().take(max_chars - 1).collect();
    if let Some(last_space) = truncated.rfind(' ') {
        if last_space > max_chars / 2 {
            truncated.truncate(last_space);
        }
    }
    let truncated = truncated.trim_end_matches([' ', ',', ';', ':', '.']);
    format!("{truncated}…")
}

/// Evaluates whether an outcome (`succeeded`) matches the configured binary scope.
pub fn outcome_matches_scope(scope: NotificationOutcomeScope, succeeded: bool) -> bool {
    match scope {
        NotificationOutcomeScope::All => true,
        NotificationOutcomeScope::FailuresOnly => !succeeded,
    }
}

/// Returns `true` when `TurnFinished` belongs to an automation's own initial execution (so Chat
/// Turn notifications must skip it and let Scheduled Automations notify once).
pub fn is_initial_automation_turn(
    run_status: Option<AutomationRunStatus>,
    user_message_count: usize,
) -> bool {
    match run_status {
        None => false,
        Some(AutomationRunStatus::Running) => true,
        Some(_) => user_message_count <= 1,
    }
}

#[derive(Default)]
struct CoordinatorTracker {
    active_by_key: HashMap<String, OsNotificationPayload>,
    notified_approvals: HashSet<Uuid>,
    notified_question_batches: HashSet<Uuid>,
    notified_automation_runs: HashSet<Uuid>,
    pending_navigation: Option<NotificationNavigationTarget>,
}

/// Process-wide OS notification coordinator owned by [`AppCoreState`].
pub struct NotificationCoordinator {
    app: AppHandle,
    backend: Arc<dyn PlatformNotificationBackend>,
    tracker: Mutex<CoordinatorTracker>,
}

impl NotificationCoordinator {
    pub fn start(app: AppHandle) -> Arc<Self> {
        let (tx, mut rx) = mpsc::unbounded_channel::<NotificationInteraction>();
        let _ = INTERACTION_TX.set(tx);

        let backend: Arc<dyn PlatformNotificationBackend> = {
            #[cfg(target_os = "macos")]
            {
                Arc::new(macos::MacosNotificationBackend::new())
            }
            #[cfg(target_os = "linux")]
            {
                Arc::new(linux::LinuxNotificationBackend::new())
            }
            #[cfg(target_os = "android")]
            {
                Arc::new(android::AndroidNotificationBackend::new())
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
            {
                Arc::new(UnsupportedPlatformBackend)
            }
        };

        let coordinator = Arc::new(Self {
            app: app.clone(),
            backend,
            tracker: Mutex::new(CoordinatorTracker::default()),
        });

        // Seed existing pending approvals/questions and finished automation runs so restarts or
        // LAN reconnects never spam historical OS notifications.
        coordinator.seed_existing_items();

        let coord_loop = Arc::clone(&coordinator);
        tauri::async_runtime::spawn(async move {
            while let Some(interaction) = rx.recv().await {
                coord_loop.handle_interaction(interaction).await;
            }
        });

        coordinator
    }

    fn seed_existing_items(&self) {
        let Some(state) = self.app.try_state::<AppCoreState>() else {
            return;
        };
        let store = state.embedded_runtime.store();
        let Ok(mut tracker) = self.tracker.lock() else {
            return;
        };

        if let Ok(goal_ids) = store.list_pending_approval_goal_ids() {
            for gid in goal_ids {
                if let Ok(approvals) = store.list_permission_approvals(gid) {
                    for a in approvals {
                        if a.status == PermissionApprovalStatus::Pending {
                            tracker.notified_approvals.insert(a.id);
                        }
                    }
                }
            }
        }
        if let Ok(goal_ids) = store.list_pending_question_goal_ids() {
            for gid in goal_ids {
                if let Ok(questions) = store.list_questions_for_goal(gid) {
                    for q in questions {
                        if q.status == QuestionStatus::Pending {
                            tracker.notified_question_batches.insert(q.batch_id);
                        }
                    }
                }
            }
        }
        if let Ok(runs) = store.list_automation_runs(None, 200) {
            for r in runs {
                if r.status != AutomationRunStatus::Running {
                    tracker.notified_automation_runs.insert(r.id);
                }
            }
        }
    }

    fn current_config(&self) -> NotificationConfig {
        self.app
            .try_state::<AppCoreState>()
            .and_then(|s| s.embedded_runtime.node_config().ok())
            .map(|c| c.notifications)
            .unwrap_or_default()
    }

    fn is_app_focused(&self) -> bool {
        #[cfg(target_os = "android")]
        {
            crate::android_bridge::is_android_app_in_foreground()
        }
        #[cfg(not(target_os = "android"))]
        {
            self.app
                .get_webview_window("main")
                .map(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false))
                .unwrap_or(false)
        }
    }

    pub fn permission_state(&self) -> NotificationPermissionState {
        self.backend.permission_state()
    }

    pub fn request_permission(&self) -> NotificationPermissionState {
        self.backend.request_permission()
    }

    pub fn open_os_settings(&self) -> Result<(), String> {
        self.backend.open_os_settings()
    }

    pub fn consume_pending_navigation(&self) -> Option<NotificationNavigationTarget> {
        self.tracker
            .lock()
            .ok()
            .and_then(|mut t| t.pending_navigation.take())
    }

    /// Sends a test OS notification immediately (bypasses foreground suppression so the user can
    /// verify delivery right inside Settings → Notifications).
    pub fn send_test_notification(&self) -> Result<(), String> {
        let cfg = self.current_config();
        if !cfg.enabled {
            return Err("Enable OS notifications before sending a test alert.".into());
        }
        let payload = OsNotificationPayload {
            key: format!("test:{}", Uuid::new_v4()),
            category: NotificationCategoryKind::Test,
            title: "Symphony notifications active".into(),
            body: "OS alerts are configured and ready on this device.".into(),
            public_body: "Test notification".into(),
            actions: Vec::new(),
            navigation: NotificationNavigationTarget {
                section: "settings".into(),
                goal_id: None,
                automation_id: None,
                model_id: None,
            },
            approval_id: None,
            goal_id: None,
            high_priority: false,
        };
        self.backend.deliver(&payload)
    }

    fn deliver_if_allowed(&self, payload: OsNotificationPayload) {
        let cfg = self.current_config();
        if !cfg.enabled || self.is_app_focused() {
            return;
        }
        if let Ok(mut tracker) = self.tracker.lock() {
            tracker
                .active_by_key
                .insert(payload.key.clone(), payload.clone());
        }
        if let Err(err) = self.backend.deliver(&payload) {
            record_error_log(
                ErrorLogLevel::Warn,
                "symphony_app::notifications",
                "Failed to deliver OS notification",
                Some(err),
            );
        }
    }

    pub fn withdraw_local(&self, key: &str) {
        if let Ok(mut tracker) = self.tracker.lock() {
            tracker.active_by_key.remove(key);
        }
        self.backend.withdraw(key);
    }

    pub fn on_remote_dismiss(&self, keys: Vec<String>) {
        for key in keys {
            self.withdraw_local(&key);
        }
    }

    pub fn on_live_chat_event(&self, evt: &MeshLiveChatEvent) {
        match evt {
            MeshLiveChatEvent::TurnFinished { goal_id, error } => {
                self.on_chat_turn_finished(*goal_id, error.as_deref());
            }
            MeshLiveChatEvent::BundleSynced { goal_id } => {
                self.reconcile_goal_pending_inputs(*goal_id);
            }
            MeshLiveChatEvent::ReadStateUpdated { goal_id, .. } => {
                self.withdraw_local(&goal_notification_key(*goal_id));
            }
            _ => {}
        }
    }

    fn on_chat_turn_finished(&self, goal_id: Uuid, error: Option<&str>) {
        // Ignore benign user-initiated cancellations.
        if let Some(err) = error {
            let lower = err.trim().to_ascii_lowercase();
            if lower == "generation cancelled" || lower.ends_with(": generation cancelled") {
                return;
            }
        }

        let Some(state) = self.app.try_state::<AppCoreState>() else {
            return;
        };
        let store = state.embedded_runtime.store();

        // Deduplication: if this TurnFinished is the initial execution of a scheduled automation,
        // skip Chat Turns so Scheduled Automations notifies once without double-notifying.
        let run_status = store
            .get_automation_run_by_goal_id(goal_id)
            .ok()
            .flatten()
            .map(|r| r.status);
        let messages = store.list_messages_for_goal(goal_id).unwrap_or_default();
        let user_msg_count = messages
            .iter()
            .filter(|m| m.sender_role == MessageRole::User)
            .count();
        if is_initial_automation_turn(run_status, user_msg_count) {
            return;
        }

        // Also check if the turn paused waiting for a pending approval or question (in which case
        // Needs Your Input handles alerting, not a duplicate "Reply ready" notification).
        let has_pending_approval = store
            .list_permission_approvals(goal_id)
            .map(|list| {
                list.iter()
                    .any(|a| a.status == PermissionApprovalStatus::Pending)
            })
            .unwrap_or(false);
        let has_pending_question = store
            .list_questions_for_goal(goal_id)
            .map(|list| list.iter().any(|q| q.status == QuestionStatus::Pending))
            .unwrap_or(false);
        if error.is_none() && (has_pending_approval || has_pending_question) {
            self.reconcile_goal_pending_inputs(goal_id);
            return;
        }

        let cfg = self.current_config();
        let succeeded = error.is_none();
        if !cfg.enabled
            || !cfg.chat_turns
            || !outcome_matches_scope(cfg.chat_turns_scope, succeeded)
            || self.is_app_focused()
        {
            return;
        }

        let thread_title = store
            .get_goal(goal_id)
            .ok()
            .flatten()
            .map(|g| g.title)
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Orchestrate chat".into());

        let (title, body, public_body) = if let Some(err_msg) = error {
            let preview = sanitize_notification_preview(err_msg, MAX_PREVIEW_CHARS);
            (
                format!("{thread_title} failed"),
                if preview.is_empty() {
                    "Turn ended with an error.".into()
                } else {
                    preview
                },
                "Chat turn failed".into(),
            )
        } else {
            let last_assistant = messages
                .iter()
                .rev()
                .find(|m| matches!(m.sender_role, MessageRole::Conductor | MessageRole::Worker))
                .map(|m| sanitize_notification_preview(&m.content, MAX_PREVIEW_CHARS))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Reply ready.".into());
            (thread_title, last_assistant, "New reply ready".into())
        };

        let payload = OsNotificationPayload {
            key: goal_notification_key(goal_id),
            category: NotificationCategoryKind::ChatTurns,
            title,
            body,
            public_body,
            actions: vec![OsNotificationAction {
                id: ACTION_MARK_READ.into(),
                title: "Mark read".into(),
                destructive: false,
                auth_required: false,
            }],
            navigation: NotificationNavigationTarget {
                section: "orchestrate".into(),
                goal_id: Some(goal_id.to_string()),
                automation_id: None,
                model_id: None,
            },
            approval_id: None,
            goal_id: Some(goal_id.to_string()),
            high_priority: !succeeded,
        };
        self.deliver_if_allowed(payload);
    }

    /// Reconciles pending & resolved `PermissionApproval` and `GoalQuestion` items on `goal_id`.
    /// Fires OS alerts for newly queued fresh items and withdraws alerts for resolved items.
    pub fn reconcile_goal_pending_inputs(&self, goal_id: Uuid) {
        let Some(state) = self.app.try_state::<AppCoreState>() else {
            return;
        };
        let store = state.embedded_runtime.store();
        let now = Utc::now();
        let freshness_cutoff = now - Duration::seconds(LIVE_ITEM_RECENCY_SECS);
        let cfg = self.current_config();

        let thread_title = store
            .get_goal(goal_id)
            .ok()
            .flatten()
            .map(|g| g.title)
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Orchestrate chat".into());

        // 1. Permission approvals
        if let Ok(approvals) = store.list_permission_approvals(goal_id) {
            for approval in approvals {
                let key = approval_notification_key(approval.id);
                if approval.status != PermissionApprovalStatus::Pending {
                    self.withdraw_local(&key);
                    continue;
                }
                let is_new = self
                    .tracker
                    .lock()
                    .map(|mut t| t.notified_approvals.insert(approval.id))
                    .unwrap_or(false);
                if !is_new || approval.created_at < freshness_cutoff {
                    continue;
                }
                if !cfg.enabled || !cfg.needs_input || self.is_app_focused() {
                    continue;
                }

                let summary = format_approval_preview(&approval.tool_name, &approval.arguments);
                let payload = OsNotificationPayload {
                    key,
                    category: NotificationCategoryKind::NeedsInput,
                    title: format!("Permission required · {thread_title}"),
                    body: summary,
                    public_body: "Action needed".into(),
                    actions: vec![
                        OsNotificationAction {
                            id: ACTION_APPROVE_ONCE.into(),
                            title: "Approve once".into(),
                            destructive: false,
                            auth_required: true,
                        },
                        OsNotificationAction {
                            id: ACTION_DENY.into(),
                            title: "Deny".into(),
                            destructive: true,
                            auth_required: true,
                        },
                    ],
                    navigation: NotificationNavigationTarget {
                        section: "orchestrate".into(),
                        goal_id: Some(goal_id.to_string()),
                        automation_id: None,
                        model_id: None,
                    },
                    approval_id: Some(approval.id.to_string()),
                    goal_id: Some(goal_id.to_string()),
                    high_priority: true,
                };
                self.deliver_if_allowed(payload);
            }
        }

        // 2. Agent clarifying questions (grouped by `batch_id`)
        if let Ok(questions) = store.list_questions_for_goal(goal_id) {
            let mut batches: HashMap<Uuid, Vec<symphony_core::domain::GoalQuestion>> =
                HashMap::new();
            for q in questions {
                batches.entry(q.batch_id).or_default().push(q);
            }
            for (batch_id, mut items) in batches {
                let key = question_notification_key(batch_id);
                let any_pending = items.iter().any(|q| q.status == QuestionStatus::Pending);
                if !any_pending {
                    self.withdraw_local(&key);
                    continue;
                }
                items.sort_by_key(|q| q.sort_order);
                let newest_created = items
                    .iter()
                    .map(|q| q.created_at)
                    .max()
                    .unwrap_or(freshness_cutoff);
                let is_new = self
                    .tracker
                    .lock()
                    .map(|mut t| t.notified_question_batches.insert(batch_id))
                    .unwrap_or(false);
                if !is_new || newest_created < freshness_cutoff {
                    continue;
                }
                if !cfg.enabled || !cfg.needs_input || self.is_app_focused() {
                    continue;
                }

                let first_q = items
                    .iter()
                    .find(|q| q.status == QuestionStatus::Pending)
                    .map(|q| sanitize_notification_preview(&q.question, MAX_PREVIEW_CHARS))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "The agent has a question for you.".into());
                let body = if items.len() > 1 {
                    format!("{first_q} (+{} more)", items.len() - 1)
                } else {
                    first_q
                };

                let payload = OsNotificationPayload {
                    key,
                    category: NotificationCategoryKind::NeedsInput,
                    title: format!("Input needed · {thread_title}"),
                    body,
                    public_body: "Input needed".into(),
                    actions: Vec::new(),
                    navigation: NotificationNavigationTarget {
                        section: "orchestrate".into(),
                        goal_id: Some(goal_id.to_string()),
                        automation_id: None,
                        model_id: None,
                    },
                    approval_id: None,
                    goal_id: Some(goal_id.to_string()),
                    high_priority: true,
                };
                self.deliver_if_allowed(payload);
            }
        }
    }

    pub fn on_automation_event(&self, evt: &AutomationEvent) {
        match evt {
            AutomationEvent::RunFinished {
                automation_id,
                run_id,
                goal_id,
                status,
            } => {
                self.notify_automation_run_finished(*automation_id, *run_id, *goal_id, *status);
            }
            AutomationEvent::AutomationChanged { automation_id } => {
                // Handles remote-peer synced automation runs that just transitioned to terminal.
                let Some(state) = self.app.try_state::<AppCoreState>() else {
                    return;
                };
                let store = state.embedded_runtime.store();
                if let Ok(runs) = store.list_automation_runs(Some(*automation_id), 1) {
                    if let Some(latest) = runs.into_iter().next() {
                        if matches!(
                            latest.status,
                            AutomationRunStatus::Succeeded | AutomationRunStatus::Failed
                        ) {
                            let cutoff = Utc::now() - Duration::seconds(LIVE_ITEM_RECENCY_SECS);
                            if latest.ended_at.map(|ts| ts >= cutoff).unwrap_or(false) {
                                self.notify_automation_run_finished(
                                    *automation_id,
                                    latest.id,
                                    latest.goal_id,
                                    latest.status,
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn notify_automation_run_finished(
        &self,
        automation_id: Uuid,
        run_id: Uuid,
        goal_id: Option<Uuid>,
        status: AutomationRunStatus,
    ) {
        if !matches!(
            status,
            AutomationRunStatus::Succeeded | AutomationRunStatus::Failed
        ) {
            return;
        }
        let is_new = self
            .tracker
            .lock()
            .map(|mut t| t.notified_automation_runs.insert(run_id))
            .unwrap_or(false);
        if !is_new {
            return;
        }

        let cfg = self.current_config();
        let succeeded = status == AutomationRunStatus::Succeeded;
        if !cfg.enabled
            || !cfg.automations
            || !outcome_matches_scope(cfg.automations_scope, succeeded)
            || self.is_app_focused()
        {
            return;
        }

        let Some(state) = self.app.try_state::<AppCoreState>() else {
            return;
        };
        let store = state.embedded_runtime.store();
        let auto_name = store
            .get_automation(automation_id)
            .ok()
            .flatten()
            .map(|a| a.name)
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "Scheduled automation".into());

        let run_rec = store
            .list_automation_runs(Some(automation_id), 10)
            .ok()
            .and_then(|runs| runs.into_iter().find(|r| r.id == run_id));

        let (title, body, public_body) = if succeeded {
            let preview = run_rec
                .as_ref()
                .and_then(|r| r.output_preview.as_deref())
                .map(|s| sanitize_notification_preview(s, MAX_PREVIEW_CHARS))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Scheduled automation completed.".into());
            (auto_name, preview, "Automation completed".into())
        } else {
            let err_preview = run_rec
                .as_ref()
                .and_then(|r| r.error_text.as_deref())
                .map(|s| sanitize_notification_preview(s, MAX_PREVIEW_CHARS))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Scheduled automation failed.".into());
            (
                format!("{auto_name} failed"),
                err_preview,
                "Automation failed".into(),
            )
        };

        let key = goal_id
            .map(goal_notification_key)
            .unwrap_or_else(|| automation_run_notification_key(run_id));
        let navigation = if let Some(gid) = goal_id {
            NotificationNavigationTarget {
                section: "orchestrate".into(),
                goal_id: Some(gid.to_string()),
                automation_id: Some(automation_id.to_string()),
                model_id: None,
            }
        } else {
            NotificationNavigationTarget {
                section: "automate".into(),
                goal_id: None,
                automation_id: Some(automation_id.to_string()),
                model_id: None,
            }
        };

        let actions = if goal_id.is_some() {
            vec![OsNotificationAction {
                id: ACTION_MARK_READ.into(),
                title: "Mark read".into(),
                destructive: false,
                auth_required: false,
            }]
        } else {
            Vec::new()
        };

        let payload = OsNotificationPayload {
            key,
            category: NotificationCategoryKind::Automations,
            title,
            body,
            public_body,
            actions,
            navigation,
            approval_id: None,
            goal_id: goal_id.map(|id| id.to_string()),
            high_priority: !succeeded,
        };
        self.deliver_if_allowed(payload);
    }

    pub fn on_model_download_outcome(&self, evt: &ModelDownloadOutcomeEvent) {
        let cfg = self.current_config();
        if !cfg.enabled || !cfg.model_downloads || self.is_app_focused() {
            return;
        }

        let (title, body, public_body) = if evt.succeeded {
            let source_note = if evt.from_lan {
                "Synced from LAN peer and verified."
            } else {
                "SHA-256 verified and ready to load on this device."
            };
            (
                format!("Model ready · {}", evt.display_name),
                source_note.into(),
                "Download complete".into(),
            )
        } else {
            let err_preview = evt
                .error
                .as_deref()
                .map(|s| sanitize_notification_preview(s, MAX_PREVIEW_CHARS))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Model download failed.".into());
            (
                format!("Download failed · {}", evt.display_name),
                err_preview,
                "Download failed".into(),
            )
        };

        let payload = OsNotificationPayload {
            key: download_notification_key(&evt.model_id),
            category: NotificationCategoryKind::ModelDownloads,
            title,
            body,
            public_body,
            actions: Vec::new(),
            navigation: NotificationNavigationTarget {
                section: "models".into(),
                goal_id: None,
                automation_id: None,
                model_id: Some(evt.model_id.clone()),
            },
            approval_id: None,
            goal_id: None,
            high_priority: !evt.succeeded,
        };
        self.deliver_if_allowed(payload);
    }

    async fn handle_interaction(&self, interaction: NotificationInteraction) {
        // Look up cached metadata if the platform callback omitted fields (e.g. Linux D-Bus).
        let cached = self
            .tracker
            .lock()
            .ok()
            .and_then(|mut t| t.active_by_key.remove(&interaction.key));
        self.backend.withdraw(&interaction.key);

        let approval_id_str = interaction
            .approval_id
            .or_else(|| cached.as_ref().and_then(|c| c.approval_id.clone()));
        let goal_id_str = interaction
            .goal_id
            .or_else(|| cached.as_ref().and_then(|c| c.goal_id.clone()));
        let navigation = interaction
            .navigation
            .or_else(|| cached.as_ref().map(|c| c.navigation.clone()));

        let Some(state) = self.app.try_state::<AppCoreState>() else {
            return;
        };

        // Broadcast withdrawal across paired `ComputeAndWorkspaces` devices on any user interaction.
        if is_mesh_withdrawal_key(&interaction.key) {
            if let Ok(mesh) = state.ensure_embedded_mesh().await {
                mesh.broadcast_notification_dismiss(vec![interaction.key.clone()])
                    .await;
            }
        }

        match interaction.action_id.as_str() {
            ACTION_APPROVE_ONCE | ACTION_DENY => {
                let Some(raw_id) = approval_id_str else {
                    return;
                };
                let Ok(approval_id) = Uuid::parse_str(raw_id.trim()) else {
                    return;
                };
                // Fail-closed: inline notification actions can ONLY resolve Pending approvals
                // and can NEVER escalate to ApprovedSession or ApprovedWorkspace.
                let is_still_pending = state
                    .embedded_runtime
                    .store()
                    .get_permission_approval(approval_id)
                    .ok()
                    .flatten()
                    .map(|a| a.status == PermissionApprovalStatus::Pending)
                    .unwrap_or(false);
                if !is_still_pending {
                    return;
                }
                let next_status = if interaction.action_id == ACTION_APPROVE_ONCE {
                    PermissionApprovalStatus::ApprovedOnce
                } else {
                    PermissionApprovalStatus::Denied
                };
                if let Ok(mesh) = state.ensure_embedded_mesh().await {
                    if let Err(err) = mesh
                        .resolve_permission_approval(approval_id, next_status)
                        .await
                    {
                        record_error_log(
                            ErrorLogLevel::Warn,
                            "symphony_app::notifications",
                            "Inline notification approval action failed",
                            Some(err.to_string()),
                        );
                    }
                }
            }
            ACTION_MARK_READ => {
                let Some(raw_goal_id) = goal_id_str else {
                    return;
                };
                let Ok(goal_id) = Uuid::parse_str(raw_goal_id.trim()) else {
                    return;
                };
                if let Ok(mesh) = state.ensure_embedded_mesh().await {
                    let _ = mesh.mark_chat_read(goal_id).await;
                } else {
                    let _ = state.embedded_runtime.store().mark_goal_read(goal_id);
                }
            }
            _ => {
                // Default tap / click: bring app to foreground and deep-link to the target view.
                #[cfg(desktop)]
                crate::show_main_window(&self.app);

                if let Some(target) = navigation {
                    if let Ok(mut tracker) = self.tracker.lock() {
                        tracker.pending_navigation = Some(target.clone());
                    }
                    let _ = self.app.emit(NOTIFICATION_NAVIGATE_EVENT, target);
                }
            }
        }
    }
}

fn format_approval_preview(tool_name: &str, args: &serde_json::Value) -> String {
    let detail = args
        .get("command")
        .or_else(|| args.get("path"))
        .or_else(|| args.get("url"))
        .or_else(|| args.get("action"))
        .and_then(|v| v.as_str())
        .map(|s| sanitize_notification_preview(s, 96))
        .filter(|s| !s.is_empty());
    match detail {
        Some(d) => format!("{tool_name}: {d}"),
        None => format!("Tool `{tool_name}` is waiting for your approval."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_think_blocks_markdown_and_truncates() {
        let raw = "<think>internal reasoning</think>\n## Summary\n- Updated **`auth.rs`**\n```rust\nfn x(){}\n```\nAll tests pass now.";
        let out = sanitize_notification_preview(raw, 140);
        assert!(!out.contains("internal reasoning"));
        assert!(!out.contains("```"));
        assert!(!out.contains("**"));
        assert!(out.contains("Summary"));
        assert!(out.contains("auth.rs"));
        assert!(out.contains("All tests pass now."));

        let long = "word ".repeat(60);
        let clipped = sanitize_notification_preview(&long, 40);
        assert!(clipped.chars().count() <= 40);
        assert!(clipped.ends_with('…'));
    }

    #[test]
    fn outcome_scope_is_binary_all_or_failures_only() {
        assert!(outcome_matches_scope(NotificationOutcomeScope::All, true));
        assert!(outcome_matches_scope(NotificationOutcomeScope::All, false));
        assert!(!outcome_matches_scope(
            NotificationOutcomeScope::FailuresOnly,
            true
        ));
        assert!(outcome_matches_scope(
            NotificationOutcomeScope::FailuresOnly,
            false
        ));
    }

    #[test]
    fn deduplicates_initial_automation_turn_but_allows_followup_user_turns() {
        // Normal chat (no automation run)
        assert!(!is_initial_automation_turn(None, 1));
        assert!(!is_initial_automation_turn(None, 3));

        // Automation currently running -> skip chat notification
        assert!(is_initial_automation_turn(
            Some(AutomationRunStatus::Running),
            1
        ));
        // Automation just finished and only the initial automation prompt exists -> skip
        assert!(is_initial_automation_turn(
            Some(AutomationRunStatus::Succeeded),
            1
        ));
        // User later sent a follow-up message in the automation thread -> notify as normal chat!
        assert!(!is_initial_automation_turn(
            Some(AutomationRunStatus::Succeeded),
            2
        ));
        assert!(!is_initial_automation_turn(
            Some(AutomationRunStatus::Failed),
            2
        ));
    }

    #[test]
    fn mesh_withdrawal_keys_exclude_local_only_downloads_and_tests() {
        assert!(is_mesh_withdrawal_key(&approval_notification_key(
            Uuid::new_v4()
        )));
        assert!(is_mesh_withdrawal_key(&question_notification_key(
            Uuid::new_v4()
        )));
        assert!(is_mesh_withdrawal_key(&goal_notification_key(
            Uuid::new_v4()
        )));
        assert!(is_mesh_withdrawal_key(&automation_run_notification_key(
            Uuid::new_v4()
        )));
        assert!(!is_mesh_withdrawal_key(&download_notification_key(
            "qwen3-8b"
        )));
        assert!(!is_mesh_withdrawal_key("test:123"));
    }
}
