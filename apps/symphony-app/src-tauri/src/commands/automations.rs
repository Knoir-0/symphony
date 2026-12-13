use symphony_core::domain::{AutomationRun, AutomationTriggerSource, UpsertAutomationRequest};
use symphony_daemon::scheduler::AutomationView;
use tauri::{AppHandle, State};
use uuid::Uuid;

use crate::commands::log_cmd_err;
use crate::AppCoreState;

#[tauri::command]
pub async fn list_automations(
    app: AppHandle,
    state: State<'_, AppCoreState>,
) -> Result<Vec<AutomationView>, String> {
    let sched = state.ensure_embedded_scheduler().await?;
    state.attach_automation_bridge(&app, &sched);
    sched
        .list_automations()
        .map_err(|e| log_cmd_err("symphony_app::automations", e))
}

#[tauri::command]
pub async fn create_automation(
    app: AppHandle,
    req: UpsertAutomationRequest,
    state: State<'_, AppCoreState>,
) -> Result<AutomationView, String> {
    let sched = state.ensure_embedded_scheduler().await?;
    state.attach_automation_bridge(&app, &sched);
    sched
        .create_automation(req)
        .map_err(|e| log_cmd_err("symphony_app::automations", e))
}

#[tauri::command]
pub async fn update_automation(
    app: AppHandle,
    id: String,
    req: UpsertAutomationRequest,
    state: State<'_, AppCoreState>,
) -> Result<AutomationView, String> {
    let parsed = Uuid::parse_str(&id).map_err(|e| format!("invalid automation UUID: {e}"))?;
    let sched = state.ensure_embedded_scheduler().await?;
    state.attach_automation_bridge(&app, &sched);
    sched
        .update_automation(parsed, req)
        .map_err(|e| log_cmd_err("symphony_app::automations", e))
}

#[tauri::command]
pub async fn toggle_automation(
    app: AppHandle,
    id: String,
    enabled: bool,
    state: State<'_, AppCoreState>,
) -> Result<AutomationView, String> {
    let parsed = Uuid::parse_str(&id).map_err(|e| format!("invalid automation UUID: {e}"))?;
    let sched = state.ensure_embedded_scheduler().await?;
    state.attach_automation_bridge(&app, &sched);
    sched
        .toggle_automation(parsed, enabled)
        .map_err(|e| log_cmd_err("symphony_app::automations", e))
}

#[tauri::command]
pub async fn delete_automation(id: String, state: State<'_, AppCoreState>) -> Result<bool, String> {
    let parsed = Uuid::parse_str(&id).map_err(|e| format!("invalid automation UUID: {e}"))?;
    let sched = state.ensure_embedded_scheduler().await?;
    sched
        .delete_automation(parsed)
        .await
        .map_err(|e| log_cmd_err("symphony_app::automations", e))
}

#[tauri::command]
pub async fn run_automation_now(
    app: AppHandle,
    id: String,
    state: State<'_, AppCoreState>,
) -> Result<AutomationRun, String> {
    let parsed = Uuid::parse_str(&id).map_err(|e| format!("invalid automation UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    state.attach_live_chat_bridge(&app, &mesh);
    let sched = state.ensure_embedded_scheduler().await?;
    state.attach_automation_bridge(&app, &sched);
    sched
        .trigger_automation(parsed, AutomationTriggerSource::Manual)
        .await
        .map_err(|e| log_cmd_err("symphony_app::automations", e))
}

#[tauri::command]
pub async fn cancel_automation_run(
    id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let parsed = Uuid::parse_str(&id).map_err(|e| format!("invalid automation UUID: {e}"))?;
    let sched = state.ensure_embedded_scheduler().await?;
    sched
        .cancel_automation_run(parsed)
        .await
        .map_err(|e| log_cmd_err("symphony_app::automations", e))
}

#[tauri::command]
pub async fn list_automation_runs(
    automation_id: Option<String>,
    limit: Option<usize>,
    state: State<'_, AppCoreState>,
) -> Result<Vec<AutomationRun>, String> {
    let parsed = match automation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            Some(Uuid::parse_str(raw).map_err(|e| format!("invalid automation UUID: {e}"))?)
        }
        None => None,
    };
    let sched = state.ensure_embedded_scheduler().await?;
    sched
        .list_runs(parsed, limit.unwrap_or(50))
        .map_err(|e| log_cmd_err("symphony_app::automations", e))
}
