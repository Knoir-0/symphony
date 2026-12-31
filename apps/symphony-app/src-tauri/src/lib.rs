pub mod android_bridge;
mod commands;
pub mod events;
pub mod notifications;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use symphony_core::config::{set_platform_data_root, NodeConfig, SymphonyPaths};
use symphony_core::error_log::{
    attach_global_error_log_file, record_error_log, subscribe_global_error_log, ErrorLogLevel,
};
use symphony_core::protocol::MDNS_SERVICE_TYPE;
use symphony_core::SymphonyStore;
use symphony_daemon::error_log_layer::init_tracing_with_error_log;
use symphony_daemon::http_api::{DaemonHttpState, EmbeddedDaemonServer};
use symphony_daemon::load_or_bootstrap_node_credentials;
use symphony_daemon::scheduler::AutomationScheduler;
use symphony_inference::{profile_local_hardware, LocalInferenceRuntime};
use symphony_mesh::{MeshEndpointConfig, MeshManager};
use symphony_skills::{McpClientManager, McpServerConfig, McpTransport};
#[cfg(desktop)]
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    WindowEvent,
};
use tauri::{AppHandle, Emitter, Manager, RunEvent};
#[cfg(desktop)]
use tauri_plugin_autostart::MacosLauncher;
use tokio::sync::Mutex as AsyncMutex;

use crate::android_bridge::attach_embedded_runtime_hook;
pub use crate::commands::system::FoundationStatusDto;
use crate::events::emit_mesh_live_chat_event;
pub use crate::events::{
    ChatDeltaEventPayload, ChatStateEventPayload, ChatTitleUpdatedEventPayload,
    ChatToolEventPayload, PermissionsUpdatedPayload, RuntimeConnectionMode,
    WorkspaceMemoriesUpdatedPayload, AUTOMATION_UPDATED_EVENT, CHAT_DELTA_EVENT, CHAT_STATE_EVENT,
    CHAT_TITLE_UPDATED_EVENT, CHAT_TOOL_EVENT, ERROR_LOG_UPDATED_EVENT,
    NOTIFICATION_NAVIGATE_EVENT, PERMISSIONS_UPDATED_EVENT, WORKSPACE_MEMORIES_UPDATED_EVENT,
};
use crate::notifications::NotificationCoordinator;

pub(crate) struct AppCoreState {
    pub(crate) embedded_runtime: LocalInferenceRuntime,
    pub(crate) embedded_mesh: AsyncMutex<Option<MeshManager>>,
    pub(crate) embedded_scheduler: AsyncMutex<Option<AutomationScheduler>>,
    pub(crate) embedded_http: AsyncMutex<Option<EmbeddedDaemonServer>>,
    pub(crate) embedded_mcp: McpClientManager,
    pub(crate) started_at: Instant,
    pub(crate) initial_mesh_fingerprint: String,
    pub(crate) initial_secret_backend: String,
    pub(crate) daemon_port: u16,
    pub(crate) is_quitting: AtomicBool,
    pub(crate) tray_available: AtomicBool,
    pub(crate) live_bridge_attached: AtomicBool,
    pub(crate) automation_bridge_attached: AtomicBool,
    pub(crate) notifications: OnceLock<Arc<NotificationCoordinator>>,
}

impl AppCoreState {
    pub(crate) fn notifications(&self) -> Option<Arc<NotificationCoordinator>> {
        self.notifications.get().cloned()
    }

