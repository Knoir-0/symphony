use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use futures_util::stream::Stream;
use serde::{Deserialize, Serialize};
use symphony_core::config::{WebSearchConfig, WebSearchConfigStatus, WebSearchConfigUpdate};
use symphony_core::domain::{
    AgentMessage, CpuArch, Goal, GoalQuestion, GoalQuestionAnswerInput, IdlePolicyConfig,
    InstalledModel, NodeLifecycleState, OsFamily, PeerSyncScope, PlatformTarget,
    RegisteredWorkspace, YieldReason,
};
use symphony_core::error_log::{
    clear_error_logs as clear_global_error_logs, list_error_logs as list_global_error_logs,
    record_error_log as record_global_error_log, ErrorLogEntry, ErrorLogLevel,
};
use symphony_core::permissions::{
    PermissionApproval, PermissionApprovalStatus, PermissionRule, PermissionRuleInput,
    TrustProfile, TrustProfileState,
};
use symphony_core::protocol::YieldEvent;
use symphony_idle::IdleRuntimeStatus;
use symphony_inference::{
    ChatTurnResponse, CustomModelDownloadRequest, DownloadProgress, HardwareProfile,
    LocalInferenceRuntime, ModelsInventorySnapshot, ResolvedLlamaBinary, SupervisorStatus,
};
use symphony_mesh::{
    ActiveChatStreamSnapshot, ElectedConductorView, FleetOverviewSnapshot, IdleSharePreset,
    JoinMeshRequest, MeshManager, PairedPeerStatusView, PairingTicketWithQr,
    RemoteAgentChatSseEvent, SendChatTurnRequest, SubtaskDispatchRequest, SubtaskDispatchResult,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::automations_api::{
    handle_cancel_automation, handle_create_automation, handle_delete_automation,
    handle_get_automation, handle_list_all_automation_runs, handle_list_automation_runs,
    handle_list_automations, handle_run_automation, handle_toggle_automation,
    handle_update_automation,
};
use crate::checkpoints_api::{
    handle_get_checkpoint_diff, handle_list_checkpoints, handle_undo_checkpoint,
};
use crate::scheduler::AutomationScheduler;
use crate::service::{query_service_status, DaemonServiceStatus};
use crate::skills_api::{
    handle_clear_workspace_memories, handle_delete_custom_tool, handle_delete_mcp_server,
    handle_delete_skill, handle_delete_workspace_memory, handle_get_custom_tool, handle_get_skill,
    handle_list_custom_tools, handle_list_goal_tool_invocations, handle_list_mcp_servers,
    handle_list_skills, handle_list_tools, handle_list_workspace_memories,
    handle_refresh_mcp_server, handle_save_custom_tool, handle_save_skill,
    handle_set_skill_enabled, handle_set_tool_enabled, handle_test_custom_tool,
    handle_upsert_mcp_server, handle_upsert_workspace_memory, SkillsRouterState,
};

/// Monotonic HTTP API revision bumped whenever required daemon endpoints change.
/// `symphony-app` checks this so it never proxies to an older/stale external
/// `symphony-daemon` binary that lacks newer endpoints (e.g. `/v1/skills`,
/// `/v1/tools`, `/v1/mcp/servers`).
pub const DAEMON_API_REVISION: u32 = 4;

/// Shared state mounted into the `symphony-daemon` loopback HTTP router (`127.0.0.1:<port>`).
#[derive(Clone)]
pub struct DaemonHttpState {
    pub runtime: LocalInferenceRuntime,
    pub mesh: MeshManager,
    pub scheduler: AutomationScheduler,
    pub started_at: Instant,
}

/// Handle for an in-process `symphony-daemon` loopback HTTP server embedded inside `symphony-app`.
pub struct EmbeddedDaemonServer {
    port: u16,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl EmbeddedDaemonServer {
    /// Starts the `symphony-daemon` loopback HTTP API in-process.
    ///
    /// Tries `127.0.0.1:<preferred_port>` first; if that port is occupied (e.g. by an
    /// older standalone daemon), falls back to an ephemeral loopback port (`127.0.0.1:0`)
    /// so the integrated daemon never fails to start.
    pub async fn start(state: DaemonHttpState, preferred_port: u16) -> std::io::Result<Self> {
        let primary = std::net::SocketAddr::from(([127, 0, 0, 1], preferred_port));
        let listener = match tokio::net::TcpListener::bind(primary).await {
            Ok(l) => l,
            Err(_) => {
                let ephemeral = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
                tokio::net::TcpListener::bind(ephemeral).await?
            }
        };
        let port = listener.local_addr()?.port();
        let router = build_daemon_router(state);
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

        tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        Ok(Self {
            port,
            shutdown_tx: Some(shutdown_tx),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for EmbeddedDaemonServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Comprehensive node, mesh & daemon status payload returned by `GET /v1/status`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatusResponse {
    pub daemon_version: String,
    #[serde(default)]
    pub api_revision: u32,
    pub pid: u32,
    pub uptime_secs: u64,
    pub node_id: String,
    pub display_name: String,
    pub os: OsFamily,
    pub arch: CpuArch,
    pub platform: PlatformTarget,
    pub lifecycle_state: NodeLifecycleState,
    pub share_enabled: bool,
    pub share_preset: IdleSharePreset,
    pub idle: IdleRuntimeStatus,
    pub sqlite_journal_mode: String,
    pub db_path: String,
    pub mesh_fingerprint: String,
    pub mesh_port: u16,
    pub secret_backend: String,
    pub daemon_port: u16,
    pub hardware: HardwareProfile,
    pub supervisor: SupervisorStatus,
    pub llama_server: Option<ResolvedLlamaBinary>,
    pub service: DaemonServiceStatus,
    pub paired_peers_count: usize,
    pub online_peers_count: usize,
    pub elected_conductor: Option<ElectedConductorView>,
    pub goals_count: usize,
    #[serde(default)]
    pub code_exec_enabled: bool,
    #[serde(default)]
    pub workspaces_count: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetCodeExecRequest {
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetCodeExecResponse {
    pub code_exec_enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RegisterWorkspaceRequest {
    pub path: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub test_command: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetShareRequest {
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetShareResponse {
    pub share_enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetSharePresetRequest {
    pub preset: IdleSharePreset,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TriggerYieldRequest {
    #[serde(default)]
    pub reason: Option<YieldReason>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TriggerYieldResponse {
    pub yielded: Option<YieldEvent>,
    pub idle: IdleRuntimeStatus,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StaticPeerRequest {
    pub endpoint: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StaticPeersResponse {
    pub static_peers: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CatalogDownloadRequest {
    pub model_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CancelDownloadRequest {
    pub model_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CancelDownloadResponse {
    pub cancelled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ImportLocalGgufRequest {
    pub path: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DeleteResponse {
    pub deleted: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LoadModelRequest {
    pub model_id: String,
    pub context_length: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateInferenceSettingsRequest {
    #[serde(default)]
    pub context_length_override: Option<u32>,
    #[serde(default)]
    pub kv_cache_quant: symphony_core::domain::KvCacheQuant,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetModelContextRequest {
    pub model_id: String,
    #[serde(default)]
    pub context_length: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateEngineConfigRequest {
    #[serde(default)]
    pub engine: symphony_core::domain::InferenceEngineConfig,
    #[serde(default)]
    pub llama_server_source: Option<symphony_core::domain::LlamaServerSource>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetModelInferenceOverrideRequest {
    pub model_id: String,
    #[serde(default)]
    pub override_cfg: Option<symphony_core::domain::ModelInferenceOverride>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AbortResponse {
    pub aborted: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateChatSessionRequest {
    pub title: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ChatCompletionRequest {
    pub goal_id: Uuid,
    pub content: String,
    pub model_id: Option<String>,
    #[serde(default)]
    pub target_node_id: Option<String>,
    #[serde(default)]
    pub stream: bool,
    /// Optional agent execution mode for workspace-attached chats: `"chat"` (default), `"plan"` (read-only planning tools), or `"agent"` (full autonomous tools).
    #[serde(default)]
    pub agent_mode: Option<String>,
    /// Optional thinking/reasoning level override: `"auto"`, `"off"`, `"low"`, `"medium"`, or `"high"`.
    #[serde(default)]
    pub thinking_level: Option<symphony_core::domain::ThinkingLevel>,
    /// Optional file/image/audio attachments included with this chat turn.
    #[serde(default)]
    pub attachments: Vec<symphony_core::domain::ChatAttachmentInput>,
}

/// Streaming SSE envelope emitted by `POST /v1/chat/completions` when `stream: true`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonChatSseEvent {
    Delta {
        delta: String,
    },
    SessionContextLoaded {
        snapshot: symphony_orchestrator::SessionContextSnapshot,
    },
    SkillLoaded {
        skill_name: String,
        scope: String,
    },
    ToolStart {
        turn: usize,
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
    },
    ToolEnd {
        turn: usize,
        call_id: String,
        tool_name: String,
        success: bool,
        duration_ms: u64,
        output_preview: String,
        #[serde(default)]
        modified_files: Vec<String>,
    },
    ToolBackgrounded {
        turn: usize,
        call_id: String,
        job_id: String,
        tool_name: String,
    },
    BackgroundJobCompleted {
        job_id: String,
        tool_name: String,
        success: bool,
        duration_ms: u64,
        output_preview: String,
        #[serde(default)]
        modified_files: Vec<String>,
    },
    SubagentStarted {
        subagent_id: String,
        role: String,
        task: String,
        mode: symphony_core::domain::SubagentMode,
        route_label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_id: Option<String>,
    },
    SubagentProgress {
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
        subagent_id: String,
        role: String,
        success: bool,
        status: symphony_core::domain::SubagentStatus,
        turns_used: u32,
        tokens_generated: u32,
        duration_ms: u64,
        output_preview: String,
        #[serde(default)]
        modified_files: Vec<String>,
    },
    Done {
        response: ChatTurnResponse,
    },
    Error {
        error: String,
    },
}

/// Builds the loopback Axum HTTP control router for `symphony-daemon`.
pub fn build_daemon_router(state: DaemonHttpState) -> Router {
    Router::new()
        .route(
            "/v1/logs/errors",
            get(handle_list_error_logs)
                .post(handle_record_error_log)
                .delete(handle_clear_error_logs),
        )
        .route("/v1/status", get(handle_status))
        .route("/v1/config/share", post(handle_set_share))
        .route("/v1/config/code-exec", post(handle_set_code_exec))
        .route("/v1/config/idle-policy", post(handle_update_idle_policy))
        .route(
            "/v1/config/web-search",
            get(handle_get_web_search_config).post(handle_update_web_search_config),
        )
        .route("/v1/idle/status", get(handle_idle_status))
        .route("/v1/idle/yield", post(handle_trigger_yield))
        .route(
            "/v1/workspaces",
            get(handle_list_workspaces).post(handle_register_workspace),
        )
        .route(
            "/v1/workspaces/:workspace_id",
            delete(handle_remove_workspace),
        )
        .route(
            "/v1/goals/pending-questions",
            get(handle_list_pending_question_goal_ids),
        )
        .route(
            "/v1/goals/:goal_id/questions",
            get(handle_list_goal_questions),
        )
        .route(
            "/v1/goals/:goal_id/questions/answer",
            post(handle_answer_goal_questions),
        )
        .route(
            "/v1/goals/:goal_id/questions/dismiss",
            post(handle_dismiss_goal_questions),
        )
        .route(
            "/v1/permissions/rules",
            get(handle_list_permission_rules).post(handle_upsert_permission_rule),
        )
        .route(
            "/v1/permissions/rules/:rule_id",
            delete(handle_delete_permission_rule),
        )
        .route(
            "/v1/permissions/trust-profile",
            get(handle_get_trust_profile).post(handle_set_trust_profile),
        )
        .route(
            "/v1/goals/pending-approvals",
            get(handle_list_pending_approval_goal_ids),
        )
        .route(
            "/v1/goals/:goal_id/approvals",
            get(handle_list_permission_approvals),
        )
        .route(
            "/v1/goals/:goal_id/subagents",
            get(handle_list_goal_subagents),
        )
        .route(
            "/v1/goals/:goal_id/subagents/:subagent_id/cancel",
            post(handle_cancel_subagent),
        )
        .route(
            "/v1/approvals/:approval_id/resolve",
            post(handle_resolve_permission_approval),
        )
        .route("/v1/mesh/fleet", get(handle_mesh_fleet))
        .route("/v1/mesh/sync", post(handle_mesh_sync))
        .route("/v1/mesh/subtasks", post(handle_mesh_dispatch_subtask))
        .route("/v1/mesh/pair/ticket", post(handle_mesh_pair_ticket))
        .route("/v1/mesh/pair/join", post(handle_mesh_pair_join))
        .route("/v1/mesh/peers/:node_id", delete(handle_mesh_remove_peer))
        .route(
            "/v1/mesh/peers/:node_id/sync-scope",
            patch(handle_mesh_set_peer_sync_scope),
        )
        .route("/v1/mesh/preset", post(handle_mesh_set_preset))
        .route("/v1/mesh/static-peers", post(handle_mesh_add_static_peer))
        .route(
            "/v1/mesh/static-peers/remove",
            post(handle_mesh_remove_static_peer),
        )
        .route("/v1/models", get(handle_models_inventory))
        .route(
            "/v1/models/download/catalog",
            post(handle_start_catalog_download),
        )
        .route(
            "/v1/models/download/custom",
            post(handle_start_custom_download),
        )
        .route("/v1/models/download/cancel", post(handle_cancel_download))
        .route("/v1/models/import", post(handle_import_gguf))
        .route("/v1/models/:model_id", delete(handle_delete_model))
        .route("/v1/models/load", post(handle_load_model))
        .route("/v1/models/unload", post(handle_unload_model))
        .route(
            "/v1/models/settings",
            post(handle_update_inference_settings),
        )
        .route("/v1/models/context", post(handle_set_model_context))
        .route(
            "/v1/models/engine-config",
            post(handle_update_engine_config),
        )
        .route(
            "/v1/models/model-override",
            post(handle_set_model_inference_override),
        )
        .route(
            "/v1/providers",
            get(handle_list_external_providers).post(handle_upsert_external_provider),
        )
        .route(
            "/v1/providers/policy",
            get(handle_get_external_provider_policy).post(handle_set_external_provider_policy),
        )
        .route(
            "/v1/providers/test-draft",
            post(handle_test_external_provider_draft),
        )
        .route(
            "/v1/providers/:provider_id",
            delete(handle_delete_external_provider),
        )
        .route(
            "/v1/providers/:provider_id/toggle",
            post(handle_toggle_external_provider),
        )
        .route(
            "/v1/providers/:provider_id/test",
            post(handle_test_external_provider),
        )
        .route("/v1/chat/abort", post(handle_abort_chat))
        .route("/v1/chat/live", get(handle_list_active_chat_streams))
        .route(
            "/v1/chat/sessions",
            get(handle_list_sessions).post(handle_create_session),
        )
        .route(
            "/v1/chat/sessions/read-all",
            post(handle_mark_all_sessions_read),
        )
        .route("/v1/chat/sessions/:goal_id", delete(handle_delete_session))
        .route(
            "/v1/chat/sessions/:goal_id/read",
            post(handle_mark_session_read),
        )
        .route(
            "/v1/chat/sessions/:goal_id/messages",
            get(handle_list_messages),
        )
        .route(
            "/v1/automations",
            get(handle_list_automations).post(handle_create_automation),
        )
        .route("/v1/automations/runs", get(handle_list_all_automation_runs))
        .route(
            "/v1/automations/:id",
            get(handle_get_automation)
                .put(handle_update_automation)
                .delete(handle_delete_automation),
        )
        .route("/v1/automations/:id/toggle", post(handle_toggle_automation))
        .route("/v1/automations/:id/run", post(handle_run_automation))
        .route("/v1/automations/:id/cancel", post(handle_cancel_automation))
        .route("/v1/automations/:id/runs", get(handle_list_automation_runs))
        .route("/v1/checkpoints", get(handle_list_checkpoints))
        .route("/v1/checkpoints/:id/diff", get(handle_get_checkpoint_diff))
        .route("/v1/checkpoints/undo", post(handle_undo_checkpoint))
        .with_state(Arc::new(state.clone()))
        .merge({
            let skills_state = Arc::new(SkillsRouterState::from_daemon(state));
            Router::new()
                .route("/v1/chat/completions", post(handle_chat_completions))
                .route("/v1/attachments/:sha256", get(handle_get_attachment_blob))
                .route(
                    "/v1/skills",
                    get(handle_list_skills).post(handle_save_skill),
                )
                .route(
                    "/v1/skills/:name",
                    get(handle_get_skill)
                        .patch(handle_set_skill_enabled)
                        .delete(handle_delete_skill),
                )
                .route("/v1/tools", get(handle_list_tools))
                .route("/v1/tools/:name", patch(handle_set_tool_enabled))
                .route(
                    "/v1/custom-tools",
                    get(handle_list_custom_tools).post(handle_save_custom_tool),
                )
                .route(
                    "/v1/custom-tools/:name",
                    get(handle_get_custom_tool).delete(handle_delete_custom_tool),
                )
                .route("/v1/custom-tools/:name/test", post(handle_test_custom_tool))
                .route(
                    "/v1/mcp/servers",
                    get(handle_list_mcp_servers).post(handle_upsert_mcp_server),
                )
                .route("/v1/mcp/servers/:name", delete(handle_delete_mcp_server))
                .route(
                    "/v1/mcp/servers/:name/refresh",
                    post(handle_refresh_mcp_server),
                )
                .route(
                    "/v1/goals/:goal_id/tool-invocations",
                    get(handle_list_goal_tool_invocations),
                )
                .route(
                    "/v1/workspaces/:workspace_id/memories",
                    get(handle_list_workspace_memories)
                        .post(handle_upsert_workspace_memory)
                        .delete(handle_clear_workspace_memories),
                )
                .route(
                    "/v1/workspaces/:workspace_id/memories/:memory_id",
                    delete(handle_delete_workspace_memory),
                )
                .with_state(skills_state)
        })
        .layer(middleware::from_fn(loopback_cors_layer))
}

async fn loopback_cors_layer(req: Request, next: Next) -> Response {
    let mut resp = if req.method() == Method::OPTIONS {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(req).await
    };
    let headers = resp.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, Authorization"),
    );
    resp
}

type ApiResult<T> = std::result::Result<Json<T>, (StatusCode, Json<serde_json::Value>)>;

fn api_err(
    status: StatusCode,
    err: impl std::fmt::Display,
) -> (StatusCode, Json<serde_json::Value>) {
    let msg = err.to_string();
    if !msg.eq_ignore_ascii_case("generation cancelled") {
        if status.is_server_error() {
            tracing::error!(status = status.as_u16(), "{msg}");
        } else if status.is_client_error() {
            tracing::warn!(status = status.as_u16(), "{msg}");
        }
    }
    (
        status,
        Json(serde_json::json!({
            "error": msg
        })),
    )
}

#[derive(Debug, Deserialize)]
pub struct RecordErrorLogRequest {
    #[serde(default = "default_error_log_level")]
    pub level: ErrorLogLevel,
    pub source: String,
    pub message: String,
    #[serde(default)]
    pub details: Option<String>,
}

fn default_error_log_level() -> ErrorLogLevel {
    ErrorLogLevel::Error
}

async fn handle_list_error_logs() -> ApiResult<Vec<ErrorLogEntry>> {
    Ok(Json(list_global_error_logs()))
}

async fn handle_record_error_log(
    Json(req): Json<RecordErrorLogRequest>,
) -> ApiResult<ErrorLogEntry> {
    let entry = record_global_error_log(req.level, req.source, req.message, req.details);
    Ok(Json(entry))
}

async fn handle_clear_error_logs() -> ApiResult<serde_json::Value> {
    clear_global_error_logs();
    Ok(Json(serde_json::json!({ "cleared": true })))
}

async fn handle_status(State(st): State<Arc<DaemonHttpState>>) -> ApiResult<DaemonStatusResponse> {
    let cfg = st
        .runtime
        .node_config()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let journal_mode = st
        .runtime
        .store()
        .journal_mode()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let goals = st
        .runtime
        .store()
        .list_goals()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let supervisor = st.runtime.supervisor().status().await;
    let fleet = st
        .mesh
        .fleet_overview()
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let online_peers_count = fleet.paired_peers.iter().filter(|p| p.online).count();
    let workspaces_count = st.mesh.list_workspaces().map(|w| w.len()).unwrap_or(0);
    let code_exec_enabled = st.runtime.code_exec_enabled();

    Ok(Json(DaemonStatusResponse {
        daemon_version: env!("CARGO_PKG_VERSION").to_string(),
        api_revision: DAEMON_API_REVISION,
        pid: std::process::id(),
        uptime_secs: st.started_at.elapsed().as_secs(),
        node_id: cfg.node_id.to_string(),
        display_name: cfg.display_name,
        os: OsFamily::current(),
        arch: CpuArch::current(),
        platform: cfg.platform,
        lifecycle_state: fleet.local_node.manifest.state,
        share_enabled: cfg.idle_policy.share_enabled,
        share_preset: IdleSharePreset::from_policy(&cfg.idle_policy),
        idle: fleet.local_node.idle_status,
        sqlite_journal_mode: journal_mode,
        db_path: st.runtime.paths().db_path.display().to_string(),
        mesh_fingerprint: st.mesh.mesh_fingerprint(),
        mesh_port: st.mesh.mesh_port(),
        secret_backend: st.mesh.secret_backend(),
        daemon_port: cfg.daemon_port,
        hardware: st.runtime.hardware_profile().clone(),
        supervisor,
        llama_server: st.runtime.resolve_llama_binary(),
        service: query_service_status(),
        paired_peers_count: fleet.paired_peers.len(),
        online_peers_count,
        elected_conductor: fleet.elected_conductor,
        goals_count: goals.len(),
        code_exec_enabled,
        workspaces_count,
    }))
}

async fn handle_set_share(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<SetShareRequest>,
) -> ApiResult<SetShareResponse> {
    let updated = st
        .runtime
        .set_share_enabled(req.enabled)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    let _ = st.runtime.ensure_idle_engine().refresh_now().await;
    let _ = st.mesh.sync_peers_now().await;
    Ok(Json(SetShareResponse {
        share_enabled: updated,
    }))
}

async fn handle_set_code_exec(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<SetCodeExecRequest>,
) -> ApiResult<SetCodeExecResponse> {
    let code_exec_enabled = st
        .mesh
        .set_code_exec_enabled(req.enabled)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(SetCodeExecResponse { code_exec_enabled }))
}

async fn handle_list_workspaces(
    State(st): State<Arc<DaemonHttpState>>,
) -> ApiResult<Vec<RegisteredWorkspace>> {
    let list = st
        .mesh
        .list_workspaces()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(list))
}

async fn handle_register_workspace(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<RegisterWorkspaceRequest>,
) -> ApiResult<RegisteredWorkspace> {
    let ws = st
        .mesh
        .register_workspace(&req.path, req.name, req.test_command)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(ws))
}

async fn handle_remove_workspace(
    State(st): State<Arc<DaemonHttpState>>,
    Path(workspace_id): Path<Uuid>,
) -> ApiResult<DeleteResponse> {
    let deleted = st
        .mesh
        .remove_workspace(workspace_id)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(DeleteResponse { deleted }))
}

async fn handle_idle_status(
    State(st): State<Arc<DaemonHttpState>>,
) -> ApiResult<IdleRuntimeStatus> {
    let status = st.runtime.ensure_idle_engine().refresh_now().await;
    Ok(Json(status))
}

async fn handle_update_idle_policy(
    State(st): State<Arc<DaemonHttpState>>,
    Json(mut policy): Json<IdlePolicyConfig>,
) -> ApiResult<IdleRuntimeStatus> {
    policy.idle_delay_secs = policy.idle_delay_secs.min(86_400);
    policy.min_battery_pct_when_unplugged = policy.min_battery_pct_when_unplugged.clamp(5, 100);
    policy.max_battery_temp_celsius = policy.max_battery_temp_celsius.clamp(25.0, 65.0);
    policy.max_silicon_temp_celsius = policy.max_silicon_temp_celsius.clamp(65.0, 100.0);
    policy.max_gpu_temp_celsius = policy.max_gpu_temp_celsius.clamp(60.0, 95.0);
    policy.schedule_days.retain(|&d| d < 7);
    policy.schedule_days.sort_unstable();
    policy.schedule_days.dedup();

    st.runtime
        .update_idle_policy(policy)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    let status = st.runtime.ensure_idle_engine().refresh_now().await;
    let _ = st.mesh.sync_peers_now().await;
    Ok(Json(status))
}

async fn handle_trigger_yield(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<TriggerYieldRequest>,
) -> ApiResult<TriggerYieldResponse> {
    let reason = req.reason.unwrap_or(YieldReason::ManualPause);
    let engine = st.runtime.ensure_idle_engine();
    let yielded = engine.trigger_immediate_yield(reason).await;
    let idle = engine.status();
    let _ = st.mesh.sync_peers_now().await;
    Ok(Json(TriggerYieldResponse { yielded, idle }))
}

async fn handle_mesh_dispatch_subtask(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<SubtaskDispatchRequest>,
) -> ApiResult<SubtaskDispatchResult> {
    let res = st
        .mesh
        .dispatch_inference_subtask(req, |_| {})
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(res))
}

async fn handle_mesh_fleet(
    State(st): State<Arc<DaemonHttpState>>,
) -> ApiResult<FleetOverviewSnapshot> {
    let fleet = st
        .mesh
        .fleet_overview()
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(fleet))
}

async fn handle_mesh_sync(
    State(st): State<Arc<DaemonHttpState>>,
) -> ApiResult<FleetOverviewSnapshot> {
    let _ = st.mesh.sync_peers_now().await;
    let fleet = st
        .mesh
        .fleet_overview()
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(fleet))
}

#[derive(Debug, Clone, Default, Deserialize)]
struct CreatePairingTicketRequest {
    #[serde(default)]
    sync_scope: PeerSyncScope,
}

#[derive(Debug, Clone, Deserialize)]
struct SetPeerSyncScopeRequest {
    sync_scope: PeerSyncScope,
}

async fn handle_mesh_pair_ticket(
    State(st): State<Arc<DaemonHttpState>>,
    body: Option<Json<CreatePairingTicketRequest>>,
) -> ApiResult<PairingTicketWithQr> {
    let sync_scope = body.map(|Json(req)| req.sync_scope).unwrap_or_default();
    let ticket = st
        .mesh
        .generate_pairing_ticket_with_scope(sync_scope)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(ticket))
}

async fn handle_mesh_pair_join(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<JoinMeshRequest>,
) -> ApiResult<PairedPeerStatusView> {
    let peer = st
        .mesh
        .join_mesh(req)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(peer))
}

async fn handle_mesh_set_peer_sync_scope(
    State(st): State<Arc<DaemonHttpState>>,
    Path(node_id): Path<String>,
    Json(req): Json<SetPeerSyncScopeRequest>,
) -> ApiResult<PairedPeerStatusView> {
    let peer = st
        .mesh
        .set_peer_sync_scope(&node_id, req.sync_scope)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(peer))
}

async fn handle_mesh_remove_peer(
    State(st): State<Arc<DaemonHttpState>>,
    Path(node_id): Path<String>,
) -> ApiResult<DeleteResponse> {
    let deleted = st
        .mesh
        .remove_paired_peer(&node_id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(DeleteResponse { deleted }))
}

async fn handle_mesh_set_preset(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<SetSharePresetRequest>,
) -> ApiResult<IdlePolicyConfig> {
    let policy = st
        .mesh
        .set_share_preset(req.preset)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    let _ = st.runtime.ensure_idle_engine().refresh_now().await;
    let _ = st.mesh.sync_peers_now().await;
    Ok(Json(policy))
}

async fn handle_mesh_add_static_peer(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<StaticPeerRequest>,
) -> ApiResult<StaticPeersResponse> {
    let static_peers = st
        .mesh
        .add_static_peer(&req.endpoint)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(StaticPeersResponse { static_peers }))
}

async fn handle_mesh_remove_static_peer(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<StaticPeerRequest>,
) -> ApiResult<StaticPeersResponse> {
    let static_peers = st
        .mesh
        .remove_static_peer(&req.endpoint)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(StaticPeersResponse { static_peers }))
}

async fn handle_models_inventory(
    State(st): State<Arc<DaemonHttpState>>,
) -> ApiResult<ModelsInventorySnapshot> {
    let inv = st
        .runtime
        .models_inventory()
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(inv))
}

async fn handle_start_catalog_download(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<CatalogDownloadRequest>,
) -> ApiResult<DownloadProgress> {
    let prog = st
        .runtime
        .start_catalog_download(&req.model_id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(prog))
}

async fn handle_start_custom_download(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<CustomModelDownloadRequest>,
) -> ApiResult<DownloadProgress> {
    let prog = st
        .runtime
        .start_custom_download(req)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(prog))
}

async fn handle_cancel_download(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<CancelDownloadRequest>,
) -> ApiResult<CancelDownloadResponse> {
    let cancelled = st.runtime.cancel_download(&req.model_id);
    Ok(Json(CancelDownloadResponse { cancelled }))
}

async fn handle_import_gguf(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<ImportLocalGgufRequest>,
) -> ApiResult<InstalledModel> {
    let installed = st
        .runtime
        .import_local_gguf(PathBuf::from(req.path), req.display_name)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(installed))
}

async fn handle_delete_model(
    State(st): State<Arc<DaemonHttpState>>,
    Path(model_id): Path<String>,
) -> ApiResult<DeleteResponse> {
    let deleted = st
        .runtime
        .delete_installed_model(&model_id)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(DeleteResponse { deleted }))
}

async fn handle_load_model(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<LoadModelRequest>,
) -> ApiResult<SupervisorStatus> {
    let sup = st
        .runtime
        .load_model(&req.model_id, req.context_length)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(sup))
}

async fn handle_unload_model(
    State(st): State<Arc<DaemonHttpState>>,
) -> ApiResult<SupervisorStatus> {
    let sup = st
        .runtime
        .unload_model()
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(sup))
}

async fn handle_update_inference_settings(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<UpdateInferenceSettingsRequest>,
) -> ApiResult<SupervisorStatus> {
    let sup = st
        .runtime
        .update_inference_settings(req.context_length_override, req.kv_cache_quant)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(sup))
}

async fn handle_set_model_context(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<SetModelContextRequest>,
) -> ApiResult<SupervisorStatus> {
    let sup = st
        .runtime
        .set_model_context_override(&req.model_id, req.context_length)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(sup))
}

async fn handle_update_engine_config(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<UpdateEngineConfigRequest>,
) -> ApiResult<SupervisorStatus> {
    let sup = st
        .runtime
        .update_engine_config(req.engine, req.llama_server_source)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(sup))
}

async fn handle_set_model_inference_override(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<SetModelInferenceOverrideRequest>,
) -> ApiResult<SupervisorStatus> {
    let sup = st
        .runtime
        .set_model_inference_override(&req.model_id, req.override_cfg)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(sup))
}

async fn handle_abort_chat(State(st): State<Arc<DaemonHttpState>>) -> ApiResult<AbortResponse> {
    Ok(Json(AbortResponse {
        aborted: st.mesh.abort_active_chat().await,
    }))
}

async fn handle_list_active_chat_streams(
    State(st): State<Arc<DaemonHttpState>>,
) -> ApiResult<Vec<ActiveChatStreamSnapshot>> {
    Ok(Json(st.mesh.list_active_chat_streams()))
}

async fn handle_list_sessions(State(st): State<Arc<DaemonHttpState>>) -> ApiResult<Vec<Goal>> {
    let goals = st
        .runtime
        .list_chat_sessions()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(goals))
}

async fn handle_create_session(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<CreateChatSessionRequest>,
) -> ApiResult<Goal> {
    let goal = st
        .mesh
        .create_chat_session(req.workspace_id, req.title)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(goal))
}

async fn handle_delete_session(
    State(st): State<Arc<DaemonHttpState>>,
    Path(goal_id): Path<Uuid>,
) -> ApiResult<DeleteResponse> {
    let deleted = st
        .mesh
        .delete_chat_session(goal_id)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(DeleteResponse { deleted }))
}

async fn handle_mark_session_read(
    State(st): State<Arc<DaemonHttpState>>,
    Path(goal_id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let last_read_at = st
        .mesh
        .mark_chat_read(goal_id)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::json!({ "last_read_at": last_read_at })))
}

async fn handle_mark_all_sessions_read(
    State(st): State<Arc<DaemonHttpState>>,
) -> ApiResult<serde_json::Value> {
    let updated_count = st
        .mesh
        .mark_all_chats_read()
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(serde_json::json!({ "updated_count": updated_count })))
}

