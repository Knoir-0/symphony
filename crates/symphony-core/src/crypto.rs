use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use rand::Rng;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    Ia5String, IsCa, KeyPair, KeyUsagePurpose, SanType, PKCS_ED25519,
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, ServerConfig, SignatureScheme};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x509_parser::extensions::GeneralName;

use crate::domain::{CapabilityManifest, NodeId};
use crate::error::{Result, SymphonyError};
use crate::protocol::SignedCapabilityManifest;

/// Computes a lowercase hex-encoded SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Computes the canonical `mesh_fingerprint` (first 32 hex chars / 128 bits of SHA-256 over Root CA DER).
pub fn compute_mesh_fingerprint_from_ca_pem(ca_cert_pem: &str) -> Result<String> {
    let certs = parse_pem_certs(ca_cert_pem)?;
    let first = certs
        .first()
        .ok_or_else(|| SymphonyError::Crypto("no certificate found in Root CA PEM".into()))?;
    let full = sha256_hex(first.as_ref());
    Ok(full[..32].to_string())
}

/// Self-hosted Ed25519 Certificate Authority for a private Symphony LAN mesh (PLAN.md §4.2).
pub struct MeshRootCa {
    cert_pem: String,
    key_pem: String,
    mesh_fingerprint: String,
}

impl MeshRootCa {
    /// Generates a brand-new Ed25519 Mesh Root CA.
    pub fn generate(mesh_name: &str) -> Result<Self> {
        let key_pair = KeyPair::generate_for(&PKCS_ED25519)?;
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::CrlSign,
            KeyUsagePurpose::DigitalSignature,
        ];

        let mut dn = DistinguishedName::new();
        dn.push(DnType::OrganizationName, "Symphony Local Mesh");
        dn.push(
            DnType::CommonName,
            format!("Symphony Mesh Root CA ({mesh_name})"),
        );
        params.distinguished_name = dn;

        let cert = params.self_signed(&key_pair)?;
        let cert_pem = cert.pem();
        let key_pem = key_pair.serialize_pem();
        let mesh_fingerprint = compute_mesh_fingerprint_from_ca_pem(&cert_pem)?;

        Ok(Self {
            cert_pem,
            key_pem,
            mesh_fingerprint,
        })
    }

    /// Reconstructs a `MeshRootCa` from persisted PEM strings.
    pub fn from_pem(cert_pem: impl Into<String>, key_pem: impl Into<String>) -> Result<Self> {
        let cert_pem = cert_pem.into();
        let key_pem = key_pem.into();
        // Validate both PEM inputs immediately.
        let _ = KeyPair::from_pem(&key_pem)?;
        let _ = CertificateParams::from_ca_cert_pem(&cert_pem)?;
        let mesh_fingerprint = compute_mesh_fingerprint_from_ca_pem(&cert_pem)?;

        Ok(Self {
            cert_pem,
            key_pem,
            mesh_fingerprint,
        })
    }

    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }

    pub fn key_pem(&self) -> &str {
        &self.key_pem
    }

    pub fn mesh_fingerprint(&self) -> &str {
        &self.mesh_fingerprint
    }

    /// Issues a dual-purpose (TLS Server + TLS Client) Ed25519 certificate for a paired node.
    pub fn issue_node_certificate(
        &self,
        node_id: &NodeId,
        extra_ips: &[IpAddr],
    ) -> Result<NodeIdentity> {
        let ca_key = KeyPair::from_pem(&self.key_pem)?;
        let ca_params = CertificateParams::from_ca_cert_pem(&self.cert_pem)?;
        let ca_cert = ca_params.self_signed(&ca_key)?;

        let leaf_key = KeyPair::generate_for(&PKCS_ED25519)?;
        let mut leaf_params = CertificateParams::default();
        leaf_params.is_ca = IsCa::NoCa;
        leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf_params.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];

        let mut dn = DistinguishedName::new();
        dn.push(DnType::OrganizationName, "Symphony Local Mesh");
        dn.push(DnType::CommonName, node_id.as_str());
        leaf_params.distinguished_name = dn;

        let dns_node = Ia5String::try_from(format!("{}.symphony.local", node_id.as_str()))
            .map_err(|e| SymphonyError::Crypto(format!("invalid node DNS SAN: {e}")))?;
        let dns_localhost = Ia5String::try_from("localhost".to_string())
            .map_err(|e| SymphonyError::Crypto(format!("invalid localhost SAN: {e}")))?;
        let uri_san = Ia5String::try_from(format!("urn:symphony:node:{}", node_id.as_str()))
            .map_err(|e| SymphonyError::Crypto(format!("invalid URI SAN: {e}")))?;

        let mut sans = vec![
            SanType::DnsName(dns_node),
            SanType::DnsName(dns_localhost),
            SanType::URI(uri_san),
            SanType::IpAddress("127.0.0.1".parse().expect("valid loopback ipv4")),
            SanType::IpAddress("::1".parse().expect("valid loopback ipv6")),
        ];
        for ip in extra_ips {
            if !sans.contains(&SanType::IpAddress(*ip)) {
                sans.push(SanType::IpAddress(*ip));
            }
        }
        leaf_params.subject_alt_names = sans;

        let leaf_cert = leaf_params.signed_by(&leaf_key, &ca_cert, &ca_key)?;

        NodeIdentity::from_pem(
            node_id.clone(),
            leaf_cert.pem(),
            leaf_key.serialize_pem(),
            self.cert_pem.clone(),
        )
    }
}