    pub(crate) fn attach_automation_bridge(
        &self,
        app: &AppHandle,
        scheduler: &AutomationScheduler,
    ) {
        if self
            .automation_bridge_attached
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let mut rx = scheduler.subscribe_events();
        let app_clone = app.clone();
        let notif_opt = self.notifications();
        tauri::async_runtime::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(evt) => {
                        if let Some(ref coord) = notif_opt {
                            coord.on_automation_event(&evt);
                        }
                        let _ = app_clone.emit(AUTOMATION_UPDATED_EVENT, evt);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    pub(crate) async fn ensure_embedded_scheduler(&self) -> Result<AutomationScheduler, String> {
        let mesh = self.ensure_embedded_mesh().await?;
        let mut guard = self.embedded_scheduler.lock().await;
        if let Some(ref existing) = *guard {
            return Ok(existing.clone());
        }
        let scheduler = AutomationScheduler::start(self.embedded_runtime.clone(), mesh);
        *guard = Some(scheduler.clone());
        Ok(scheduler)
    }

    pub(crate) fn attach_live_chat_bridge(&self, app: &AppHandle, mesh: &MeshManager) {
        if self
            .live_bridge_attached
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let mut rx = mesh.subscribe_live_chat_events();
        let app_clone = app.clone();
        let chat_notif_opt = self.notifications();
        tauri::async_runtime::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(evt) => {
                        if let Some(ref coord) = chat_notif_opt {
                            coord.on_live_chat_event(&evt);
                        }
                        emit_mesh_live_chat_event(&app_clone, evt);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        let mut dismiss_rx = mesh.subscribe_notification_dismiss_events();
        let dismiss_notif_opt = self.notifications();
        tauri::async_runtime::spawn(async move {
            loop {
                match dismiss_rx.recv().await {
                    Ok(keys) => {
                        if let Some(ref coord) = dismiss_notif_opt {
                            coord.on_remote_dismiss(keys);
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        let mut mem_rx = mesh.subscribe_workspace_memory_events();
        let mem_app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                match mem_rx.recv().await {
                    Ok(workspace_id) => {
                        let _ = mem_app_clone.emit(
                            WORKSPACE_MEMORIES_UPDATED_EVENT,
                            WorkspaceMemoriesUpdatedPayload {
                                workspace_id: workspace_id.to_string(),
                            },
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        let mut perm_rx = mesh.subscribe_permission_events();
        let perm_app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                match perm_rx.recv().await {
                    Ok(workspace_id) => {
                        let _ = perm_app_clone.emit(
                            PERMISSIONS_UPDATED_EVENT,
                            PermissionsUpdatedPayload {
                                workspace_id: workspace_id.map(|id| id.to_string()),
                            },
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }
    pub(crate) async fn ensure_integrated_daemon(&self) -> Result<(MeshManager, u16), String> {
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

    pub(crate) async fn shutdown_all(&self) {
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

    pub(crate) async fn ensure_embedded_mesh(&self) -> Result<MeshManager, String> {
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

        crate::android_bridge::attach_embedded_mesh_hook(mgr.clone());
        *guard = Some(mgr.clone());
        Ok(mgr)
    }
}

#[cfg(desktop)]
pub(crate) fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn bootstrap_core_state() -> Result<AppCoreState, String> {
    let paths = SymphonyPaths::discover().map_err(|e| e.to_string())?;
    paths.ensure_dirs().map_err(|e| e.to_string())?;
    attach_global_error_log_file(paths.logs_dir.join("error-log.jsonl"));

    let store = SymphonyStore::open(&paths.db_path).map_err(|e| e.to_string())?;
    let hw = profile_local_hardware();

    let host_label = std::env::var("SYMPHONY_NODE_NAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| symphony_core::config::detect_system_display_name(hw.platform));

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

    let creds =
        load_or_bootstrap_node_credentials(&paths, &node_cfg.node_id).map_err(|e| e.to_string())?;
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
        notifications: OnceLock::new(),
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
    init_tracing_with_error_log("warn,symphony=info");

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

            let coordinator = NotificationCoordinator::start(app.handle().clone());
            if let Some(state) = app.try_state::<AppCoreState>() {
                let _ = state.notifications.set(Arc::clone(&coordinator));
                let mut dl_rx = state.embedded_runtime.downloader().subscribe_outcomes();
                let dl_coord = Arc::clone(&coordinator);
                tauri::async_runtime::spawn(async move {
                    loop {
                        match dl_rx.recv().await {
                            Ok(evt) => dl_coord.on_model_download_outcome(&evt),
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                });
            }

            let error_log_handle = app.handle().clone();
            subscribe_global_error_log(move || {
                let _ = error_log_handle.emit(ERROR_LOG_UPDATED_EVENT, ());
            });

            #[cfg(desktop)]
            match setup_desktop_tray(app) {
                Ok(()) => {
                    if let Some(state) = app.try_state::<AppCoreState>() {
                        state.tray_available.store(true, Ordering::SeqCst);
                    }
                }
                Err(err) => {
                    record_error_log(
                        ErrorLogLevel::Warn,
                        "symphony_app::tray",
                        "System tray unavailable; continuing without tray icon",
                        Some(err.to_string()),
                    );
                    eprintln!("[symphony-app] system tray unavailable, continuing without tray icon: {err}");
                }
            }

            // Always start the integrated in-process engine & loopback HTTP server on launch.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<AppCoreState>();
                match state.ensure_integrated_daemon().await {
                    Ok((mesh, _)) => {
                        state.attach_live_chat_bridge(&handle, &mesh);
                        match state.ensure_embedded_scheduler().await {
                            Ok(sched) => {
                                state.attach_automation_bridge(&handle, &sched);
                            }
                            Err(err) => {
                                record_error_log(
                                    ErrorLogLevel::Error,
                                    "symphony_app::scheduler",
                                    "Failed starting embedded automation scheduler",
                                    Some(err),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        record_error_log(
                            ErrorLogLevel::Error,
                            "symphony_app::daemon",
                            "Failed starting integrated daemon",
                            Some(err),
                        );
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::system::get_foundation_status,
            commands::system::set_autostart_enabled,
            commands::system::set_share_idle_compute,
            commands::system::set_display_name,
            commands::system::detect_display_name,
            commands::system::get_storage_breakdown,
            commands::system::get_web_search_config,
            commands::system::update_web_search_config,
            commands::notifications::get_notification_settings,
            commands::notifications::update_notification_settings,
            commands::notifications::get_notification_permission_state,
            commands::notifications::request_notification_permission,
            commands::notifications::open_os_notification_settings,
            commands::notifications::send_test_notification,
            commands::notifications::consume_pending_notification_navigation,
            commands::fleet::get_fleet_overview,
            commands::fleet::sync_mesh_peers,
            commands::fleet::generate_pairing_preview,
            commands::fleet::join_mesh_peer,
            commands::fleet::set_mesh_peer_sync_scope,
            commands::fleet::remove_paired_peer,
            commands::fleet::set_idle_share_preset,
            commands::fleet::update_idle_policy,
            commands::fleet::trigger_fast_yield,
            commands::fleet::add_static_mesh_peer,
            commands::fleet::remove_static_mesh_peer,
            commands::models::get_models_inventory,
            commands::models::start_catalog_model_download,
            commands::models::start_custom_model_download,
            commands::models::start_custom_catalog_download,
            commands::models::delete_custom_catalog_entry,
            commands::models::cancel_model_download,
            commands::models::import_local_gguf,
            commands::models::pick_local_model_file,
            commands::models::delete_installed_model,
            commands::models::load_local_model,
            commands::models::unload_local_model,
            commands::models::update_inference_settings,
            commands::models::set_model_context_override,
            commands::models::update_engine_config,
            commands::models::set_model_inference_override,
            commands::providers::list_external_providers,
            commands::providers::upsert_external_provider,
            commands::providers::delete_external_provider,
            commands::providers::toggle_external_provider,
            commands::providers::test_external_provider,
            commands::providers::test_external_provider_draft,
            commands::providers::get_external_provider_policy,
            commands::providers::set_external_provider_policy,
            commands::chat::list_chat_sessions,
            commands::chat::create_chat_session,
            commands::chat::delete_chat_session,
            commands::chat::mark_chat_read,
            commands::chat::mark_all_chats_read,
            commands::chat::list_chat_messages,
            commands::chat::list_active_chat_streams,
            commands::chat::send_chat_message,
            commands::chat::get_attachment_blob,
            commands::chat::abort_chat_generation,
            commands::goals::set_code_exec_enabled,
            commands::goals::list_workspaces,
            commands::goals::register_workspace,
            commands::goals::pick_project_folder,
            commands::goals::remove_workspace,
            commands::goals::list_goal_questions,
            commands::goals::list_pending_question_goal_ids,
            commands::goals::answer_goal_questions,
            commands::goals::dismiss_goal_questions,
            commands::goals::list_permission_rules,
            commands::goals::upsert_permission_rule,
            commands::goals::delete_permission_rule,
            commands::goals::list_permission_approvals,
            commands::goals::list_goal_subagents,
            commands::goals::cancel_subagent,
            commands::goals::list_pending_approval_goal_ids,
            commands::goals::resolve_permission_approval,
            commands::goals::get_trust_profile,
            commands::goals::set_trust_profile,
            commands::system::get_android_service_state,
            commands::system::set_android_foreground_service_enabled,
            commands::system::request_android_battery_exemption,
            commands::system::list_error_logs,
            commands::system::record_error_log,
            commands::system::clear_error_logs,
            commands::system::open_devtools,
            commands::system::open_external_url,
            commands::skills::list_skills,
            commands::skills::get_skill,
            commands::skills::save_custom_skill,
            commands::skills::delete_custom_skill,
            commands::skills::set_skill_enabled,
            commands::skills::list_agent_tools,
            commands::skills::set_tool_enabled,
            commands::skills::list_custom_tools,
            commands::skills::get_custom_tool,
            commands::skills::save_custom_tool,
            commands::skills::delete_custom_tool,
            commands::skills::test_custom_tool,
            commands::skills::list_mcp_servers,
            commands::skills::upsert_mcp_server,
            commands::skills::delete_mcp_server,
            commands::skills::refresh_mcp_server,
            commands::skills::list_goal_tool_invocations,
            commands::skills::list_workspace_memories,
            commands::skills::upsert_workspace_memory,
            commands::skills::delete_workspace_memory,
            commands::skills::clear_workspace_memories,
            commands::automations::list_automations,
            commands::automations::create_automation,
            commands::automations::update_automation,
            commands::automations::toggle_automation,
            commands::automations::delete_automation,
            commands::automations::run_automation_now,
            commands::automations::cancel_automation_run,
            commands::automations::list_automation_runs,
            commands::checkpoints::list_change_checkpoints,
            commands::checkpoints::get_checkpoint_file_diff,
            commands::checkpoints::undo_change_checkpoint,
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