async fn handle_list_messages(
    State(st): State<Arc<DaemonHttpState>>,
    Path(goal_id): Path<Uuid>,
) -> ApiResult<Vec<AgentMessage>> {
    let msgs = st
        .runtime
        .list_chat_messages(goal_id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(msgs))
}

async fn handle_get_attachment_blob(
    State(st): State<Arc<SkillsRouterState>>,
    Path(sha256): Path<String>,
) -> Response {
    use base64::Engine as _;
    match st.daemon.mesh.get_attachment_blob(&sha256).await {
        Ok(Some(bytes)) => {
            let data_base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
            Json(serde_json::json!({
                "sha256": sha256,
                "data_base64": data_base64,
            }))
            .into_response()
        }
        Ok(None) => api_err(StatusCode::NOT_FOUND, "attachment blob not found").into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, e).into_response(),
    }
}

async fn handle_chat_completions(
    State(st): State<Arc<SkillsRouterState>>,
    Json(req): Json<ChatCompletionRequest>,
) -> Response {
    let turn_req = SendChatTurnRequest {
        goal_id: req.goal_id,
        content: req.content,
        attachments: req.attachments,
        model_id: req.model_id,
        target_node_id: req.target_node_id,
        agent_mode: req.agent_mode,
        thinking_level: req.thinking_level,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    if !req.stream {
        return match st
            .daemon
            .mesh
            .send_chat_turn(turn_req, Some(&st.mcp), None)
            .await
        {
            Ok(resp) => Json(resp).into_response(),
            Err(e) => api_err(StatusCode::BAD_REQUEST, e).into_response(),
        };
    }

    let (tx, rx) = mpsc::unbounded_channel::<DaemonChatSseEvent>();
    let (mesh_tx, mut mesh_rx) = mpsc::unbounded_channel::<RemoteAgentChatSseEvent>();
    let tx_forward = tx.clone();
    let forwarder = tokio::spawn(async move {
        while let Some(evt) = mesh_rx.recv().await {
            let mapped = match evt {
                RemoteAgentChatSseEvent::Delta { delta } => {
                    Some(DaemonChatSseEvent::Delta { delta })
                }
                RemoteAgentChatSseEvent::SessionContextLoaded { snapshot } => {
                    Some(DaemonChatSseEvent::SessionContextLoaded { snapshot })
                }
                RemoteAgentChatSseEvent::SkillLoaded { skill_name, scope } => {
                    Some(DaemonChatSseEvent::SkillLoaded { skill_name, scope })
                }
                RemoteAgentChatSseEvent::ToolStart {
                    turn,
                    call_id,
                    tool_name,
                    arguments,
                } => Some(DaemonChatSseEvent::ToolStart {
                    turn,
                    call_id,
                    tool_name,
                    arguments,
                }),
                RemoteAgentChatSseEvent::ToolEnd {
                    turn,
                    call_id,
                    tool_name,
                    success,
                    duration_ms,
                    output_preview,
                    modified_files,
                } => Some(DaemonChatSseEvent::ToolEnd {
                    turn,
                    call_id,
                    tool_name,
                    success,
                    duration_ms,
                    output_preview,
                    modified_files,
                }),
                RemoteAgentChatSseEvent::ToolBackgrounded {
                    turn,
                    call_id,
                    job_id,
                    tool_name,
                } => Some(DaemonChatSseEvent::ToolBackgrounded {
                    turn,
                    call_id,
                    job_id,
                    tool_name,
                }),
                RemoteAgentChatSseEvent::BackgroundJobCompleted {
                    job_id,
                    tool_name,
                    success,
                    duration_ms,
                    output_preview,
                    modified_files,
                } => Some(DaemonChatSseEvent::BackgroundJobCompleted {
                    job_id,
                    tool_name,
                    success,
                    duration_ms,
                    output_preview,
                    modified_files,
                }),
                RemoteAgentChatSseEvent::SubagentStarted {
                    subagent_id,
                    role,
                    task,
                    mode,
                    route_label,
                    model_id,
                } => Some(DaemonChatSseEvent::SubagentStarted {
                    subagent_id,
                    role,
                    task,
                    mode,
                    route_label,
                    model_id,
                }),
                RemoteAgentChatSseEvent::SubagentProgress {
                    subagent_id,
                    status,
                    turns_used,
                    active_tool,
                    active_args_summary,
                    duration_ms,
                } => Some(DaemonChatSseEvent::SubagentProgress {
                    subagent_id,
                    status,
                    turns_used,
                    active_tool,
                    active_args_summary,
                    duration_ms,
                }),
                RemoteAgentChatSseEvent::SubagentCompleted {
                    subagent_id,
                    role,
                    success,
                    status,
                    turns_used,
                    tokens_generated,
                    duration_ms,
                    output_preview,
                    modified_files,
                } => Some(DaemonChatSseEvent::SubagentCompleted {
                    subagent_id,
                    role,
                    success,
                    status,
                    turns_used,
                    tokens_generated,
                    duration_ms,
                    output_preview,
                    modified_files,
                }),
                RemoteAgentChatSseEvent::Done { .. } | RemoteAgentChatSseEvent::Error { .. } => {
                    None
                }
            };
            if let Some(ev) = mapped {
                let _ = tx_forward.send(ev);
            }
        }
    });

    let st_clone = st.clone();
    tokio::spawn(async move {
        let res = st_clone
            .daemon
            .mesh
            .send_chat_turn(turn_req, Some(&st_clone.mcp), Some(mesh_tx))
            .await;
        let _ = forwarder.await;
        match res {
            Ok(response) => {
                let _ = tx.send(DaemonChatSseEvent::Done { response });
            }
            Err(err) => {
                let _ = tx.send(DaemonChatSseEvent::Error {
                    error: err.to_string(),
                });
            }
        }
    });

    let stream = make_sse_stream(rx);
    Sse::new(stream).into_response()
}

fn make_sse_stream(
    rx: mpsc::UnboundedReceiver<DaemonChatSseEvent>,
) -> impl Stream<Item = std::result::Result<Event, Infallible>> {
    futures_util::stream::unfold(rx, |mut receiver| async move {
        let evt = receiver.recv().await?;
        let json = serde_json::to_string(&evt).unwrap_or_default();
        Some((Ok(Event::default().data(json)), receiver))
    })
}

#[derive(Debug, Deserialize)]
struct ToggleExternalProviderHttpRequest {
    enabled: bool,
}

#[derive(Debug, Deserialize)]
struct TestExternalProviderDraftHttpRequest {
    protocol: symphony_core::domain::ExternalProviderProtocol,
    base_url: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    existing_provider_id: Option<String>,
}

async fn handle_list_external_providers(
    State(st): State<Arc<DaemonHttpState>>,
) -> std::result::Result<
    Json<Vec<symphony_core::domain::ExternalProviderConfig>>,
    (StatusCode, Json<serde_json::Value>),
> {
    st.runtime
        .list_external_providers()
        .map(Json)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_upsert_external_provider(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<symphony_core::domain::UpsertExternalProviderRequest>,
) -> std::result::Result<
    Json<symphony_core::domain::ExternalProviderConfig>,
    (StatusCode, Json<serde_json::Value>),
> {
    let saved = st
        .runtime
        .upsert_external_provider(req)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    let mesh = st.mesh.clone();
    tokio::spawn(async move {
        let _ = mesh.sync_peers_now().await;
    });
    Ok(Json(saved))
}

async fn handle_delete_external_provider(
    State(st): State<Arc<DaemonHttpState>>,
    Path(provider_id): Path<String>,
) -> std::result::Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let deleted = st
        .runtime
        .delete_external_provider(&provider_id)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if deleted {
        let mesh = st.mesh.clone();
        tokio::spawn(async move {
            let _ = mesh.sync_peers_now().await;
        });
    }
    Ok(Json(serde_json::json!({ "deleted": deleted })))
}

async fn handle_toggle_external_provider(
    State(st): State<Arc<DaemonHttpState>>,
    Path(provider_id): Path<String>,
    Json(req): Json<ToggleExternalProviderHttpRequest>,
) -> std::result::Result<
    Json<Option<symphony_core::domain::ExternalProviderConfig>>,
    (StatusCode, Json<serde_json::Value>),
> {
    let updated = st
        .runtime
        .set_external_provider_enabled(&provider_id, req.enabled)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    if updated.is_some() {
        let mesh = st.mesh.clone();
        tokio::spawn(async move {
            let _ = mesh.sync_peers_now().await;
        });
    }
    Ok(Json(updated))
}

async fn handle_test_external_provider(
    State(st): State<Arc<DaemonHttpState>>,
    Path(provider_id): Path<String>,
) -> std::result::Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let (result, provider) = st
        .runtime
        .test_external_provider(&provider_id)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    let mesh = st.mesh.clone();
    tokio::spawn(async move {
        let _ = mesh.sync_peers_now().await;
    });
    Ok(Json(serde_json::json!({
        "result": result,
        "provider": provider,
    })))
}

