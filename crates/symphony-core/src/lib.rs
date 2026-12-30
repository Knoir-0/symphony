//! `symphony-core` — Shared domain models, wire protocol schemas, Ed25519/mTLS 1.3
//! cryptography, and event-sourced SQLite WAL persistence for the Symphony mesh.

pub mod config;
pub mod crypto;
pub mod domain;
pub mod error;
pub mod error_log;
pub mod notifications;
pub mod permissions;
pub mod protocol;
pub mod schedule;
pub mod store;

pub use config::{
    NodeConfig, SymphonyPaths, WebSearchConfig, WebSearchConfigStatus, WebSearchConfigUpdate,
};
pub use error::{Result, SymphonyError};
pub use error_log::{ErrorLogEntry, ErrorLogLevel};
pub use notifications::{
    NotificationCategory, NotificationDeepLink, NotificationPreferences, NotificationRecord,
    NotificationResolution, NotificationSeverity, NotificationSummary, NotificationUpsertInput,
};
pub use store::{
    memory_path_matches_prefix, normalize_memory_path, normalize_memory_prefix, SymphonyStore,
};

#[cfg(test)]
mod tests {
    use chrono::{Duration, Utc};
    use rustls::pki_types::ServerName;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    use crate::crypto::{
        verify_signed_manifest, FileSecretStore, ManifestSigningKey, MeshRootCa, NodeIdentity,
        PairingTicket, SecretStore,
    };
    use crate::domain::{
        ArtifactKind, CapabilityManifest, ComputeTelemetry, ConductorScore, ConductorWeights,
        CpuArch, GoalStatus, HardwareFitBadge, MessageRole, ModelCatalogEntry, NodeCapability,
        NodeId, NodeLifecycleState, OsFamily, PlatformTarget, PowerTelemetry, TaskPacket,
        TaskStatus, ThermalStatus, YieldReason,
    };
    use crate::protocol::MdnsTxtRecord;
    use crate::store::SymphonyStore;

