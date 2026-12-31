use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Instant;

use symphony_core::config::{NodeConfig, SymphonyPaths};
use symphony_core::domain::PlatformTarget;
use symphony_core::protocol::MDNS_SERVICE_TYPE;
use symphony_core::SymphonyStore;
use symphony_inference::LocalInferenceRuntime;
use symphony_mesh::{
    FleetOverviewSnapshot, JoinMeshRequest, MeshEndpointConfig, MeshManager, PairedPeerStatusView,
    PairingTicketWithQr,
};

use crate::http_api::{
    build_daemon_router, ChatCompletionRequest, CreateChatSessionRequest, DaemonChatSseEvent,
    DaemonHttpState, DaemonStatusResponse, ImportLocalGgufRequest,
};
use crate::service::{
    render_flatpak_systemd_unit, render_launchd_plist, render_systemd_unit, FLATPAK_APP_ID,
    LAUNCHD_LABEL,
};

async fn spawn_test_daemon(
    root: &Path,
    name: &str,
    platform: PlatformTarget,
    llama_bin: Option<std::path::PathBuf>,
) -> (SocketAddr, LocalInferenceRuntime, MeshManager) {
    let paths = SymphonyPaths::from_root(root);
    paths.ensure_dirs().unwrap();
    let store = SymphonyStore::open(&paths.db_path).unwrap();
    let mut cfg = NodeConfig::default_for_local_host(name, platform);
    if let Some(bin) = llama_bin {
        cfg.llama_server_source = symphony_core::domain::LlamaServerSource::SystemPreferred {
            explicit_path: Some(bin),
        };
    } else {
        cfg.llama_server_source = symphony_core::domain::LlamaServerSource::SymphonyManaged {
            version_tag: "none".into(),
        };
    }
    cfg.save(&paths).unwrap();
    let runtime = LocalInferenceRuntime::new(paths, store, cfg).unwrap();
    let mesh = MeshManager::start(
        runtime.clone(),
        MeshEndpointConfig {
            bind_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            service_type: MDNS_SERVICE_TYPE,
            static_peers: Vec::new(),
            enable_mdns: false,
        },
        true,
    )
    .await
    .unwrap();

    let scheduler = crate::scheduler::AutomationScheduler::start(runtime.clone(), mesh.clone());
    let router = build_daemon_router(DaemonHttpState {
        runtime: runtime.clone(),
        mesh: mesh.clone(),
        scheduler,
        started_at: Instant::now(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (addr, runtime, mesh)
}

#[test]
fn launchd_plist_and_systemd_unit_render_valid_templates() {
    let plist = render_launchd_plist(
        Path::new("/Users/dev/.cargo/bin/symphony-daemon"),
        Path::new("/Users/dev/Library/Application Support/symphony/logs"),
    );
    assert!(plist.contains(LAUNCHD_LABEL));
    assert!(plist.contains("<key>KeepAlive</key>"));
    assert!(plist.contains("/opt/homebrew/bin"));

    let unit = render_systemd_unit(Path::new("/home/dev/.cargo/bin/symphony-daemon"));
    assert!(unit.contains("ExecStart=\"/home/dev/.cargo/bin/symphony-daemon\""));
    assert!(unit.contains("IOSchedulingClass=idle"));
    assert!(unit.contains("Restart=on-failure"));
    assert!(unit.contains("WantedBy=default.target"));

    let flatpak_unit = render_flatpak_systemd_unit(FLATPAK_APP_ID);
    assert!(flatpak_unit
        .contains("ExecStart=/usr/bin/flatpak run --command=symphony-daemon dev.knoir.symphony"));
}

#[tokio::test]
async fn daemon_http_api_serves_status_fleet_and_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let (addr, _rt, mesh) =
        spawn_test_daemon(tmp.path(), "Daemon Test Host", PlatformTarget::Macos, None).await;

    let client = reqwest::Client::new();
    let status: DaemonStatusResponse = client
        .get(format!("http://{addr}/v1/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status.display_name, "Daemon Test Host");
    assert_eq!(status.sqlite_journal_mode, "wal");

    let fleet: FleetOverviewSnapshot = client
        .get(format!("http://{addr}/v1/mesh/fleet"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fleet.local_node.manifest.display_name, "Daemon Test Host");

    let mut custom_policy = fleet.local_node.idle_policy.clone();
    custom_policy.idle_delay_secs = 180;
    custom_policy.game_guard = true;
    let updated_idle: symphony_idle::IdleRuntimeStatus = client
        .post(format!("http://{addr}/v1/config/idle-policy"))
        .json(&custom_policy)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated_idle.policy.idle_delay_secs, 180);
    assert!(updated_idle.policy.game_guard);

    let created: symphony_core::domain::Goal = client
        .post(format!("http://{addr}/v1/chat/sessions"))
        .json(&CreateChatSessionRequest {
            title: Some("Phase 2 Smoke Thread".into()),
            workspace_id: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created.title, "Phase 2 Smoke Thread");
    mesh.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn two_daemons_pair_via_qr_and_route_sse_chat_across_mesh() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let mock_bin = tmp.path().join("mock-llama-server");
    let script = r#"#!/usr/bin/env python3
import http.server, json, sys
port = 8080
args = sys.argv[1:]
for i, a in enumerate(args):
    if a == "--port" and i + 1 < len(args):
        port = int(args[i + 1])

class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"status":"ok"}')
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        _ = self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for piece in ["Daemon ", "Mesh ", "Verified!"]:
            pkt = {"choices": [{"delta": {"content": piece}}]}
            self.wfile.write(f"data: {json.dumps(pkt)}\n\n".encode())
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

http.server.ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
    std::fs::write(&mock_bin, script).unwrap();
    let mut perms = std::fs::metadata(&mock_bin).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&mock_bin, perms).unwrap();

    let fake_gguf = tmp.path().join("qwen2.5-coder-32b-q4_k_m.gguf");
    std::fs::write(&fake_gguf, b"GGUF-phase2-e2e-payload").unwrap();

    let (addr_a, rt_a, mesh_a) = spawn_test_daemon(
        &tmp.path().join("daemon_a"),
        "MacBook Conductor",
        PlatformTarget::Macos,
        Some(mock_bin),
    )
    .await;
    let (addr_b, rt_b, mesh_b) = spawn_test_daemon(
        &tmp.path().join("daemon_b"),
        "Pop!_OS Thin Client",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    let client = reqwest::Client::new();

    // 1. Import GGUF on Daemon A only
    let _imported: symphony_core::domain::InstalledModel = client
        .post(format!("http://{addr_a}/v1/models/import"))
        .json(&ImportLocalGgufRequest {
            path: fake_gguf.display().to_string(),
            display_name: Some("Mock Qwen 32B".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // 2. Generate QR/PIN pairing ticket on Daemon A via HTTP API
    let ticket: PairingTicketWithQr = client
        .post(format!("http://{addr_a}/v1/mesh/pair/ticket"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // 3. Join Daemon B to Daemon A using the QR URI via Daemon B's HTTP API!
    let paired: PairedPeerStatusView = client
        .post(format!("http://{addr_b}/v1/mesh/pair/join"))
        .json(&JoinMeshRequest::QrUri {
            qr_uri: ticket.qr_uri,
            sync_scope: Default::default(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(paired.online);

    // 4. Create chat session on Daemon B (which has NO local model!) and stream completion across mTLS from Daemon A!
    let session: symphony_core::domain::Goal = client
        .post(format!("http://{addr_b}/v1/chat/sessions"))
        .json(&CreateChatSessionRequest {
            title: Some("Remote Mesh Thread".into()),
            workspace_id: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let raw_sse = client
        .post(format!("http://{addr_b}/v1/chat/completions"))
        .json(&ChatCompletionRequest {
            goal_id: session.id,
            content: "Verify Phase 2 daemon routing".into(),
            model_id: None,
            target_node_id: None,
            stream: true,
            agent_mode: None,
            thinking_level: None,
            attachments: Vec::new(),
        })
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let mut delta_concat = String::new();
    let mut saw_done = false;
    for line in raw_sse.lines() {
        if let Some(data) = line.strip_prefix("data:") {
            if let Ok(evt) = serde_json::from_str::<DaemonChatSseEvent>(data.trim()) {
                match evt {
                    DaemonChatSseEvent::Delta { delta } => delta_concat.push_str(&delta),
                    DaemonChatSseEvent::Done { response } => {
                        assert_eq!(response.assistant_message.content, "Daemon Mesh Verified!");
                        assert_eq!(
                            response.routed_display_name.as_deref(),
                            Some("MacBook Conductor")
                        );
                        saw_done = true;
                    }
                    DaemonChatSseEvent::Error { error } => {
                        panic!("unexpected SSE error: {error}")
                    }
                    DaemonChatSseEvent::SessionContextLoaded { .. }
                    | DaemonChatSseEvent::SkillLoaded { .. }
                    | DaemonChatSseEvent::ToolStart { .. }
                    | DaemonChatSseEvent::ToolEnd { .. }
                    | DaemonChatSseEvent::ToolBackgrounded { .. }
                    | DaemonChatSseEvent::BackgroundJobCompleted { .. }
                    | DaemonChatSseEvent::SubagentStarted { .. }
                    | DaemonChatSseEvent::SubagentProgress { .. }
                    | DaemonChatSseEvent::SubagentCompleted { .. } => {}
                }
            }
        }
    }
    assert_eq!(delta_concat, "Daemon Mesh Verified!");
    assert!(saw_done);
    assert_eq!(
        rt_b.store()
            .list_messages_for_goal(session.id)
            .unwrap()
            .len(),
        2
    );

    let _ = rt_a.unload_model().await;
    mesh_a.shutdown();
    mesh_b.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn linux_arm64_8gb_daemon_pairs_serves_cpu_neon_subtasks_and_yields_on_ssh_wake() {
    use std::os::unix::fs::PermissionsExt;

    use symphony_core::domain::{
        InferenceBackend, NodeLifecycleState, PowerTelemetry, ThermalStatus, YieldReason,
    };
    use symphony_idle::HostActivitySnapshot;
    use symphony_mesh::SubtaskDispatchRequest;

    let tmp = tempfile::tempdir().unwrap();
    let args_log = tmp.path().join("rpi5_llama_args.txt");
    let mock_bin = tmp.path().join("mock-rpi5-llama-server");
    let script = format!(
        r#"#!/usr/bin/env python3
import http.server, json, pathlib, sys

args = sys.argv[1:]
pathlib.Path({args_log:?}).write_text(" ".join(args))
port = 8080
for i, a in enumerate(args):
    if a == "--port" and i + 1 < len(args):
        port = int(args[i + 1])

class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{{"status":"ok"}}')
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        _ = self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for tok in ["RPi5 ", "Cortex-A76 ", "NEON ", "Brief!"]:
            pkt = {{"choices": [{{"delta": {{"content": tok}}}}]}}
            self.wfile.write(f"data: {{json.dumps(pkt)}}\n\n".encode())
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

http.server.ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
"#,
        args_log = args_log.display().to_string()
    );
    std::fs::write(&mock_bin, script).unwrap();
    let mut perms = std::fs::metadata(&mock_bin).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&mock_bin, perms).unwrap();

    let (addr_mac, _rt_mac, mesh_mac) = spawn_test_daemon(
        &tmp.path().join("mac_host"),
        "MacBook Conductor",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let (addr_rpi, rt_rpi, mesh_rpi) = spawn_test_daemon(
        &tmp.path().join("rpi5_worker"),
        "Raspberry Pi 5 (8GB)",
        PlatformTarget::LinuxArm64,
        Some(mock_bin),
    )
    .await;

    let client = reqwest::Client::new();
    let rpi_status: DaemonStatusResponse = client
        .get(format!("http://{addr_rpi}/v1/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rpi_status.platform, PlatformTarget::LinuxArm64);
    assert_eq!(
        rpi_status.hardware.recommended_backend,
        InferenceBackend::CpuNeon
    );
    assert_eq!(rpi_status.idle.policy.idle_delay_secs, 60);

    // Put headless Raspberry Pi 5 into idle AC state (58°C BCM2712 Nominal, 6.0 GB free)
    rt_rpi.set_idle_override_snapshot(Some(HostActivitySnapshot {
        user_idle_secs: 180,
        screen_interactive: false,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: false,
        free_mem_mb: Some(6_012),
        power: PowerTelemetry {
            on_ac: true,
            battery_pct: 100,
            thermal: ThermalStatus::Nominal,
            battery_temp_c: None,
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }));

    // Import a 7B Q4_K_M GGUF (whose catalog default is 16,384 ctx, clamped to 8,192 on 8GB Pi 5)
    let gguf_7b = tmp.path().join("qwen2.5-coder-7b-instruct-q4_k_m.gguf");
    std::fs::write(&gguf_7b, b"GGUF-rpi5-7b-test").unwrap();
    let _: symphony_core::domain::InstalledModel = client
        .post(format!("http://{addr_rpi}/v1/models/import"))
        .json(&ImportLocalGgufRequest {
            path: gguf_7b.display().to_string(),
            display_name: Some("Qwen 2.5 Coder 7B".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let _ = rt_rpi.ensure_idle_engine().refresh_now().await;

    // Pair Raspberry Pi 5 to MacBook over mTLS 1.3
    let ticket: PairingTicketWithQr = client
        .post(format!("http://{addr_mac}/v1/mesh/pair/ticket"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let _: PairedPeerStatusView = client
        .post(format!("http://{addr_rpi}/v1/mesh/pair/join"))
        .json(&JoinMeshRequest::QrUri {
            qr_uri: ticket.qr_uri,
            sync_scope: Default::default(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let _ = mesh_mac.sync_peers_now().await;

    // Dispatch a preemptible subtask from MacBook to the idle Raspberry Pi 5 worker!
    let dispatched = mesh_mac
        .dispatch_inference_subtask(
            SubtaskDispatchRequest {
                prompt: "Summarize auth.rs interfaces".into(),
                system_prompt: None,
                model_id: None,
                preferred_worker_id: None,
            },
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(dispatched.content, "RPi5 Cortex-A76 NEON Brief!");
    assert_eq!(dispatched.completed_by_display_name, "Raspberry Pi 5 (8GB)");

    // Verify `llama-server` on Raspberry Pi 5 ran with `-ngl 0`, `--threads`, and 8,192 context cap!
    let spawned_args = std::fs::read_to_string(&args_log).unwrap();
    assert!(
        spawned_args.contains("-ngl 0"),
        "expected CpuNeon `-ngl 0`, got: {spawned_args}"
    );
    assert!(
        spawned_args.contains("--threads "),
        "expected `--threads` for Cortex-A76 NEON, got: {spawned_args}"
    );
    assert!(
        spawned_args.contains("--ctx-size 8192"),
        "expected 8GB Pi 5 context cap `--ctx-size 8192`, got: {spawned_args}"
    );

    // Simulate SSH operator waking the Pi (`user_idle_secs: 0`) -> verify <500ms eviction unloads 8GB RAM!
    rt_rpi.set_idle_override_snapshot(Some(HostActivitySnapshot {
        user_idle_secs: 0,
        screen_interactive: false,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: false,
        free_mem_mb: Some(6_012),
        power: PowerTelemetry {
            on_ac: true,
            battery_pct: 100,
            thermal: ThermalStatus::Nominal,
            battery_temp_c: None,
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }));
    let after_wake = rt_rpi.ensure_idle_engine().refresh_now().await;
    assert_eq!(after_wake.state, NodeLifecycleState::ActiveUser);
    assert_eq!(after_wake.blocking_reason, Some(YieldReason::UserInput));
    assert_eq!(
        rt_rpi.supervisor().status().await.state,
        symphony_inference::SupervisorState::Stopped,
        "8GB Raspberry Pi 5 must unload weights immediately when user becomes active"
    );

    mesh_mac.shutdown();
    mesh_rpi.shutdown();
}

#[tokio::test]
async fn daemon_http_api_automations_crud_toggle_and_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let (addr, _rt, mesh) = spawn_test_daemon(
        tmp.path(),
        "Automate Test Host",
        PlatformTarget::Macos,
        None,
    )
    .await;

    let client = reqwest::Client::new();

    // 1. Invalid cron is rejected with 400 Bad Request
    let bad_resp = client
        .post(format!("http://{addr}/v1/automations"))
        .json(&serde_json::json!({
            "name": "Bad Cron",
            "prompt": "Hello",
            "schedule": { "kind": "cron", "expression": "not a cron" },
            "enabled": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), reqwest::StatusCode::BAD_REQUEST);

    // 2. Create a valid daily automation
    let created: crate::scheduler::AutomationView = client
        .post(format!("http://{addr}/v1/automations"))
        .json(&serde_json::json!({
            "name": "Morning Health Check",
            "prompt": "Run workspace tests and summarize diagnostics",
            "agent_mode": "plan",
            "thinking_level": "low",
            "schedule": { "kind": "daily", "hour": 9, "minute": 0 },
            "enabled": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created.automation.name, "Morning Health Check");
    assert!(created.automation.enabled);
    assert!(created.automation.next_run_at.is_some());
    assert!(!created.is_running);

    // 3. List automations
    let listed: Vec<crate::scheduler::AutomationView> = client
        .get(format!("http://{addr}/v1/automations"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].automation.id, created.automation.id);

    // 4. Pause via toggle -> next_run_at cleared
    let paused: crate::scheduler::AutomationView = client
        .post(format!(
            "http://{addr}/v1/automations/{}/toggle",
            created.automation.id
        ))
        .json(&serde_json::json!({ "enabled": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!paused.automation.enabled);
    assert!(paused.automation.next_run_at.is_none());

    // 5. Update schedule to 5-field cron & re-enable
    let updated: crate::scheduler::AutomationView = client
        .put(format!(
            "http://{addr}/v1/automations/{}",
            created.automation.id
        ))
        .json(&serde_json::json!({
            "name": "Weekday Health Check",
            "prompt": "Run workspace tests and summarize diagnostics",
            "agent_mode": "agent",
            "thinking_level": "auto",
            "schedule": { "kind": "cron", "expression": "0 9 * * 1-5" },
            "enabled": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated.automation.name, "Weekday Health Check");
    assert!(updated.automation.enabled);
    assert!(updated.automation.next_run_at.is_some());

    // 6. Runs list initially empty
    let runs: Vec<symphony_core::domain::AutomationRun> = client
        .get(format!(
            "http://{addr}/v1/automations/{}/runs",
            created.automation.id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(runs.is_empty());

    // 7. Delete automation
    let del: crate::http_api::DeleteResponse = client
        .delete(format!(
            "http://{addr}/v1/automations/{}",
            created.automation.id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(del.deleted);

    mesh.shutdown();
}

#[tokio::test]
async fn daemon_http_api_records_and_lists_error_logs() {
    let tmp = tempfile::tempdir().unwrap();
    let (addr, _rt, mesh) = spawn_test_daemon(
        tmp.path(),
        "Error Log Test Host",
        PlatformTarget::Macos,
        None,
    )
    .await;

    let client = reqwest::Client::new();
    let tag = format!("http-err-{}", uuid::Uuid::new_v4());

    let created: symphony_core::ErrorLogEntry = client
        .post(format!("http://{addr}/v1/logs/errors"))
        .json(&serde_json::json!({
            "level": "error",
            "source": "symphony_test",
            "message": format!("simulated failure {tag}"),
            "details": "stack line 1"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created.level, symphony_core::ErrorLogLevel::Error);
    assert_eq!(created.source, "symphony_test");
    assert_eq!(created.details.as_deref(), Some("stack line 1"));

    let listed: Vec<symphony_core::ErrorLogEntry> = client
        .get(format!("http://{addr}/v1/logs/errors"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        listed
            .iter()
            .any(|e| e.id == created.id && e.message.contains(&tag)),
        "expected recorded error log entry in GET /v1/logs/errors response"
    );

    mesh.shutdown();
}

#[tokio::test]
async fn automations_sync_edit_remote_run_and_delete_across_mesh() {
    let tmp = tempfile::tempdir().unwrap();
    let (addr_a, rt_a, mesh_a) = spawn_test_daemon(
        &tmp.path().join("node_a"),
        "Owner Mac",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let (addr_b, _rt_b, mesh_b) = spawn_test_daemon(
        &tmp.path().join("node_b"),
        "Remote Linux",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    let client = reqwest::Client::new();
    let node_a_id = rt_a.node_config().unwrap().node_id.as_str().to_string();

    // Pair Node B into Node A's mTLS mesh
    let ticket: PairingTicketWithQr = client
        .post(format!("http://{addr_a}/v1/mesh/pair/ticket"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let paired: PairedPeerStatusView = client
        .post(format!("http://{addr_b}/v1/mesh/pair/join"))
        .json(&JoinMeshRequest::QrUri {
            qr_uri: ticket.qr_uri,
            sync_scope: Default::default(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(paired.online);
    let _ = mesh_a.sync_peers_now().await;
    let _ = mesh_b.sync_peers_now().await;

    // 1. Create an automation on Node A owned by Node A
    let created: crate::scheduler::AutomationView = client
        .post(format!("http://{addr_a}/v1/automations"))
        .json(&serde_json::json!({
            "name": "Mesh Synced Check",
            "prompt": "Report workspace status",
            "agent_mode": "chat",
            "owner_node_id": node_a_id,
            "schedule": { "kind": "daily", "hour": 9, "minute": 0 },
            "enabled": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created.automation.owner_node_id, node_a_id);
    let auto_id = created.automation.id;

    // 2. Verify it syncs to Node B
    let mut synced_on_b = false;
    for _ in 0..30 {
        let list_b: Vec<crate::scheduler::AutomationView> = client
            .get(format!("http://{addr_b}/v1/automations"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if list_b
            .iter()
            .any(|a| a.automation.id == auto_id && a.automation.owner_node_id == node_a_id)
        {
            synced_on_b = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        synced_on_b,
        "automation created on Node A should sync to Node B"
    );

    // 3. Edit the automation from Node B and verify the edit syncs back to Node A
    let updated_on_b: crate::scheduler::AutomationView = client
        .put(format!("http://{addr_b}/v1/automations/{auto_id}"))
        .json(&serde_json::json!({
            "name": "Edited From Node B",
            "prompt": "Updated prompt from Node B",
            "agent_mode": "chat",
            "owner_node_id": node_a_id,
            "schedule": { "kind": "interval", "every_minutes": 45 },
            "enabled": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated_on_b.automation.name, "Edited From Node B");

    let mut edit_synced_to_a = false;
    for _ in 0..30 {
        let fetched_a: crate::scheduler::AutomationView = client
            .get(format!("http://{addr_a}/v1/automations/{auto_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if fetched_a.automation.name == "Edited From Node B" {
            edit_synced_to_a = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        edit_synced_to_a,
        "edit on Node B should sync back to Node A"
    );

    // 4. Trigger a manual run from Node B -> forwarded to owner Node A
    let run_resp = client
        .post(format!("http://{addr_b}/v1/automations/{auto_id}/run"))
        .send()
        .await
        .unwrap();
    assert_eq!(run_resp.status(), reqwest::StatusCode::OK);
    let triggered_run: symphony_core::domain::AutomationRun = run_resp.json().await.unwrap();
    assert_eq!(triggered_run.automation_id, auto_id);

    // Verify Node A recorded the run
    let runs_on_a: Vec<symphony_core::domain::AutomationRun> = client
        .get(format!("http://{addr_a}/v1/automations/{auto_id}/runs"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        runs_on_a.iter().any(|r| r.id == triggered_run.id),
        "owner Node A should record the remotely triggered run"
    );

    // 5. Delete from Node B and verify tombstone propagates to Node A
    let del: crate::http_api::DeleteResponse = client
        .delete(format!("http://{addr_b}/v1/automations/{auto_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(del.deleted);

    let mut deleted_on_a = false;
    for _ in 0..30 {
        let resp = client
            .get(format!("http://{addr_a}/v1/automations/{auto_id}"))
            .send()
            .await
            .unwrap();
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            deleted_on_a = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(deleted_on_a, "delete on Node B should propagate to Node A");

    // 6. Offline owner: editing/creating on Node B succeeds, but manual Run Now fails with 503
    mesh_a.shutdown();
    let _ = mesh_b.sync_peers_now().await;

    let offline_created: crate::scheduler::AutomationView = client
        .post(format!("http://{addr_b}/v1/automations"))
        .json(&serde_json::json!({
            "name": "Offline Owner Job",
            "prompt": "Wait for owner",
            "agent_mode": "chat",
            "owner_node_id": node_a_id,
            "schedule": { "kind": "daily", "hour": 8, "minute": 0 },
            "enabled": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let offline_run_resp = client
        .post(format!(
            "http://{addr_b}/v1/automations/{}/run",
            offline_created.automation.id
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        offline_run_resp.status(),
        reqwest::StatusCode::SERVICE_UNAVAILABLE
    );
    let err_body: serde_json::Value = offline_run_resp.json().await.unwrap();
    assert!(
        err_body["error"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .contains("offline"),
        "expected offline owner error message, got: {err_body}"
    );

    mesh_b.shutdown();
}
