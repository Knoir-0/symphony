use symphony_core::domain::{GoalQuestion, GoalQuestionAnswerInput, RegisteredWorkspace};
use symphony_core::permissions::{
    PermissionApproval, PermissionApprovalStatus, PermissionRule, PermissionRuleInput,
    TrustProfile, TrustProfileState,
};
use tauri::State;
use uuid::Uuid;

use crate::commands::log_cmd_err;
use crate::AppCoreState;

#[tauri::command]
pub async fn set_code_exec_enabled(
    enabled: bool,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.set_code_exec_enabled(enabled)
        .await
        .map_err(|e| log_cmd_err("symphony_app::goals", e))
}

#[tauri::command]
pub async fn list_workspaces(
    state: State<'_, AppCoreState>,
) -> Result<Vec<RegisteredWorkspace>, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.list_workspaces()
        .map_err(|e| log_cmd_err("symphony_app::goals", e))
}

#[tauri::command]
pub async fn register_workspace(
    path: String,
    name: Option<String>,
    test_command: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<RegisteredWorkspace, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.register_workspace(&path, name, test_command)
        .await
        .map_err(|e| log_cmd_err("symphony_app::goals", e))
}

#[tauri::command]
pub async fn pick_project_folder() -> Result<Option<String>, String> {
    #[cfg(target_os = "android")]
    {
        return tokio::task::spawn_blocking(crate::android_bridge::pick_android_saf_folder)
            .await
            .map_err(|e| format!("Android folder picker task failed: {e}"))?
            .map_err(|e| log_cmd_err("symphony_app::goals", e));
    }

    #[cfg(target_os = "macos")]
    {
        let output = tokio::process::Command::new("osascript")
            .args([
                "-e",
                r#"POSIX path of (choose folder with prompt "Select Project Folder")"#,
            ])
            .output()
            .await
            .map_err(|e| format!("failed opening folder picker: {e}"))?;
        if !output.status.success() {
            // User cancelled the dialog (-128)
            return Ok(None);
        }
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if path.is_empty() {
            Ok(None)
        } else {
            Ok(Some(path.trim_end_matches('/').to_string()))
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(output) = tokio::process::Command::new("zenity")
            .args([
                "--file-selection",
                "--directory",
                "--title=Select Project Folder",
            ])
            .output()
            .await
        {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path.is_empty() {
                    return Ok(Some(path));
                }
            }
            return Ok(None);
        }
        if let Ok(output) = tokio::process::Command::new("kdialog")
            .args(["--getexistingdirectory", "."])
            .output()
            .await
        {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path.is_empty() {
                    return Ok(Some(path));
                }
            }
            return Ok(None);
        }
        Err("No desktop folder picker (zenity/kdialog) found; please enter the folder path manually.".to_string())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    {
        Err("Native folder picker not supported on this platform; please enter the folder path manually.".to_string())
    }
}

#[tauri::command]
pub async fn remove_workspace(
    workspace_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let parsed =
        Uuid::parse_str(&workspace_id).map_err(|e| format!("invalid workspace UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.remove_workspace(parsed)
        .await
        .map_err(|e| log_cmd_err("symphony_app::goals", e))
}

#[tauri::command]
pub async fn list_goal_questions(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<GoalQuestion>, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.list_goal_questions(parsed)
        .map_err(|e| log_cmd_err("symphony_app::goals", e))
}

#[tauri::command]
pub async fn list_pending_question_goal_ids(
    state: State<'_, AppCoreState>,
) -> Result<Vec<String>, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    let ids = mesh
        .list_pending_question_goal_ids()
        .map_err(|e| log_cmd_err("symphony_app::goals", e))?;
    Ok(ids.into_iter().map(|u| u.to_string()).collect())
}

#[tauri::command]
pub async fn answer_goal_questions(
    goal_id: String,
    answers: Vec<GoalQuestionAnswerInput>,
    state: State<'_, AppCoreState>,
) -> Result<Vec<GoalQuestion>, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    let answered = mesh
        .answer_goal_questions(parsed, &answers)
        .await
        .map_err(|e| log_cmd_err("symphony_app::goals", e))?;
    let mut keys: Vec<String> = answered
        .iter()
        .map(|q| crate::notifications::question_notification_key(q.batch_id))
        .collect();
    keys.sort();
    keys.dedup();
    if let Some(coord) = state.notifications() {
        for key in &keys {
            coord.withdraw_local(key);
        }
    }
    mesh.broadcast_notification_dismiss(keys).await;
    Ok(answered)
}