    fn sample_manifest(
        node_id: &str,
        params_b: u16,
        context_length: u32,
        tps: f32,
        on_ac: bool,
    ) -> CapabilityManifest {
        CapabilityManifest {
            node_id: NodeId::new(node_id).expect("valid node id"),
            display_name: node_id.to_string(),
            os: OsFamily::Macos,
            arch: CpuArch::Arm64,
            state: NodeLifecycleState::IdleEligible,
            power: PowerTelemetry {
                on_ac,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: None,
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
            compute: ComputeTelemetry {
                share_enabled: true,
                loaded_model: Some("qwen2.5-coder-32b-q4_k_m".into()),
                param_billions: params_b,
                context_length,
                bench_tok_per_sec: tps,
                free_mem_mb: 32_000,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: vec![
                NodeCapability::Inference,
                NodeCapability::CodeExec,
                NodeCapability::LanModelCache,
            ],
        }
    }

    #[test]
    fn capability_manifest_matches_plan_schema() {
        let manifest = sample_manifest("node_macos_arm64", 32, 32_768, 28.4, true);
        let json = serde_json::to_value(&manifest).expect("serialize manifest");
        assert_eq!(json["node_id"], "node_macos_arm64");
        assert_eq!(json["os"], "macos");
        assert_eq!(json["arch"], "arm64");
        assert_eq!(json["state"], "IDLE_ELIGIBLE");
        assert_eq!(json["power"]["thermal"], "nominal");
        assert_eq!(json["capabilities"][1], "code_exec");
    }

    #[test]
    fn lifecycle_state_machine_enforces_valid_transitions() {
        let s = NodeLifecycleState::ActiveUser;
        let s = s
            .transition_to(NodeLifecycleState::IdleEligible)
            .expect("active -> idle");
        let s = s
            .transition_to(NodeLifecycleState::Computing)
            .expect("idle -> computing");
        let s = s
            .transition_to(NodeLifecycleState::Yielding)
            .expect("computing -> yielding");
        let s = s
            .transition_to(NodeLifecycleState::ActiveUser)
            .expect("yielding -> active");
        assert_eq!(s, NodeLifecycleState::ActiveUser);

        // ActiveUser cannot jump straight into Computing without passing idle/power/thermal checks.
        assert!(NodeLifecycleState::ActiveUser
            .transition_to(NodeLifecycleState::Computing)
            .is_err());
    }

    #[test]
    fn conductor_election_prefers_large_plugged_in_hosts_over_smaller_workers() {
        let weights = ConductorWeights::default();
        let macos = ConductorScore::evaluate(
            &sample_manifest("node_macos", 32, 32_768, 30.0, true),
            PlatformTarget::Macos,
            &weights,
        )
        .expect("macos eligible");

        let linux_x86 = ConductorScore::evaluate(
            &sample_manifest("node_linux_x86", 14, 16_384, 18.0, true),
            PlatformTarget::LinuxX86_64,
            &weights,
        )
        .expect("linux x86_64 eligible");

        let linux_arm64 = ConductorScore::evaluate(
            &sample_manifest("node_linux_arm64", 7, 8_192, 6.0, true),
            PlatformTarget::LinuxArm64,
            &weights,
        )
        .expect("linux arm64 eligible");

        let android = ConductorScore::evaluate(
            &sample_manifest("node_android", 3, 8_192, 11.0, true),
            PlatformTarget::Android,
            &weights,
        )
        .expect("android eligible");

        assert!(macos.total_score > linux_x86.total_score);
        assert!(linux_x86.total_score > linux_arm64.total_score);
        assert!(linux_arm64.total_score > android.total_score);
    }

    #[test]
    fn mdns_txt_record_rejects_extra_metadata_leakage() {
        let node_id = NodeId::new("node_linux_x86").unwrap();
        let txt = MdnsTxtRecord::new(node_id.clone(), "0123456789abcdef0123456789abcdef");
        let mut pairs = txt.to_txt_pairs();
        let decoded = MdnsTxtRecord::from_txt_pairs(&pairs).expect("valid minimal TXT");
        assert_eq!(decoded.node_id, node_id);

        pairs.insert("hostname".into(), "secret-host".into());
        assert!(MdnsTxtRecord::from_txt_pairs(&pairs).is_err());
    }

    #[test]
    fn ed25519_manifest_signing_and_pairing_ticket_verification() {
        let signer = ManifestSigningKey::generate();
        let manifest = sample_manifest("node_macos_arm64", 32, 32_768, 35.0, true);
        let mut signed = signer.sign_manifest(manifest).expect("sign");
        verify_signed_manifest(&signed).expect("signature valid");

        // Tampering with capabilities must invalidate the signature.
        signed.manifest.compute.param_billions = 70;
        assert!(verify_signed_manifest(&signed).is_err());

        // Pairing PIN proof + 2-minute TTL check.
        let ticket =
            PairingTicket::generate("abcdef0123456789abcdef0123456789", "192.168.1.10:51740");
        assert_eq!(ticket.pin_code.len(), 6);
        let joiner = NodeId::new("node_linux_x86").unwrap();
        let proof = ticket.compute_join_proof(&joiner, &ticket.pin_code);
        ticket
            .verify_join_proof(&joiner, &proof, Utc::now())
            .expect("valid join proof");
        assert!(ticket
            .verify_join_proof(&joiner, "badproof", Utc::now())
            .is_err());
        assert!(ticket
            .verify_join_proof(&joiner, &proof, Utc::now() + Duration::minutes(3))
            .is_err());
    }

    #[tokio::test]
    async fn mtls_tls13_mutual_handshake_succeeds_for_same_mesh_and_rejects_rogue_ca() {
        let root_ca = MeshRootCa::generate("home-mesh").expect("generate root CA");
        // Verify PEM roundtrip preserves mesh fingerprint and signing ability.
        let restored_ca =
            MeshRootCa::from_pem(root_ca.cert_pem(), root_ca.key_pem()).expect("restore CA");
        assert_eq!(root_ca.mesh_fingerprint(), restored_ca.mesh_fingerprint());

        let conductor_id = NodeId::new("node_conductor").unwrap();
        let worker_id = NodeId::new("node_worker").unwrap();
        let conductor_ident = root_ca
            .issue_node_certificate(&conductor_id, &[])
            .expect("issue conductor cert");
        let worker_ident = restored_ca
            .issue_node_certificate(&worker_id, &[])
            .expect("issue worker cert from restored CA");

        let server_cfg = conductor_ident
            .build_mtls_server_config()
            .expect("server mTLS config");
        let client_cfg = worker_ident
            .build_mtls_client_config()
            .expect("client mTLS config");

        let acceptor = TlsAcceptor::from(server_cfg.clone());
        let connector = TlsConnector::from(client_cfg);

        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        let server_name = ServerName::try_from(NodeIdentity::peer_dns_name(&conductor_id)).unwrap();

        let server_task = tokio::spawn(async move {
            let mut tls_stream = acceptor.accept(server_io).await.expect("mTLS accept");
            let mut buf = [0u8; 4];
            tls_stream.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"ping");
            tls_stream.write_all(b"pong").await.unwrap();
            tls_stream.shutdown().await.unwrap();
        });

        let mut client_tls = connector
            .connect(server_name.clone(), client_io)
            .await
            .expect("mTLS connect");
        client_tls.write_all(b"ping").await.unwrap();
        let mut reply = [0u8; 4];
        client_tls.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"pong");
        server_task.await.unwrap();

        // Now verify a node signed by a *rogue* Root CA is rejected during TLS 1.3 handshake.
        let rogue_ca = MeshRootCa::generate("rogue-mesh").unwrap();
        let rogue_ident = rogue_ca
            .issue_node_certificate(&NodeId::new("node_intruder").unwrap(), &[])
            .unwrap();
        // Even if the intruder trusts our CA for server verification, their client cert is untrusted.
        let intruder_with_our_root = NodeIdentity::from_pem(
            rogue_ident.node_id,
            rogue_ident.cert_pem,
            rogue_ident.key_pem,
            root_ca.cert_pem().to_string(),
        )
        .unwrap();
        let rogue_connector =
            TlsConnector::from(intruder_with_our_root.build_mtls_client_config().unwrap());
        let acceptor2 = TlsAcceptor::from(server_cfg);
        let (rogue_io, server_io2) = tokio::io::duplex(16 * 1024);

        let server_reject = tokio::spawn(async move { acceptor2.accept(server_io2).await });
        let client_attempt = tokio::spawn(async move {
            let mut s = rogue_connector.connect(server_name, rogue_io).await?;
            let mut b = [0u8; 1];
            s.read(&mut b).await
        });

        let srv_res = server_reject.await.unwrap();
        let cli_res = client_attempt.await.unwrap();
        assert!(
            srv_res.is_err() || cli_res.is_err(),
            "rogue client certificate must fail mutual TLS"
        );
    }