/// TLS 1.3 mutual-authenticated identity bundle for a single Symphony node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeIdentity {
    pub node_id: NodeId,
    pub cert_pem: String,
    pub key_pem: String,
    pub ca_cert_pem: String,
    pub mesh_fingerprint: String,
    pub cert_sha256: String,
}

impl NodeIdentity {
    pub fn from_pem(
        node_id: NodeId,
        cert_pem: String,
        key_pem: String,
        ca_cert_pem: String,
    ) -> Result<Self> {
        let leaf_certs = parse_pem_certs(&cert_pem)?;
        let leaf_first = leaf_certs
            .first()
            .ok_or_else(|| SymphonyError::Crypto("empty node certificate PEM".into()))?;
        let _ = parse_pem_private_key(&key_pem)?;
        let (cert_node_id, cert_sha256) = extract_node_id_from_cert_der(leaf_first.as_ref())?;
        if cert_node_id != node_id {
            return Err(SymphonyError::Crypto(format!(
                "certificate NodeId '{cert_node_id}' does not match expected NodeId '{node_id}'"
            )));
        }
        let mesh_fingerprint = compute_mesh_fingerprint_from_ca_pem(&ca_cert_pem)?;

        Ok(Self {
            node_id,
            cert_pem,
            key_pem,
            ca_cert_pem,
            mesh_fingerprint,
            cert_sha256,
        })
    }

    /// DNS server name `<node_id>.symphony.local` used when connecting to a specific peer via mTLS.
    pub fn peer_dns_name(peer_id: &NodeId) -> String {
        format!("{}.symphony.local", peer_id.as_str())
    }

    /// Builds a strict TLS 1.3 `rustls::ServerConfig` requiring mutual client certificates
    /// signed by this mesh's Root CA, with `h2` and `http/1.1` ALPN enabled.
    pub fn build_mtls_server_config(&self) -> Result<Arc<ServerConfig>> {
        let provider = tls_crypto_provider();
        let root_store = build_root_store(&self.ca_cert_pem)?;

        let client_verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(root_store), provider.clone())
                .build()
                .map_err(|e| SymphonyError::Crypto(format!("client verifier build error: {e}")))?;

        let cert_chain = parse_pem_certs(&self.cert_pem)?;
        let private_key = parse_pem_private_key(&self.key_pem)?;

        let mut server_config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(client_verifier)
            .with_single_cert(cert_chain, private_key)?;

        server_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Arc::new(server_config))
    }

    /// Builds a TLS 1.3 `rustls::ServerConfig` for the Symphony mesh server that:
    /// - Cryptographically verifies client certificates presented by paired peers against the Mesh Root CA
    /// - Rejects invalid or rogue-CA client certificates during handshake
    /// - Allows unauthenticated TLS 1.3 handshakes solely so `/mesh/v1/pair/join` can run over encrypted TLS 1.3
    ///   (all `/mesh/v1/*` RPC routes enforce verified client certificates in middleware)
    /// - Includes the Mesh Root CA certificate in the presented chain so pairing clients can pin `mesh_fingerprint`.
    pub fn build_mesh_server_config_allowing_pairing(&self) -> Result<Arc<ServerConfig>> {
        let provider = tls_crypto_provider();
        let root_store = build_root_store(&self.ca_cert_pem)?;

        let client_verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(root_store), provider.clone())
                .allow_unauthenticated()
                .build()
                .map_err(|e| SymphonyError::Crypto(format!("client verifier build error: {e}")))?;

        let mut cert_chain = parse_pem_certs(&self.cert_pem)?;
        for ca_cert in parse_pem_certs(&self.ca_cert_pem)? {
            if !cert_chain.contains(&ca_cert) {
                cert_chain.push(ca_cert);
            }
        }
        let private_key = parse_pem_private_key(&self.key_pem)?;

        let mut server_config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(client_verifier)
            .with_single_cert(cert_chain, private_key)?;

        server_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Arc::new(server_config))
    }

    /// Builds a strict TLS 1.3 `rustls::ClientConfig` verifying peers against the Mesh Root CA
    /// and presenting this node's client certificate.
    pub fn build_mtls_client_config(&self) -> Result<Arc<ClientConfig>> {
        let provider = tls_crypto_provider();
        let root_store = build_root_store(&self.ca_cert_pem)?;
        let cert_chain = parse_pem_certs(&self.cert_pem)?;
        let private_key = parse_pem_private_key(&self.key_pem)?;

        let mut client_config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_root_certificates(root_store)
            .with_client_auth_cert(cert_chain, private_key)?;

        client_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Arc::new(client_config))
    }
}

