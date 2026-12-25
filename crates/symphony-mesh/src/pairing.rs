use std::sync::Mutex;

use chrono::{DateTime, Utc};
use qrcode::render::svg;
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use symphony_core::crypto::{NodeIdentity, PairingTicket};
use symphony_core::domain::{NodeId, PeerSyncScope, PlatformTarget, RegisteredWorkspace};
use symphony_core::protocol::SignedCapabilityManifest;
use symphony_core::{Result, SymphonyError};

/// Maximum incorrect PIN/proof attempts before an active 2-minute `PairingTicket` is immediately burned.
pub const MAX_PAIRING_ATTEMPTS: u8 = 5;

/// Complete QR + 6-digit PIN pairing ticket returned to the UI when "Add Device" is clicked (`PLAN.md` §4.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingTicketWithQr {
    pub pin_code: String,
    pub qr_uri: String,
    pub qr_svg: String,
    pub host_endpoint: String,
    pub mesh_fingerprint: String,
    pub expires_at: DateTime<Utc>,
}

impl PairingTicketWithQr {
    pub fn from_ticket(ticket: &PairingTicket) -> Result<Self> {
        let qr_uri = ticket.to_qr_uri();
        let qr_svg = render_pairing_qr_svg(&qr_uri)?;
        Ok(Self {
            pin_code: ticket.pin_code.clone(),
            qr_uri,
            qr_svg,
            host_endpoint: ticket.host_endpoint.clone(),
            mesh_fingerprint: ticket.mesh_fingerprint.clone(),
            expires_at: ticket.expires_at,
        })
    }
}

/// Generates an offline, vector SVG QR code encoding a `symphony://pair?...` URI.
pub fn render_pairing_qr_svg(qr_uri: &str) -> Result<String> {
    let code = QrCode::new(qr_uri.as_bytes())
        .map_err(|e| SymphonyError::Pairing(format!("QR code generation failed: {e}")))?;
    let svg_xml = code
        .render::<svg::Color>()
        .min_dimensions(208, 208)
        .dark_color(svg::Color("#0f172a"))
        .light_color(svg::Color("#ffffff"))
        .quiet_zone(true)
        .build();
    Ok(svg_xml)
}

/// Authentication proof presented by an unpaired joiner over TLS 1.3 (`POST /mesh/v1/pair/join`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum JoinAuthMethod {
    /// Full QR URI proof binding `mesh_fingerprint`, `joiner_node_id`, `pin_code`, and `ephemeral_secret_b64`.
    QrProof { proof_hex: String },
    /// 6-digit PIN proof for entry over fingerprint-pinned TLS 1.3.
    PinProof { pin_proof_hex: String },
}

/// Wire payload sent by a joining device to `POST /mesh/v1/pair/join`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairJoinRequest {
    pub joiner_node_id: NodeId,
    pub joiner_display_name: String,
    pub joiner_platform: PlatformTarget,
    pub joiner_mesh_port: u16,
    pub joiner_manifest: SignedCapabilityManifest,
    pub auth: JoinAuthMethod,
    #[serde(default)]
    pub joiner_workspaces: Vec<RegisteredWorkspace>,
    #[serde(default)]
    pub joiner_sync_scope: PeerSyncScope,
}

/// Wire response returned by the issuer upon successful pairing verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairJoinResponse {
    pub issued_identity: NodeIdentity,
    pub issuer_manifest: SignedCapabilityManifest,
    pub issuer_platform: PlatformTarget,
    pub issuer_mesh_port: u16,
    #[serde(default)]
    pub issuer_workspaces: Vec<RegisteredWorkspace>,
    #[serde(default)]
    pub issuer_sync_scope: PeerSyncScope,
}

/// User-facing request to join an existing Symphony LAN mesh from UI or CLI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum JoinMeshRequest {
    /// Join by scanning or pasting a `symphony://pair?...` QR URI.
    QrUri {
        qr_uri: String,
        #[serde(default)]
        sync_scope: PeerSyncScope,
    },
    /// Join by selecting a discovered mDNS peer or entering manual `ip:port` + 6-digit PIN.
    EndpointPin {
        endpoint: String,
        pin_code: String,
        #[serde(default)]
        expected_mesh_fingerprint: Option<String>,
        #[serde(default)]
        sync_scope: PeerSyncScope,
    },
}

impl JoinMeshRequest {
    pub fn sync_scope(&self) -> PeerSyncScope {
        match self {
            Self::QrUri { sync_scope, .. } | Self::EndpointPin { sync_scope, .. } => *sync_scope,
        }
    }
}

struct ActiveTicketSlot {
    ticket: PairingTicket,
    failed_attempts: u8,
    sync_scope: PeerSyncScope,
}

/// Thread-safe single-slot keeper for the active 2-minute pairing ceremony on a CA node.
pub struct PairingSessionBook {
    slot: Mutex<Option<ActiveTicketSlot>>,
}

impl Default for PairingSessionBook {
    fn default() -> Self {
        Self::new()
    }
}

impl PairingSessionBook {
    pub fn new() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }

    pub fn create_ticket(
        &self,
        mesh_fingerprint: impl Into<String>,
        host_endpoint: impl Into<String>,
        sync_scope: PeerSyncScope,
    ) -> Result<PairingTicketWithQr> {
        let ticket = PairingTicket::generate(mesh_fingerprint, host_endpoint);
        let dto = PairingTicketWithQr::from_ticket(&ticket)?;
        let mut guard = self
            .slot
            .lock()
            .map_err(|_| SymphonyError::Pairing("pairing slot mutex poisoned".into()))?;
        *guard = Some(ActiveTicketSlot {
            ticket,
            failed_attempts: 0,
            sync_scope,
        });
        Ok(dto)
    }

    /// Verifies a joiner's proof against the active 2-minute ticket, burning the ticket on success
    /// or after `MAX_PAIRING_ATTEMPTS` failed attempts. Returns the host's configured `PeerSyncScope`.
    pub fn verify_and_consume(
        &self,
        joiner_node_id: &NodeId,
        auth: &JoinAuthMethod,
        now: DateTime<Utc>,
    ) -> Result<PeerSyncScope> {
        let mut guard = self
            .slot
            .lock()
            .map_err(|_| SymphonyError::Pairing("pairing slot mutex poisoned".into()))?;

        let Some(active) = guard.as_mut() else {
            return Err(SymphonyError::Pairing(
                "no active pairing window is open on this host; click 'Add Device' first".into(),
            ));
        };

        if active.ticket.is_expired(now) {
            *guard = None;
            return Err(SymphonyError::Pairing("pairing ticket has expired".into()));
        }

        let check = match auth {
            JoinAuthMethod::QrProof { proof_hex } => {
                active
                    .ticket
                    .verify_join_proof(joiner_node_id, proof_hex, now)
            }
            JoinAuthMethod::PinProof { pin_proof_hex } => {
                active
                    .ticket
                    .verify_pin_proof(joiner_node_id, pin_proof_hex, now)
            }
        };

        match check {
            Ok(()) => {
                let sync_scope = active.sync_scope;
                // Single-use ticket: consume immediately upon issuing a certificate.
                *guard = None;
                Ok(sync_scope)
            }
            Err(err) => {
                active.failed_attempts = active.failed_attempts.saturating_add(1);
                if active.failed_attempts >= MAX_PAIRING_ATTEMPTS {
                    *guard = None;
                    return Err(SymphonyError::Pairing(
                        "too many invalid pairing attempts; pairing ticket invalidated".into(),
                    ));
                }
                Err(err)
            }
        }
    }
}