async fn handle_test_external_provider_draft(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<TestExternalProviderDraftHttpRequest>,
) -> std::result::Result<
    Json<symphony_core::domain::ExternalProviderTestResult>,
    (StatusCode, Json<serde_json::Value>),
> {
    st.runtime
        .test_external_provider_draft(
            req.protocol,
            &req.base_url,
            req.api_key.as_deref(),
            req.existing_provider_id.as_deref(),
        )
        .await
        .map(Json)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))
}

async fn handle_get_external_provider_policy(
    State(st): State<Arc<DaemonHttpState>>,
) -> std::result::Result<
    Json<symphony_core::domain::ExternalProviderPolicy>,
    (StatusCode, Json<serde_json::Value>),
> {
    st.runtime
        .get_external_provider_policy()
        .map(Json)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_set_external_provider_policy(
    State(st): State<Arc<DaemonHttpState>>,
    Json(policy): Json<symphony_core::domain::ExternalProviderPolicy>,
) -> std::result::Result<
    Json<symphony_core::domain::ExternalProviderPolicy>,
    (StatusCode, Json<serde_json::Value>),
> {
    let saved = st
        .runtime
        .set_external_provider_policy(policy)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    let mesh = st.mesh.clone();
    tokio::spawn(async move {
        let _ = mesh.sync_peers_now().await;
    });
    Ok(Json(saved))
}

#[derive(Debug, Deserialize)]
struct AnswerGoalQuestionsHttpRequest {
    answers: Vec<GoalQuestionAnswerInput>,
}

async fn handle_list_pending_question_goal_ids(
    State(st): State<Arc<DaemonHttpState>>,
) -> std::result::Result<Json<Vec<Uuid>>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .list_pending_question_goal_ids()
        .map(Json)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_list_goal_questions(
    Path(goal_id): Path<Uuid>,
    State(st): State<Arc<DaemonHttpState>>,
) -> std::result::Result<Json<Vec<GoalQuestion>>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .list_goal_questions(goal_id)
        .map(Json)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_answer_goal_questions(
    Path(goal_id): Path<Uuid>,
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<AnswerGoalQuestionsHttpRequest>,
) -> std::result::Result<Json<Vec<GoalQuestion>>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .answer_goal_questions(goal_id, &req.answers)
        .await
        .map(Json)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))
}