#[allow(deprecated)]
fn tls_crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Ed25519 application-layer keypair for signing `CapabilityManifest` announcements.
pub struct ManifestSigningKey {
    signing_key: SigningKey,
}

impl ManifestSigningKey {
    pub fn generate() -> Self {
        let signing_key = SigningKey::generate(&mut OsRng);
        Self { signing_key }
    }

    pub fn from_bytes(secret_bytes: &[u8; 32]) -> Self {
        Self {
            signing_key: SigningKey::from_bytes(secret_bytes),
        }
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.signing_key.to_bytes()
    }

    pub fn public_key_hex(&self) -> String {
        hex::encode(self.signing_key.verifying_key().to_bytes())
    }

    pub fn sign_manifest(&self, manifest: CapabilityManifest) -> Result<SignedCapabilityManifest> {
        let issued_at = Utc::now();
        let payload = canonical_manifest_bytes(&manifest, issued_at)?;
        let signature: Signature = self.signing_key.sign(&payload);
        Ok(SignedCapabilityManifest {
            manifest,
            issued_at,
            public_key_hex: self.public_key_hex(),
            signature_hex: hex::encode(signature.to_bytes()),
        })
    }
}

/// Verifies the detached Ed25519 signature on a `SignedCapabilityManifest`.
pub fn verify_signed_manifest(signed: &SignedCapabilityManifest) -> Result<()> {
    let pk_bytes = hex::decode(&signed.public_key_hex)
        .map_err(|e| SymphonyError::Crypto(format!("invalid public key hex: {e}")))?;
    let pk_arr: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| SymphonyError::Crypto("Ed25519 public key must be 32 bytes".into()))?;
    let verifying_key = VerifyingKey::from_bytes(&pk_arr)
        .map_err(|e| SymphonyError::Crypto(format!("invalid Ed25519 public key: {e}")))?;

    let sig_bytes = hex::decode(&signed.signature_hex)
        .map_err(|e| SymphonyError::Crypto(format!("invalid signature hex: {e}")))?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| SymphonyError::Crypto("Ed25519 signature must be 64 bytes".into()))?;
    let signature = Signature::from_bytes(&sig_arr);

    let payload = canonical_manifest_bytes(&signed.manifest, signed.issued_at)?;
    verifying_key
        .verify(&payload, &signature)
        .map_err(|e| SymphonyError::Crypto(format!("manifest signature verification failed: {e}")))
}

fn canonical_manifest_bytes(
    manifest: &CapabilityManifest,
    issued_at: DateTime<Utc>,
) -> Result<Vec<u8>> {
    #[derive(Serialize)]
    struct CanonicalEnvelope<'a> {
        manifest: &'a CapabilityManifest,
        issued_at_rfc3339: String,
    }

    let env = CanonicalEnvelope {
        manifest,
        issued_at_rfc3339: issued_at.to_rfc3339(),
    };
    Ok(serde_json::to_vec(&env)?)
}

/// Short-lived (2-minute) QR / 6-digit PIN pairing ticket (PLAN.md §4.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingTicket {
    pub mesh_fingerprint: String,
    pub host_endpoint: String,
    pub pin_code: String,
    pub ephemeral_secret_b64: String,
    pub expires_at: DateTime<Utc>,
}

