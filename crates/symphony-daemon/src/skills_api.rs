use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use symphony_core::domain::{ToolInvocationRecord, WorkspaceMemory};
use symphony_exec::{
    execute_custom_js_tool, JsToolCapabilities, JsToolExecutionResult, JsToolRunRequest,
};
use symphony_skills::{
    default_global_skills_dir, default_global_tools_dir, delete_custom_skill, delete_custom_tool,
    load_disabled_tools, parse_custom_tool_source, save_custom_skill, save_custom_tool,
    set_skill_enabled, set_tool_enabled, CustomToolCatalog, CustomToolDocument, McpClientManager,
    McpServerConfig, McpServerStatus, McpTransport, SkillCatalog, SkillDocument, SkillSummary,
    ToolDefinition, ToolPermission, ToolRegistry,
};
use uuid::Uuid;

use crate::http_api::{DaemonHttpState, DeleteResponse};

/// Extended router state combining `DaemonHttpState` with the live `McpClientManager`.
#[derive(Clone)]
pub struct SkillsRouterState {
    pub daemon: DaemonHttpState,
    pub mcp: McpClientManager,
}

impl SkillsRouterState {
    pub fn from_daemon(daemon: DaemonHttpState) -> Self {
        let mcp = daemon.mesh.mcp_manager().clone();
        Self { daemon, mcp }
    }

    pub fn global_skills_dir(&self) -> PathBuf {
        default_global_skills_dir(&self.daemon.runtime.paths().data_dir)
    }

    pub fn global_tools_dir(&self) -> PathBuf {
        default_global_tools_dir(&self.daemon.runtime.paths().data_dir)
    }

    pub fn discover_catalog(&self, workspace_id: Option<Uuid>) -> SkillCatalog {
        let gdir = self.global_skills_dir();
        let ws_root = workspace_id
            .and_then(|id| self.daemon.runtime.store().get_workspace(id).ok().flatten())
            .map(|w| PathBuf::from(w.root_path));
        SkillCatalog::discover(Some(&gdir), ws_root.as_deref())
    }

    pub fn build_tool_registry(&self) -> ToolRegistry {
        let disabled = load_disabled_tools(&self.global_skills_dir());
        let mut reg = ToolRegistry::with_builtins_and_disabled(&disabled);
        let custom = CustomToolCatalog::discover(&self.global_tools_dir(), &disabled);
        custom.sync_into_registry(&mut reg);
        self.mcp.sync_into_registry(&mut reg);
        reg
    }
}

type ApiResult<T> = std::result::Result<Json<T>, (StatusCode, Json<Value>)>;

fn api_err(status: StatusCode, err: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    let msg = err.to_string();
    if status.is_server_error() {
        tracing::error!(status = status.as_u16(), "{msg}");
    } else if status.is_client_error() {
        tracing::warn!(status = status.as_u16(), "{msg}");
    }
    (status, Json(serde_json::json!({ "error": msg })))
}

