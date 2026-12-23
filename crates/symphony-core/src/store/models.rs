use chrono::Utc;
use rusqlite::{params, OptionalExtension};

use crate::domain::{CustomCatalogEntry, CustomModelFormat, InstalledModel, ThinkingLevel};
use crate::error::Result;

use super::{append_event_tx, parse_dt, SymphonyStore};

impl SymphonyStore {
    pub fn upsert_installed_model(&self, model: &InstalledModel) -> Result<()> {
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let thinking_levels_json = model
            .thinking_levels
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        tx.execute(
            "INSERT INTO installed_models (
                model_id, display_name, file_path, size_bytes, sha256,
                quantization, param_billions, recommended_context, source_url,
                bench_tok_per_sec, installed_at, mmproj_path, supports_vision, supports_audio,
                thinking_levels_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(model_id) DO UPDATE SET
                display_name = excluded.display_name,
                file_path = excluded.file_path,
                size_bytes = excluded.size_bytes,
                sha256 = excluded.sha256,
                quantization = excluded.quantization,
                param_billions = excluded.param_billions,
                recommended_context = excluded.recommended_context,
                source_url = excluded.source_url,
                bench_tok_per_sec = COALESCE(excluded.bench_tok_per_sec, installed_models.bench_tok_per_sec),
                installed_at = excluded.installed_at,
                mmproj_path = COALESCE(excluded.mmproj_path, installed_models.mmproj_path),
                supports_vision = excluded.supports_vision,
                supports_audio = excluded.supports_audio,
                thinking_levels_json = COALESCE(excluded.thinking_levels_json, installed_models.thinking_levels_json)",
            params![
                &model.model_id,
                &model.display_name,
                &model.file_path,
                model.size_bytes as i64,
                &model.sha256,
                &model.quantization,
                model.param_billions,
                model.recommended_context,
                &model.source_url,
                model.bench_tok_per_sec,
                model.installed_at.to_rfc3339(),
                &model.mmproj_path,
                if model.supports_vision { 1i64 } else { 0i64 },
                if model.supports_audio { 1i64 } else { 0i64 },
                &thinking_levels_json,
            ],
        )?;
        append_event_tx(
            &tx,
            "model.installed",
            &model.model_id,
            &serde_json::to_value(model)?,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_installed_model(&self, model_id: &str) -> Result<Option<InstalledModel>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT model_id, display_name, file_path, size_bytes, sha256,
                        quantization, param_billions, recommended_context, source_url,
                        bench_tok_per_sec, installed_at, mmproj_path, supports_vision, supports_audio,
                        thinking_levels_json
                 FROM installed_models WHERE model_id = ?1",
                params![model_id],
                map_installed_model_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn get_installed_model_by_sha256(&self, sha256: &str) -> Result<Option<InstalledModel>> {
        let normalized = sha256.trim().to_ascii_lowercase();
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT model_id, display_name, file_path, size_bytes, sha256,
                        quantization, param_billions, recommended_context, source_url,
                        bench_tok_per_sec, installed_at, mmproj_path, supports_vision, supports_audio,
                        thinking_levels_json
                 FROM installed_models WHERE lower(sha256) = ?1 LIMIT 1",
                params![normalized],
                map_installed_model_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_installed_models(&self) -> Result<Vec<InstalledModel>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT model_id, display_name, file_path, size_bytes, sha256,
                    quantization, param_billions, recommended_context, source_url,
                    bench_tok_per_sec, installed_at, mmproj_path, supports_vision, supports_audio,
                    thinking_levels_json
             FROM installed_models ORDER BY installed_at DESC",
        )?;
        let rows = stmt.query_map([], map_installed_model_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn update_model_benchmark(&self, model_id: &str, bench_tok_per_sec: f32) -> Result<()> {
        let guard = self.lock()?;
        guard.execute(
            "UPDATE installed_models SET bench_tok_per_sec = ?1 WHERE model_id = ?2",
            params![bench_tok_per_sec, model_id],
        )?;
        Ok(())
    }

    pub fn update_model_thinking_levels(
        &self,
        model_id: &str,
        levels: &[ThinkingLevel],
    ) -> Result<()> {
        let json = serde_json::to_string(levels)?;
        let guard = self.lock()?;
        guard.execute(
            "UPDATE installed_models SET thinking_levels_json = ?1 WHERE model_id = ?2",
            params![json, model_id],
        )?;
        Ok(())
    }

    pub fn remove_installed_model(&self, model_id: &str) -> Result<Option<InstalledModel>> {
        let existing = self.get_installed_model(model_id)?;
        if existing.is_none() {
            return Ok(None);
        }
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "DELETE FROM installed_models WHERE model_id = ?1",
            params![model_id],
        )?;
        append_event_tx(
            &tx,
            "model.removed",
            model_id,
            &serde_json::json!({ "model_id": model_id }),
        )?;
        tx.commit()?;
        Ok(existing)
    }

    pub fn upsert_custom_catalog_entry(&self, entry: &CustomCatalogEntry) -> Result<()> {
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        upsert_custom_catalog_entry_tx(&tx, entry)?;
        append_event_tx(
            &tx,
            "model.custom_catalog.upserted",
            &entry.id,
            &serde_json::to_value(entry)?,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_custom_catalog_entry(&self, id: &str) -> Result<Option<CustomCatalogEntry>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT id, display_name, format, source_url, sha256, size_bytes,
                        quantization, param_billions, recommended_context,
                        added_by_node_id, added_by_node_name, updated_at, deleted_at
                 FROM custom_catalog_entries WHERE id = ?1",
                params![id],
                map_custom_catalog_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_custom_catalog_entries(
        &self,
        include_deleted: bool,
    ) -> Result<Vec<CustomCatalogEntry>> {
        let guard = self.lock()?;
        let sql = if include_deleted {
            "SELECT id, display_name, format, source_url, sha256, size_bytes,
                    quantization, param_billions, recommended_context,
                    added_by_node_id, added_by_node_name, updated_at, deleted_at
             FROM custom_catalog_entries
             ORDER BY updated_at DESC"
        } else {
            "SELECT id, display_name, format, source_url, sha256, size_bytes,
                    quantization, param_billions, recommended_context,
                    added_by_node_id, added_by_node_name, updated_at, deleted_at
             FROM custom_catalog_entries
             WHERE deleted_at IS NULL
             ORDER BY updated_at DESC"
        };
        let mut stmt = guard.prepare(sql)?;
        let rows = stmt.query_map([], map_custom_catalog_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn delete_custom_catalog_entry(&self, id: &str) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let changed = tx.execute(
            "UPDATE custom_catalog_entries
             SET deleted_at = ?1, updated_at = ?1
             WHERE id = ?2 AND deleted_at IS NULL",
            params![&now, id],
        )?;
        if changed > 0 {
            append_event_tx(
                &tx,
                "model.custom_catalog.deleted",
                id,
                &serde_json::json!({ "id": id, "deleted_at": now }),
            )?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    /// Merges remote custom catalog entries using Last-Write-Wins on `updated_at`
    /// (propagating tombstones so deletions stay deleted across the mesh).
    /// Returns the number of local rows inserted or updated.
    pub fn merge_remote_custom_catalog_entries(
        &self,
        remote_entries: &[CustomCatalogEntry],
    ) -> Result<usize> {
        if remote_entries.is_empty() {
            return Ok(0);
        }
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let mut merged = 0usize;
        for entry in remote_entries {
            if entry.id.trim().is_empty() {
                continue;
            }
            let existing_updated: Option<String> = tx
                .query_row(
                    "SELECT updated_at FROM custom_catalog_entries WHERE id = ?1",
                    params![&entry.id],
                    |row| row.get(0),
                )
                .optional()?;
            let should_apply = match existing_updated {
                None => true,
                Some(raw) => entry.updated_at > parse_dt(&raw),
            };
            if should_apply {
                upsert_custom_catalog_entry_tx(&tx, entry)?;
                merged += 1;
            }
        }
        tx.commit()?;
        Ok(merged)
    }
}

fn upsert_custom_catalog_entry_tx(
    tx: &rusqlite::Transaction<'_>,
    entry: &CustomCatalogEntry,
) -> Result<()> {
    let sha_norm = entry.sha256.trim().to_ascii_lowercase();
    let deleted_str = entry.deleted_at.map(|dt| dt.to_rfc3339());
    tx.execute(
        "INSERT INTO custom_catalog_entries (
            id, display_name, format, source_url, sha256, size_bytes,
            quantization, param_billions, recommended_context,
            added_by_node_id, added_by_node_name, updated_at, deleted_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(id) DO UPDATE SET
            display_name = excluded.display_name,
            format = excluded.format,
            source_url = COALESCE(excluded.source_url, custom_catalog_entries.source_url),
            sha256 = CASE WHEN excluded.sha256 != '' THEN excluded.sha256 ELSE custom_catalog_entries.sha256 END,
            size_bytes = CASE WHEN excluded.size_bytes > 0 THEN excluded.size_bytes ELSE custom_catalog_entries.size_bytes END,
            quantization = excluded.quantization,
            param_billions = excluded.param_billions,
            recommended_context = excluded.recommended_context,
            added_by_node_id = CASE WHEN excluded.added_by_node_id != '' THEN excluded.added_by_node_id ELSE custom_catalog_entries.added_by_node_id END,
            added_by_node_name = CASE WHEN excluded.added_by_node_name != '' THEN excluded.added_by_node_name ELSE custom_catalog_entries.added_by_node_name END,
            updated_at = excluded.updated_at,
            deleted_at = excluded.deleted_at",
        params![
            &entry.id,
            &entry.display_name,
            entry.format.as_str(),
            &entry.source_url,
            &sha_norm,
            entry.size_bytes as i64,
            &entry.quantization,
            entry.param_billions,
            entry.recommended_context,
            &entry.added_by_node_id,
            &entry.added_by_node_name,
            entry.updated_at.to_rfc3339(),
            &deleted_str,
        ],
    )?;
    Ok(())
}

fn map_custom_catalog_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CustomCatalogEntry> {
    let format_raw: String = row.get(2)?;
    let size_i64: i64 = row.get(5)?;
    let updated_raw: String = row.get(11)?;
    let deleted_raw: Option<String> = row.get(12)?;
    Ok(CustomCatalogEntry {
        id: row.get(0)?,
        display_name: row.get(1)?,
        format: CustomModelFormat::from_db(&format_raw),
        source_url: row.get(3)?,
        sha256: row.get(4)?,
        size_bytes: size_i64.max(0) as u64,
        quantization: row.get(6)?,
        param_billions: row.get(7)?,
        recommended_context: row.get(8)?,
        added_by_node_id: row.get(9)?,
        added_by_node_name: row.get(10)?,
        updated_at: parse_dt(&updated_raw),
        deleted_at: deleted_raw.as_deref().map(parse_dt),
    })
}

pub(super) fn map_installed_model_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<InstalledModel> {
    let size_i64: i64 = row.get(3)?;
    let supports_vision: i64 = row.get::<_, Option<i64>>(12)?.unwrap_or(0);
    let supports_audio: i64 = row.get::<_, Option<i64>>(13)?.unwrap_or(0);
    let thinking_levels: Option<Vec<ThinkingLevel>> = row
        .get::<_, Option<String>>(14)?
        .and_then(|raw| serde_json::from_str(&raw).ok());
    Ok(InstalledModel {
        model_id: row.get(0)?,
        display_name: row.get(1)?,
        file_path: row.get(2)?,
        size_bytes: size_i64.max(0) as u64,
        sha256: row.get(4)?,
        quantization: row.get(5)?,
        param_billions: row.get(6)?,
        recommended_context: row.get(7)?,
        source_url: row.get(8)?,
        bench_tok_per_sec: row.get(9)?,
        mmproj_path: row.get(11)?,
        supports_vision: supports_vision != 0,
        supports_audio: supports_audio != 0,
        thinking_levels,
        installed_at: parse_dt(&row.get::<_, String>(10)?),
    })
}