impl PairingTicket {
    /// Generates a pairing ticket valid for 120 seconds (PLAN.md §4.2).
    pub fn generate(
        mesh_fingerprint: impl Into<String>,
        host_endpoint: impl Into<String>,
    ) -> Self {
        let mut rng = OsRng;
        let pin_num: u32 = rng.gen_range(0..1_000_000);
        let mut secret = [0u8; 32];
        rng.fill(&mut secret);

        Self {
            mesh_fingerprint: mesh_fingerprint.into(),
            host_endpoint: host_endpoint.into(),
            pin_code: format!("{pin_num:06}"),
            ephemeral_secret_b64: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret),
            expires_at: Utc::now() + Duration::minutes(2),
        }
    }

    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        now >= self.expires_at
    }

    /// Formats a compact `symphony://pair?...` URI suitable for QR code rendering.
    pub fn to_qr_uri(&self) -> String {
        format!(
            "symphony://pair?fp={}&ep={}&pin={}&sec={}&exp={}",
            self.mesh_fingerprint,
            self.host_endpoint,
            self.pin_code,
            self.ephemeral_secret_b64,
            self.expires_at.timestamp()
        )
    }

    /// Parses a `symphony://pair?...` QR URI back into a `PairingTicket`.
    pub fn from_qr_uri(uri: &str) -> Result<Self> {
        let trimmed = uri.trim();
        let query = trimmed
            .strip_prefix("symphony://pair?")
            .or_else(|| trimmed.strip_prefix("symphony://pair/?"))
            .ok_or_else(|| {
                SymphonyError::Pairing("QR pairing URI must start with symphony://pair?".into())
            })?;

        let mut fp = None;
        let mut ep = None;
        let mut pin = None;
        let mut sec = None;
        let mut exp_ts: Option<i64> = None;

        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                match k {
                    "fp" => fp = Some(v.trim().to_ascii_lowercase()),
                    "ep" => ep = Some(v.trim().to_string()),
                    "pin" => pin = Some(v.trim().to_string()),
                    "sec" => sec = Some(v.trim().to_string()),
                    "exp" => {
                        exp_ts = v.trim().parse::<i64>().ok();
                    }
                    _ => {}
                }
            }
        }

        let mesh_fingerprint = fp
            .filter(|s| s.len() == 32 && s.chars().all(|c| c.is_ascii_hexdigit()))
            .ok_or_else(|| SymphonyError::Pairing("invalid or missing fp in pairing URI".into()))?;
        let host_endpoint = ep
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SymphonyError::Pairing("missing ep in pairing URI".into()))?;
        let pin_code = pin
            .filter(|s| s.len() == 6 && s.chars().all(|c| c.is_ascii_digit()))
            .ok_or_else(|| SymphonyError::Pairing("invalid 6-digit pin in pairing URI".into()))?;
        let ephemeral_secret_b64 = sec
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SymphonyError::Pairing("missing sec in pairing URI".into()))?;
        let ts = exp_ts
            .ok_or_else(|| SymphonyError::Pairing("invalid exp timestamp in pairing URI".into()))?;
        let expires_at = DateTime::from_timestamp(ts, 0)
            .ok_or_else(|| SymphonyError::Pairing("out-of-range exp timestamp".into()))?;

        Ok(Self {
            mesh_fingerprint,
            host_endpoint,
            pin_code,
            ephemeral_secret_b64,
            expires_at,
        })
    }

    /// Computes a deterministic PIN-bound proof for 6-digit PIN pairing over TLS 1.3.
    pub fn compute_pin_proof(
        mesh_fingerprint: &str,
        joiner_node_id: &NodeId,
        entered_pin: &str,
    ) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"symphony-pin-v1:");
        hasher.update(mesh_fingerprint.trim().to_ascii_lowercase().as_bytes());
        hasher.update(b":");
        hasher.update(joiner_node_id.as_str().as_bytes());
        hasher.update(b":");
        hasher.update(entered_pin.trim().as_bytes());
        hex::encode(hasher.finalize())
    }

    /// Verifies a 6-digit PIN proof within the 2-minute TTL window.
    pub fn verify_pin_proof(
        &self,
        joiner_node_id: &NodeId,
        candidate_pin_proof_hex: &str,
        now: DateTime<Utc>,
    ) -> Result<()> {
        if self.is_expired(now) {
            return Err(SymphonyError::Pairing("pairing ticket has expired".into()));
        }
        let expected =
            Self::compute_pin_proof(&self.mesh_fingerprint, joiner_node_id, &self.pin_code);
        if !constant_time_eq(expected.as_bytes(), candidate_pin_proof_hex.as_bytes()) {
            return Err(SymphonyError::Pairing("invalid 6-digit pairing PIN".into()));
        }
        Ok(())
    }

    /// Computes a deterministic enrollment proof binding the joiner's `NodeId` to the PIN and secret.
    pub fn compute_join_proof(&self, joiner_node_id: &NodeId, entered_pin: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.mesh_fingerprint.as_bytes());
        hasher.update(b":");
        hasher.update(joiner_node_id.as_str().as_bytes());
        hasher.update(b":");
        hasher.update(entered_pin.as_bytes());
        hasher.update(b":");
        hasher.update(self.ephemeral_secret_b64.as_bytes());
        hex::encode(hasher.finalize())
    }

    /// Verifies a joiner's proof and checks the 2-minute TTL window.
    pub fn verify_join_proof(
        &self,
        joiner_node_id: &NodeId,
        candidate_proof_hex: &str,
        now: DateTime<Utc>,
    ) -> Result<()> {
        if self.is_expired(now) {
            return Err(SymphonyError::Pairing("pairing ticket has expired".into()));
        }
        let expected = self.compute_join_proof(joiner_node_id, &self.pin_code);
        if !constant_time_eq(expected.as_bytes(), candidate_proof_hex.as_bytes()) {
            return Err(SymphonyError::Pairing(
                "invalid pairing PIN or secret proof".into(),
            ));
        }
        Ok(())
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Pluggable secret storage abstraction so desktop/mobile targets can persist Root CA
/// and node private keys in OS keychains (macOS Keychain, Linux Secret Service, Android Keystore)
/// or restricted `0600` local files in headless/dev environments.
pub trait SecretStore: Send + Sync {
    fn put_secret(&self, key: &str, value: &[u8]) -> Result<()>;
    fn get_secret(&self, key: &str) -> Result<Option<Vec<u8>>>;
    fn delete_secret(&self, key: &str) -> Result<()>;
}

/// Restricted-permission (`0600` on Unix) filesystem secret store for headless/dev use.
pub struct FileSecretStore {
    dir: PathBuf,
}

impl FileSecretStore {
    pub fn new(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self { dir })
    }

    fn path_for(&self, key: &str) -> Result<PathBuf> {
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        {
            return Err(SymphonyError::Validation(format!(
                "invalid secret key name: {key}"
            )));
        }
        Ok(self.dir.join(format!("{key}.secret")))
    }
}

