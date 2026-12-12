pub mod android_bridge;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde::Serialize;
use symphony_core::config::{set_platform_data_root, NodeConfig, SymphonyPaths};
use symphony_core::domain::{
    AgentMessage, AutomationRun, AutomationTriggerSource, CpuArch, Goal, GoalDetailBundle,
    GoalStatus, IdlePolicyConfig, InstalledModel, NodeLifecycleState, OsFamily, PlatformTarget,
    RegisteredWorkspace, ToolInvocationRecord, UpsertAutomationRequest, WorkspaceMemory,
    YieldReason,
};
use symphony_core::protocol::MDNS_SERVICE_TYPE;
use symphony_core::SymphonyStore;
use symphony_daemon::http_api::{
    DaemonHttpState, EmbeddedDaemonServer, TriggerYieldResponse,
};
use symphony_daemon::load_or_bootstrap_node_credentials;
use symphony_daemon::scheduler::{AutomationScheduler, AutomationView};
use symphony_daemon::skills_api::McpServerView;
use symphony_idle::{get_android_bridge_state, AndroidForegroundServiceState, IdleRuntimeStatus};
use symphony_inference::{
    profile_local_hardware, ChatTurnResponse, CustomModelDownloadRequest, DownloadProgress,
    HardwareProfile, LocalInferenceRuntime, ModelsInventorySnapshot, ResolvedLlamaBinary,
    SupervisorStatus,
};
use symphony_mesh::{
    ActiveChatStreamSnapshot, ElectedConductorView, FleetOverviewSnapshot, IdleSharePreset,
    JoinMeshRequest, MeshEndpointConfig, MeshLiveChatEvent, MeshManager, PairedPeerStatusView,
    PairingTicketWithQr, SendChatTurnRequest,
};
use symphony_orchestrator::{
    ActiveDelegationView, RequestGoalRevision, SubmitCodingGoalRequest,
};
use symphony_skills::{
    default_global_skills_dir, delete_custom_skill as delete_custom_skill_on_disk,
    save_custom_skill as save_custom_skill_on_disk, McpClientManager, McpServerConfig,
    McpServerStatus, McpTransport, SkillCatalog, SkillDocument, SkillSummary, ToolDefinition,
    ToolRegistry,
};
#[cfg(desktop)]
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    WindowEvent,
};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};
#[cfg(desktop)]
use tauri_plugin_autostart::{MacosLauncher, ManagerExt as AutostartManagerExt};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::android_bridge::{
    attach_embedded_runtime_hook, launch_android_battery_exemption_prompt,
    sync_kotlin_foreground_service,
};

pub const CHAT_DELTA_EVENT: &str = "symphony://chat-delta";
pub const CHAT_TITLE_UPDATED_EVENT: &str = "symphony://chat-title-updated";
pub const CHAT_TOOL_EVENT: &str = "symphony://chat-tool";
pub const CHAT_STATE_EVENT: &str = "symphony://chat-state";
pub const AUTOMATION_UPDATED_EVENT: &str = "symphony://automation-updated";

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
    SubagentProgress {
        goal_id: String,
        update: symphony_orchestrator::SubagentProgressUpdate,
    },
}

struct AppCoreState {
    embedded_runtime: LocalInferenceRuntime,
    embedded_mesh: AsyncMutex<Option<MeshManager>>,
    embedded_scheduler: AsyncMutex<Option<AutomationScheduler>>,
    embedded_http: AsyncMutex<Option<EmbeddedDaemonServer>>,
    embedded_mcp: McpClientManager,
    started_at: Instant,
    initial_mesh_fingerprint: String,
    initial_secret_backend: String,
    daemon_port: u16,
    is_quitting: AtomicBool,
    tray_available: AtomicBool,
    live_bridge_attached: AtomicBool,
    automation_bridge_attached: AtomicBool,
}