#[tauri::command]
pub async fn dismiss_goal_questions(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<usize, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    let mut keys: Vec<String> = mesh
        .list_goal_questions(parsed)
        .unwrap_or_default()
        .into_iter()
        .map(|q| crate::notifications::question_notification_key(q.batch_id))
        .collect();
    keys.sort();
    keys.dedup();
    let count = mesh
        .dismiss_goal_questions(parsed)
        .await
        .map_err(|e| log_cmd_err("symphony_app::goals", e))?;
    if count > 0 {
        if let Some(coord) = state.notifications() {
            for key in &keys {
                coord.withdraw_local(key);
            }
        }
        mesh.broadcast_notification_dismiss(keys).await;
    }
    Ok(count)
}

#[tauri::command]
pub async fn list_permission_rules(
    workspace_id: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<Vec<PermissionRule>, String> {
    let parsed_ws = match workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            Some(Uuid::parse_str(raw).map_err(|e| format!("invalid workspace UUID: {e}"))?)
        }
        None => None,
    };
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.list_permission_rules(parsed_ws)
        .map_err(|e| log_cmd_err("symphony_app::permissions", e))
}

#[tauri::command]
pub async fn upsert_permission_rule(
    input: PermissionRuleInput,
    state: State<'_, AppCoreState>,
) -> Result<PermissionRule, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.upsert_permission_rule(&input)
        .map_err(|e| log_cmd_err("symphony_app::permissions", e))
}

#[tauri::command]
pub async fn delete_permission_rule(
    rule_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let parsed = Uuid::parse_str(&rule_id).map_err(|e| format!("invalid rule UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.delete_permission_rule(parsed)
        .map_err(|e| log_cmd_err("symphony_app::permissions", e))
}

#[tauri::command]
pub async fn list_permission_approvals(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<PermissionApproval>, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.list_permission_approvals(parsed)
        .map_err(|e| log_cmd_err("symphony_app::permissions", e))
}

#[tauri::command]
pub async fn list_goal_subagents(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<symphony_core::domain::SubagentRun>, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.runtime()
        .store()
        .list_subagent_runs(parsed)
        .map_err(|e| log_cmd_err("symphony_app::subagents", e))
}

#[tauri::command]
pub async fn cancel_subagent(
    subagent_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    Ok(mesh.cancel_subagent(&subagent_id))
}

#[tauri::command]
pub async fn list_pending_approval_goal_ids(
    state: State<'_, AppCoreState>,
) -> Result<Vec<String>, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    let ids = mesh
        .list_pending_approval_goal_ids()
        .map_err(|e| log_cmd_err("symphony_app::permissions", e))?;
    Ok(ids.into_iter().map(|u| u.to_string()).collect())
}

#[tauri::command]
pub async fn resolve_permission_approval(
    approval_id: String,
    status: PermissionApprovalStatus,
    state: State<'_, AppCoreState>,
) -> Result<PermissionApproval, String> {
    let parsed =
        Uuid::parse_str(&approval_id).map_err(|e| format!("invalid approval UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    let resolved = mesh
        .resolve_permission_approval(parsed, status)
        .await
        .map_err(|e| log_cmd_err("symphony_app::permissions", e))?;
    let key = crate::notifications::approval_notification_key(parsed);
    if let Some(coord) = state.notifications() {
        coord.withdraw_local(&key);
    }
    mesh.broadcast_notification_dismiss(vec![key]).await;
    Ok(resolved)
}

#[tauri::command]
pub async fn get_trust_profile(
    workspace_id: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<TrustProfileState, String> {
    let parsed_ws = match workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            Some(Uuid::parse_str(raw).map_err(|e| format!("invalid workspace UUID: {e}"))?)
        }
        None => None,
    };
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.get_trust_profile(parsed_ws)
        .map_err(|e| log_cmd_err("symphony_app::permissions", e))
}

#[tauri::command]
pub async fn set_trust_profile(
    workspace_id: Option<String>,
    profile: Option<TrustProfile>,
    state: State<'_, AppCoreState>,
) -> Result<TrustProfileState, String> {
    let parsed_ws = match workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            Some(Uuid::parse_str(raw).map_err(|e| format!("invalid workspace UUID: {e}"))?)
        }
        None => None,
    };
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.set_trust_profile(parsed_ws, profile)
        .map_err(|e| log_cmd_err("symphony_app::permissions", e))
}