    #[test]
    fn sqlite_wal_store_persists_dag_leases_yields_and_event_log() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let db_path = tmp.path().join("symphony_test.db");
        let store = SymphonyStore::open(&db_path).expect("open store");
        assert_eq!(store.journal_mode().expect("journal mode"), "wal");

        let ws = store
            .register_workspace("symphony", "/Users/dev/symphony", "main")
            .expect("register workspace");
        assert_eq!(store.list_workspaces().unwrap().len(), 1);

        let conductor = NodeId::new("node_macos").unwrap();
        let worker = NodeId::new("node_linux_x86").unwrap();

        let goal = store
            .create_goal(
                Some(ws.id),
                "Add OAuth refresh",
                "Implement OAuth token refresh and unit tests",
                Some(conductor.clone()),
            )
            .expect("create goal");
        store
            .update_goal_status(goal.id, GoalStatus::Running)
            .expect("mark goal running");

        let packet = TaskPacket {
            instructions: "Draft unit tests for token refresh".into(),
            target_files: vec!["src/auth/refresh.rs".into()],
            interfaces_summary: "pub async fn refresh_token(...)".into(),
            constraints: vec!["No external network calls".into()],
            acceptance_checks: vec!["cargo test -p auth".into()],
            max_context_tokens: 8_192,
        };
        let task = store
            .create_task(goal.id, None, "Draft refresh unit tests", vec![], packet)
            .expect("create ready task");
        assert_eq!(task.status, TaskStatus::Ready);

        // Lease to Linux x86_64 worker, then simulate game launch -> fast yield -> re-queue!
        let lease = store
            .acquire_task_lease(task.id, &worker, 120)
            .expect("lease task");
        let _run = store
            .record_run_start(task.id, lease.id, &worker, "qwen2.5-coder-14b-q4_k_m")
            .expect("record run");

        store
            .yield_task_lease(lease.id, YieldReason::GameStarted)
            .expect("yield task lease");

        let tasks = store.list_tasks_for_goal(goal.id).expect("list tasks");
        assert_eq!(tasks[0].status, TaskStatus::YieldedRequeued);
        assert_eq!(tasks[0].retry_count, 1);
        assert!(tasks[0].assigned_node_id.is_none());

