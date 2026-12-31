use chrono::Utc;
use rusqlite::{params, OptionalExtension};

use crate::domain::{
    CapabilityManifest, NodeId, PeerSyncScope,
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
}
