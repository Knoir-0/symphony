use std::path::Path;

use serde::Serialize;
use symphony_core::config::{
    detect_system_display_name, sanitize_display_name, WebSearchConfig, WebSearchConfigStatus,
    WebSearchConfigUpdate,
};
use symphony_core::domain::{
    CpuArch, IdlePolicyConfig, NodeLifecycleState, OsFamily, PlatformTarget,
};
use symphony_core::error_log::{
    clear_error_logs as clear_global_error_logs, list_error_logs as list_global_error_logs,
    record_error_log as record_global_error_log, ErrorLogEntry, ErrorLogLevel,
};
use symphony_idle::{get_android_bridge_state, AndroidForegroundServiceState, IdleRuntimeStatus};
use symphony_inference::{HardwareProfile, ResolvedLlamaBinary, SupervisorStatus};
use symphony_mesh::{ElectedConductorView, IdleSharePreset};
use symphony_orchestrator::ActiveDelegationView;
use tauri::{AppHandle, State};
#[cfg(desktop)]
use tauri_plugin_autostart::ManagerExt as AutostartManagerExt;

use crate::android_bridge::{
    launch_android_battery_exemption_prompt, sync_kotlin_foreground_service,
    update_android_notification_runtime_cache,
};
use crate::commands::log_cmd_err;
use crate::events::RuntimeConnectionMode;
use crate::AppCoreState;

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

async fn build_foundation_status(
    app: &AppHandle,
    state: &AppCoreState,
) -> Result<FoundationStatusDto, String> {
    let (mesh, bound_http_port) = state.ensure_integrated_daemon().await?;
    state.attach_live_chat_bridge(app, &mesh);
    let fleet = mesh
        .fleet_overview()
        .await
        .map_err(|e| log_cmd_err("symphony_app::system", e))?;
    let rt = &state.embedded_runtime;
    let cfg = rt
        .node_config()
        .map_err(|e| log_cmd_err("symphony_app::system", e))?;
    let journal_mode = rt
        .store()
        .journal_mode()
        .map_err(|e| log_cmd_err("symphony_app::system", e))?;
    let goals = rt
        .store()
        .list_goals()
        .map_err(|e| log_cmd_err("symphony_app::system", e))?;
    let supervisor = rt.supervisor().status().await;
    let online_peers_count = fleet.paired_peers.iter().filter(|p| p.online).count();
    let loaded_model_name = supervisor
        .loaded_model_name
        .clone()
        .or_else(|| supervisor.loaded_model_id.clone());
    update_android_notification_runtime_cache(online_peers_count, loaded_model_name);
    let workspaces_count = mesh.list_workspaces().map(|w| w.len()).unwrap_or(0);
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
        active_delegations,
        android_runtime: current_android_runtime_dto(),
    })
}

#[tauri::command]
pub async fn get_foundation_status(
    app: AppHandle,
    state: State<'_, AppCoreState>,
) -> Result<FoundationStatusDto, String> {
    let _ = (
        &state.initial_mesh_fingerprint,
        &state.initial_secret_backend,
    );
    build_foundation_status(&app, &state).await
}