        // Another node (Conductor) can immediately re-lease the yielded task!
        let releasenode = store
            .acquire_task_lease(task.id, &conductor, 120)
            .expect("re-acquire yielded task");
        assert_eq!(releasenode.worker_node_id, conductor);

        store
            .append_message(
                goal.id,
                Some(task.id),
                MessageRole::Conductor,
                Some(conductor),
                "Linux x86_64 worker yielded; re-queued subtask locally.",
            )
            .expect("append message");
        store
            .add_artifact(
                goal.id,
                Some(task.id),
                ArtifactKind::UnifiedDiff,
                "OAuth refresh diff",
                None,
                None,
                "+ pub fn refresh() {}",
            )
            .expect("add artifact");

        assert_eq!(store.list_messages_for_goal(goal.id).unwrap().len(), 1);
        assert_eq!(store.list_artifacts_for_goal(goal.id).unwrap().len(), 1);

        let events = store.list_events_since(0, 50).expect("events");
        assert!(events.len() >= 7);

        // Also verify restricted FileSecretStore roundtrip.
        let secrets = FileSecretStore::new(tmp.path().join("secrets")).unwrap();
        secrets.put_secret("mesh_ca_key", b"secret-pem").unwrap();
        assert_eq!(
            secrets.get_secret("mesh_ca_key").unwrap().as_deref(),
            Some(b"secret-pem".as_slice())
        );

        let entry = ModelCatalogEntry {
            model_id: "qwen2.5-coder-14b-q4_k_m".into(),
            display_name: "Qwen 2.5 Coder 14B".into(),
            quantization: "Q4_K_M".into(),
            param_billions: 14,
            size_bytes: 9 * 1024 * 1024 * 1024,
            sha256: "00".repeat(32),
            recommended_context: 16_384,
            download_url: "https://huggingface.co/example.gguf".into(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
        };
        assert_eq!(entry.evaluate_fit(36_000), HardwareFitBadge::Fast);
        assert_eq!(entry.evaluate_fit(12_000), HardwareFitBadge::Balanced);
        assert_eq!(entry.evaluate_fit(8_000), HardwareFitBadge::TooLarge);

        // SSD-offloaded engram shard: 34 GiB on disk, ~23 GiB resident in RAM.
        let ssd_offload_entry = ModelCatalogEntry {
            resident_size_bytes: Some(23 * 1024 * 1024 * 1024),
            size_bytes: 34 * 1024 * 1024 * 1024,
            ..entry.clone()
        };
        assert_eq!(
            ssd_offload_entry.evaluate_fit(36_000),
            HardwareFitBadge::Balanced
        );
        assert_eq!(
            ssd_offload_entry.evaluate_fit(50_000),
            HardwareFitBadge::Fast
        );
        assert_eq!(
            ssd_offload_entry.evaluate_fit(20_000),
            HardwareFitBadge::TooLarge
        );
    }

