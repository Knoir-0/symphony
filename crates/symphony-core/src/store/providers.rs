use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};

use super::{from_json_enum, to_json_enum, SymphonyStore};
use crate::domain::{
    ExternalProviderConfig, ExternalProviderModel, ExternalProviderPolicy,
    ExternalProviderProtocol, ExternalProviderRoutingMode, ExternalProviderStatus,
};
use crate::error::{Result, SymphonyError};

fn row_to_provider(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExternalProviderConfig> {
    let protocol_raw: String = row.get(3)?;
    let status_raw: String = row.get(8)?;
    let models_json: String = row.get(11)?;
    let created_raw: String = row.get(12)?;
    let updated_raw: String = row.get(13)?;

    let protocol: ExternalProviderProtocol = from_json_enum(&protocol_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            3,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                e.to_string(),
            )),
        )
    })?;
    let status: ExternalProviderStatus = from_json_enum(&status_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            8,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                e.to_string(),
            )),
        )
    })?;
    let models: Vec<ExternalProviderModel> = serde_json::from_str(&models_json).unwrap_or_default();
    let created_at = DateTime::parse_from_rfc3339(&created_raw)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let updated_at = DateTime::parse_from_rfc3339(&updated_raw)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());

    Ok(ExternalProviderConfig {
        id: row.get(0)?,
        name: row.get(1)?,
        preset: row.get(2)?,
        protocol,
        base_url: row.get(4)?,
        key_mask: row.get(5)?,
        has_api_key: row.get::<_, i64>(6)? != 0,
        enabled: row.get::<_, i64>(7)? != 0,
        status,
        last_error: row.get(9)?,
        latency_ms: row.get::<_, Option<i64>>(10)?.map(|v| v.max(0) as u64),
        models,
        created_at,
        updated_at,
    })
}