impl AppCoreState {
    fn attach_automation_bridge(&self, app: &AppHandle, scheduler: &AutomationScheduler) {
        if self
            .automation_bridge_attached
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let mut rx = scheduler.subscribe_events();
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(evt) => {
                        let _ = app_clone.emit(AUTOMATION_UPDATED_EVENT, evt);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    async fn ensure_embedded_scheduler(&self) -> Result<AutomationScheduler, String> {
        let mesh = self.ensure_embedded_mesh().await?;
        let mut guard = self.embedded_scheduler.lock().await;
        if let Some(ref existing) = *guard {
            return Ok(existing.clone());
        }
        let scheduler = AutomationScheduler::start(self.embedded_runtime.clone(), mesh);
        *guard = Some(scheduler.clone());
        Ok(scheduler)
    }

    fn attach_live_chat_bridge(&self, app: &AppHandle, mesh: &MeshManager) {
        if self
            .live_bridge_attached
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let mut rx = mesh.subscribe_live_chat_events();
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(evt) => emit_mesh_live_chat_event(&app_clone, evt),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }
    async fn ensure_integrated_daemon(&self) -> Result<(MeshManager, u16), String> {
        let mesh = self.ensure_embedded_mesh().await?;
        let scheduler = self.ensure_embedded_scheduler().await?;
        let mut http_guard = self.embedded_http.lock().await;
        if let Some(ref srv) = *http_guard {
            return Ok((mesh, srv.port()));
        }
        let http_state = DaemonHttpState {
            runtime: self.embedded_runtime.clone(),
            mesh: mesh.clone(),
            scheduler,
            started_at: self.started_at,
        };
        let srv = EmbeddedDaemonServer::start(http_state, self.daemon_port)
            .await
            .map_err(|e| format!("failed starting integrated daemon HTTP server: {e}"))?;
        let port = srv.port();
        *http_guard = Some(srv);
        Ok((mesh, port))
    }

    async fn shutdown_all(&self) {
        {
            let mut sched_guard = self.embedded_scheduler.lock().await;
            if let Some(sched) = sched_guard.take() {
                sched.shutdown();
            }
        }
        {
            let mut http_guard = self.embedded_http.lock().await;
            if let Some(srv) = http_guard.take() {
                srv.shutdown();
            }
        }
        {
            let mut guard = self.embedded_mesh.lock().await;
            if let Some(mgr) = guard.take() {
                mgr.shutdown();
            }
        }
        let _ = self.embedded_runtime.unload_model().await;
    }

    async fn ensure_embedded_mesh(&self) -> Result<MeshManager, String> {
        let mut guard = self.embedded_mesh.lock().await;
        if let Some(ref existing) = *guard {
            return Ok(existing.clone());
        }

        let cfg = self
            .embedded_runtime
            .node_config()
            .map_err(|e| e.to_string())?;
        let static_socks: Vec<SocketAddr> = cfg
            .static_peers
            .iter()
            .filter_map(|s| s.parse::<SocketAddr>().ok())
            .collect();

        let primary_ep = MeshEndpointConfig {
            bind_addr: SocketAddr::from(([0, 0, 0, 0], cfg.mesh_port)),
            service_type: MDNS_SERVICE_TYPE,
            static_peers: static_socks.clone(),
            enable_mdns: true,
        };

        let mgr = match MeshManager::start(self.embedded_runtime.clone(), primary_ep, false).await {
            Ok(m) => m,
            Err(_) => {
                // Fall back to an ephemeral port if `cfg.mesh_port` is occupied on this host.
                let fallback_ep = MeshEndpointConfig {
                    bind_addr: SocketAddr::from(([0, 0, 0, 0], 0)),
                    service_type: MDNS_SERVICE_TYPE,
                    static_peers: static_socks,
                    enable_mdns: true,
                };
                MeshManager::start(self.embedded_runtime.clone(), fallback_ep, false)
                    .await
                    .map_err(|e| e.to_string())?
            }
        };

        *guard = Some(mgr.clone());
        Ok(mgr)
    }
}

#[derive(Debug, Serialize)]
pub struct FoundationStatusDto {
    pub connection_mode: RuntimeConnectionMode,
    pub daemon_pid: Option<u32>,
    pub daemon_uptime_secs: Option<u64>,
    pub daemon_port: u16,
    pub autostart_enabled: bool,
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
    pub hardware: HardwareProfile,
    pub supervisor: SupervisorStatus,
    pub llama_server: Option<ResolvedLlamaBinary>,
    pub paired_peers_count: usize,
    pub online_peers_count: usize,
    pub elected_conductor: Option<ElectedConductorView>,
    pub goals_count: usize,
    pub code_exec_enabled: bool,
    pub workspaces_count: usize,
    pub ready_for_review_count: usize,
    pub active_delegations: Vec<ActiveDelegationView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_runtime: Option<AndroidForegroundServiceState>,
}

fn current_android_runtime_dto() -> Option<AndroidForegroundServiceState> {
    let fgs = get_android_bridge_state();
    if cfg!(target_os = "android") || fgs.bridge_connected {
        Some(fgs)
    } else {
        None
    }
}

fn query_autostart_enabled(app: &AppHandle) -> bool {
    #[cfg(desktop)]
    {
        app.autolaunch().is_enabled().unwrap_or(false)
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        false
    }
}

#[cfg(desktop)]
fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn emit_mesh_live_chat_event(app: &AppHandle, evt: MeshLiveChatEvent) {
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
        MeshLiveChatEvent::SubagentProgress { goal_id, update } => {
            let _ = app.emit(
                CHAT_TOOL_EVENT,
                ChatToolEventPayload::SubagentProgress {
                    goal_id: goal_id.to_string(),
                    update,
                },
            );
        }
    }
}

async fn build_foundation_status(
    app: &AppHandle,
    state: &AppCoreState,
) -> Result<FoundationStatusDto, String> {
    let (mesh, bound_http_port) = state.ensure_integrated_daemon().await?;
    state.attach_live_chat_bridge(app, &mesh);
    let fleet = mesh.fleet_overview().await.map_err(|e| e.to_string())?;
    let rt = &state.embedded_runtime;
    let cfg = rt.node_config().map_err(|e| e.to_string())?;
    let journal_mode = rt.store().journal_mode().map_err(|e| e.to_string())?;
    let goals = rt.store().list_goals().map_err(|e| e.to_string())?;
    let supervisor = rt.supervisor().status().await;
    let online_peers_count = fleet.paired_peers.iter().filter(|p| p.online).count();
    let workspaces_count = mesh.list_workspaces().map(|w| w.len()).unwrap_or(0);
    let ready_for_review_count = goals
        .iter()
        .filter(|g| g.workspace_id.is_some() && g.status == GoalStatus::ReadyForReview)
        .count();
    let active_delegations = mesh.list_active_delegations().await;
    let code_exec_enabled = rt.code_exec_enabled();

    Ok(FoundationStatusDto {
        connection_mode: RuntimeConnectionMode::IntegratedDaemon,
        daemon_pid: Some(std::process::id()),
        daemon_uptime_secs: Some(state.started_at.elapsed().as_secs()),
        daemon_port: bound_http_port,
        autostart_enabled: query_autostart_enabled(app),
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
        db_path: rt.paths().db_path.display().to_string(),
        mesh_fingerprint: mesh.mesh_fingerprint(),
        mesh_port: mesh.mesh_port(),
        secret_backend: mesh.secret_backend(),
        hardware: rt.hardware_profile().clone(),
        supervisor,
        llama_server: rt.resolve_llama_binary(),
        paired_peers_count: fleet.paired_peers.len(),
        online_peers_count,
        elected_conductor: fleet.elected_conductor,
        goals_count: goals.len(),
        code_exec_enabled,
        workspaces_count,
        ready_for_review_count,
        active_delegations,
        android_runtime: current_android_runtime_dto(),
    })
}

#[tauri::command]
async fn get_foundation_status(
    app: AppHandle,
    state: State<'_, AppCoreState>,
) -> Result<FoundationStatusDto, String> {
    let _ = (&state.initial_mesh_fingerprint, &state.initial_secret_backend);
    build_foundation_status(&app, &state).await
}

#[tauri::command]
async fn set_autostart_enabled(enabled: bool, app: AppHandle) -> Result<bool, String> {
    #[cfg(desktop)]
    {
        let manager = app.autolaunch();
        if enabled {
            manager.enable().map_err(|e| e.to_string())?;
        } else {
            manager.disable().map_err(|e| e.to_string())?;
        }
        Ok(manager.is_enabled().unwrap_or(enabled))
    }
    #[cfg(not(desktop))]
    {
        let _ = (enabled, app);
        Ok(false)
    }
}

#[tauri::command]
async fn set_share_idle_compute(
    enabled: bool,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let res = state
        .embedded_runtime
        .set_share_enabled(enabled)
        .map_err(|e| e.to_string())?;
    if cfg!(target_os = "android") {
        let policy = state
            .embedded_runtime
            .node_config()
            .map(|c| c.idle_policy)
            .unwrap_or_else(|_| IdlePolicyConfig::default_for_platform(PlatformTarget::Android));
        let is_computing =
            state.embedded_runtime.idle_status().state == NodeLifecycleState::Computing;
        let _ = sync_kotlin_foreground_service(
            res,
            res,
            res && is_computing,
            policy.max_battery_temp_celsius,
            policy.screen_guard,
            "",
        );
    }
    let _ = state
        .embedded_runtime
        .ensure_idle_engine()
        .refresh_now()
        .await;
    if let Ok(mesh) = state.ensure_embedded_mesh().await {
        let _ = mesh.sync_peers_now().await;
    }
    Ok(res)
}

#[tauri::command]
async fn get_fleet_overview(
    state: State<'_, AppCoreState>,
) -> Result<FleetOverviewSnapshot, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.fleet_overview().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn sync_mesh_peers(
    state: State<'_, AppCoreState>,
) -> Result<FleetOverviewSnapshot, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    let _ = mesh.sync_peers_now().await;
    mesh.fleet_overview().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn generate_pairing_preview(
    state: State<'_, AppCoreState>,
) -> Result<PairingTicketWithQr, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.generate_pairing_ticket()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn join_mesh_peer(
    req: JoinMeshRequest,
    state: State<'_, AppCoreState>,
) -> Result<PairedPeerStatusView, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.join_mesh(req).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn remove_paired_peer(
    node_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.remove_paired_peer(&node_id).map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_idle_share_preset(
    preset: IdleSharePreset,
    state: State<'_, AppCoreState>,
) -> Result<IdlePolicyConfig, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    let policy = mesh.set_share_preset(preset).map_err(|e| e.to_string())?;
    if cfg!(target_os = "android") {
        let is_computing =
            state.embedded_runtime.idle_status().state == NodeLifecycleState::Computing;
        let _ = sync_kotlin_foreground_service(
            policy.share_enabled,
            policy.share_enabled,
            policy.share_enabled && is_computing,
            policy.max_battery_temp_celsius,
            policy.screen_guard,
            "",
        );
    }
    let _ = state
        .embedded_runtime
        .ensure_idle_engine()
        .refresh_now()
        .await;
    let _ = mesh.sync_peers_now().await;
    Ok(policy)
}

#[tauri::command]
async fn update_idle_policy(
    mut policy: IdlePolicyConfig,
    state: State<'_, AppCoreState>,
) -> Result<IdleRuntimeStatus, String> {
    policy.idle_delay_secs = policy.idle_delay_secs.min(86_400);
    policy.min_battery_pct_when_unplugged = policy.min_battery_pct_when_unplugged.clamp(5, 100);
    policy.max_battery_temp_celsius = policy.max_battery_temp_celsius.clamp(25.0, 65.0);
    policy.max_silicon_temp_celsius = policy.max_silicon_temp_celsius.clamp(65.0, 100.0);
    policy.schedule_days.retain(|&d| d < 7);
    policy.schedule_days.sort_unstable();
    policy.schedule_days.dedup();

    let mesh = state.ensure_embedded_mesh().await?;
    let updated_policy = state
        .embedded_runtime
        .update_idle_policy(policy)
        .map_err(|e| e.to_string())?;
    if cfg!(target_os = "android") {
        let fgs = get_android_bridge_state();
        if fgs.service_running {
            let is_computing =
                state.embedded_runtime.idle_status().state == NodeLifecycleState::Computing;
            let _ = sync_kotlin_foreground_service(
                true,
                updated_policy.share_enabled,
                updated_policy.share_enabled && is_computing,
                updated_policy.max_battery_temp_celsius,
                updated_policy.screen_guard,
                "",
            );
        }
    }
    let status = state.embedded_runtime.ensure_idle_engine().refresh_now().await;
    let _ = mesh.sync_peers_now().await;
    Ok(status)
}

#[tauri::command]
async fn trigger_fast_yield(
    state: State<'_, AppCoreState>,
) -> Result<TriggerYieldResponse, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    let engine = state.embedded_runtime.ensure_idle_engine();
    let yielded = engine
        .trigger_immediate_yield(YieldReason::ManualPause)
        .await;
    let idle = engine.status();
    let _ = mesh.sync_peers_now().await;
    Ok(TriggerYieldResponse { yielded, idle })
}

