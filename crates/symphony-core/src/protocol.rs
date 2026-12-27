use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::{
    CapabilityManifest, Goal, GoalDetailBundle, NodeId, TaskNode, TaskPacket, YieldReason,
};
use crate::error::{Result, SymphonyError};

/// Wire protocol version advertised in `_symphony._tcp.local` TXT records.
pub const PROTOCOL_VERSION: &str = "1";

/// mDNS service type for Symphony LAN discovery (PLAN.md §4.1).
pub const MDNS_SERVICE_TYPE: &str = "_symphony._tcp.local.";

/// Default TCP port for Symphony mTLS HTTP/2 + WebSocket RPCs.
pub const DEFAULT_MESH_PORT: u16 = 51740;

/// Default localhost TCP port (`127.0.0.1`) for `symphony-daemon` local control & UI IPC.
pub const DEFAULT_DAEMON_PORT: u16 = 51741;

/// Minimal pre-authentication mDNS TXT record (PLAN.md §4.1).
///
/// Intentionally excludes hostnames, loaded models, and capabilities so passive
/// observers on untrusted Wi-Fi learn nothing beyond anonymous node presence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdnsTxtRecord {
    pub node_id: NodeId,
    pub protocol_version: String,
    pub mesh_fingerprint: String,
}

impl MdnsTxtRecord {
    pub fn new(node_id: NodeId, mesh_fingerprint: impl Into<String>) -> Self {
        Self {
            node_id,
            protocol_version: PROTOCOL_VERSION.to_string(),
            mesh_fingerprint: mesh_fingerprint.into(),
        }
    }

    pub fn to_txt_pairs(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        map.insert("node_id".into(), self.node_id.as_str().into());
        map.insert("protocol_version".into(), self.protocol_version.clone());
        map.insert("mesh_fingerprint".into(), self.mesh_fingerprint.clone());
        map
    }

    pub fn from_txt_pairs(pairs: &BTreeMap<String, String>) -> Result<Self> {
        if pairs.len() > 3 {
            return Err(SymphonyError::Validation(
                "mDNS TXT record contains unexpected extra fields".into(),
            ));
        }
        let node_id = pairs
            .get("node_id")
            .ok_or_else(|| SymphonyError::Validation("missing node_id in TXT record".into()))?;
        let protocol_version = pairs
            .get("protocol_version")
            .ok_or_else(|| {
                SymphonyError::Validation("missing protocol_version in TXT record".into())
            })?
            .clone();
        let mesh_fingerprint = pairs
            .get("mesh_fingerprint")
            .ok_or_else(|| {
                SymphonyError::Validation("missing mesh_fingerprint in TXT record".into())
            })?
            .clone();

        Ok(Self {
            node_id: NodeId::new(node_id)?,
            protocol_version,
            mesh_fingerprint,
        })
    }
}

/// Fast-yield notification emitted when a preemptible worker aborts inference (`<500ms`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct YieldEvent {
    pub task_id: Uuid,
    pub lease_id: Uuid,
    pub worker_node_id: NodeId,
    pub reason: YieldReason,
    pub generated_tokens: u32,
    pub partial_output: Option<String>,
    pub abort_latency_ms: u32,
    pub occurred_at: DateTime<Utc>,
}

/// Signed wrapper around a `CapabilityManifest` authenticated by the node's Ed25519 key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignedCapabilityManifest {
    pub manifest: CapabilityManifest,
    pub issued_at: DateTime<Utc>,
    /// Hex-encoded 32-byte Ed25519 verifying key.
    pub public_key_hex: String,
    /// Hex-encoded 64-byte Ed25519 detached signature over canonical payload bytes.
    pub signature_hex: String,
}

/// Top-level RPC messages exchanged over mTLS 1.3 HTTP/2 + WebSockets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum MeshRpcMessage {
    AnnounceCapabilities(SignedCapabilityManifest),
    SubmitGoal {
        title: String,
        prompt: String,
        workspace_id: Option<Uuid>,
    },
    GoalAccepted {
        goal: Goal,
    },
    GoalBundleUpdated {
        bundle: Box<GoalDetailBundle>,
    },
    DispatchSubtask {
        task: Box<TaskNode>,
        lease_id: Uuid,
        packet: Box<TaskPacket>,
    },
    SubtaskProgress {
        task_id: Uuid,
        lease_id: Uuid,
        token_delta: String,
        tokens_generated: u32,
    },
    SubtaskCompleted {
        task_id: Uuid,
        lease_id: Uuid,
        output: String,
        tokens_generated: u32,
        tok_per_sec: f32,
    },
    WorkerYield(YieldEvent),
    QueryModelBlob {
        sha256: String,
    },
    ModelBlobAvailability {
        sha256: String,
        available: bool,
        size_bytes: Option<u64>,
    },
    Ping {
        sent_at: DateTime<Utc>,
    },
    Pong {
        sent_at: DateTime<Utc>,
        replied_at: DateTime<Utc>,
    },
}
