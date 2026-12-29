//! Local notification models, deep links, and per-device notification preferences.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn default_true() -> bool {
    true
}

/// Per-device notification settings stored in [`crate::config::NodeConfig`].
/// Never synced across peers so each device controls its own alert noise level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationPreferences {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub approvals_and_questions: bool,
    #[serde(default = "default_true")]
    pub agent_turns: bool,
    #[serde(default = "default_true")]
    pub automation_runs: bool,
    #[serde(default)]
    pub automation_failures_only: bool,
    #[serde(default = "default_true")]
    pub model_downloads: bool,
    #[serde(default = "default_true")]
    pub mesh_and_runtime_alerts: bool,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            approvals_and_questions: true,
            agent_turns: true,
            automation_runs: true,
            automation_failures_only: false,
            model_downloads: true,
            mesh_and_runtime_alerts: true,
        }
    }
}

impl NotificationPreferences {
    /// Returns whether OS delivery is enabled for the given category and severity.
    pub fn allows_category(
        &self,
        category: NotificationCategory,
        severity: NotificationSeverity,
    ) -> bool {
        if !self.enabled {
            return false;
        }
        match category {
            NotificationCategory::Approval | NotificationCategory::Question => {
                self.approvals_and_questions
            }
            NotificationCategory::AgentTurn => self.agent_turns,
            NotificationCategory::Automation => {
                if !self.automation_runs {
                    return false;
                }
                if self.automation_failures_only {
                    matches!(severity, NotificationSeverity::Error)
                } else {
                    true
                }
            }
            NotificationCategory::ModelDownload => self.model_downloads,
            NotificationCategory::MeshAlert => self.mesh_and_runtime_alerts,
        }
    }
}

/// High-level notification category used for filtering, channels, and per-device preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationCategory {
    Approval,
    Question,
    AgentTurn,
    Automation,
    ModelDownload,
    MeshAlert,
}

/// Semantic tone for rendering and channel importance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationSeverity {
    Info,
    Success,
    Warning,
    Error,
}

/// Outcome for actionable notifications (permission approvals and clarifying questions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationResolution {
    ApprovedOnce,
    ApprovedSession,
    Denied,
    Answered,
    Dismissed,
}

/// Target route opened when the user taps an OS notification or clicks "Open Source" in Inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NotificationDeepLink {
    Goal {
        goal_id: String,
    },
    Automation {
        automation_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
    },
    Models {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_id: Option<String>,
    },
    Mesh {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer_node_id: Option<String>,
    },
    ErrorLog,
    Inbox,
}

/// Persisted local notification entry shown in the Inbox view and tracked for OS dismissal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationRecord {
    pub id: Uuid,
    pub dedupe_key: String,
    pub category: NotificationCategory,
    pub severity: NotificationSeverity,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_preview: Option<String>,
    pub deep_link: NotificationDeepLink,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<Uuid>,
    pub os_tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_node_name: Option<String>,
    pub requires_action: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<NotificationResolution>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<DateTime<Utc>>,
}

/// Input payload for creating or updating a local notification record.
#[derive(Debug, Clone)]
pub struct NotificationUpsertInput {
    pub dedupe_key: String,
    pub category: NotificationCategory,
    pub severity: NotificationSeverity,
    pub title: String,
    pub subtitle: Option<String>,
    pub body: String,
    pub command_preview: Option<String>,
    pub deep_link: NotificationDeepLink,
    pub goal_id: Option<Uuid>,
    pub approval_id: Option<Uuid>,
    pub os_tag: String,
    pub source_node_name: Option<String>,
    pub requires_action: bool,
    pub mark_read_immediately: bool,
}

/// Aggregate unread / pending-action counts for badges and navigation chrome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationSummary {
    pub total: usize,
    pub unread: usize,
    pub pending_actions: usize,
}