#[tauri::command]
pub async fn set_autostart_enabled(enabled: bool, app: AppHandle) -> Result<bool, String> {
    #[cfg(desktop)]
    {
        let manager = app.autolaunch();
        if enabled {
            manager
                .enable()
                .map_err(|e| log_cmd_err("symphony_app::system", e))?;
        } else {
            manager
                .disable()
                .map_err(|e| log_cmd_err("symphony_app::system", e))?;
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
pub async fn set_share_idle_compute(
    enabled: bool,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let res = state
        .embedded_runtime
        .set_share_enabled(enabled)
        .map_err(|e| log_cmd_err("symphony_app::system", e))?;
    if cfg!(target_os = "android") {
        let fgs = get_android_bridge_state();
        let service_enabled = fgs.service_running || res;
        let mut policy = state
            .embedded_runtime
            .node_config()
            .map(|c| c.idle_policy)
            .unwrap_or_else(|_| IdlePolicyConfig::default_for_platform(PlatformTarget::Android));
        policy.share_enabled = res;
        let is_computing =
            state.embedded_runtime.idle_status().state == NodeLifecycleState::Computing;
        let _ = sync_kotlin_foreground_service(service_enabled, res && is_computing, &policy, "");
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
pub async fn get_android_service_state() -> Result<AndroidForegroundServiceState, String> {
    Ok(get_android_bridge_state())
}

#[tauri::command]
pub async fn set_android_foreground_service_enabled(
    enabled: bool,
    state: State<'_, AppCoreState>,
) -> Result<AndroidForegroundServiceState, String> {
    let cfg = state
        .embedded_runtime
        .node_config()
        .map_err(|e| log_cmd_err("symphony_app::system", e))?;
    let is_computing = state.embedded_runtime.idle_status().state == NodeLifecycleState::Computing;
    Ok(sync_kotlin_foreground_service(
        enabled,
        enabled && cfg.idle_policy.share_enabled && is_computing,
        &cfg.idle_policy,
        "",
    ))
}

#[tauri::command]
pub async fn request_android_battery_exemption() -> Result<bool, String> {
    Ok(launch_android_battery_exemption_prompt())
}

#[tauri::command]
pub async fn list_error_logs() -> Result<Vec<ErrorLogEntry>, String> {
    Ok(list_global_error_logs())
}

#[tauri::command]
pub async fn record_error_log(
    level: Option<ErrorLogLevel>,
    source: String,
    message: String,
    details: Option<String>,
) -> Result<ErrorLogEntry, String> {
    Ok(record_global_error_log(
        level.unwrap_or(ErrorLogLevel::Error),
        source,
        message,
        details,
    ))
}

#[tauri::command]
pub async fn clear_error_logs() -> Result<bool, String> {
    clear_global_error_logs();
    Ok(true)
}

#[derive(Debug, Serialize)]
pub struct StorageCategoryDto {
    pub id: String,
    pub label: String,
    pub path: String,
    pub bytes: u64,
    pub file_count: u64,
}

#[derive(Debug, Serialize)]
pub struct StorageBreakdownDto {
    pub total_bytes: u64,
    pub data_dir: String,
    pub config_dir: String,
    pub db_path: String,
    pub sqlite_journal_mode: String,
    pub categories: Vec<StorageCategoryDto>,
}

fn dir_usage_stats(root: &Path) -> (u64, u64) {
    if !root.exists() {
        return (0, 0);
    }
    if root.is_file() {
        let size = root.metadata().map(|m| m.len()).unwrap_or(0);
        return (size, 1);
    }
    let mut total_bytes: u64 = 0;
    let mut file_count: u64 = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
                file_count = file_count.saturating_add(1);
            } else if meta.is_dir() && !meta.file_type().is_symlink() {
                stack.push(entry.path());
            }
        }
    }
    (total_bytes, file_count)
}

fn sqlite_db_usage_stats(db_path: &Path) -> (u64, u64) {
    let mut total_bytes: u64 = 0;
    let mut file_count: u64 = 0;
    let db_str = db_path.to_string_lossy();
    let candidates = [
        db_path.to_path_buf(),
        Path::new(&format!("{db_str}-wal")).to_path_buf(),
        Path::new(&format!("{db_str}-shm")).to_path_buf(),
    ];
    for candidate in candidates {
        if let Ok(meta) = std::fs::metadata(&candidate) {
            if meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
                file_count = file_count.saturating_add(1);
            }
        }
    }
    (total_bytes, file_count)
}

#[tauri::command]
pub async fn set_display_name(
    display_name: String,
    state: State<'_, AppCoreState>,
) -> Result<String, String> {
    let sanitized = sanitize_display_name(&display_name)
        .ok_or_else(|| "Device display name cannot be empty".to_string())?;
    let updated = state
        .embedded_runtime
        .update_node_config(|cfg| {
            cfg.display_name = sanitized.clone();
        })
        .map_err(|e| log_cmd_err("symphony_app::system", e))?;
    if let Ok(mesh) = state.ensure_embedded_mesh().await {
        let _ = mesh.sync_peers_now().await;
    }
    Ok(updated.display_name)
}

#[tauri::command]
pub async fn detect_display_name(state: State<'_, AppCoreState>) -> Result<String, String> {
    let platform = state
        .embedded_runtime
        .node_config()
        .map(|c| c.platform)
        .unwrap_or_else(|_| state.embedded_runtime.hardware_profile().platform);
    let detected = tokio::task::spawn_blocking(move || detect_system_display_name(platform))
        .await
        .map_err(|e| log_cmd_err("symphony_app::system", e))?;
    Ok(detected)
}

#[tauri::command]
pub async fn get_web_search_config(
    state: State<'_, AppCoreState>,
) -> Result<WebSearchConfigStatus, String> {
    let paths = state.embedded_runtime.paths().clone();
    tokio::task::spawn_blocking(move || WebSearchConfig::load(&paths).to_status())
        .await
        .map_err(|e| log_cmd_err("symphony_app::system", e))
}

#[tauri::command]
pub async fn update_web_search_config(
    state: State<'_, AppCoreState>,
    update: WebSearchConfigUpdate,
) -> Result<WebSearchConfigStatus, String> {
    if let Some(ref raw_url) = update.searxng_url {
        let trimmed = raw_url.trim();
        if !trimmed.is_empty()
            && !trimmed.starts_with("http://")
            && !trimmed.starts_with("https://")
        {
            return Err(log_cmd_err(
                "symphony_app::system",
                "SearXNG URL must start with http:// or https://",
            ));
        }
    }
    let paths = state.embedded_runtime.paths().clone();
    tokio::task::spawn_blocking(move || {
        let mut cfg = WebSearchConfig::load(&paths);
        cfg.apply_update(update);
        cfg.save(&paths).map_err(|e| e.to_string())?;
        Ok::<_, String>(cfg.to_status())
    })
    .await
    .map_err(|e| log_cmd_err("symphony_app::system", e))?
    .map_err(|e| log_cmd_err("symphony_app::system", e))
}

#[tauri::command]
pub async fn get_storage_breakdown(
    state: State<'_, AppCoreState>,
) -> Result<StorageBreakdownDto, String> {
    let paths = state.embedded_runtime.paths().clone();
    let sqlite_journal_mode = state
        .embedded_runtime
        .store()
        .journal_mode()
        .unwrap_or_else(|_| "WAL".to_string());

    tokio::task::spawn_blocking(move || {
        let (models_bytes, models_files) = dir_usage_stats(&paths.models_dir);
        let (bin_bytes, bin_files) = dir_usage_stats(&paths.bin_dir);
        let (attach_bytes, attach_files) = dir_usage_stats(&paths.attachments_dir);
        let (db_bytes, db_files) = sqlite_db_usage_stats(&paths.db_path);
        let (logs_bytes, logs_files) = dir_usage_stats(&paths.logs_dir);

        let categories = vec![
            StorageCategoryDto {
                id: "models".to_string(),
                label: "Models".to_string(),
                path: paths.models_dir.display().to_string(),
                bytes: models_bytes,
                file_count: models_files,
            },
            StorageCategoryDto {
                id: "bin".to_string(),
                label: "Managed Binaries".to_string(),
                path: paths.bin_dir.display().to_string(),
                bytes: bin_bytes,
                file_count: bin_files,
            },
            StorageCategoryDto {
                id: "attachments".to_string(),
                label: "Attachments".to_string(),
                path: paths.attachments_dir.display().to_string(),
                bytes: attach_bytes,
                file_count: attach_files,
            },
            StorageCategoryDto {
                id: "database".to_string(),
                label: "SQLite Database".to_string(),
                path: paths.db_path.display().to_string(),
                bytes: db_bytes,
                file_count: db_files,
            },
            StorageCategoryDto {
                id: "logs".to_string(),
                label: "Logs".to_string(),
                path: paths.logs_dir.display().to_string(),
                bytes: logs_bytes,
                file_count: logs_files,
            },
        ];

        let total_bytes = categories
            .iter()
            .fold(0u64, |acc, c| acc.saturating_add(c.bytes));

        StorageBreakdownDto {
            total_bytes,
            data_dir: paths.data_dir.display().to_string(),
            config_dir: paths.config_dir.display().to_string(),
            db_path: paths.db_path.display().to_string(),
            sqlite_journal_mode,
            categories,
        }
    })
    .await
    .map_err(|e| log_cmd_err("symphony_app::system", e))
}

#[tauri::command]
pub fn open_devtools(window: tauri::WebviewWindow) {
    #[cfg(all(desktop, debug_assertions))]
    {
        window.open_devtools();
    }
    #[cfg(not(all(desktop, debug_assertions)))]
    {
        let _ = window;
    }
}

fn validate_external_url(raw: &str) -> Result<&str, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("External URL cannot be empty.".to_string());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("External URL contains invalid whitespace or control characters.".to_string());
    }
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| "Only http:// and https:// URLs can be opened externally.".to_string())?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err("External URL must include a host.".to_string());
    }
    Ok(trimmed)
}