impl SecretStore for FileSecretStore {
    fn put_secret(&self, key: &str, value: &[u8]) -> Result<()> {
        let path = self.path_for(key)?;
        fs::write(&path, value)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    fn get_secret(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let path = self.path_for(key)?;
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(SymphonyError::Io(e)),
        }
    }

    fn delete_secret(&self, key: &str) -> Result<()> {
        let path = self.path_for(key)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(SymphonyError::Io(e)),
        }
    }
}

/// Extracts `(NodeId, cert_sha256_hex)` from a verified X.509 DER peer certificate.
pub fn extract_node_id_from_cert_der(cert_der: &[u8]) -> Result<(NodeId, String)> {
    let cert_sha256 = sha256_hex(cert_der);
    let (_, parsed) = x509_parser::parse_x509_certificate(cert_der)
        .map_err(|e| SymphonyError::Crypto(format!("failed to parse peer X.509 DER: {e}")))?;

    if let Ok(Some(san_ext)) = parsed.subject_alternative_name() {
        for gn in &san_ext.value.general_names {
            if let GeneralName::URI(uri) = gn {
                if let Some(raw_id) = uri.strip_prefix("urn:symphony:node:") {
                    if let Ok(id) = NodeId::new(raw_id) {
                        return Ok((id, cert_sha256));
                    }
                }
            }
        }
    }

    for cn in parsed.subject().iter_common_name() {
        if let Ok(cn_str) = cn.as_str() {
            if let Ok(id) = NodeId::new(cn_str) {
                return Ok((id, cert_sha256));
            }
        }
    }

    Err(SymphonyError::Crypto(
        "peer X.509 certificate does not contain a valid Symphony NodeId".into(),
    ))
}

