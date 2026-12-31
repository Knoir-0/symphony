use serde::Serialize;
use symphony_mesh::MeshLiveChatEvent;
use tauri::{AppHandle, Emitter};

pub const CHAT_DELTA_EVENT: &str = "symphony://chat-delta";
pub const CHAT_TITLE_UPDATED_EVENT: &str = "symphony://chat-title-updated";
pub const CHAT_TOOL_EVENT: &str = "symphony://chat-tool";
pub const CHAT_STATE_EVENT: &str = "symphony://chat-state";
pub const AUTOMATION_UPDATED_EVENT: &str = "symphony://automation-updated";
pub const WORKSPACE_MEMORIES_UPDATED_EVENT: &str = "symphony://workspace-memories-updated";
pub const PERMISSIONS_UPDATED_EVENT: &str = "symphony://permissions-updated";
pub const ERROR_LOG_UPDATED_EVENT: &str = "symphony://error-log-updated";
pub const NOTIFICATION_NAVIGATE_EVENT: &str = "symphony://notification-navigate";

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceMemoriesUpdatedPayload {
    pub workspace_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PermissionsUpdatedPayload {
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatStateEventPayload {
    TurnStarted {
        goal_id: String,
        origin_node_id: String,
    },
    TurnFinished {
        goal_id: String,
        error: Option<String>,
    },
    BundleSynced {
        goal_id: String,
    },
    ReadStateUpdated {
        goal_id: String,
        last_read_at: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeConnectionMode {
    IntegratedDaemon,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatDeltaEventPayload {
    pub goal_id: String,
    pub delta: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatTitleUpdatedEventPayload {
    pub goal_id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatToolEventPayload {
    SessionContextLoaded {
        goal_id: String,
        snapshot: symphony_orchestrator::SessionContextSnapshot,
    },
    SkillLoaded {
        goal_id: String,
        skill_name: String,
        scope: String,
    },
    ToolStart {
        goal_id: String,
        turn: usize,
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
    },
    ToolEnd {
        goal_id: String,
        turn: usize,
        call_id: String,
        tool_name: String,
        success: bool,
        duration_ms: u64,
        output_preview: String,
        modified_files: Vec<String>,
    },
    ToolBackgrounded {
        goal_id: String,
        turn: usize,
        call_id: String,
        job_id: String,
        tool_name: String,
    },
    BackgroundJobCompleted {
        goal_id: String,
        job_id: String,
        tool_name: String,
        success: bool,
        duration_ms: u64,
        output_preview: String,
        modified_files: Vec<String>,
    },
    SubagentStarted {
        goal_id: String,
        subagent_id: String,
        role: String,
        task: String,
        mode: symphony_core::domain::SubagentMode,
        route_label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_id: Option<String>,
    },
    SubagentProgress {
        goal_id: String,
        subagent_id: String,
        status: symphony_core::domain::SubagentStatus,
        turns_used: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_tool: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_args_summary: Option<String>,
        duration_ms: u64,
    },
    SubagentCompleted {
        goal_id: String,
        subagent_id: String,
        role: String,
        success: bool,
        status: symphony_core::domain::SubagentStatus,
        turns_used: u32,
        tokens_generated: u32,
        duration_ms: u64,
        output_preview: String,
        modified_files: Vec<String>,
    },
}

pub(crate) fn emit_mesh_live_chat_event(app: &AppHandle, evt: MeshLiveChatEvent) {
    match evt {
        MeshLiveChatEvent::TurnStarted {
            goal_id,
            origin_node_id,
        } => {
            let _ = app.emit(
                CHAT_STATE_EVENT,
                ChatStateEventPayload::TurnStarted {
                    goal_id: goal_id.to_string(),
                    origin_node_id,
                },
            );
        }
        MeshLiveChatEvent::TurnFinished { goal_id, error } => {
            let _ = app.emit(
                CHAT_STATE_EVENT,
                ChatStateEventPayload::TurnFinished {
                    goal_id: goal_id.to_string(),
                    error,
                },
            );
        }
        MeshLiveChatEvent::BundleSynced { goal_id } => {
            let _ = app.emit(
                CHAT_STATE_EVENT,
                ChatStateEventPayload::BundleSynced {
                    goal_id: goal_id.to_string(),
                },
            );
        }
        MeshLiveChatEvent::ReadStateUpdated {
            goal_id,
            last_read_at,
        } => {
            let _ = app.emit(
                CHAT_STATE_EVENT,
                ChatStateEventPayload::ReadStateUpdated {
                    goal_id: goal_id.to_string(),
                    last_read_at: last_read_at.to_rfc3339(),
                },
            );
        }
        MeshLiveChatEvent::TitleUpdated { goal_id, title } => {
            let _ = app.emit(
                CHAT_TITLE_UPDATED_EVENT,
                ChatTitleUpdatedEventPayload {
                    goal_id: goal_id.to_string(),
                    title,
                },
            );
        }
        MeshLiveChatEvent::Delta { goal_id, delta } => {
            let _ = app.emit(
                CHAT_DELTA_EVENT,
                ChatDeltaEventPayload {
                    goal_id: goal_id.to_string(),
                    delta,
                },
            );
        }
        MeshLiveChatEvent::SessionContextLoaded { goal_id, snapshot } => {
            let _ = app.emit(
                CHAT_TOOL_EVENT,
                ChatToolEventPayload::SessionContextLoaded {
                    goal_id: goal_id.to_string(),
                    snapshot,
                },
            );
        }
        MeshLiveChatEvent::SkillLoaded {
            goal_id,
            skill_name,
            scope,
        } => {
            let _ = app.emit(
                CHAT_TOOL_EVENT,
                ChatToolEventPayload::SkillLoaded {
                    goal_id: goal_id.to_string(),
                    skill_name,
                    scope,
                },
            );
        }
        MeshLiveChatEvent::ToolStart {
            goal_id,
            turn,
            call_id,
            tool_name,
            arguments,
        } => {
            let _ = app.emit(
                CHAT_TOOL_EVENT,
                ChatToolEventPayload::ToolStart {
                    goal_id: goal_id.to_string(),
                    turn,
                    call_id,
                    tool_name,
                    arguments,
                },
            );
        }
        MeshLiveChatEvent::ToolEnd {
            goal_id,
            turn,
            call_id,
            tool_name,
            success,
            duration_ms,
            output_preview,
            modified_files,
        } => {
            let _ = app.emit(
                CHAT_TOOL_EVENT,
                ChatToolEventPayload::ToolEnd {
                    goal_id: goal_id.to_string(),
                    turn,
                    call_id,
                    tool_name,
                    success,
                    duration_ms,
                    output_preview,
                    modified_files,
                },
            );
        }
        MeshLiveChatEvent::ToolBackgrounded {
            goal_id,
            turn,
            call_id,
            job_id,
            tool_name,
        } => {
            let _ = app.emit(
                CHAT_TOOL_EVENT,
                ChatToolEventPayload::ToolBackgrounded {
                    goal_id: goal_id.to_string(),
                    turn,
                    call_id,
                    job_id,
                    tool_name,
                },
            );
        }
        MeshLiveChatEvent::BackgroundJobCompleted {
            goal_id,
            job_id,
            tool_name,
            success,
            duration_ms,
            output_preview,
            modified_files,
        } => {
            let _ = app.emit(
                CHAT_TOOL_EVENT,
                ChatToolEventPayload::BackgroundJobCompleted {
                    goal_id: goal_id.to_string(),
                    job_id,
                    tool_name,
                    success,
                    duration_ms,
                    output_preview,
                    modified_files,
                },
            );
        }
        MeshLiveChatEvent::SubagentStarted {
            goal_id,
            subagent_id,
            role,
            task,
            mode,
            route_label,
            model_id,
        } => {
            let _ = app.emit(
                CHAT_TOOL_EVENT,
                ChatToolEventPayload::SubagentStarted {
                    goal_id: goal_id.to_string(),
                    subagent_id,
                    role,
                    task,
                    mode,
                    route_label,
                    model_id,
                },
            );
        }
        MeshLiveChatEvent::SubagentProgress {
            goal_id,
            subagent_id,
            status,
            turns_used,
            active_tool,
            active_args_summary,
            duration_ms,
        } => {
            let _ = app.emit(
                CHAT_TOOL_EVENT,
                ChatToolEventPayload::SubagentProgress {
                    goal_id: goal_id.to_string(),
                    subagent_id,
                    status,
                    turns_used,
                    active_tool,
                    active_args_summary,
                    duration_ms,
                },
            );
        }
        MeshLiveChatEvent::SubagentCompleted {
            goal_id,
            subagent_id,
            role,
            success,
            status,
            turns_used,
            tokens_generated,
            duration_ms,
            output_preview,
            modified_files,
        } => {
            let _ = app.emit(
                CHAT_TOOL_EVENT,
                ChatToolEventPayload::SubagentCompleted {
                    goal_id: goal_id.to_string(),
                    subagent_id,
                    role,
                    success,
                    status,
                    turns_used,
                    tokens_generated,
                    duration_ms,
                    output_preview,
                    modified_files,
                },
            );
        }
    }
}