impl SymphonyStore {
    pub fn list_external_providers(&self) -> Result<Vec<ExternalProviderConfig>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, name, preset, protocol, base_url, key_mask, has_api_key,
                    enabled, status, last_error, latency_ms, models_json, created_at, updated_at
             FROM external_providers
             ORDER BY created_at ASC, name ASC",
        )?;
        let rows = stmt
            .query_map([], row_to_provider)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_external_provider(&self, id: &str) -> Result<Option<ExternalProviderConfig>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT id, name, preset, protocol, base_url, key_mask, has_api_key,
                        enabled, status, last_error, latency_ms, models_json, created_at, updated_at
                 FROM external_providers
                 WHERE id = ?1",
                params![id],
                row_to_provider,
            )
            .optional()?;
        Ok(row)
    }

    pub fn upsert_external_provider(&self, provider: &ExternalProviderConfig) -> Result<()> {
        if provider.id.trim().is_empty() {
            return Err(SymphonyError::Validation(
                "external provider id must not be empty".into(),
            ));
        }
        let guard = self.lock()?;
        let protocol_str = to_json_enum(provider.protocol)?;
        let status_str = to_json_enum(provider.status)?;
        let models_json = serde_json::to_string(&provider.models)?;
        guard.execute(
            "INSERT INTO external_providers (
                id, name, preset, protocol, base_url, key_mask, has_api_key,
                enabled, status, last_error, latency_ms, models_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                preset = excluded.preset,
                protocol = excluded.protocol,
                base_url = excluded.base_url,
                key_mask = excluded.key_mask,
                has_api_key = excluded.has_api_key,
                enabled = excluded.enabled,
                status = excluded.status,
                last_error = excluded.last_error,
                latency_ms = excluded.latency_ms,
                models_json = excluded.models_json,
                updated_at = excluded.updated_at",
            params![
                provider.id,
                provider.name,
                provider.preset,
                protocol_str,
                provider.base_url,
                provider.key_mask,
                if provider.has_api_key { 1i64 } else { 0i64 },
                if provider.enabled { 1i64 } else { 0i64 },
                status_str,
                provider.last_error,
                provider.latency_ms.map(|v| v as i64),
                models_json,
                provider.created_at.to_rfc3339(),
                provider.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn delete_external_provider(&self, id: &str) -> Result<bool> {
        let guard = self.lock()?;
        let affected =
            guard.execute("DELETE FROM external_providers WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    pub fn set_external_provider_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<Option<ExternalProviderConfig>> {
        let Some(mut existing) = self.get_external_provider(id)? else {
            return Ok(None);
        };
        existing.enabled = enabled;
        if !enabled {
            existing.status = ExternalProviderStatus::Disabled;
        } else if existing.status == ExternalProviderStatus::Disabled {
            existing.status = if existing.last_error.is_some() {
                ExternalProviderStatus::Error
            } else if existing.latency_ms.is_some() {
                ExternalProviderStatus::Connected
            } else {
                ExternalProviderStatus::Untested
            };
        }
        existing.updated_at = Utc::now();
        self.upsert_external_provider(&existing)?;
        Ok(Some(existing))
    }

    pub fn update_external_provider_health(
        &self,
        id: &str,
        status: ExternalProviderStatus,
        latency_ms: Option<u64>,
        last_error: Option<String>,
        discovered_models: Option<Vec<ExternalProviderModel>>,
    ) -> Result<Option<ExternalProviderConfig>> {
        let Some(mut existing) = self.get_external_provider(id)? else {
            return Ok(None);
        };
        existing.status = if existing.enabled {
            status
        } else {
            ExternalProviderStatus::Disabled
        };
        existing.latency_ms = latency_ms;
        existing.last_error = last_error;
        if let Some(new_models) = discovered_models {
            if !new_models.is_empty() {
                if existing.models.is_empty() {
                    existing.models = new_models;
                } else {
                    let discovered_by_id: std::collections::HashMap<
                        String,
                        &ExternalProviderModel,
                    > = new_models.iter().map(|m| (m.id.clone(), m)).collect();

                    let mut existing_ids = std::collections::HashSet::new();
                    for model in &mut existing.models {
                        existing_ids.insert(model.id.clone());
                        if let Some(live) = discovered_by_id.get(&model.id) {
                            model.label = live.label.clone();
                            model.context_length = live.context_length;
                            model.supports_vision = live.supports_vision;
                            model.supports_tools = live.supports_tools;
                            model.supports_reasoning = live.supports_reasoning;
                            model.thinking_levels = live.thinking_levels.clone();
                            model.available = true;
                        } else {
                            model.available = false;
                        }
                    }

                    for live in new_models {
                        if !existing_ids.contains(&live.id) {
                            existing.models.push(ExternalProviderModel {
                                enabled: false,
                                ..live
                            });
                        }
                    }
                }
            }
        }
        existing.updated_at = Utc::now();
        self.upsert_external_provider(&existing)?;
        Ok(Some(existing))
    }

    pub fn mark_external_provider_model_unavailable(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> Result<Option<ExternalProviderConfig>> {
        let Some(mut existing) = self.get_external_provider(provider_id)? else {
            return Ok(None);
        };
        let mut changed = false;
        for model in &mut existing.models {
            if model.id == model_id && model.available {
                model.available = false;
                changed = true;
            }
        }
        if changed {
            existing.updated_at = Utc::now();
            self.upsert_external_provider(&existing)?;
        }
        Ok(Some(existing))
    }

    pub fn get_external_provider_policy(&self) -> Result<ExternalProviderPolicy> {
        let guard = self.lock()?;
        let row: Option<(String, i64, i64)> = guard
            .query_row(
                "SELECT routing_mode, confirm_workspace_files, share_with_lan
                 FROM external_provider_policy
                 WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        match row {
            Some((routing_raw, confirm_ws, share_lan)) => {
                let routing_mode: ExternalProviderRoutingMode =
                    from_json_enum(&routing_raw).unwrap_or_default();
                Ok(ExternalProviderPolicy {
                    routing_mode,
                    confirm_workspace_files: confirm_ws != 0,
                    share_with_lan: share_lan != 0,
                })
            }
            None => Ok(ExternalProviderPolicy::default()),
        }
    }

    pub fn set_external_provider_policy(&self, policy: &ExternalProviderPolicy) -> Result<()> {
        let guard = self.lock()?;
        let routing_str = to_json_enum(policy.routing_mode)?;
        guard.execute(
            "INSERT INTO external_provider_policy (id, routing_mode, confirm_workspace_files, share_with_lan, updated_at)
             VALUES (1, ?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                routing_mode = excluded.routing_mode,
                confirm_workspace_files = excluded.confirm_workspace_files,
                share_with_lan = excluded.share_with_lan,
                updated_at = excluded.updated_at",
            params![
                routing_str,
                if policy.confirm_workspace_files { 1i64 } else { 0i64 },
                if policy.share_with_lan { 1i64 } else { 0i64 },
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        format_external_model_id, format_peer_external_model_id, mask_api_key,
        parse_external_model_id, parse_peer_external_model_id, SharedExternalProvider,
    };

    #[test]
    fn peer_external_model_id_and_shared_provider_summary() {
        let peer_id = format_peer_external_model_id("node_mac_studio", "ollama", "qwen3:32b");
        assert_eq!(peer_id, "peer_provider:node_mac_studio:ollama:qwen3:32b");
        assert_eq!(
            parse_peer_external_model_id(&peer_id),
            Some(("node_mac_studio", "ollama", "qwen3:32b"))
        );
        assert_eq!(
            parse_peer_external_model_id("provider:ollama:qwen3:32b"),
            None
        );
        assert_eq!(
            parse_peer_external_model_id("peer_provider::ollama:qwen3"),
            None
        );
        assert_eq!(
            parse_peer_external_model_id("peer_provider:node::qwen3"),
            None
        );
        assert_eq!(
            parse_peer_external_model_id("peer_provider:node:ollama:"),
            None
        );

        let now = Utc::now();
        let mut cfg = ExternalProviderConfig {
            id: "openai".into(),
            name: "OpenAI".into(),
            preset: "openai".into(),
            protocol: ExternalProviderProtocol::OpenAiCompatible,
            base_url: "https://api.openai.com/v1".into(),
            key_mask: Some("sk-pro•••1234".into()),
            has_api_key: true,
            enabled: true,
            status: ExternalProviderStatus::Connected,
            last_error: None,
            latency_ms: Some(120),
            models: vec![
                ExternalProviderModel {
                    id: "gpt-enabled".into(),
                    label: "GPT Enabled".into(),
                    context_length: Some(128_000),
                    enabled: true,
                    supports_vision: true,
                    supports_tools: true,
                    supports_reasoning: true,
                    thinking_levels: None,
                    available: true,
                },
                ExternalProviderModel {
                    id: "gpt-disabled".into(),
                    label: "GPT Disabled".into(),
                    context_length: Some(128_000),
                    enabled: false,
                    supports_vision: false,
                    supports_tools: true,
                    supports_reasoning: false,
                    thinking_levels: None,
                    available: true,
                },
                ExternalProviderModel {
                    id: "gpt-unavailable".into(),
                    label: "GPT Unavailable".into(),
                    context_length: Some(128_000),
                    enabled: true,
                    supports_vision: false,
                    supports_tools: true,
                    supports_reasoning: false,
                    thinking_levels: None,
                    available: false,
                },
            ],
            created_at: now,
            updated_at: now,
        };

        let shared = SharedExternalProvider::from_config(&cfg).expect("shareable provider");
        assert_eq!(shared.id, "openai");
        assert_eq!(shared.models.len(), 1);
        assert_eq!(shared.models[0].id, "gpt-enabled");

        cfg.enabled = false;
        assert!(SharedExternalProvider::from_config(&cfg).is_none());
    }

    #[test]
    fn external_provider_store_crud_and_policy_roundtrip() {
        let store = SymphonyStore::open_in_memory().expect("in-memory store");
        assert!(store.list_external_providers().unwrap().is_empty());

        let now = Utc::now();
        let cfg = ExternalProviderConfig {
            id: "anthropic".into(),
            name: "Anthropic".into(),
            preset: "anthropic".into(),
            protocol: ExternalProviderProtocol::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            key_mask: Some(mask_api_key("sk-ant-api03-1234567890abcd")),
            has_api_key: true,
            enabled: true,
            status: ExternalProviderStatus::Connected,
            last_error: None,
            latency_ms: Some(145),
            models: vec![ExternalProviderModel {
                id: "claude-sonnet-4-20250514".into(),
                label: "Claude Sonnet 4".into(),
                context_length: Some(200_000),
                enabled: true,
                supports_vision: true,
                supports_tools: true,
                supports_reasoning: true,
                thinking_levels: None,
                available: true,
            }],
            created_at: now,
            updated_at: now,
        };
        store.upsert_external_provider(&cfg).unwrap();

        let listed = store.list_external_providers().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "anthropic");
        assert_eq!(listed[0].key_mask.as_deref(), Some("sk-ant•••abcd"));

        let disabled = store
            .set_external_provider_enabled("anthropic", false)
            .unwrap()
            .unwrap();
        assert!(!disabled.enabled);
        assert_eq!(disabled.status, ExternalProviderStatus::Disabled);

        let policy = ExternalProviderPolicy {
            routing_mode: ExternalProviderRoutingMode::Fallback,
            confirm_workspace_files: false,
            share_with_lan: true,
        };
        store.set_external_provider_policy(&policy).unwrap();
        assert_eq!(store.get_external_provider_policy().unwrap(), policy);

        let full_id = format_external_model_id("anthropic", "claude-sonnet-4-20250514");
        assert_eq!(
            parse_external_model_id(&full_id),
            Some(("anthropic", "claude-sonnet-4-20250514"))
        );

        assert!(store.delete_external_provider("anthropic").unwrap());
        assert!(store.list_external_providers().unwrap().is_empty());
    }
}
