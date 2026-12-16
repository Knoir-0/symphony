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

#[tauri::command]
pub async fn upsert_external_provider(
    request: UpsertExternalProviderRequest,
    state: State<'_, AppCoreState>,
) -> Result<ExternalProviderConfig, String> {
    state
        .embedded_runtime
        .upsert_external_provider(request)
        .map_err(|e| log_cmd_err("symphony_app::providers", e))
}

#[tauri::command]
pub async fn delete_external_provider(
    provider_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    state
        .embedded_runtime
        .delete_external_provider(&provider_id)
        .map_err(|e| log_cmd_err("symphony_app::providers", e))
}

#[tauri::command]
pub async fn toggle_external_provider(
    provider_id: String,
    enabled: bool,
    state: State<'_, AppCoreState>,
) -> Result<Option<ExternalProviderConfig>, String> {
    state
        .embedded_runtime
        .set_external_provider_enabled(&provider_id, enabled)
        .map_err(|e| log_cmd_err("symphony_app::providers", e))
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
    state
        .embedded_runtime
        .set_external_provider_policy(policy)
        .map_err(|e| log_cmd_err("symphony_app::providers", e))
}