#[derive(Debug, Deserialize)]
pub struct ListSkillsQuery {
    pub workspace_id: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SaveSkillRequest {
    pub name: String,
    pub content: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetSkillEnabledRequest {
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetSkillEnabledResponse {
    pub name: String,
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetToolEnabledRequest {
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetToolEnabledResponse {
    pub name: String,
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SaveCustomToolRequest {
    pub source: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TestCustomToolRequest {
    #[serde(default)]
    pub arguments: Value,
    #[serde(default)]
    pub workspace_id: Option<Uuid>,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpsertMcpServerRequest {
    pub name: String,
    pub transport: McpTransport,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize)]
pub struct McpServerView {
    pub config: McpServerConfig,
    pub status: McpServerStatus,
}

pub async fn handle_list_skills(
    State(st): State<Arc<SkillsRouterState>>,
    Query(q): Query<ListSkillsQuery>,
) -> ApiResult<Vec<SkillSummary>> {
    let catalog = st.discover_catalog(q.workspace_id);
    Ok(Json(catalog.list_summaries()))
}

pub async fn handle_get_skill(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
    Query(q): Query<ListSkillsQuery>,
) -> ApiResult<SkillDocument> {
    let catalog = st.discover_catalog(q.workspace_id);
    let doc = catalog
        .get(&name)
        .cloned()
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, format!("skill '{name}' not found")))?;
    Ok(Json(doc))
}

pub async fn handle_save_skill(
    State(st): State<Arc<SkillsRouterState>>,
    Json(req): Json<SaveSkillRequest>,
) -> ApiResult<SkillDocument> {
    let dir = st.global_skills_dir();
    let doc = save_custom_skill(&dir, &req.name, &req.content)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(doc))
}

pub async fn handle_delete_skill(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
) -> ApiResult<DeleteResponse> {
    let dir = st.global_skills_dir();
    let deleted =
        delete_custom_skill(&dir, &name).map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(DeleteResponse { deleted }))
}

pub async fn handle_set_skill_enabled(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
    Json(req): Json<SetSkillEnabledRequest>,
) -> ApiResult<SetSkillEnabledResponse> {
    let dir = st.global_skills_dir();
    let enabled = set_skill_enabled(&dir, &name, req.enabled)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(SetSkillEnabledResponse { name, enabled }))
}

pub async fn handle_list_tools(
    State(st): State<Arc<SkillsRouterState>>,
) -> ApiResult<Vec<ToolDefinition>> {
    let reg = st.build_tool_registry();
    Ok(Json(reg.list_all()))
}

pub async fn handle_set_tool_enabled(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
    Json(req): Json<SetToolEnabledRequest>,
) -> ApiResult<SetToolEnabledResponse> {
    let dir = st.global_skills_dir();
    let enabled = set_tool_enabled(&dir, &name, req.enabled)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(SetToolEnabledResponse { name, enabled }))
}

pub async fn handle_list_custom_tools(
    State(st): State<Arc<SkillsRouterState>>,
) -> ApiResult<Vec<CustomToolDocument>> {
    let disabled = load_disabled_tools(&st.global_skills_dir());
    let catalog = CustomToolCatalog::discover(&st.global_tools_dir(), &disabled);
    Ok(Json(catalog.list()))
}

pub async fn handle_get_custom_tool(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
) -> ApiResult<CustomToolDocument> {
    let disabled = load_disabled_tools(&st.global_skills_dir());
    let catalog = CustomToolCatalog::discover(&st.global_tools_dir(), &disabled);
    let doc = catalog.get(&name).cloned().ok_or_else(|| {
        api_err(
            StatusCode::NOT_FOUND,
            format!("custom tool '{name}' not found"),
        )
    })?;
    Ok(Json(doc))
}

pub async fn handle_save_custom_tool(
    State(st): State<Arc<SkillsRouterState>>,
    Json(req): Json<SaveCustomToolRequest>,
) -> ApiResult<CustomToolDocument> {
    let doc = save_custom_tool(&st.global_tools_dir(), &req.source)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(doc))
}

pub async fn handle_delete_custom_tool(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
) -> ApiResult<DeleteResponse> {
    let deleted = delete_custom_tool(&st.global_tools_dir(), &name)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(DeleteResponse { deleted }))
}

pub async fn handle_test_custom_tool(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
    Json(req): Json<TestCustomToolRequest>,
) -> ApiResult<JsToolExecutionResult> {
    let doc = if let Some(ref src) = req.source {
        parse_custom_tool_source(src, None, true)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?
    } else {
        let disabled = load_disabled_tools(&st.global_skills_dir());
        let catalog = CustomToolCatalog::discover(&st.global_tools_dir(), &disabled);
        catalog.get(&name).cloned().ok_or_else(|| {
            api_err(
                StatusCode::NOT_FOUND,
                format!("custom tool '{name}' not found"),
            )
        })?
    };

    let ws_root = req
        .workspace_id
        .and_then(|id| st.daemon.runtime.store().get_workspace(id).ok().flatten())
        .map(|w| PathBuf::from(w.root_path));
    let caps = JsToolCapabilities {
        allow_read: doc.permissions.contains(&ToolPermission::Read),
        allow_write: doc.permissions.contains(&ToolPermission::Write),
        allow_network: doc.permissions.contains(&ToolPermission::Network),
        allow_execute: doc.permissions.contains(&ToolPermission::Execute),
        code_exec_authorized: st.daemon.runtime.code_exec_enabled(),
    };
    let args = if req.arguments.is_null() {
        serde_json::json!({})
    } else {
        req.arguments
    };
    let res = execute_custom_js_tool(JsToolRunRequest::new(
        doc.name, doc.source, args, ws_root, caps,
    ))
    .await;
    Ok(Json(res))
}

