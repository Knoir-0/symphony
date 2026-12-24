use std::path::PathBuf;

use symphony_core::domain::{ToolInvocationRecord, WorkspaceMemory};
use symphony_daemon::skills_api::McpServerView;
use symphony_exec::{
    execute_custom_js_tool, JsToolCapabilities, JsToolExecutionResult, JsToolRunRequest,
};
use symphony_skills::{
    default_global_skills_dir, default_global_tools_dir,
    delete_custom_skill as delete_custom_skill_on_disk,
    delete_custom_tool as delete_custom_tool_on_disk, load_disabled_tools,
    parse_custom_tool_source, save_custom_skill as save_custom_skill_on_disk,
    save_custom_tool as save_custom_tool_on_disk, set_skill_enabled as set_skill_enabled_on_disk,
    set_tool_enabled as set_tool_enabled_on_disk, CustomToolCatalog, CustomToolDocument,
    McpServerConfig, McpServerStatus, McpTransport, SkillCatalog, SkillDocument, SkillSummary,
    ToolDefinition, ToolPermission, ToolRegistry,
};
use tauri::State;
use uuid::Uuid;

use crate::commands::log_cmd_err;
use crate::AppCoreState;

fn discover_embedded_catalog(
    state: &AppCoreState,
    workspace_id: Option<&str>,
) -> Result<SkillCatalog, String> {
    let gdir = default_global_skills_dir(&state.embedded_runtime.paths().data_dir);
    let ws_root = match workspace_id {
        Some(raw) if !raw.trim().is_empty() => {
            let wid =
                Uuid::parse_str(raw.trim()).map_err(|e| format!("invalid workspace UUID: {e}"))?;
            state
                .embedded_runtime
                .store()
                .get_workspace(wid)
                .map_err(|e| log_cmd_err("symphony_app::skills", e))?
                .map(|w| PathBuf::from(w.root_path))
        }
        _ => None,
    };
    Ok(SkillCatalog::discover(Some(&gdir), ws_root.as_deref()))
}