#[derive(Debug)]
struct PairingMeshCertVerifier {
    expected_mesh_fingerprint: Option<String>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PairingMeshCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsError> {
        let ca_cert = intermediates
            .last()
            .ok_or_else(|| TlsError::General("issuer did not present Mesh Root CA".into()))?;
        let presented_fp = sha256_hex(ca_cert.as_ref())[..32].to_string();

        if let Some(ref expected) = self.expected_mesh_fingerprint {
            let clean_expected = expected.trim().to_ascii_lowercase();
            if !constant_time_eq(presented_fp.as_bytes(), clean_expected.as_bytes()) {
                return Err(TlsError::General(format!(
                    "mesh fingerprint mismatch: expected {clean_expected}, server presented {presented_fp}"
                )));
            }
        }

        let mut roots = RootCertStore::empty();
        roots
            .add(ca_cert.clone().into_owned())
            .map_err(|e| TlsError::General(format!("invalid presented Mesh Root CA: {e}")))?;

        let verifier =
            WebPkiServerVerifier::builder_with_provider(Arc::new(roots), self.provider.clone())
                .build()
                .map_err(|e| TlsError::General(format!("verifier build failed: {e}")))?;

        // Every Symphony node certificate carries `DNS:localhost` in its SAN list.
        let localhost_name = ServerName::try_from("localhost")
            .map_err(|_| TlsError::General("invalid localhost server name".into()))?;

        verifier.verify_server_cert(
            end_entity,
            intermediates,
            &localhost_name,
            ocsp_response,
            now,
        )
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("TLS 1.2 is disabled in Symphony".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Builds a TLS 1.3 `ClientConfig` used strictly during initial QR/PIN pairing enrollment.
/// Verifies the server's Ed25519 X.509 chain and pins `expected_mesh_fingerprint` when provided.
pub fn build_pairing_tls_client_config(
    expected_mesh_fingerprint: Option<String>,
) -> Result<Arc<ClientConfig>> {
    let provider = tls_crypto_provider();
    let verifier = Arc::new(PairingMeshCertVerifier {
        expected_mesh_fingerprint,
        provider: provider.clone(),
    });

    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
}

/// Native OS keychain adapter (`Keychain` on macOS via `/usr/bin/security`,
/// `Secret Service` on Linux via `secret-tool`).
pub struct OsKeychainSecretStore {
    #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
    service_name: String,
}

impl OsKeychainSecretStore {
    pub fn new(service_name: impl Into<String>) -> Self {
        Self {
            service_name: service_name.into(),
        }
    }

    /// Probes whether the platform keychain is unlocked and reachable without interactive prompts.
    pub fn is_available(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            if !Path::new("/usr/bin/security").is_file() {
                return false;
            }
            std::process::Command::new("/usr/bin/security")
                .arg("default-keychain")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }
        #[cfg(target_os = "linux")]
        {
            let has_dbus = std::env::var("DBUS_SESSION_BUS_ADDRESS")
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false);
            if !has_dbus {
                return false;
            }
            std::process::Command::new("secret-tool")
                .arg("--version")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok()
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            false
        }
    }
}

impl SecretStore for OsKeychainSecretStore {
    fn put_secret(&self, key: &str, value: &[u8]) -> Result<()> {
        let hex_val = hex::encode(value);
        #[cfg(target_os = "macos")]
        {
            let status = std::process::Command::new("/usr/bin/security")
                .args([
                    "add-generic-password",
                    "-U",
                    "-s",
                    &self.service_name,
                    "-a",
                    key,
                    "-w",
                    &hex_val,
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map_err(|e| SymphonyError::Crypto(format!("macOS security CLI failed: {e}")))?;
            if !status.success() {
                return Err(SymphonyError::Crypto(
                    "macOS Keychain rejected add-generic-password".into(),
                ));
            }
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        {
            use std::io::Write;
            let mut child = std::process::Command::new("secret-tool")
                .args([
                    "store",
                    &format!("--label=Symphony Mesh ({key})"),
                    "symphony_service",
                    &self.service_name,
                    "symphony_key",
                    key,
                ])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| SymphonyError::Crypto(format!("secret-tool spawn failed: {e}")))?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(hex_val.as_bytes())?;
            }
            let status = child
                .wait()
                .map_err(|e| SymphonyError::Crypto(format!("secret-tool wait failed: {e}")))?;
            if !status.success() {
                return Err(SymphonyError::Crypto(
                    "Linux Secret Service rejected secret-tool store".into(),
                ));
            }
            return Ok(());
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = (key, hex_val);
            Err(SymphonyError::Crypto(
                "OS keychain not supported on this target".into(),
            ))
        }
    }

    fn get_secret(&self, key: &str) -> Result<Option<Vec<u8>>> {
        #[cfg(target_os = "macos")]
        {
            let output = std::process::Command::new("/usr/bin/security")
                .args([
                    "find-generic-password",
                    "-s",
                    &self.service_name,
                    "-a",
                    key,
                    "-w",
                ])
                .output()
                .map_err(|e| SymphonyError::Crypto(format!("macOS security CLI failed: {e}")))?;
            if !output.status.success() {
                return Ok(None);
            }
            let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if raw.is_empty() {
                return Ok(None);
            }
            let decoded = hex::decode(&raw)
                .map_err(|e| SymphonyError::Crypto(format!("invalid keychain hex secret: {e}")))?;
            return Ok(Some(decoded));
        }
        #[cfg(target_os = "linux")]
        {
            let output = std::process::Command::new("secret-tool")
                .args([
                    "lookup",
                    "symphony_service",
                    &self.service_name,
                    "symphony_key",
                    key,
                ])
                .output()
                .map_err(|e| SymphonyError::Crypto(format!("secret-tool lookup failed: {e}")))?;
            if !output.status.success() {
                return Ok(None);
            }
            let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if raw.is_empty() {
                return Ok(None);
            }
            let decoded = hex::decode(&raw)
                .map_err(|e| SymphonyError::Crypto(format!("invalid secret-tool hex: {e}")))?;
            return Ok(Some(decoded));
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = key;
            Ok(None)
        }
    }

    fn delete_secret(&self, key: &str) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("/usr/bin/security")
                .args([
                    "delete-generic-password",
                    "-s",
                    &self.service_name,
                    "-a",
                    key,
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        {
            let _ = std::process::Command::new("secret-tool")
                .args([
                    "clear",
                    "symphony_service",
                    &self.service_name,
                    "symphony_key",
                    key,
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            return Ok(());
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = key;
            Ok(())
        }
    }
}

type RegisteredSecretStoreEntry = (Arc<dyn SecretStore>, &'static str);

static EXTERNAL_SECRET_STORE: std::sync::OnceLock<
    std::sync::RwLock<Option<RegisteredSecretStoreEntry>>,
> = std::sync::OnceLock::new();

fn external_secret_cell() -> &'static std::sync::RwLock<Option<RegisteredSecretStoreEntry>> {
    EXTERNAL_SECRET_STORE.get_or_init(|| std::sync::RwLock::new(None))
}

/// Registers a platform-native hardware secret store (such as Android Keystore AES-256-GCM via JNI)
/// so `AutoSecretStore` uses hardware-backed key wrapping automatically.
pub fn register_platform_secret_store(store: Arc<dyn SecretStore>, backend_label: &'static str) {
    if let Ok(mut guard) = external_secret_cell().write() {
        *guard = Some((store, backend_label));
    }
}

fn get_registered_secret_store() -> Option<RegisteredSecretStoreEntry> {
    external_secret_cell().read().ok().and_then(|g| g.clone())
}

/// Resilient secret store that uses the OS Keychain (`macOS Keychain` / `Linux Secret Service` / `Android Keystore`)
/// when available and falls back automatically to restricted `0600` local files (`FileSecretStore`).
pub struct AutoSecretStore {
    external: Option<RegisteredSecretStoreEntry>,
    keychain: Option<OsKeychainSecretStore>,
    file_fallback: FileSecretStore,
}

impl AutoSecretStore {
    pub fn open(certs_dir: impl AsRef<Path>) -> Result<Self> {
        let certs_path = certs_dir.as_ref().to_path_buf();
        let file_fallback = FileSecretStore::new(&certs_path)?;

        let mode = std::env::var("SYMPHONY_SECRET_BACKEND")
            .unwrap_or_else(|_| "auto".to_string())
            .to_ascii_lowercase();

        let canon_str = certs_path
            .canonicalize()
            .unwrap_or_else(|_| certs_path.clone())
            .to_string_lossy()
            .to_string();
        let temp_dir_str = std::env::temp_dir()
            .canonicalize()
            .unwrap_or_else(|_| std::env::temp_dir())
            .to_string_lossy()
            .to_string();

        // Avoid polluting the user's login keychain during temporary test runs unless explicitly requested.
        let is_ephemeral_temp = canon_str.starts_with(&temp_dir_str) || canon_str.starts_with("/tmp/");

        let (external, keychain) = if mode == "file" || (mode == "auto" && is_ephemeral_temp) {
            (None, None)
        } else if let Some(ext) = get_registered_secret_store() {
            (Some(ext), None)
        } else {
            let scope_id = &sha256_hex(canon_str.as_bytes())[..12];
            let kc = OsKeychainSecretStore::new(format!("dev.symphony.mesh.{scope_id}"));
            if kc.is_available() {
                (None, Some(kc))
            } else {
                (None, None)
            }
        };

        Ok(Self {
            external,
            keychain,
            file_fallback,
        })
    }

    pub fn open_file_only(certs_dir: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            external: None,
            keychain: None,
            file_fallback: FileSecretStore::new(certs_dir)?,
        })
    }

    pub fn active_backend_name(&self) -> &'static str {
        if let Some((_, label)) = self.external {
            label
        } else if self.keychain.is_some() {
            "os_keychain"
        } else {
            "file_0600"
        }
    }
}

impl SecretStore for AutoSecretStore {
    fn put_secret(&self, key: &str, value: &[u8]) -> Result<()> {
        if let Some((ref ext, _)) = self.external {
            if ext.put_secret(key, value).is_ok() {
                let _ = self.file_fallback.put_secret(key, value);
                return Ok(());
            }
        }
        if let Some(ref kc) = self.keychain {
            if kc.put_secret(key, value).is_ok() {
                // Keep 0600 fallback synchronized so headless daemons (e.g. launchd/systemd before GUI unlock) also boot cleanly.
                let _ = self.file_fallback.put_secret(key, value);
                return Ok(());
            }
        }
        self.file_fallback.put_secret(key, value)
    }