pub async fn handle_list_mcp_servers(
    State(st): State<Arc<SkillsRouterState>>,
) -> ApiResult<Vec<McpServerView>> {
    let configs = st.mcp.list_configs();
    let statuses = st.mcp.list_statuses();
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
    Ok(Json(views))
}

pub async fn handle_upsert_mcp_server(
    State(st): State<Arc<SkillsRouterState>>,
    Json(req): Json<UpsertMcpServerRequest>,
) -> ApiResult<McpServerView> {
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "MCP server name cannot be empty",
        ));
    }
    let transport_json =
        serde_json::to_string(&req.transport).map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    st.daemon
        .runtime
        .store()
        .upsert_mcp_server(&name, &transport_json, req.enabled)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let cfg = McpServerConfig {
        name: name.clone(),
        transport: req.transport,
        enabled: req.enabled,
    };
    st.mcp.upsert_config(cfg.clone());
    let status = st
        .mcp
        .refresh_server(&name)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(McpServerView {
        config: cfg,
        status,
    }))
}

pub async fn handle_delete_mcp_server(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
) -> ApiResult<DeleteResponse> {
    let _ = st.mcp.remove_config(&name);
    let deleted = st
        .daemon
        .runtime
        .store()
        .delete_mcp_server(&name)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(DeleteResponse { deleted }))
}

pub async fn handle_refresh_mcp_server(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
) -> ApiResult<McpServerStatus> {
    let status = st
        .mcp
        .refresh_server(&name)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(status))
}

pub async fn handle_list_goal_tool_invocations(
    State(st): State<Arc<SkillsRouterState>>,
    Path(goal_id): Path<Uuid>,
) -> ApiResult<Vec<ToolInvocationRecord>> {
    let list = st
        .daemon
        .runtime
        .store()
        .list_tool_invocations_for_goal(goal_id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(list))
}

#[derive(Debug, Deserialize)]
pub struct UpsertMemoryRequest {
    pub key: String,
    pub content: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ClearMemoriesResponse {
    pub cleared: usize,
}

pub async fn handle_list_workspace_memories(
    State(st): State<Arc<SkillsRouterState>>,
    Path(workspace_id): Path<Uuid>,
) -> ApiResult<Vec<WorkspaceMemory>> {
    let list = st
        .daemon
        .runtime
        .store()
        .list_workspace_memories(workspace_id, None)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(list))
}

pub async fn handle_upsert_workspace_memory(
    State(st): State<Arc<SkillsRouterState>>,
    Path(workspace_id): Path<Uuid>,
    Json(req): Json<UpsertMemoryRequest>,
) -> ApiResult<WorkspaceMemory> {
    let key = req.key.trim();
    let content = req.content.trim();
    if key.is_empty() || content.is_empty() {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "key and content must be non-empty",
        ));
    }
    let mem = st
        .daemon
        .runtime
        .store()
        .upsert_workspace_memory(workspace_id, key, content, req.tags)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    st.daemon
        .mesh
        .broadcast_workspace_memories(workspace_id)
        .await;
    Ok(Json(mem))
}

pub async fn handle_delete_workspace_memory(
    State(st): State<Arc<SkillsRouterState>>,
    Path((workspace_id, memory_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<DeleteResponse> {
    let deleted = st
        .daemon
        .runtime
        .store()
        .delete_workspace_memory(memory_id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    if deleted {
        st.daemon
            .mesh
            .broadcast_workspace_memories(workspace_id)
            .await;
    }
    Ok(Json(DeleteResponse { deleted }))
}

pub async fn handle_clear_workspace_memories(
    State(st): State<Arc<SkillsRouterState>>,
    Path(workspace_id): Path<Uuid>,
) -> ApiResult<ClearMemoriesResponse> {
    let cleared = st
        .daemon
        .runtime
        .store()
        .clear_workspace_memories(workspace_id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    if cleared > 0 {
        st.daemon
            .mesh
            .broadcast_workspace_memories(workspace_id)
            .await;
    }
    Ok(Json(ClearMemoriesResponse { cleared }))
}