#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let validated =
        validate_external_url(&url).map_err(|e| log_cmd_err("symphony_app::system", e))?;

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(validated)
            .spawn()
            .map_err(|e| {
                log_cmd_err(
                    "symphony_app::system",
                    format!("failed to open external URL: {e}"),
                )
            })?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(validated)
            .spawn()
            .map_err(|e| {
                log_cmd_err(
                    "symphony_app::system",
                    format!("failed to open external URL via xdg-open: {e}"),
                )
            })?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", validated])
            .spawn()
            .map_err(|e| {
                log_cmd_err(
                    "symphony_app::system",
                    format!("failed to open external URL: {e}"),
                )
            })?;
        Ok(())
    }

    #[cfg(target_os = "android")]
    {
        crate::android_bridge::open_android_external_url(validated)
            .map_err(|e| log_cmd_err("symphony_app::system", e))
    }

    #[cfg(not(any(
        target_os = "macos",
        target_os = "linux",
        target_os = "windows",
        target_os = "android"
    )))]
    {
        let _ = validated;
        Err(log_cmd_err(
            "symphony_app::system",
            "Opening external URLs is not supported on this platform.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::validate_external_url;

    #[test]
    fn validate_external_url_accepts_http_and_https() {
        assert_eq!(
            validate_external_url("https://buymeacoffee.com/knoir.0").unwrap(),
            "https://buymeacoffee.com/knoir.0"
        );
        assert_eq!(
            validate_external_url("  http://example.com/path?a=1  ").unwrap(),
            "http://example.com/path?a=1"
        );
    }

    #[test]
    fn validate_external_url_rejects_unsafe_or_malformed_urls() {
        assert!(validate_external_url("").is_err());
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("file:///etc/passwd").is_err());
        assert!(validate_external_url("https://").is_err());
        assert!(validate_external_url("https:///no-host").is_err());
        assert!(validate_external_url("https://example.com/bad url").is_err());
    }
}