#[tauri::command]
async fn add_static_mesh_peer(
    endpoint: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<String>, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.add_static_peer(&endpoint)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn remove_static_mesh_peer(
    endpoint: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<String>, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.remove_static_peer(&endpoint)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_models_inventory(
    state: State<'_, AppCoreState>,
) -> Result<ModelsInventorySnapshot, String> {
    let _ = state.ensure_embedded_mesh().await;
    state
        .embedded_runtime
        .models_inventory()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn start_catalog_model_download(
    model_id: String,
    state: State<'_, AppCoreState>,
) -> Result<DownloadProgress, String> {
    let _ = state.ensure_embedded_mesh().await;
    state
        .embedded_runtime
        .start_catalog_download(&model_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn start_custom_model_download(
    req: CustomModelDownloadRequest,
    state: State<'_, AppCoreState>,
) -> Result<DownloadProgress, String> {
    let _ = state.ensure_embedded_mesh().await;
    state
        .embedded_runtime
        .start_custom_download(req)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn cancel_model_download(
    model_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    Ok(state.embedded_runtime.cancel_download(&model_id))
}

#[tauri::command]
async fn import_local_gguf(
    path: String,
    display_name: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<InstalledModel, String> {
    state
        .embedded_runtime
        .import_local_gguf(PathBuf::from(path), display_name)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_installed_model(
    model_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    state
        .embedded_runtime
        .delete_installed_model(&model_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn load_local_model(
    model_id: String,
    context_length: Option<u32>,
    state: State<'_, AppCoreState>,
) -> Result<SupervisorStatus, String> {
    state
        .embedded_runtime
        .load_model(&model_id, context_length)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn unload_local_model(state: State<'_, AppCoreState>) -> Result<SupervisorStatus, String> {
    state
        .embedded_runtime
        .unload_model()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_chat_sessions(state: State<'_, AppCoreState>) -> Result<Vec<Goal>, String> {
    state
        .embedded_runtime
        .list_chat_sessions()
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn create_chat_session(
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
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_chat_session(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    match state.ensure_embedded_mesh().await {
        Ok(mesh) => mesh
            .delete_chat_session(parsed)
            .await
            .map_err(|e| e.to_string()),
        Err(_) => state
            .embedded_runtime
            .delete_chat_session(parsed)
            .map_err(|e| e.to_string()),
    }
}

#[tauri::command]
async fn list_chat_messages(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<AgentMessage>, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    state
        .embedded_runtime
        .list_chat_messages(parsed)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_active_chat_streams(
    app: AppHandle,
    state: State<'_, AppCoreState>,
) -> Result<Vec<ActiveChatStreamSnapshot>, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    state.attach_live_chat_bridge(&app, &mesh);
    Ok(mesh.list_active_chat_streams())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn send_chat_message(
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
        },
        Some(&state.embedded_mcp),
        None,
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_attachment_blob(
    sha256: String,
    state: State<'_, AppCoreState>,
) -> Result<Option<String>, String> {
    use base64::Engine as _;
    let mesh = state.ensure_embedded_mesh().await?;
    let bytes = mesh
        .get_attachment_blob(&sha256)
        .await
        .map_err(|e| e.to_string())?;
    Ok(bytes.map(|b| base64::engine::general_purpose::STANDARD.encode(b)))
}

#[tauri::command]
async fn abort_chat_generation(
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

#[tauri::command]
async fn set_code_exec_enabled(
    enabled: bool,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.set_code_exec_enabled(enabled)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_workspaces(
    state: State<'_, AppCoreState>,
) -> Result<Vec<RegisteredWorkspace>, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.list_workspaces().map_err(|e| e.to_string())
}

#[tauri::command]
async fn register_workspace(
    path: String,
    name: Option<String>,
    test_command: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<RegisteredWorkspace, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.register_workspace(&path, name, test_command)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn clone_project_repository(
    repo_url: String,
    destination_parent: Option<String>,
    name: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<RegisteredWorkspace, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.clone_repository_workspace(&repo_url, destination_parent, name)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn pick_project_folder() -> Result<Option<String>, String> {
    #[cfg(target_os = "android")]
    {
        return Err(
            "Only orchestrating devices (desktops and laptops) can select local folders to create projects.".to_string(),
        );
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
async fn remove_workspace(
    workspace_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let parsed =
        Uuid::parse_str(&workspace_id).map_err(|e| format!("invalid workspace UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.remove_workspace(parsed)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_coding_goals(state: State<'_, AppCoreState>) -> Result<Vec<Goal>, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.list_coding_goals().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn submit_coding_goal(
    req: SubmitCodingGoalRequest,
    state: State<'_, AppCoreState>,
) -> Result<GoalDetailBundle, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.submit_coding_goal(req)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn run_queued_coding_goals(state: State<'_, AppCoreState>) -> Result<usize, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.start_queued_coding_goals()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_coding_goal_detail(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<GoalDetailBundle, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.get_coding_goal_detail(parsed)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn approve_and_merge_goal(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<GoalDetailBundle, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.approve_and_merge_goal(parsed)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn request_goal_revision(
    goal_id: String,
    revision_prompt: String,
    test_command_override: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<GoalDetailBundle, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.request_goal_revision(RequestGoalRevision {
        goal_id: parsed,
        revision_prompt,
        test_command_override,
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn discard_coding_goal(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<GoalDetailBundle, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.discard_coding_goal(parsed)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_coding_goal(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    match state.ensure_embedded_mesh().await {
        Ok(mesh) => {
            let _ = mesh.discard_coding_goal(parsed).await;
            mesh.delete_chat_session(parsed)
                .await
                .map_err(|e| e.to_string())
        }
        Err(_) => state
            .embedded_runtime
            .delete_chat_session(parsed)
            .map_err(|e| e.to_string()),
    }
}

#[tauri::command]
async fn get_android_service_state() -> Result<AndroidForegroundServiceState, String> {
    Ok(get_android_bridge_state())
}

#[tauri::command]
async fn set_android_foreground_service_enabled(
    enabled: bool,
    state: State<'_, AppCoreState>,
) -> Result<AndroidForegroundServiceState, String> {
    let cfg = state
        .embedded_runtime
        .node_config()
        .map_err(|e| e.to_string())?;
    let is_computing =
        state.embedded_runtime.idle_status().state == NodeLifecycleState::Computing;
    Ok(sync_kotlin_foreground_service(
        enabled,
        cfg.idle_policy.share_enabled,
        enabled && cfg.idle_policy.share_enabled && is_computing,
        cfg.idle_policy.max_battery_temp_celsius,
        cfg.idle_policy.screen_guard,
        "",
    ))
}

#[tauri::command]
async fn request_android_battery_exemption() -> Result<bool, String> {
    Ok(launch_android_battery_exemption_prompt())
}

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
                .map_err(|e| e.to_string())?
                .map(|w| PathBuf::from(w.root_path))
        }
        _ => None,
    };
    Ok(SkillCatalog::discover(Some(&gdir), ws_root.as_deref()))
}

#[tauri::command]
async fn list_skills(
    workspace_id: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<Vec<SkillSummary>, String> {
    let catalog = discover_embedded_catalog(&state, workspace_id.as_deref())?;
    Ok(catalog.list_summaries())
}

#[tauri::command]
async fn get_skill(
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
async fn save_custom_skill(
    name: String,
    content: String,
    state: State<'_, AppCoreState>,
) -> Result<SkillDocument, String> {
    let dir = default_global_skills_dir(&state.embedded_runtime.paths().data_dir);
    save_custom_skill_on_disk(&dir, &name, &content).map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_custom_skill(
    name: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let dir = default_global_skills_dir(&state.embedded_runtime.paths().data_dir);
    delete_custom_skill_on_disk(&dir, &name).map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_agent_tools(state: State<'_, AppCoreState>) -> Result<Vec<ToolDefinition>, String> {
    let mut reg = ToolRegistry::with_builtins();
    state.embedded_mcp.sync_into_registry(&mut reg);
    Ok(reg.list_all())
}

#[tauri::command]
async fn list_mcp_servers(state: State<'_, AppCoreState>) -> Result<Vec<McpServerView>, String> {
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
async fn upsert_mcp_server(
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
    let transport_json = serde_json::to_string(&transport).map_err(|e| e.to_string())?;
    state
        .embedded_runtime
        .store()
        .upsert_mcp_server(&trimmed, &transport_json, enabled)
        .map_err(|e| e.to_string())?;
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
        .map_err(|e| e.to_string())?;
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
async fn delete_mcp_server(name: String, state: State<'_, AppCoreState>) -> Result<bool, String> {
    let _ = state.embedded_mcp.remove_config(&name);
    if let Some(ref mesh) = *state.embedded_mesh.lock().await {
        let _ = mesh.mcp_manager().remove_config(&name);
    }
    state
        .embedded_runtime
        .store()
        .delete_mcp_server(&name)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn refresh_mcp_server(
    name: String,
    state: State<'_, AppCoreState>,
) -> Result<McpServerStatus, String> {
    let status = state
        .embedded_mcp
        .refresh_server(&name)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(ref mesh) = *state.embedded_mesh.lock().await {
        let _ = mesh.mcp_manager().refresh_server(&name).await;
    }
    Ok(status)
}

#[tauri::command]
async fn list_goal_tool_invocations(
    goal_id: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<ToolInvocationRecord>, String> {
    let parsed = Uuid::parse_str(&goal_id).map_err(|e| format!("invalid goal UUID: {e}"))?;
    state
        .embedded_runtime
        .store()
        .list_tool_invocations_for_goal(parsed)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_workspace_memories(
    workspace_id: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<WorkspaceMemory>, String> {
    let parsed =
        Uuid::parse_str(&workspace_id).map_err(|e| format!("invalid workspace UUID: {e}"))?;
    state
        .embedded_runtime
        .store()
        .list_workspace_memories(parsed, None)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_workspace_memory(
    workspace_id: String,
    memory_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let _wid = Uuid::parse_str(&workspace_id).map_err(|e| format!("invalid workspace UUID: {e}"))?;
    let mid = Uuid::parse_str(&memory_id).map_err(|e| format!("invalid memory UUID: {e}"))?;
    state
        .embedded_runtime
        .store()
        .delete_workspace_memory(mid)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_automations(
    app: AppHandle,
    state: State<'_, AppCoreState>,
) -> Result<Vec<AutomationView>, String> {
    let sched = state.ensure_embedded_scheduler().await?;
    state.attach_automation_bridge(&app, &sched);
    sched.list_automations().map_err(|e| e.to_string())
}

#[tauri::command]
async fn create_automation(
    app: AppHandle,
    req: UpsertAutomationRequest,
    state: State<'_, AppCoreState>,
) -> Result<AutomationView, String> {
    let sched = state.ensure_embedded_scheduler().await?;
    state.attach_automation_bridge(&app, &sched);
    sched.create_automation(req).map_err(|e| e.to_string())
}

#[tauri::command]
async fn update_automation(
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
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn toggle_automation(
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
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_automation(
    id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let parsed = Uuid::parse_str(&id).map_err(|e| format!("invalid automation UUID: {e}"))?;
    let sched = state.ensure_embedded_scheduler().await?;
    sched.delete_automation(parsed).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn run_automation_now(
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
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn cancel_automation_run(
    id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let parsed = Uuid::parse_str(&id).map_err(|e| format!("invalid automation UUID: {e}"))?;
    let sched = state.ensure_embedded_scheduler().await?;
    sched
        .cancel_automation_run(parsed)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_automation_runs(
    automation_id: Option<String>,
    limit: Option<usize>,
    state: State<'_, AppCoreState>,
) -> Result<Vec<AutomationRun>, String> {
    let parsed = match automation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(Uuid::parse_str(raw).map_err(|e| format!("invalid automation UUID: {e}"))?),
        None => None,
    };
    let sched = state.ensure_embedded_scheduler().await?;
    sched
        .list_runs(parsed, limit.unwrap_or(50))
        .map_err(|e| e.to_string())
}

fn bootstrap_core_state() -> Result<AppCoreState, String> {
    let paths = SymphonyPaths::discover().map_err(|e| e.to_string())?;
    paths.ensure_dirs().map_err(|e| e.to_string())?;

    let store = SymphonyStore::open(&paths.db_path).map_err(|e| e.to_string())?;
    let hw = profile_local_hardware();

    let host_label = std::env::var("SYMPHONY_NODE_NAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| hw.platform.display_label().to_string());

    let mut node_cfg =
        NodeConfig::load_or_init(&paths, host_label, hw.platform).map_err(|e| e.to_string())?;

    if let Some(dp) = std::env::var("SYMPHONY_DAEMON_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
    {
        node_cfg.daemon_port = dp;
    }
    if let Some(mp) = std::env::var("SYMPHONY_MESH_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
    {
        node_cfg.mesh_port = mp;
    }

    let creds = load_or_bootstrap_node_credentials(&paths, &node_cfg.node_id)
        .map_err(|e| e.to_string())?;
    let daemon_port = node_cfg.daemon_port;

    let embedded_runtime =
        LocalInferenceRuntime::new(paths, store, node_cfg).map_err(|e| e.to_string())?;
    attach_embedded_runtime_hook(embedded_runtime.clone());

    let embedded_mcp = McpClientManager::new();
    if let Ok(records) = embedded_runtime.store().list_mcp_servers() {
        for rec in records {
            if let Ok(transport) = serde_json::from_str::<McpTransport>(&rec.transport_json) {
                embedded_mcp.upsert_config(McpServerConfig {
                    name: rec.name,
                    transport,
                    enabled: rec.enabled,
                });
            }
        }
    }

    Ok(AppCoreState {
        embedded_runtime,
        embedded_mesh: AsyncMutex::new(None),
        embedded_scheduler: AsyncMutex::new(None),
        embedded_http: AsyncMutex::new(None),
        embedded_mcp,
        started_at: Instant::now(),
        initial_mesh_fingerprint: creds.identity.mesh_fingerprint,
        initial_secret_backend: creds.secret_backend.to_string(),
        daemon_port,
        is_quitting: AtomicBool::new(false),
        tray_available: AtomicBool::new(false),
        live_bridge_attached: AtomicBool::new(false),
        automation_bridge_attached: AtomicBool::new(false),
    })
}

#[cfg(desktop)]
fn setup_desktop_tray(app: &tauri::App) -> tauri::Result<()> {
    let show_item = MenuItem::with_id(app, "show", "Show Symphony", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit Symphony", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("symphony-tray")
        .menu(&menu)
        .tooltip("Symphony")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main_window(app),
            "quit" => {
                if let Some(state) = app.try_state::<AppCoreState>() {
                    state.is_quitting.store(true, Ordering::SeqCst);
                }
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });

    let tray_icon = tauri::include_image!("icons/tray-icon.png");
    #[cfg(target_os = "macos")]
    {
        builder = builder.icon_templated(tray_icon);
    }
    #[cfg(not(target_os = "macos"))]
    {
        builder = builder.icon(tray_icon);
    }

    builder.build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();

    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None,
        ))
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let (quitting, has_tray) = window
                    .app_handle()
                    .try_state::<AppCoreState>()
                    .map(|s| {
                        (
                            s.is_quitting.load(Ordering::SeqCst),
                            s.tray_available.load(Ordering::SeqCst),
                        )
                    })
                    .unwrap_or((false, false));
                if !quitting && has_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        });

    let app = builder
        .setup(|app| {
            if cfg!(target_os = "android") {
                if let Ok(app_data) = app.path().app_data_dir() {
                    set_platform_data_root(&app_data);
                }
            }
            let core_state = bootstrap_core_state()
                .map_err(|e| std::io::Error::other(format!("Symphony init error: {e}")))?;
            app.manage(core_state);

            #[cfg(desktop)]
            match setup_desktop_tray(app) {
                Ok(()) => {
                    if let Some(state) = app.try_state::<AppCoreState>() {
                        state.tray_available.store(true, Ordering::SeqCst);
                    }
                }
                Err(err) => {
                    eprintln!("[symphony-app] system tray unavailable, continuing without tray icon: {err}");
                }
            }

            // Always start the integrated in-process engine & loopback HTTP server on launch.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<AppCoreState>();
                if let Ok((mesh, _)) = state.ensure_integrated_daemon().await {
                    state.attach_live_chat_bridge(&handle, &mesh);
                    if let Ok(sched) = state.ensure_embedded_scheduler().await {
                        state.attach_automation_bridge(&handle, &sched);
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_foundation_status,
            set_autostart_enabled,
            set_share_idle_compute,
            get_fleet_overview,
            sync_mesh_peers,
            generate_pairing_preview,
            join_mesh_peer,
            remove_paired_peer,
            set_idle_share_preset,
            update_idle_policy,
            trigger_fast_yield,
            add_static_mesh_peer,
            remove_static_mesh_peer,
            get_models_inventory,
            start_catalog_model_download,
            start_custom_model_download,
            cancel_model_download,
            import_local_gguf,
            delete_installed_model,
            load_local_model,
            unload_local_model,
            list_chat_sessions,
            create_chat_session,
            delete_chat_session,
            list_chat_messages,
            list_active_chat_streams,
            send_chat_message,
            get_attachment_blob,
            abort_chat_generation,
            set_code_exec_enabled,
            list_workspaces,
            register_workspace,
            clone_project_repository,
            pick_project_folder,
            remove_workspace,
            list_coding_goals,
            submit_coding_goal,
            run_queued_coding_goals,
            get_coding_goal_detail,
            approve_and_merge_goal,
            request_goal_revision,
            discard_coding_goal,
            delete_coding_goal,
            get_android_service_state,
            set_android_foreground_service_enabled,
            request_android_battery_exemption,
            list_skills,
            get_skill,
            save_custom_skill,
            delete_custom_skill,
            list_agent_tools,
            list_mcp_servers,
            upsert_mcp_server,
            delete_mcp_server,
            refresh_mcp_server,
            list_goal_tool_invocations,
            list_workspace_memories,
            delete_workspace_memory,
            list_automations,
            create_automation,
            update_automation,
            toggle_automation,
            delete_automation,
            run_automation_now,
            cancel_automation_run,
            list_automation_runs,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Symphony Tauri application");

    app.run(|app_handle, event| match event {
        #[cfg(target_os = "macos")]
        RunEvent::Reopen {
            has_visible_windows: false,
            ..
        } => {
            show_main_window(app_handle);
        }
        RunEvent::ExitRequested { .. } => {
            if let Some(state) = app_handle.try_state::<AppCoreState>() {
                state.is_quitting.store(true, Ordering::SeqCst);
            }
        }
        RunEvent::Exit => {
            if let Some(state) = app_handle.try_state::<AppCoreState>() {
                state.is_quitting.store(true, Ordering::SeqCst);
                tauri::async_runtime::block_on(state.shutdown_all());
            }
        }
        _ => {}
    });
}