#[tauri::command]
pub async fn list_skills(
    workspace_id: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<Vec<SkillSummary>, String> {
    let catalog = discover_embedded_catalog(&state, workspace_id.as_deref())?;
    Ok(catalog.list_summaries())
}

#[tauri::command]
pub async fn get_skill(
    name: String,
    workspace_id: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<SkillDocument, String> {
    let catalog = discover_embedded_catalog(&state, workspace_id.as_deref())?;
    catalog
        .get(&name)
        .cloned()
        .ok_or_else(|| format!("skill '{name}' not found"))
}

#[tauri::command]
pub async fn save_custom_skill(
    name: String,
    content: String,
    state: State<'_, AppCoreState>,
) -> Result<SkillDocument, String> {
    let dir = default_global_skills_dir(&state.embedded_runtime.paths().data_dir);
    save_custom_skill_on_disk(&dir, &name, &content)
        .map_err(|e| log_cmd_err("symphony_app::skills", e))
}

#[tauri::command]
pub async fn delete_custom_skill(
    name: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let dir = default_global_skills_dir(&state.embedded_runtime.paths().data_dir);
    delete_custom_skill_on_disk(&dir, &name).map_err(|e| log_cmd_err("symphony_app::skills", e))
}

#[tauri::command]
pub async fn set_skill_enabled(
    name: String,
    enabled: bool,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let dir = default_global_skills_dir(&state.embedded_runtime.paths().data_dir);
    set_skill_enabled_on_disk(&dir, &name, enabled)
        .map_err(|e| log_cmd_err("symphony_app::skills", e))
}

#[tauri::command]
pub async fn list_agent_tools(
    state: State<'_, AppCoreState>,
) -> Result<Vec<ToolDefinition>, String> {
    let dir = default_global_skills_dir(&state.embedded_runtime.paths().data_dir);
    let tools_dir = default_global_tools_dir(&state.embedded_runtime.paths().data_dir);
    let disabled = load_disabled_tools(&dir);
    let mut reg = ToolRegistry::with_builtins_and_disabled(&disabled);
    let custom = CustomToolCatalog::discover(&tools_dir, &disabled);
    custom.sync_into_registry(&mut reg);
    state.embedded_mcp.sync_into_registry(&mut reg);
    Ok(reg.list_all())
}

#[tauri::command]
pub async fn set_tool_enabled(
    name: String,
    enabled: bool,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let dir = default_global_skills_dir(&state.embedded_runtime.paths().data_dir);
    set_tool_enabled_on_disk(&dir, &name, enabled)
        .map_err(|e| log_cmd_err("symphony_app::skills", e))
}

#[tauri::command]
pub async fn list_custom_tools(
    state: State<'_, AppCoreState>,
) -> Result<Vec<CustomToolDocument>, String> {
    let dir = default_global_skills_dir(&state.embedded_runtime.paths().data_dir);
    let tools_dir = default_global_tools_dir(&state.embedded_runtime.paths().data_dir);
    let disabled = load_disabled_tools(&dir);
    let catalog = CustomToolCatalog::discover(&tools_dir, &disabled);
    Ok(catalog.list())
}

#[tauri::command]
pub async fn get_custom_tool(
    name: String,
    state: State<'_, AppCoreState>,
) -> Result<CustomToolDocument, String> {
    let dir = default_global_skills_dir(&state.embedded_runtime.paths().data_dir);
    let tools_dir = default_global_tools_dir(&state.embedded_runtime.paths().data_dir);
    let disabled = load_disabled_tools(&dir);
    let catalog = CustomToolCatalog::discover(&tools_dir, &disabled);
    catalog
        .get(&name)
        .cloned()
        .ok_or_else(|| format!("custom tool '{name}' not found"))
}

#[tauri::command]
pub async fn save_custom_tool(
    source: String,
    state: State<'_, AppCoreState>,
) -> Result<CustomToolDocument, String> {
    let tools_dir = default_global_tools_dir(&state.embedded_runtime.paths().data_dir);
    save_custom_tool_on_disk(&tools_dir, &source)
        .map_err(|e| log_cmd_err("symphony_app::skills", e))
}

#[tauri::command]
pub async fn delete_custom_tool(
    name: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let tools_dir = default_global_tools_dir(&state.embedded_runtime.paths().data_dir);
    delete_custom_tool_on_disk(&tools_dir, &name)
        .map_err(|e| log_cmd_err("symphony_app::skills", e))
}

#[tauri::command]
pub async fn test_custom_tool(
    name: String,
    arguments: serde_json::Value,
    workspace_id: Option<String>,
    source: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<JsToolExecutionResult, String> {
    let doc = if let Some(ref src) = source {
        parse_custom_tool_source(src, None, true)
            .map_err(|e| log_cmd_err("symphony_app::skills", e))?
    } else {
        let dir = default_global_skills_dir(&state.embedded_runtime.paths().data_dir);
        let tools_dir = default_global_tools_dir(&state.embedded_runtime.paths().data_dir);
        let disabled = load_disabled_tools(&dir);
        let catalog = CustomToolCatalog::discover(&tools_dir, &disabled);
        catalog
            .get(&name)
            .cloned()
            .ok_or_else(|| format!("custom tool '{name}' not found"))?
    };

    let ws_root = match workspace_id {
        Some(raw) if !raw.trim().is_empty() => {
            let wid =
                Uuid::parse_str(raw.trim()).map_err(|e| format!("invalid workspace UUID: {e}"))?;
            state
                .embedded_runtime
                .store()
                .get_workspace(wid)
                .map_err(|e| log_cmd_err("symphony_app::skills", e))?
                .map(|w| PathBuf::from(w.root_path))
        }
        _ => None,
    };

    let caps = JsToolCapabilities {
        allow_read: doc.permissions.contains(&ToolPermission::Read),
        allow_write: doc.permissions.contains(&ToolPermission::Write),
        allow_network: doc.permissions.contains(&ToolPermission::Network),
        allow_execute: doc.permissions.contains(&ToolPermission::Execute),
        code_exec_authorized: state.embedded_runtime.code_exec_enabled(),
    };
    let args = if arguments.is_null() {
        serde_json::json!({})
    } else {
        arguments
    };
    Ok(execute_custom_js_tool(JsToolRunRequest::new(
        doc.name, doc.source, args, ws_root, caps,
    ))
    .await)
}

#[tauri::command]
pub async fn list_mcp_servers(
    state: State<'_, AppCoreState>,
) -> Result<Vec<McpServerView>, String> {
    let configs = state.embedded_mcp.list_configs();
    let statuses = state.embedded_mcp.list_statuses();
    let views = configs
        .into_iter()
        .map(|cfg| {
            let status = statuses
                .iter()
                .find(|s| s.name == cfg.name)
                .cloned()
                .unwrap_or(McpServerStatus {
                    name: cfg.name.clone(),
                    enabled: cfg.enabled,
                    connected: false,
                    tools_count: 0,
                    last_error: None,
                });
            McpServerView {
                config: cfg,
                status,
            }
        })
        .collect();
    Ok(views)
}

#[tauri::command]
pub async fn upsert_mcp_server(
    name: String,
    transport: McpTransport,
    enabled: Option<bool>,
    state: State<'_, AppCoreState>,
) -> Result<McpServerView, String> {
    let enabled = enabled.unwrap_or(true);
    let trimmed = name.trim().to_string();
    if trimmed.is_empty() {
        return Err("MCP server name cannot be empty".into());
    }
    let transport_json =
        serde_json::to_string(&transport).map_err(|e| log_cmd_err("symphony_app::skills", e))?;
    state
        .embedded_runtime
        .store()
        .upsert_mcp_server(&trimmed, &transport_json, enabled)
        .map_err(|e| log_cmd_err("symphony_app::skills", e))?;
    let cfg = McpServerConfig {
        name: trimmed.clone(),
        transport,
        enabled,
    };
    state.embedded_mcp.upsert_config(cfg.clone());
    let status = state
        .embedded_mcp
        .refresh_server(&trimmed)
        .await
        .map_err(|e| log_cmd_err("symphony_app::skills", e))?;
    if let Some(ref mesh) = *state.embedded_mesh.lock().await {
        mesh.mcp_manager().upsert_config(cfg.clone());
        let _ = mesh.mcp_manager().refresh_server(&trimmed).await;
    }
    Ok(McpServerView {
        config: cfg,
        status,
    })
}

#[tauri::command]
pub async fn delete_mcp_server(
    name: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let _ = state.embedded_mcp.remove_config(&name);
    if let Some(ref mesh) = *state.embedded_mesh.lock().await {
        let _ = mesh.mcp_manager().remove_config(&name);
    }
    state
        .embedded_runtime
        .store()
        .delete_mcp_server(&name)
        .map_err(|e| log_cmd_err("symphony_app::skills", e))
}

#[tauri::command]
pub async fn refresh_mcp_server(
    name: String,
    state: State<'_, AppCoreState>,
) -> Result<McpServerStatus, String> {
    let status = state
        .embedded_mcp
        .refresh_server(&name)
        .await
        .map_err(|e| log_cmd_err("symphony_app::skills", e))?;
    if let Some(ref mesh) = *state.embedded_mesh.lock().await {
        let _ = mesh.mcp_manager().refresh_server(&name).await;
    }
    Ok(status)
}

#[tauri::command]
pub async fn list_goal_tool_invocations(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<ToolInvocationRecord>, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    state
        .embedded_runtime
        .store()
        .list_tool_invocations_for_goal(parsed)
        .map_err(|e| log_cmd_err("symphony_app::skills", e))
}

#[tauri::command]
pub async fn list_workspace_memories(
    workspace_id: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<WorkspaceMemory>, String> {
    let parsed =
        Uuid::parse_str(&workspace_id).map_err(|e| format!("invalid workspace UUID: {e}"))?;
    state
        .embedded_runtime
        .store()
        .list_workspace_memories(parsed, None)
        .map_err(|e| log_cmd_err("symphony_app::skills", e))
}

#[tauri::command]
pub async fn upsert_workspace_memory(
    workspace_id: String,
    key: String,
    content: String,
    tags: Option<Vec<String>>,
    state: State<'_, AppCoreState>,
) -> Result<WorkspaceMemory, String> {
    let wid = Uuid::parse_str(&workspace_id).map_err(|e| format!("invalid workspace UUID: {e}"))?;
    let key = key.trim();
    let content = content.trim();
    if key.is_empty() || content.is_empty() {
        return Err("key and content must be non-empty".to_string());
    }
    let mem = state
        .embedded_runtime
        .store()
        .upsert_workspace_memory(wid, key, content, tags.unwrap_or_default())
        .map_err(|e| log_cmd_err("symphony_app::skills", e))?;
    if let Ok(mesh) = state.ensure_embedded_mesh().await {
        mesh.broadcast_workspace_memories(wid).await;
    }
    Ok(mem)
}

#[tauri::command]
pub async fn delete_workspace_memory(
    workspace_id: String,
    memory_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let wid = Uuid::parse_str(&workspace_id).map_err(|e| format!("invalid workspace UUID: {e}"))?;
    let mid = Uuid::parse_str(&memory_id).map_err(|e| format!("invalid memory UUID: {e}"))?;
    let deleted = state
        .embedded_runtime
        .store()
        .delete_workspace_memory(mid)
        .map_err(|e| log_cmd_err("symphony_app::skills", e))?;
    if deleted {
        if let Ok(mesh) = state.ensure_embedded_mesh().await {
            mesh.broadcast_workspace_memories(wid).await;
        }
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn clear_workspace_memories(
    workspace_id: String,
    state: State<'_, AppCoreState>,
) -> Result<usize, String> {
    let wid = Uuid::parse_str(&workspace_id).map_err(|e| format!("invalid workspace UUID: {e}"))?;
    let cleared = state
        .embedded_runtime
        .store()
        .clear_workspace_memories(wid)
        .map_err(|e| log_cmd_err("symphony_app::skills", e))?;
    if cleared > 0 {
        if let Ok(mesh) = state.ensure_embedded_mesh().await {
            mesh.broadcast_workspace_memories(wid).await;
        }
    }
    Ok(cleared)
}
