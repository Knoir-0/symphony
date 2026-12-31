use symphony_core::domain::{AgentMessage, Goal};
use symphony_inference::ChatTurnResponse;
use symphony_mesh::{ActiveChatStreamSnapshot, SendChatTurnRequest};
use tauri::{AppHandle, State};
use uuid::Uuid;

use crate::commands::log_cmd_err;
use crate::AppCoreState;

#[tauri::command]
pub async fn list_chat_sessions(state: State<'_, AppCoreState>) -> Result<Vec<Goal>, String> {
    state
        .embedded_runtime
        .list_chat_sessions()
        .map_err(|e| log_cmd_err("symphony_app::chat", e))
}

#[tauri::command]
pub async fn create_chat_session(
    title: Option<String>,
    workspace_id: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<Goal, String> {
    let parsed_ws = match workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(Uuid::parse_str(raw).map_err(|e| format!("invalid project UUID: {e}"))?),
        None => None,
    };
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.create_chat_session(parsed_ws, title)
        .await
        .map_err(|e| log_cmd_err("symphony_app::chat", e))
}

#[tauri::command]
pub async fn delete_chat_session(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    match state.ensure_embedded_mesh().await {
        Ok(mesh) => mesh
            .delete_chat_session(parsed)
            .await
            .map_err(|e| log_cmd_err("symphony_app::chat", e)),
        Err(_) => state
            .embedded_runtime
            .delete_chat_session(parsed)
            .map_err(|e| log_cmd_err("symphony_app::chat", e)),
    }
}

#[tauri::command]
pub async fn mark_chat_read(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<Option<String>, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    let key = crate::notifications::goal_notification_key(parsed);
    if let Some(coord) = state.notifications() {
        coord.withdraw_local(&key);
    }
    match state.ensure_embedded_mesh().await {
        Ok(mesh) => {
            let res = mesh
                .mark_chat_read(parsed)
                .await
                .map(|opt| opt.map(|ts| ts.to_rfc3339()))
                .map_err(|e| log_cmd_err("symphony_app::chat", e))?;
            mesh.broadcast_notification_dismiss(vec![key]).await;
            Ok(res)
        }
        Err(_) => state
            .embedded_runtime
            .store()
            .mark_goal_read(parsed)
            .map(|opt| opt.map(|ts| ts.to_rfc3339()))
            .map_err(|e| log_cmd_err("symphony_app::chat", e)),
    }
}

#[tauri::command]
pub async fn mark_all_chats_read(state: State<'_, AppCoreState>) -> Result<usize, String> {
    match state.ensure_embedded_mesh().await {
        Ok(mesh) => mesh
            .mark_all_chats_read()
            .await
            .map_err(|e| log_cmd_err("symphony_app::chat", e)),
        Err(_) => state
            .embedded_runtime
            .store()
            .mark_all_goals_read()
            .map(|v| v.len())
            .map_err(|e| log_cmd_err("symphony_app::chat", e)),
    }
}

#[tauri::command]
pub async fn list_chat_messages(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<AgentMessage>, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    state
        .embedded_runtime
        .list_chat_messages(parsed)
        .map_err(|e| log_cmd_err("symphony_app::chat", e))
}

#[tauri::command]
pub async fn list_active_chat_streams(
    app: AppHandle,
    state: State<'_, AppCoreState>,
) -> Result<Vec<ActiveChatStreamSnapshot>, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    state.attach_live_chat_bridge(&app, &mesh);
    Ok(mesh.list_active_chat_streams())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn send_chat_message(
    app: AppHandle,
    goal_id: String,
    content: String,
    attachments: Option<Vec<symphony_core::domain::ChatAttachmentInput>>,
    model_id: Option<String>,
    target_node_id: Option<String>,
    agent_mode: Option<String>,
    thinking_level: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<ChatTurnResponse, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    let parsed_thinking = thinking_level
        .as_deref()
        .map(|raw| symphony_core::domain::ThinkingLevel::from_opt_str(Some(raw)));

    let mesh = state.ensure_embedded_mesh().await?;
    state.attach_live_chat_bridge(&app, &mesh);

    mesh.send_chat_turn(
        SendChatTurnRequest {
            goal_id: parsed,
            content,
            attachments: attachments.unwrap_or_default(),
            model_id,
            target_node_id,
            agent_mode,
            thinking_level: parsed_thinking,
            trust_profile_override: None,
            approval_timeout_secs: None,
        },
        Some(&state.embedded_mcp),
        None,
    )
    .await
    .map_err(|e| log_cmd_err("symphony_app::chat", e))
}

#[tauri::command]
pub async fn get_attachment_blob(
    sha256: String,
    state: State<'_, AppCoreState>,
) -> Result<Option<String>, String> {
    use base64::Engine as _;
    let mesh = state.ensure_embedded_mesh().await?;
    let bytes = mesh
        .get_attachment_blob(&sha256)
        .await
        .map_err(|e| log_cmd_err("symphony_app::chat", e))?;
    Ok(bytes.map(|b| base64::engine::general_purpose::STANDARD.encode(b)))
}

#[tauri::command]
pub async fn abort_chat_generation(
    goal_id: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let parsed = match goal_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(Uuid::parse_str(raw).map_err(|e| format!("invalid goal UUID: {e}"))?),
        None => None,
    };
    let mesh = state.ensure_embedded_mesh().await?;
    Ok(mesh.abort_chat_for_goal(parsed).await)
}