async fn handle_dismiss_goal_questions(
    Path(goal_id): Path<Uuid>,
    State(st): State<Arc<DaemonHttpState>>,
) -> std::result::Result<Json<usize>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .dismiss_goal_questions(goal_id)
        .await
        .map(Json)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))
}

#[derive(Debug, Deserialize)]
struct PermissionRulesQuery {
    workspace_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
struct ResolvePermissionApprovalHttpRequest {
    status: PermissionApprovalStatus,
}

#[derive(Debug, Deserialize)]
struct SetTrustProfileRequest {
    #[serde(default)]
    workspace_id: Option<Uuid>,
    #[serde(default)]
    profile: Option<TrustProfile>,
}

async fn handle_get_trust_profile(
    Query(q): Query<PermissionRulesQuery>,
    State(st): State<Arc<DaemonHttpState>>,
) -> std::result::Result<Json<TrustProfileState>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .get_trust_profile(q.workspace_id)
        .map(Json)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_set_trust_profile(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<SetTrustProfileRequest>,
) -> std::result::Result<Json<TrustProfileState>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .set_trust_profile(req.workspace_id, req.profile)
        .map(Json)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))
}

async fn handle_list_permission_rules(
    Query(q): Query<PermissionRulesQuery>,
    State(st): State<Arc<DaemonHttpState>>,
) -> std::result::Result<Json<Vec<PermissionRule>>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .list_permission_rules(q.workspace_id)
        .map(Json)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_upsert_permission_rule(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<PermissionRuleInput>,
) -> std::result::Result<Json<PermissionRule>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .upsert_permission_rule(&req)
        .map(Json)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))
}