    #[tokio::test]
    async fn pairing_uri_roundtrip_credential_store_and_revocation_work() {
        use crate::config::SymphonyPaths;
        use crate::crypto::{
            build_pairing_tls_client_config, extract_node_id_from_cert_der, MeshCredentialStore,
        };
        use crate::store::PairedPeerRecord;

        let tmp = tempfile::tempdir().expect("tempdir");
        let paths_a = SymphonyPaths::from_root(tmp.path().join("node_a"));
        let paths_b = SymphonyPaths::from_root(tmp.path().join("node_b"));
        paths_a.ensure_dirs().unwrap();
        paths_b.ensure_dirs().unwrap();

        let id_a = NodeId::new("node_macos_host").unwrap();
        let id_b = NodeId::new("node_linux_joiner").unwrap();

        let cred_store_a = MeshCredentialStore::open_file_only(&paths_a.certs_dir).unwrap();
        let creds_a = cred_store_a.load_or_bootstrap(&id_a, &[]).unwrap();
        assert!(creds_a.root_ca.is_some());

        // Verify QR URI roundtrip + 6-digit PIN proof verification.
        let ticket = PairingTicket::generate(&creds_a.identity.mesh_fingerprint, "127.0.0.1:51740");
        let parsed_ticket = PairingTicket::from_qr_uri(&ticket.to_qr_uri()).unwrap();
        assert_eq!(parsed_ticket.pin_code, ticket.pin_code);
        assert_eq!(parsed_ticket.mesh_fingerprint, ticket.mesh_fingerprint);

        let pin_proof =
            PairingTicket::compute_pin_proof(&ticket.mesh_fingerprint, &id_b, &ticket.pin_code);
        ticket
            .verify_pin_proof(&id_b, &pin_proof, Utc::now())
            .expect("PIN proof valid");
        assert!(ticket.verify_pin_proof(&id_b, "0000", Utc::now()).is_err());

        // Verify Pairing TLS 1.3 client verifies CA fingerprint and rejects wrong fingerprint.
        let server_cfg = creds_a
            .identity
            .build_mesh_server_config_allowing_pairing()
            .unwrap();
        let pairing_client_ok =
            build_pairing_tls_client_config(Some(creds_a.identity.mesh_fingerprint.clone()))
                .unwrap();
        let (cli_io, srv_io) = tokio::io::duplex(16 * 1024);
        let acceptor = TlsAcceptor::from(server_cfg.clone());
        let connector = TlsConnector::from(pairing_client_ok);

        let srv_task = tokio::spawn(async move {
            let s = acceptor.accept(srv_io).await.expect("pairing TLS accept");
            assert!(s.get_ref().1.peer_certificates().is_none());
        });
        let sni = ServerName::try_from("localhost").unwrap();
        let _cli_tls = connector
            .connect(sni.clone(), cli_io)
            .await
            .expect("pairing TLS connect");
        srv_task.await.unwrap();

        // Wrong expected fingerprint must abort TLS 1.3 handshake!
        let pairing_client_bad =
            build_pairing_tls_client_config(Some("ffffffffffffffffffffffffffffffff".into()))
                .unwrap();
        let (cli_io2, srv_io2) = tokio::io::duplex(16 * 1024);
        let acceptor2 = TlsAcceptor::from(server_cfg);
        let connector2 = TlsConnector::from(pairing_client_bad);
        let srv_task2 = tokio::spawn(async move { acceptor2.accept(srv_io2).await });
        assert!(connector2.connect(sni, cli_io2).await.is_err());
        let _ = srv_task2.await;

        // Issue certificate for Node B, verify X.509 NodeId extraction, and adopt on Node B.
        let root_ca_a = creds_a.root_ca.as_ref().unwrap();
        let issued_b = root_ca_a.issue_node_certificate(&id_b, &[]).unwrap();
        let leaf_der =
            rustls_pemfile::certs(&mut std::io::BufReader::new(issued_b.cert_pem.as_bytes()))
                .next()
                .unwrap()
                .unwrap();
        let (extracted_id, cert_hash) = extract_node_id_from_cert_der(leaf_der.as_ref()).unwrap();
        assert_eq!(extracted_id, id_b);
        assert_eq!(cert_hash, issued_b.cert_sha256);

        let cred_store_b = MeshCredentialStore::open_file_only(&paths_b.certs_dir).unwrap();
        let _initial_b = cred_store_b.load_or_bootstrap(&id_b, &[]).unwrap();
        cred_store_b.adopt_joined_identity(&issued_b).unwrap();
        let reloaded_b = cred_store_b.load_or_bootstrap(&id_b, &[]).unwrap();
        assert_eq!(
            reloaded_b.identity.mesh_fingerprint,
            creds_a.identity.mesh_fingerprint
        );
        assert!(reloaded_b.root_ca.is_none());

        // Verify peer revocation in SQLite store.
        let store = SymphonyStore::open_in_memory().unwrap();
        store
            .upsert_peer(&PairedPeerRecord {
                node_id: id_b.clone(),
                display_name: "Linux (x86_64) Worker".into(),
                cert_sha256: issued_b.cert_sha256.clone(),
                endpoint: Some("192.168.1.42:51740".into()),
                last_manifest: None,
                sync_scope: crate::domain::PeerSyncScope::ComputeAndWorkspaces,
                last_seen_at: Utc::now(),
            })
            .unwrap();
        assert!(!store.is_cert_revoked(&issued_b.cert_sha256).unwrap());
        assert_eq!(
            store.get_peer_sync_scope(&id_b).unwrap(),
            Some(crate::domain::PeerSyncScope::ComputeAndWorkspaces)
        );
        assert!(store
            .set_peer_sync_scope(&id_b, crate::domain::PeerSyncScope::ComputeOnly)
            .unwrap());
        assert_eq!(
            store.get_peer_sync_scope(&id_b).unwrap(),
            Some(crate::domain::PeerSyncScope::ComputeOnly)
        );
        // Subsequent upsert_peer preserves existing sync_scope instead of clobbering it.
        store
            .upsert_peer(&PairedPeerRecord {
                node_id: id_b.clone(),
                display_name: "Linux (x86_64) Worker".into(),
                cert_sha256: issued_b.cert_sha256.clone(),
                endpoint: Some("192.168.1.42:51740".into()),
                last_manifest: None,
                sync_scope: crate::domain::PeerSyncScope::ComputeAndWorkspaces,
                last_seen_at: Utc::now(),
            })
            .unwrap();
        assert_eq!(
            store.get_peer_sync_scope(&id_b).unwrap(),
            Some(crate::domain::PeerSyncScope::ComputeOnly)
        );
        store.remove_peer(&id_b).unwrap();
        assert!(store.is_cert_revoked(&issued_b.cert_sha256).unwrap());
    }

