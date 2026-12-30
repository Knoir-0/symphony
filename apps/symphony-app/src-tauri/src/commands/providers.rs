use serde::Serialize;
use symphony_core::domain::{
    ExternalProviderConfig, ExternalProviderPolicy, ExternalProviderProtocol,
    ExternalProviderTestResult, UpsertExternalProviderRequest,
};
use tauri::State;

use crate::commands::log_cmd_err;
use crate::AppCoreState;

#[derive(Debug, Serialize)]
pub struct TestExternalProviderResponse {
    pub result: ExternalProviderTestResult,
    pub provider: Option<ExternalProviderConfig>,
}

#[tauri::command]
pub async fn list_external_providers(
    state: State<'_, AppCoreState>,
) -> Result<Vec<ExternalProviderConfig>, String> {
    state
        .embedded_runtime
        .list_external_providers()
        .map_err(|e| log_cmd_err("symphony_app::providers", e))
}

async fn spawn_provider_mesh_sync(state: &AppCoreState) {
    if let Ok(mesh) = state.ensure_embedded_mesh().await {
        tokio::spawn(async move {
            let _ = mesh.sync_peers_now().await;
        });
    }
}

#[tauri::command]
pub async fn upsert_external_provider(
    request: UpsertExternalProviderRequest,
    state: State<'_, AppCoreState>,
) -> Result<ExternalProviderConfig, String> {
    let saved = state
        .embedded_runtime
        .upsert_external_provider(request)
        .map_err(|e| log_cmd_err("symphony_app::providers", e))?;
    spawn_provider_mesh_sync(&state).await;
    Ok(saved)
}

#[tauri::command]
pub async fn delete_external_provider(
    provider_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let deleted = state
        .embedded_runtime
        .delete_external_provider(&provider_id)
        .map_err(|e| log_cmd_err("symphony_app::providers", e))?;
    if deleted {
        spawn_provider_mesh_sync(&state).await;
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn toggle_external_provider(
    provider_id: String,
    enabled: bool,
    state: State<'_, AppCoreState>,
) -> Result<Option<ExternalProviderConfig>, String> {
    let updated = state
        .embedded_runtime
        .set_external_provider_enabled(&provider_id, enabled)
        .map_err(|e| log_cmd_err("symphony_app::providers", e))?;
    if updated.is_some() {
        spawn_provider_mesh_sync(&state).await;
    }
    Ok(updated)
}

#[tauri::command]
pub async fn test_external_provider(
    provider_id: String,
    state: State<'_, AppCoreState>,
) -> Result<TestExternalProviderResponse, String> {
    let (result, provider) = state
        .embedded_runtime
        .test_external_provider(&provider_id)
        .await
        .map_err(|e| log_cmd_err("symphony_app::providers", e))?;
    spawn_provider_mesh_sync(&state).await;
    Ok(TestExternalProviderResponse { result, provider })
}

#[tauri::command]
pub async fn test_external_provider_draft(
    protocol: ExternalProviderProtocol,
    base_url: String,
    api_key: Option<String>,
    existing_provider_id: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<ExternalProviderTestResult, String> {
    state
        .embedded_runtime
        .test_external_provider_draft(
            protocol,
            &base_url,
            api_key.as_deref(),
            existing_provider_id.as_deref(),
        )
        .await
        .map_err(|e| log_cmd_err("symphony_app::providers", e))
}

#[tauri::command]
pub async fn get_external_provider_policy(
    state: State<'_, AppCoreState>,
) -> Result<ExternalProviderPolicy, String> {
    state
        .embedded_runtime
        .get_external_provider_policy()
        .map_err(|e| log_cmd_err("symphony_app::providers", e))
}

#[tauri::command]
pub async fn set_external_provider_policy(
    policy: ExternalProviderPolicy,
    state: State<'_, AppCoreState>,
) -> Result<ExternalProviderPolicy, String> {
    let saved = state
        .embedded_runtime
        .set_external_provider_policy(policy)
        .map_err(|e| log_cmd_err("symphony_app::providers", e))?;
    spawn_provider_mesh_sync(&state).await;
    Ok(saved)
}
