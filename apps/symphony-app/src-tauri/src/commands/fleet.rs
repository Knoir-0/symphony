use symphony_core::domain::{IdlePolicyConfig, NodeLifecycleState, PeerSyncScope, YieldReason};
use symphony_daemon::http_api::TriggerYieldResponse;
use symphony_idle::{get_android_bridge_state, IdleRuntimeStatus};
use symphony_mesh::{
    FleetOverviewSnapshot, IdleSharePreset, JoinMeshRequest, PairedPeerStatusView,
    PairingTicketWithQr,
};
use tauri::State;

use crate::android_bridge::sync_kotlin_foreground_service;
use crate::commands::log_cmd_err;
use crate::AppCoreState;

#[tauri::command]
pub async fn get_fleet_overview(
    state: State<'_, AppCoreState>,
) -> Result<FleetOverviewSnapshot, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.fleet_overview()
        .await
        .map_err(|e| log_cmd_err("symphony_app::fleet", e))
}

#[tauri::command]
pub async fn sync_mesh_peers(
    state: State<'_, AppCoreState>,
) -> Result<FleetOverviewSnapshot, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    let _ = mesh.sync_peers_now().await;
    mesh.fleet_overview()
        .await
        .map_err(|e| log_cmd_err("symphony_app::fleet", e))
}

#[tauri::command]
pub async fn generate_pairing_preview(
    sync_scope: Option<PeerSyncScope>,
    state: State<'_, AppCoreState>,
) -> Result<PairingTicketWithQr, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.generate_pairing_ticket_with_scope(sync_scope.unwrap_or_default())
        .await
        .map_err(|e| log_cmd_err("symphony_app::fleet", e))
}

#[tauri::command]
pub async fn join_mesh_peer(
    req: JoinMeshRequest,
    state: State<'_, AppCoreState>,
) -> Result<PairedPeerStatusView, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.join_mesh(req)
        .await
        .map_err(|e| log_cmd_err("symphony_app::fleet", e))
}

#[tauri::command]
pub async fn set_mesh_peer_sync_scope(
    node_id: String,
    sync_scope: PeerSyncScope,
    state: State<'_, AppCoreState>,
) -> Result<PairedPeerStatusView, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.set_peer_sync_scope(&node_id, sync_scope)
        .await
        .map_err(|e| log_cmd_err("symphony_app::fleet", e))
}

#[tauri::command]
pub async fn remove_paired_peer(
    node_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.remove_paired_peer(&node_id)
        .map_err(|e| log_cmd_err("symphony_app::fleet", e))
}

#[tauri::command]
pub async fn set_idle_share_preset(
    preset: IdleSharePreset,
    state: State<'_, AppCoreState>,
) -> Result<IdlePolicyConfig, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    let policy = mesh
        .set_share_preset(preset)
        .map_err(|e| log_cmd_err("symphony_app::fleet", e))?;
    if cfg!(target_os = "android") {
        let fgs = get_android_bridge_state();
        let service_enabled = fgs.service_running || policy.share_enabled;
        let is_computing =
            state.embedded_runtime.idle_status().state == NodeLifecycleState::Computing;
        let _ = sync_kotlin_foreground_service(
            service_enabled,
            policy.share_enabled && is_computing,
            &policy,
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
pub async fn update_idle_policy(
    mut policy: IdlePolicyConfig,
    state: State<'_, AppCoreState>,
) -> Result<IdleRuntimeStatus, String> {
    policy.idle_delay_secs = policy.idle_delay_secs.min(86_400);
    policy.min_battery_pct_when_unplugged = policy.min_battery_pct_when_unplugged.clamp(5, 100);
    policy.max_battery_temp_celsius = policy.max_battery_temp_celsius.clamp(25.0, 65.0);
    policy.max_silicon_temp_celsius = policy.max_silicon_temp_celsius.clamp(65.0, 100.0);
    policy.max_gpu_temp_celsius = policy.max_gpu_temp_celsius.clamp(60.0, 95.0);
    policy.schedule_days.retain(|&d| d < 7);
    policy.schedule_days.sort_unstable();
    policy.schedule_days.dedup();

    let mesh = state.ensure_embedded_mesh().await?;
    let updated_policy = state
        .embedded_runtime
        .update_idle_policy(policy)
        .map_err(|e| log_cmd_err("symphony_app::fleet", e))?;
    if cfg!(target_os = "android") {
        let fgs = get_android_bridge_state();
        if fgs.service_running {
            let is_computing =
                state.embedded_runtime.idle_status().state == NodeLifecycleState::Computing;
            let _ = sync_kotlin_foreground_service(
                true,
                updated_policy.share_enabled && is_computing,
                &updated_policy,
                "",
            );
        }
    }
    let status = state
        .embedded_runtime
        .ensure_idle_engine()
        .refresh_now()
        .await;
    let _ = mesh.sync_peers_now().await;
    Ok(status)
}

#[tauri::command]
pub async fn trigger_fast_yield(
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
pub async fn add_static_mesh_peer(
    endpoint: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<String>, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.add_static_peer(&endpoint)
        .await
        .map_err(|e| log_cmd_err("symphony_app::fleet", e))
}

#[tauri::command]
pub async fn remove_static_mesh_peer(
    endpoint: String,
    state: State<'_, AppCoreState>,
) -> Result<Vec<String>, String> {
    let mesh = state.ensure_embedded_mesh().await?;
    mesh.remove_static_peer(&endpoint)
        .map_err(|e| log_cmd_err("symphony_app::fleet", e))
}
