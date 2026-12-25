use chrono::Utc;
use rusqlite::{params, OptionalExtension};

use crate::domain::{
    smooth_tok_per_sec, CapabilityManifest, NodeId, PeerModelProfile, PeerModelTurnSample,
    PeerSyncScope,
};
use crate::error::Result;

use super::{append_event_tx, parse_dt, PairedPeerRecord, SymphonyStore};

impl SymphonyStore {
    pub fn upsert_peer(&self, peer: &PairedPeerRecord) -> Result<()> {
        let manifest_json = peer
            .last_manifest
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "INSERT INTO mesh_peers (node_id, display_name, cert_sha256, endpoint, manifest_json, sync_scope, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(node_id) DO UPDATE SET
                 display_name = excluded.display_name,
                 cert_sha256 = excluded.cert_sha256,
                 endpoint = COALESCE(excluded.endpoint, mesh_peers.endpoint),
                 manifest_json = COALESCE(excluded.manifest_json, mesh_peers.manifest_json),
                 last_seen_at = excluded.last_seen_at",
            params![
                peer.node_id.as_str(),
                &peer.display_name,
                &peer.cert_sha256,
                &peer.endpoint,
                &manifest_json,
                peer.sync_scope.as_str(),
                peer.last_seen_at.to_rfc3339(),
            ],
        )?;
        tx.execute(
            "DELETE FROM revoked_peer_certs WHERE cert_sha256 = ?1",
            params![&peer.cert_sha256],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_peer(&self, node_id: &NodeId) -> Result<Option<PairedPeerRecord>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT node_id, display_name, cert_sha256, endpoint, manifest_json, sync_scope, last_seen_at
                 FROM mesh_peers WHERE node_id = ?1",
                params![node_id.as_str()],
                |row| {
                    let node_str: String = row.get(0)?;
                    let manifest_str: Option<String> = row.get(4)?;
                    let sync_scope_str: String = row.get(5)?;
                    let last_manifest = manifest_str
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<CapabilityManifest>(s).ok());
                    Ok(PairedPeerRecord {
                        node_id: NodeId::new(node_str)
                            .unwrap_or_else(|_| NodeId::generate("invalid")),
                        display_name: row.get(1)?,
                        cert_sha256: row.get(2)?,
                        endpoint: row.get(3)?,
                        last_manifest,
                        sync_scope: PeerSyncScope::from_db_str(&sync_scope_str),
                        last_seen_at: parse_dt(&row.get::<_, String>(6)?),
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn get_peer_sync_scope(&self, node_id: &NodeId) -> Result<Option<PeerSyncScope>> {
        let guard = self.lock()?;
        let raw: Option<String> = guard
            .query_row(
                "SELECT sync_scope FROM mesh_peers WHERE node_id = ?1",
                params![node_id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw.map(|s| PeerSyncScope::from_db_str(&s)))
    }

    pub fn set_peer_sync_scope(&self, node_id: &NodeId, sync_scope: PeerSyncScope) -> Result<bool> {
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let updated = tx.execute(
            "UPDATE mesh_peers SET sync_scope = ?2 WHERE node_id = ?1",
            params![node_id.as_str(), sync_scope.as_str()],
        )?;
        if updated > 0 {
            append_event_tx(
                &tx,
                "mesh.peer_sync_scope_updated",
                node_id.as_str(),
                &serde_json::json!({
                    "node_id": node_id,
                    "sync_scope": sync_scope,
                }),
            )?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    pub fn remove_peer(&self, node_id: &NodeId) -> Result<Option<PairedPeerRecord>> {
        let existing = self.get_peer(node_id)?;
        let Some(ref peer) = existing else {
            return Ok(None);
        };
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "DELETE FROM mesh_peers WHERE node_id = ?1",
            params![node_id.as_str()],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO revoked_peer_certs (cert_sha256, node_id, revoked_at)
             VALUES (?1, ?2, ?3)",
            params![
                &peer.cert_sha256,
                peer.node_id.as_str(),
                Utc::now().to_rfc3339()
            ],
        )?;
        append_event_tx(
            &tx,
            "mesh.peer_removed",
            peer.node_id.as_str(),
            &serde_json::json!({
                "node_id": peer.node_id,
                "cert_sha256": peer.cert_sha256,
            }),
        )?;
        tx.commit()?;
        Ok(existing)
    }

    pub fn is_cert_revoked(&self, cert_sha256: &str) -> Result<bool> {
        let guard = self.lock()?;
        let hit: Option<String> = guard
            .query_row(
                "SELECT cert_sha256 FROM revoked_peer_certs WHERE cert_sha256 = ?1",
                params![cert_sha256],
                |r| r.get(0),
            )
            .optional()?;
        Ok(hit.is_some())
    }

    pub fn list_peers(&self) -> Result<Vec<PairedPeerRecord>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT node_id, display_name, cert_sha256, endpoint, manifest_json, sync_scope, last_seen_at
             FROM mesh_peers ORDER BY display_name ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let node_str: String = row.get(0)?;
            let manifest_str: Option<String> = row.get(4)?;
            let sync_scope_str: String = row.get(5)?;
            let last_manifest = manifest_str
                .as_deref()
                .and_then(|s| serde_json::from_str::<CapabilityManifest>(s).ok());
            Ok(PairedPeerRecord {
                node_id: NodeId::new(node_str).unwrap_or_else(|_| NodeId::generate("invalid")),
                display_name: row.get(1)?,
                cert_sha256: row.get(2)?,
                endpoint: row.get(3)?,
                last_manifest,
                sync_scope: PeerSyncScope::from_db_str(&sync_scope_str),
                last_seen_at: parse_dt(&row.get::<_, String>(6)?),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Records a single empirical turn outcome for `(node_id, model_id)` using EMA smoothing for
    /// observed decode throughput and prompt prefill latency/rate.
    pub fn record_peer_model_turn(
        &self,
        node_id: &NodeId,
        model_id: &str,
        sample: PeerModelTurnSample,
    ) -> Result<PeerModelProfile> {
        let model_key = model_id.trim();
        let model_key = if model_key.is_empty() {
            "unknown"
        } else {
            model_key
        };
        let now = Utc::now();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;

        let existing: Option<PeerModelProfile> = tx
            .query_row(
                "SELECT node_id, model_id, completed_turns, yield_count, truncation_count,
                        error_count, ema_decode_tok_per_sec, ema_prefill_ms,
                        ema_prefill_tok_per_sec, last_updated_at
                 FROM peer_model_profiles
                 WHERE node_id = ?1 AND model_id = ?2",
                params![node_id.as_str(), model_key],
                row_to_peer_model_profile,
            )
            .optional()?;

        let mut profile = existing.unwrap_or_else(|| PeerModelProfile {
            node_id: node_id.clone(),
            model_id: model_key.to_string(),
            completed_turns: 0,
            yield_count: 0,
            truncation_count: 0,
            error_count: 0,
            ema_decode_tok_per_sec: None,
            ema_prefill_ms: None,
            ema_prefill_tok_per_sec: None,
            last_updated_at: now,
        });

        match sample {
            PeerModelTurnSample::Completed {
                decode_tok_per_sec,
                prefill_ms,
                prompt_tokens,
                truncated,
            } => {
                profile.completed_turns = profile.completed_turns.saturating_add(1);
                if truncated {
                    profile.truncation_count = profile.truncation_count.saturating_add(1);
                }
                if let Some(tps) = decode_tok_per_sec.filter(|v| v.is_finite() && *v > 0.0) {
                    profile.ema_decode_tok_per_sec =
                        Some(smooth_tok_per_sec(profile.ema_decode_tok_per_sec, tps));
                }
                if let Some(ms) = prefill_ms.filter(|&m| m > 0) {
                    let ms_f = ms as f32;
                    profile.ema_prefill_ms = Some(smooth_tok_per_sec(profile.ema_prefill_ms, ms_f));
                    if let Some(ptok) = prompt_tokens.filter(|&n| n > 0) {
                        let prefill_tps = (ptok as f32) / ((ms_f / 1000.0).max(0.001));
                        if prefill_tps.is_finite() && prefill_tps > 0.0 {
                            profile.ema_prefill_tok_per_sec = Some(smooth_tok_per_sec(
                                profile.ema_prefill_tok_per_sec,
                                prefill_tps,
                            ));
                        }
                    }
                }
            }
            PeerModelTurnSample::Yielded => {
                profile.yield_count = profile.yield_count.saturating_add(1);
            }
            PeerModelTurnSample::Errored => {
                profile.error_count = profile.error_count.saturating_add(1);
            }
        }
        profile.last_updated_at = now;

        tx.execute(
            "INSERT INTO peer_model_profiles (
                 node_id, model_id, completed_turns, yield_count, truncation_count,
                 error_count, ema_decode_tok_per_sec, ema_prefill_ms,
                 ema_prefill_tok_per_sec, last_updated_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(node_id, model_id) DO UPDATE SET
                 completed_turns = excluded.completed_turns,
                 yield_count = excluded.yield_count,
                 truncation_count = excluded.truncation_count,
                 error_count = excluded.error_count,
                 ema_decode_tok_per_sec = excluded.ema_decode_tok_per_sec,
                 ema_prefill_ms = excluded.ema_prefill_ms,
                 ema_prefill_tok_per_sec = excluded.ema_prefill_tok_per_sec,
                 last_updated_at = excluded.last_updated_at",
            params![
                profile.node_id.as_str(),
                &profile.model_id,
                profile.completed_turns as i64,
                profile.yield_count as i64,
                profile.truncation_count as i64,
                profile.error_count as i64,
                profile.ema_decode_tok_per_sec.map(f64::from),
                profile.ema_prefill_ms.map(f64::from),
                profile.ema_prefill_tok_per_sec.map(f64::from),
                profile.last_updated_at.to_rfc3339(),
            ],
        )?;
        tx.commit()?;
        Ok(profile)
    }

    pub fn get_peer_model_profile(
        &self,
        node_id: &NodeId,
        model_id: &str,
    ) -> Result<Option<PeerModelProfile>> {
        let model_key = model_id.trim();
        if model_key.is_empty() {
            return Ok(None);
        }
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT node_id, model_id, completed_turns, yield_count, truncation_count,
                        error_count, ema_decode_tok_per_sec, ema_prefill_ms,
                        ema_prefill_tok_per_sec, last_updated_at
                 FROM peer_model_profiles
                 WHERE node_id = ?1 AND model_id = ?2",
                params![node_id.as_str(), model_key],
                row_to_peer_model_profile,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_peer_model_profiles(&self) -> Result<Vec<PeerModelProfile>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT node_id, model_id, completed_turns, yield_count, truncation_count,
                    error_count, ema_decode_tok_per_sec, ema_prefill_ms,
                    ema_prefill_tok_per_sec, last_updated_at
             FROM peer_model_profiles
             ORDER BY last_updated_at DESC",
        )?;
        let rows = stmt.query_map([], row_to_peer_model_profile)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }
}

fn row_to_peer_model_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<PeerModelProfile> {
    let node_str: String = row.get(0)?;
    Ok(PeerModelProfile {
        node_id: NodeId::new(node_str).unwrap_or_else(|_| NodeId::generate("invalid")),
        model_id: row.get(1)?,
        completed_turns: row.get::<_, i64>(2)?.max(0) as u32,
        yield_count: row.get::<_, i64>(3)?.max(0) as u32,
        truncation_count: row.get::<_, i64>(4)?.max(0) as u32,
        error_count: row.get::<_, i64>(5)?.max(0) as u32,
        ema_decode_tok_per_sec: row.get::<_, Option<f64>>(6)?.map(|v| v as f32),
        ema_prefill_ms: row.get::<_, Option<f64>>(7)?.map(|v| v as f32),
        ema_prefill_tok_per_sec: row.get::<_, Option<f64>>(8)?.map(|v| v as f32),
        last_updated_at: parse_dt(&row.get::<_, String>(9)?),
    })
}