    fn get_secret(&self, key: &str) -> Result<Option<Vec<u8>>> {
        if let Some((ref ext, _)) = self.external {
            if let Ok(Some(bytes)) = ext.get_secret(key) {
                return Ok(Some(bytes));
            }
        }
        if let Some(ref kc) = self.keychain {
            if let Ok(Some(bytes)) = kc.get_secret(key) {
                return Ok(Some(bytes));
            }
        }
        self.file_fallback.get_secret(key)
    }

    fn delete_secret(&self, key: &str) -> Result<()> {
        if let Some((ref ext, _)) = self.external {
            let _ = ext.delete_secret(key);
        }
        if let Some(ref kc) = self.keychain {
            let _ = kc.delete_secret(key);
        }
        self.file_fallback.delete_secret(key)
    }
}

/// Complete loaded cryptographic material for a Symphony node.
pub struct MeshCredentials {
    pub identity: NodeIdentity,
    pub root_ca: Option<MeshRootCa>,
    pub manifest_signer: ManifestSigningKey,
    pub secret_backend: &'static str,
}

/// High-level manager for bootstrapping a new Mesh Root CA, loading persistent node mTLS identities,
/// and adopting newly issued certificates when pairing into an existing mesh.
pub struct MeshCredentialStore {
    secrets: AutoSecretStore,
}

impl MeshCredentialStore {
    pub fn open(certs_dir: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            secrets: AutoSecretStore::open(certs_dir)?,
        })
    }