async fn handle_delete_permission_rule(
    Path(rule_id): Path<Uuid>,
    State(st): State<Arc<DaemonHttpState>>,
) -> std::result::Result<Json<DeleteResponse>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .delete_permission_rule(rule_id)
        .map(|deleted| Json(DeleteResponse { deleted }))
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))
}

async fn handle_list_pending_approval_goal_ids(
    State(st): State<Arc<DaemonHttpState>>,
) -> std::result::Result<Json<Vec<Uuid>>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .list_pending_approval_goal_ids()
        .map(Json)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_list_permission_approvals(
    Path(goal_id): Path<Uuid>,
    State(st): State<Arc<DaemonHttpState>>,
) -> std::result::Result<Json<Vec<PermissionApproval>>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .list_permission_approvals(goal_id)
        .map(Json)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_list_goal_subagents(
    Path(goal_id): Path<Uuid>,
    State(st): State<Arc<DaemonHttpState>>,
) -> std::result::Result<
    Json<Vec<symphony_core::domain::SubagentRun>>,
    (StatusCode, Json<serde_json::Value>),
> {
    st.runtime
        .store()
        .list_subagent_runs(goal_id)
        .map(Json)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_cancel_subagent(
    Path((_goal_id, subagent_id)): Path<(Uuid, String)>,
    State(st): State<Arc<DaemonHttpState>>,
) -> Json<CancelDownloadResponse> {
    let cancelled = st.mesh.cancel_subagent(&subagent_id);
    Json(CancelDownloadResponse { cancelled })
}

async fn handle_resolve_permission_approval(
    Path(approval_id): Path<Uuid>,
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<ResolvePermissionApprovalHttpRequest>,
) -> std::result::Result<Json<PermissionApproval>, (StatusCode, Json<serde_json::Value>)> {
    st.mesh
        .resolve_permission_approval(approval_id, req.status)
        .await
        .map(Json)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))
}

async fn handle_get_web_search_config(
    State(st): State<Arc<DaemonHttpState>>,
) -> Json<WebSearchConfigStatus> {
    let cfg = WebSearchConfig::load(st.runtime.paths());
    Json(cfg.to_status())
}

async fn handle_update_web_search_config(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<WebSearchConfigUpdate>,
) -> std::result::Result<Json<WebSearchConfigStatus>, (StatusCode, Json<serde_json::Value>)> {
    if let Some(ref raw_url) = req.searxng_url {
        let trimmed = raw_url.trim();
        if !trimmed.is_empty()
            && !trimmed.starts_with("http://")
            && !trimmed.starts_with("https://")
        {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "SearXNG URL must start with http:// or https://",
            ));
        }
    }
    let mut cfg = WebSearchConfig::load(st.runtime.paths());
    cfg.apply_update(req);
    cfg.save(st.runtime.paths())
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(cfg.to_status()))
}