    #[test]
    fn load_or_bootstrap_reissues_leaf_cert_on_node_id_mismatch_preserving_root_ca() {
        use crate::config::SymphonyPaths;
        use crate::crypto::{extract_node_id_from_cert_der, MeshCredentialStore};

        let tmp = tempfile::tempdir().unwrap();
        let paths = SymphonyPaths::from_root(tmp.path());
        paths.ensure_dirs().unwrap();

        let store = MeshCredentialStore::open_file_only(&paths.certs_dir).unwrap();
        let old_id = NodeId::new("node_macbook_old123").unwrap();
        let new_id = NodeId::new("node_macos_new456").unwrap();

        let initial = store.load_or_bootstrap(&old_id, &[]).unwrap();
        let initial_fp = initial.identity.mesh_fingerprint.clone();

        // Simulate `node_config.json` having a regenerated NodeId while certs/keychain still hold the old leaf cert.
        let reloaded = store.load_or_bootstrap(&new_id, &[]).unwrap();
        assert_eq!(reloaded.identity.node_id, new_id);
        assert_eq!(
            reloaded.identity.mesh_fingerprint, initial_fp,
            "Root CA must be preserved so existing paired peers stay trusted"
        );
        assert_ne!(
            reloaded.identity.cert_sha256, initial.identity.cert_sha256,
            "leaf certificate must be re-issued for the new NodeId"
        );

        let leaf_der = rustls_pemfile::certs(&mut std::io::BufReader::new(
            reloaded.identity.cert_pem.as_bytes(),
        ))
        .next()
        .unwrap()
        .unwrap();
        let (cert_node_id, _) = extract_node_id_from_cert_der(leaf_der.as_ref()).unwrap();
        assert_eq!(cert_node_id, new_id);
    }

    #[test]
    fn keep_model_warm_mode_serde_and_legacy_bool_migration() {
        use crate::domain::{IdlePolicyConfig, KeepModelWarmMode};

        let mut policy = IdlePolicyConfig::default_for_platform(PlatformTarget::Macos);
        assert_eq!(policy.keep_model_warm, KeepModelWarmMode::Powered);

        let android = IdlePolicyConfig::default_for_platform(PlatformTarget::Android);
        assert_eq!(android.keep_model_warm, KeepModelWarmMode::Off);

        for mode in [
            KeepModelWarmMode::On,
            KeepModelWarmMode::Powered,
            KeepModelWarmMode::Off,
        ] {
            policy.keep_model_warm = mode;
            let json = serde_json::to_string(&policy).unwrap();
            let decoded: IdlePolicyConfig = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded.keep_model_warm, mode);
        }

        // Legacy persisted boolean configs deserialize cleanly: true -> Powered, false -> Off.
        let mut val = serde_json::to_value(&policy).unwrap();
        val["keep_model_warm"] = serde_json::Value::Bool(true);
        let from_true: IdlePolicyConfig = serde_json::from_value(val.clone()).unwrap();
        assert_eq!(from_true.keep_model_warm, KeepModelWarmMode::Powered);

        val["keep_model_warm"] = serde_json::Value::Bool(false);
        let from_false: IdlePolicyConfig = serde_json::from_value(val).unwrap();
        assert_eq!(from_false.keep_model_warm, KeepModelWarmMode::Off);
    }
}