    pub fn open_file_only(certs_dir: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            secrets: AutoSecretStore::open_file_only(certs_dir)?,
        })
    }

    pub fn active_backend_name(&self) -> &'static str {
        self.secrets.active_backend_name()
    }

    pub fn load_or_bootstrap(
        &self,
        node_id: &NodeId,
        extra_ips: &[IpAddr],
    ) -> Result<MeshCredentials> {
        let manifest_signer = match self.secrets.get_secret("manifest_signing_key")? {
            Some(bytes) if bytes.len() == 32 => {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(&bytes);
                ManifestSigningKey::from_bytes(&arr)
            }
            _ => {
                let generated = ManifestSigningKey::generate();
                self.secrets
                    .put_secret("manifest_signing_key", &generated.to_bytes())?;
                generated
            }
        };

        let maybe_root_ca = match (
            self.secrets.get_secret("mesh_root_ca_cert")?,
            self.secrets.get_secret("mesh_root_ca_key")?,
        ) {
            (Some(cert_b), Some(key_b)) => {
                let cert_pem = String::from_utf8(cert_b)
                    .map_err(|e| SymphonyError::Crypto(format!("invalid CA cert UTF-8: {e}")))?;
                let key_pem = String::from_utf8(key_b)
                    .map_err(|e| SymphonyError::Crypto(format!("invalid CA key UTF-8: {e}")))?;
                Some(MeshRootCa::from_pem(cert_pem, key_pem)?)
            }
            _ => None,
        };

        // Check for an already-persisted NodeIdentity matching `node_id`.
        if let (Some(cert_b), Some(key_b), Some(ca_b)) = (
            self.secrets.get_secret("node_identity_cert")?,
            self.secrets.get_secret("node_identity_key")?,
            self.secrets.get_secret("node_identity_ca_cert")?,
        ) {
            let cert_pem = String::from_utf8(cert_b)
                .map_err(|e| SymphonyError::Crypto(format!("invalid node cert UTF-8: {e}")))?;
            let key_pem = String::from_utf8(key_b)
                .map_err(|e| SymphonyError::Crypto(format!("invalid node key UTF-8: {e}")))?;
            let ca_pem = String::from_utf8(ca_b)
                .map_err(|e| SymphonyError::Crypto(format!("invalid node CA UTF-8: {e}")))?;

            if let Ok(identity) = NodeIdentity::from_pem(node_id.clone(), cert_pem, key_pem, ca_pem)
            {
                let matching_ca = maybe_root_ca
                    .filter(|ca| ca.mesh_fingerprint() == identity.mesh_fingerprint);
                return Ok(MeshCredentials {
                    identity,
                    root_ca: matching_ca,
                    manifest_signer,
                    secret_backend: self.secrets.active_backend_name(),
                });
            }
        }

        // Otherwise bootstrap (or re-issue from existing local Root CA).
        let root_ca = match maybe_root_ca {
            Some(ca) => ca,
            None => {
                let generated = MeshRootCa::generate("local")?;
                self.secrets
                    .put_secret("mesh_root_ca_cert", generated.cert_pem().as_bytes())?;
                self.secrets
                    .put_secret("mesh_root_ca_key", generated.key_pem().as_bytes())?;
                generated
            }
        };

        let identity = root_ca.issue_node_certificate(node_id, extra_ips)?;
        self.persist_identity(&identity)?;

        Ok(MeshCredentials {
            identity,
            root_ca: Some(root_ca),
            manifest_signer,
            secret_backend: self.secrets.active_backend_name(),
        })
    }

    /// Adopts a `NodeIdentity` issued by a remote peer's Mesh Root CA during QR/PIN pairing.
    pub fn adopt_joined_identity(&self, identity: &NodeIdentity) -> Result<()> {
        self.persist_identity(identity)?;
        // If our previous local Root CA belongs to a different standalone bootstrap mesh, remove its private key
        // so this node cleanly operates as a member of the joined mesh.
        if let Some(ca_cert_b) = self.secrets.get_secret("mesh_root_ca_cert")? {
            if let Ok(ca_pem) = String::from_utf8(ca_cert_b) {
                if let Ok(fp) = compute_mesh_fingerprint_from_ca_pem(&ca_pem) {
                    if fp != identity.mesh_fingerprint {
                        let _ = self.secrets.delete_secret("mesh_root_ca_cert");
                        let _ = self.secrets.delete_secret("mesh_root_ca_key");
                    }
                }
            }
        }
        Ok(())
    }

    fn persist_identity(&self, identity: &NodeIdentity) -> Result<()> {
        self.secrets
            .put_secret("node_identity_cert", identity.cert_pem.as_bytes())?;
        self.secrets
            .put_secret("node_identity_key", identity.key_pem.as_bytes())?;
        self.secrets
            .put_secret("node_identity_ca_cert", identity.ca_cert_pem.as_bytes())?;
        Ok(())
    }
}

fn build_root_store(ca_cert_pem: &str) -> Result<RootCertStore> {
    let mut store = RootCertStore::empty();
    for cert in parse_pem_certs(ca_cert_pem)? {
        store.add(cert)?;
    }
    Ok(store)
}

fn parse_pem_certs(pem: &str) -> Result<Vec<CertificateDer<'static>>> {
    let mut reader = std::io::BufReader::new(pem.as_bytes());
    let certs: std::result::Result<Vec<_>, _> = rustls_pemfile::certs(&mut reader).collect();
    let certs = certs?;
    if certs.is_empty() {
        return Err(SymphonyError::Crypto("no PEM certificates found".into()));
    }
    Ok(certs)
}

fn parse_pem_private_key(pem: &str) -> Result<PrivateKeyDer<'static>> {
    let mut reader = std::io::BufReader::new(pem.as_bytes());
    rustls_pemfile::private_key(&mut reader)?
        .ok_or_else(|| SymphonyError::Crypto("no private key found in PEM".into()))
}
