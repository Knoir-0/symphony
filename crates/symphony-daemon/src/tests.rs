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
                    DaemonChatSseEvent::SkillLoaded { .. }
                    | DaemonChatSseEvent::ToolStart { .. }
                    | DaemonChatSseEvent::ToolEnd { .. }
                    | DaemonChatSseEvent::ToolBackgrounded { .. }
                    | DaemonChatSseEvent::BackgroundJobCompleted { .. }
                    | DaemonChatSseEvent::SubagentProgress { .. } => {}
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
async fn three_daemons_orchestrate_multi_file_goal_across_conductor_idle_worker_and_exec_host() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::time::Duration;

    use symphony_core::domain::{
        ArtifactKind, GoalDetailBundle, GoalStatus, PowerTelemetry, RegisteredWorkspace,
        ThermalStatus,
    };
    use symphony_idle::HostActivitySnapshot;
    use symphony_orchestrator::SubmitCodingGoalRequest;

    use crate::http_api::{RegisterWorkspaceRequest, SetCodeExecRequest};

    let tmp = tempfile::tempdir().unwrap();
    let mock_bin = tmp.path().join("mock-orchestrator-llama");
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
        body = json.loads(self.rfile.read(length).decode("utf-8"))
        prompt_text = "\n".join(m.get("content", "") for m in body.get("messages", []))

        if "Return ONLY valid JSON matching" in prompt_text:
            reply = json.dumps({
                "subtasks": [
                    {
                        "title": "Add refresh_token to auth.py",
                        "target_files": ["auth.py"],
                        "instructions": "Implement refresh_token in auth.py",
                        "depends_on_indices": []
                    },
                    {
                        "title": "Add refresh tests to test_auth.py",
                        "target_files": ["test_auth.py"],
                        "instructions": "Add unit tests for refresh_token in test_auth.py",
                        "depends_on_indices": []
                    }
                ]
            })
        elif "Target Files: auth.py" in prompt_text:
            reply = '<file path="auth.py">\ndef check_prefix(token: str) -> bool:\n    return token.startswith("sym_")\n\ndef refresh_token(token: str) -> str:\n    if not check_prefix(token):\n        raise ValueError("invalid")\n    return token + "_v2"\n</file>'
        elif "Target Files: test_auth.py" in prompt_text:
            reply = '<file path="test_auth.py">\nimport unittest\nfrom auth import check_prefix, refresh_token\n\nclass AuthTests(unittest.TestCase):\n    def test_refresh_ok(self):\n        self.assertEqual(refresh_token("sym_42"), "sym_42_v2")\n\nif __name__ == "__main__":\n    unittest.main()\n</file>'
        else:
            reply = "Brief: update auth.py with refresh_token and add unit tests in test_auth.py."

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        pkt = {"choices": [{"delta": {"content": reply}}]}
        self.wfile.write(f"data: {json.dumps(pkt)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

http.server.ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
    std::fs::write(&mock_bin, script).unwrap();
    let mut perms = std::fs::metadata(&mock_bin).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&mock_bin, perms).unwrap();

    // Create Git repository on Pop!_OS Code Exec Host
    let repo_dir = tmp.path().join("oauth_repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::write(
        repo_dir.join("auth.py"),
        "def check_prefix(token: str) -> bool:\n    return token.startswith(\"sym_\")\n",
    )
    .unwrap();
    std::fs::write(
            repo_dir.join("test_auth.py"),
            "import unittest\nfrom auth import check_prefix\n\nclass AuthTests(unittest.TestCase):\n    def test_prefix(self):\n        self.assertTrue(check_prefix(\"sym_1\"))\n",
        )
        .unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Dev"],
        &["config", "user.email", "dev@symphony.local"],
        &["add", "."],
        &["commit", "-m", "Initial auth repo"],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo_dir)
            .args(args)
            .status()
            .unwrap()
            .success());
    }

    let gguf_32b = tmp.path().join("qwen2.5-coder-32b-q4_k_m.gguf");
    let gguf_14b = tmp.path().join("qwen2.5-coder-14b-q4_k_m.gguf");
    std::fs::write(&gguf_32b, b"GGUF-32b").unwrap();
    std::fs::write(&gguf_14b, b"GGUF-14b").unwrap();

    // Daemon A: MacBook Conductor (32B model)
    let (addr_cond, rt_cond, mesh_cond) = spawn_test_daemon(
        &tmp.path().join("conductor_node"),
        "MacBook Conductor",
        PlatformTarget::Macos,
        Some(mock_bin.clone()),
    )
    .await;
    // Daemon B: Docked Steam Deck Idle Worker (14B model)
    let (addr_deck, rt_deck, mesh_deck) = spawn_test_daemon(
        &tmp.path().join("deck_worker"),
        "Steam Deck Worker",
        PlatformTarget::LinuxX86_64,
        Some(mock_bin),
    )
    .await;
    // Daemon C: Pop!_OS Code Exec Host + Client (no model loaded!)
    let (addr_exec, _rt_exec, mesh_exec) = spawn_test_daemon(
        &tmp.path().join("popos_exec"),
        "Pop!_OS Exec Host",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    // Mark Steam Deck docked & idle so it warms its 14B model!
    rt_deck.set_idle_override_snapshot(Some(HostActivitySnapshot {
        user_idle_secs: 600,
        screen_interactive: false,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: false,
        free_mem_mb: Some(9_500),
        power: PowerTelemetry {
            on_ac: true,
            battery_pct: 100,
            thermal: ThermalStatus::Nominal,
            battery_temp_c: Some(33.0),
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }));

    let client = reqwest::Client::new();
    let _: symphony_core::domain::InstalledModel = client
        .post(format!("http://{addr_cond}/v1/models/import"))
        .json(&ImportLocalGgufRequest {
            path: gguf_32b.display().to_string(),
            display_name: Some("Qwen 32B".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let _: symphony_core::domain::InstalledModel = client
        .post(format!("http://{addr_deck}/v1/models/import"))
        .json(&ImportLocalGgufRequest {
            path: gguf_14b.display().to_string(),
            display_name: Some("Qwen 14B".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let _ = rt_deck.ensure_idle_engine().refresh_now().await;

    // Pair both Steam Deck (B) and Pop!_OS Exec Host (C) to MacBook Conductor (A)
    let ticket1: PairingTicketWithQr = client
        .post(format!("http://{addr_cond}/v1/mesh/pair/ticket"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let _: PairedPeerStatusView = client
        .post(format!("http://{addr_deck}/v1/mesh/pair/join"))
        .json(&JoinMeshRequest::QrUri {
            qr_uri: ticket1.qr_uri,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let ticket2: PairingTicketWithQr = client
        .post(format!("http://{addr_cond}/v1/mesh/pair/ticket"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let _: PairedPeerStatusView = client
        .post(format!("http://{addr_exec}/v1/mesh/pair/join"))
        .json(&JoinMeshRequest::QrUri {
            qr_uri: ticket2.qr_uri,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // Enable `code_exec` and register Git workspace on Pop!_OS Exec Host (Daemon C)
    let _: serde_json::Value = client
        .post(format!("http://{addr_exec}/v1/config/code-exec"))
        .json(&SetCodeExecRequest { enabled: true })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ws: RegisteredWorkspace = client
        .post(format!("http://{addr_exec}/v1/workspaces"))
        .json(&RegisterWorkspaceRequest {
            path: repo_dir.display().to_string(),
            name: Some("oauth-service".into()),
            test_command: Some("python3 -m unittest -v".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let _ = mesh_cond.sync_peers_now().await;
    let _ = mesh_exec.sync_peers_now().await;

    // Submit the multi-file coding goal from Daemon C (which has NO model, routing to Daemon A Conductor,
    // delegating Coder subtasks to Daemon B Steam Deck, and executing tests in isolated worktree on Daemon C!)
    let submitted: GoalDetailBundle = client
        .post(format!("http://{addr_exec}/v1/goals"))
        .json(&SubmitCodingGoalRequest {
            workspace_id: ws.id,
            title: "Add OAuth refresh & tests".into(),
            prompt: "Implement refresh_token in auth.py and unit tests in test_auth.py".into(),
            test_command_override: None,
            queue_only: false,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // Poll goal detail from Daemon C until Conductor finishes & replicates `ReadyForReview`!
    let mut final_bundle: Option<GoalDetailBundle> = None;
    for _ in 0..80 {
        let b: GoalDetailBundle = client
            .get(format!("http://{addr_exec}/v1/goals/{}", submitted.goal.id))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if matches!(
            b.goal.status,
            GoalStatus::ReadyForReview | GoalStatus::Failed
        ) {
            final_bundle = Some(b);
            break;
        }
        tokio::time::sleep(Duration::from_millis(75)).await;
    }

    let bundle = final_bundle.expect("goal did not reach terminal review status in time");
    assert_eq!(bundle.goal.status, GoalStatus::ReadyForReview);
    assert!(bundle
        .runs
        .iter()
        .any(|r| r.worker_node_id == rt_deck.node_config().unwrap().node_id));
    assert!(bundle
        .artifacts
        .iter()
        .any(|a| a.kind == ArtifactKind::UnifiedDiff
            && a.content_preview.contains("+def refresh_token")));
    assert!(bundle
        .artifacts
        .iter()
        .any(|a| a.kind == ArtifactKind::TestReport && a.title.starts_with("PASSED")));

    // Verify main branch on Pop!_OS Exec Host is STILL untouched before user clicks Merge!
    let before_merge = std::fs::read_to_string(repo_dir.join("auth.py")).unwrap();
    assert!(!before_merge.contains("refresh_token"));

    // Click Approve & Merge on Daemon C!
    let merged: GoalDetailBundle = client
        .post(format!(
            "http://{addr_exec}/v1/goals/{}/merge",
            submitted.goal.id
        ))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(merged.goal.status, GoalStatus::Merged);

    let after_merge = std::fs::read_to_string(repo_dir.join("auth.py")).unwrap();
    assert!(after_merge.contains("def refresh_token"));

    let _ = rt_cond.unload_model().await;
    let _ = rt_deck.unload_model().await;
    mesh_cond.shutdown();
    mesh_deck.shutdown();
    mesh_exec.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn four_device_overnight_soak_verifies_android_jni_worker_thermal_safety_chat_and_mobile_diff_review(
) {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::time::Duration;

    use symphony_core::domain::{
        ArtifactKind, GoalDetailBundle, GoalStatus, PowerTelemetry, RegisteredWorkspace,
        ThermalStatus, YieldReason,
    };
    use symphony_idle::HostActivitySnapshot;
    use symphony_orchestrator::SubmitCodingGoalRequest;

    use crate::http_api::{RegisterWorkspaceRequest, SetCodeExecRequest};

    let tmp = tempfile::tempdir().unwrap();

    // 1. Mock llama-server for MacBook Conductor (32B) & Steam Deck Worker (14B)
    let mock_bin = tmp.path().join("mock-soak-llama");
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
        body = json.loads(self.rfile.read(length).decode("utf-8"))
        prompt_text = "\n".join(m.get("content", "") for m in body.get("messages", []))

        if "Return ONLY valid JSON matching" in prompt_text:
            if "revoke_token" in prompt_text:
                reply = json.dumps({
                    "subtasks": [
                        {
                            "title": "Add revoke_token to auth.py",
                            "target_files": ["auth.py"],
                            "instructions": "Implement revoke_token in auth.py",
                            "depends_on_indices": []
                        },
                        {
                            "title": "Add revoke tests to test_auth.py",
                            "target_files": ["test_auth.py"],
                            "instructions": "Add unit tests for revoke_token in test_auth.py",
                            "depends_on_indices": []
                        }
                    ]
                })
            else:
                reply = json.dumps({
                    "subtasks": [
                        {
                            "title": "Add refresh_token to auth.py",
                            "target_files": ["auth.py"],
                            "instructions": "Implement refresh_token in auth.py",
                            "depends_on_indices": []
                        },
                        {
                            "title": "Add refresh tests to test_auth.py",
                            "target_files": ["test_auth.py"],
                            "instructions": "Add unit tests for refresh_token in test_auth.py",
                            "depends_on_indices": []
                        }
                    ]
                })
        elif "Implement revoke_token" in prompt_text and "Target Files: auth.py" in prompt_text:
            reply = '<file path="auth.py">\ndef check_prefix(token: str) -> bool:\n    return token.startswith("sym_")\n\ndef refresh_token(token: str) -> str:\n    if not check_prefix(token):\n        raise ValueError("invalid")\n    return token + "_v2"\n\ndef revoke_token(token: str) -> str:\n    return "revoked:" + token\n</file>'
        elif "revoke_token" in prompt_text and "Target Files: test_auth.py" in prompt_text:
            reply = '<file path="test_auth.py">\nimport unittest\nfrom auth import check_prefix, refresh_token, revoke_token\n\nclass AuthTests(unittest.TestCase):\n    def test_refresh_and_revoke(self):\n        self.assertEqual(refresh_token("sym_42"), "sym_42_v2")\n        self.assertEqual(revoke_token("sym_42"), "revoked:sym_42")\n\nif __name__ == "__main__":\n    unittest.main()\n</file>'
        elif "Target Files: auth.py" in prompt_text:
            reply = '<file path="auth.py">\ndef check_prefix(token: str) -> bool:\n    return token.startswith("sym_")\n\ndef refresh_token(token: str) -> str:\n    if not check_prefix(token):\n        raise ValueError("invalid")\n    return token + "_v2"\n</file>'
        elif "Target Files: test_auth.py" in prompt_text:
            reply = '<file path="test_auth.py">\nimport unittest\nfrom auth import check_prefix, refresh_token\n\nclass AuthTests(unittest.TestCase):\n    def test_refresh_ok(self):\n        self.assertEqual(refresh_token("sym_42"), "sym_42_v2")\n\nif __name__ == "__main__":\n    unittest.main()\n</file>'
        else:
            reply = "Conductor mobile chat reply over mTLS 1.3!"

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        pkt = {"choices": [{"delta": {"content": reply}}]}
        self.wfile.write(f"data: {json.dumps(pkt)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

http.server.ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
    std::fs::write(&mock_bin, script).unwrap();
    let mut perms = std::fs::metadata(&mock_bin).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&mock_bin, perms).unwrap();

    // 3. Initialize Git repository on Pop!_OS Dev Host
    let repo_dir = tmp.path().join("soak_repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::write(
        repo_dir.join("auth.py"),
        "def check_prefix(token: str) -> bool:\n    return token.startswith(\"sym_\")\n",
    )
    .unwrap();
    std::fs::write(
            repo_dir.join("test_auth.py"),
            "import unittest\nfrom auth import check_prefix\n\nclass AuthTests(unittest.TestCase):\n    def test_prefix(self):\n        self.assertTrue(check_prefix(\"sym_1\"))\n",
        )
        .unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Soak Verify"],
        &["config", "user.email", "soak@symphony.local"],
        &["add", "."],
        &["commit", "-m", "Initial commit"],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo_dir)
            .args(args)
            .status()
            .unwrap()
            .success());
    }

    // Real 24-byte GGUF v3 header for Android 1.5B model + fixture GGUFs for 32B / 14B
    let gguf_32b = tmp.path().join("qwen2.5-coder-32b-q4_k_m.gguf");
    let gguf_14b = tmp.path().join("qwen2.5-coder-14b-q4_k_m.gguf");
    let gguf_android_1_5b = tmp.path().join("qwen2.5-coder-1.5b-q4_k_m.gguf");
    std::fs::write(&gguf_32b, b"GGUF-32b").unwrap();
    std::fs::write(&gguf_14b, b"GGUF-14b").unwrap();
    let mut android_gguf_bytes = Vec::new();
    android_gguf_bytes.extend_from_slice(b"GGUF");
    android_gguf_bytes.extend_from_slice(&3u32.to_le_bytes());
    android_gguf_bytes.extend_from_slice(&128u64.to_le_bytes());
    android_gguf_bytes.extend_from_slice(&16u64.to_le_bytes());
    std::fs::write(&gguf_android_1_5b, &android_gguf_bytes).unwrap();

    // Spawn Node 1 (MacBook Conductor), Node 2 (Steam Deck Vulkan), Node 3 (Pop!_OS Exec)
    let (addr_mac, rt_mac, mesh_mac) = spawn_test_daemon(
        &tmp.path().join("node_macbook"),
        "MacBook Pro M4",
        PlatformTarget::Macos,
        Some(mock_bin.clone()),
    )
    .await;
    let (addr_deck, rt_deck, mesh_deck) = spawn_test_daemon(
        &tmp.path().join("node_steamdeck"),
        "Steam Deck OLED",
        PlatformTarget::LinuxX86_64,
        Some(mock_bin),
    )
    .await;
    let (addr_pop, _rt_pop, mesh_pop) = spawn_test_daemon(
        &tmp.path().join("node_popos"),
        "Pop!_OS Workstation",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    // Spawn Node 4 (Android Phone) wired with the in-process embedded engine (mocked on desktop CI).
    let android_paths = SymphonyPaths::from_root(tmp.path().join("node_android"));
    android_paths.ensure_dirs().unwrap();
    let android_store = SymphonyStore::open(&android_paths.db_path).unwrap();
    let android_cfg = NodeConfig::default_for_local_host("Android Worker", PlatformTarget::Android);
    android_cfg.save(&android_paths).unwrap();
    std::env::set_var("SYMPHONY_ANDROID_JNI_MOCK", "1");
    let rt_android = LocalInferenceRuntime::new(android_paths, android_store, android_cfg).unwrap();
    std::env::remove_var("SYMPHONY_ANDROID_JNI_MOCK");
    assert!(
        rt_android.supervisor().embedded_jni().is_some(),
        "Android node uses in-process embedded inference engine"
    );
    rt_android
        .ensure_idle_engine()
        .set_thermal_cooldown_duration(Duration::from_millis(120));

    let mesh_android = MeshManager::start(
        rt_android.clone(),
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
    let sched_android =
        crate::scheduler::AutomationScheduler::start(rt_android.clone(), mesh_android.clone());
    let router_android = build_daemon_router(DaemonHttpState {
        runtime: rt_android.clone(),
        mesh: mesh_android.clone(),
        scheduler: sched_android,
        started_at: Instant::now(),
    });
    let listener_android = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_android = listener_android.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener_android, router_android).await.unwrap();
    });

    let client = reqwest::Client::new();

    // Import models on MacBook (32B), Steam Deck (14B), and Android Phone (1.5B Small-tier)
    for (addr, path, label) in [
        (addr_mac, &gguf_32b, "Qwen 32B"),
        (addr_deck, &gguf_14b, "Qwen 14B Vulkan"),
        (addr_android, &gguf_android_1_5b, "Qwen 1.5B JNI"),
    ] {
        let _: symphony_core::domain::InstalledModel = client
            .post(format!("http://{addr}/v1/models/import"))
            .json(&ImportLocalGgufRequest {
                path: path.display().to_string(),
                display_name: Some(label.into()),
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    }

    // Pair Steam Deck, Pop!_OS, and Android Phone into MacBook Conductor's mTLS 1.3 mesh!
    for joiner_addr in [addr_deck, addr_pop, addr_android] {
        let ticket: PairingTicketWithQr = client
            .post(format!("http://{addr_mac}/v1/mesh/pair/ticket"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let paired: PairedPeerStatusView = client
            .post(format!("http://{joiner_addr}/v1/mesh/pair/join"))
            .json(&JoinMeshRequest::QrUri {
                qr_uri: ticket.qr_uri,
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(paired.online);
    }

    // Enable `code_exec` & register workspace on Pop!_OS
    let _: serde_json::Value = client
        .post(format!("http://{addr_pop}/v1/config/code-exec"))
        .json(&SetCodeExecRequest { enabled: true })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ws: RegisteredWorkspace = client
        .post(format!("http://{addr_pop}/v1/workspaces"))
        .json(&RegisterWorkspaceRequest {
            path: repo_dir.display().to_string(),
            name: Some("oauth-soak".into()),
            test_command: Some("python3 -m unittest -v".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let _ = mesh_mac.sync_peers_now().await;
    let _ = mesh_pop.sync_peers_now().await;
    let _ = mesh_deck.sync_peers_now().await;
    let _ = mesh_android.sync_peers_now().await;

    // 4. EVENING (Active User on Android Phone, Unplugged): Chat routes over mTLS to MacBook Conductor!
    rt_android.set_idle_override_snapshot(Some(HostActivitySnapshot {
        user_idle_secs: 0,
        screen_interactive: true,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: false,
        free_mem_mb: Some(3_100),
        power: PowerTelemetry {
            on_ac: false,
            battery_pct: 64,
            thermal: ThermalStatus::Nominal,
            battery_temp_c: Some(31.5),
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }));
    let _ = rt_android.ensure_idle_engine().refresh_now().await;

    let mobile_chat: symphony_core::domain::Goal = client
        .post(format!("http://{addr_android}/v1/chat/sessions"))
        .json(&CreateChatSessionRequest {
            title: Some("Evening Mobile Check-In".into()),
            workspace_id: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sse_body = client
        .post(format!("http://{addr_android}/v1/chat/completions"))
        .json(&ChatCompletionRequest {
            goal_id: mobile_chat.id,
            content: "Ready to queue overnight work?".into(),
            model_id: None,
            target_node_id: Some(rt_mac.node_config().unwrap().node_id.to_string()),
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
    assert!(sse_body.contains("Conductor mobile chat reply over mTLS 1.3!"));

    // 5. OVERNIGHT SOAK: Plug in Android Phone (screen OFF, 38.2°C warm -> 8 tok/s throttle) & dock Steam Deck!
    rt_deck.set_idle_override_snapshot(Some(HostActivitySnapshot {
        user_idle_secs: 600,
        screen_interactive: false,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: false,
        free_mem_mb: Some(9_600),
        power: PowerTelemetry {
            on_ac: true,
            battery_pct: 100,
            thermal: ThermalStatus::Nominal,
            battery_temp_c: Some(34.0),
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }));
    rt_android.set_idle_override_snapshot(Some(HostActivitySnapshot {
        user_idle_secs: 120,
        screen_interactive: false,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: false,
        free_mem_mb: Some(3_200),
        power: PowerTelemetry {
            on_ac: true,
            battery_pct: 92,
            thermal: ThermalStatus::Nominal,
            battery_temp_c: Some(38.2), // Warm -> triggers 8.0 tok/s proactive pacing!
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }));
    let _ = rt_deck.ensure_idle_engine().refresh_now().await;
    let android_overnight_st = rt_android.ensure_idle_engine().refresh_now().await;
    assert!(android_overnight_st.idle_eligible_now);
    assert!(android_overnight_st.thermal_throttled);
    assert_eq!(android_overnight_st.throttle_target_tok_per_sec, Some(8.0));

    let _ = mesh_android.sync_peers_now().await;
    let _ = mesh_deck.sync_peers_now().await;
    let _ = mesh_mac.sync_peers_now().await;

    // Queue Goal 1 from Android Phone and run overnight orchestration across all 4 devices!
    let goal_1: GoalDetailBundle = client
        .post(format!("http://{addr_android}/v1/goals"))
        .json(&SubmitCodingGoalRequest {
            workspace_id: ws.id,
            title: "Overnight Goal 1: OAuth refresh".into(),
            prompt: "Implement refresh_token in auth.py and unit tests in test_auth.py".into(),
            test_command_override: None,
            queue_only: false,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let mut g1_final: Option<GoalDetailBundle> = None;
    for _ in 0..100 {
        let b: GoalDetailBundle = client
            .get(format!("http://{addr_android}/v1/goals/{}", goal_1.goal.id))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if matches!(
            b.goal.status,
            GoalStatus::ReadyForReview | GoalStatus::Failed
        ) {
            g1_final = Some(b);
            break;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    let g1_bundle = g1_final.expect("Overnight Goal 1 completed");
    assert_eq!(
        g1_bundle.goal.status,
        GoalStatus::ReadyForReview,
        "Goal 1 failed: messages={:#?} artifacts={:#?} runs={:#?}",
        g1_bundle.messages,
        g1_bundle.artifacts,
        g1_bundle.runs
    );

    // Verify Android Phone actually contributed Small-tier Researcher idle compute via NDK/JNI!
    let android_node_id = rt_android.node_config().unwrap().node_id;
    let deck_node_id = rt_deck.node_config().unwrap().node_id;
    assert!(
        g1_bundle
            .runs
            .iter()
            .any(|r| r.worker_node_id == android_node_id),
        "Android Phone must execute Small-tier Researcher subtask overnight via NDK/JNI"
    );
    assert!(
        g1_bundle
            .runs
            .iter()
            .any(|r| r.worker_node_id == deck_node_id),
        "Steam Deck must execute Medium-tier Coder subtask overnight"
    );

    // 6. THERMAL SPIKE SAFETY TEST ON ANDROID (>40.0°C -> immediate cooldown + RAM eviction -> recovery)
    rt_android.set_idle_override_snapshot(Some(HostActivitySnapshot {
        user_idle_secs: 240,
        screen_interactive: false,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: false,
        free_mem_mb: Some(3_200),
        power: PowerTelemetry {
            on_ac: true,
            battery_pct: 96,
            thermal: ThermalStatus::Serious,
            battery_temp_c: Some(41.4),
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }));
    let spiked = rt_android.ensure_idle_engine().refresh_now().await;
    assert!(!spiked.idle_eligible_now);
    assert_eq!(spiked.blocking_reason, Some(YieldReason::ThermalSpike));
    assert_eq!(
        rt_android.supervisor().status().await.state,
        symphony_inference::SupervisorState::Stopped,
        "Android keep_model_warm=false & thermal spike must keep RAM weights unloaded"
    );

    // Cool back down to 35.5°C -> recovers after cooldown window
    rt_android.set_idle_override_snapshot(Some(HostActivitySnapshot {
        user_idle_secs: 300,
        screen_interactive: false,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: false,
        free_mem_mb: Some(3_200),
        power: PowerTelemetry {
            on_ac: true,
            battery_pct: 100,
            thermal: ThermalStatus::Nominal,
            battery_temp_c: Some(35.5),
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }));
    tokio::time::sleep(Duration::from_millis(150)).await;
    let cooled = rt_android.ensure_idle_engine().refresh_now().await;
    assert!(cooled.idle_eligible_now);

    // 7. MORNING WAKE ON ANDROID PHONE: Unplug & turn screen ON -> review diff & merge into Pop!_OS main!
    rt_android.set_idle_override_snapshot(Some(HostActivitySnapshot {
        user_idle_secs: 0,
        screen_interactive: true,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: false,
        free_mem_mb: Some(3_200),
        power: PowerTelemetry {
            on_ac: false,
            battery_pct: 100,
            thermal: ThermalStatus::Nominal,
            battery_temp_c: Some(32.0),
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }));
    let morning_st = rt_android.ensure_idle_engine().refresh_now().await;
    assert_eq!(
        morning_st.state,
        symphony_core::domain::NodeLifecycleState::ActiveUser
    );
    assert!(g1_bundle
        .artifacts
        .iter()
        .any(|a| a.kind == ArtifactKind::UnifiedDiff
            && a.content_preview.contains("+def refresh_token")));

    let merged_from_phone: GoalDetailBundle = client
        .post(format!(
            "http://{addr_android}/v1/goals/{}/merge",
            goal_1.goal.id
        ))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(merged_from_phone.goal.status, GoalStatus::Merged);
    assert!(std::fs::read_to_string(repo_dir.join("auth.py"))
        .unwrap()
        .contains("def refresh_token"));

    // Run a second sequential goal after merge to confirm multi-goal repository & SQLite WAL soak stability!
    let _ = mesh_mac.sync_peers_now().await;
    let goal_2: GoalDetailBundle = client
        .post(format!("http://{addr_android}/v1/goals"))
        .json(&SubmitCodingGoalRequest {
            workspace_id: ws.id,
            title: "Morning Follow-up: Add revoke_token".into(),
            prompt: "Implement revoke_token in auth.py and tests in test_auth.py".into(),
            test_command_override: None,
            queue_only: false,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let mut g2_final: Option<GoalDetailBundle> = None;
    for _ in 0..100 {
        let b: GoalDetailBundle = client
            .get(format!("http://{addr_android}/v1/goals/{}", goal_2.goal.id))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if matches!(
            b.goal.status,
            GoalStatus::ReadyForReview | GoalStatus::Failed
        ) {
            g2_final = Some(b);
            break;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    let g2_bundle = g2_final.expect("Goal 2 completed");
    assert_eq!(
        g2_bundle.goal.status,
        GoalStatus::ReadyForReview,
        "Goal 2 failed: messages={:#?} artifacts={:#?} runs={:#?}",
        g2_bundle.messages,
        g2_bundle.artifacts,
        g2_bundle.runs
    );
    let merged_2: GoalDetailBundle = client
        .post(format!(
            "http://{addr_android}/v1/goals/{}/merge",
            goal_2.goal.id
        ))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(merged_2.goal.status, GoalStatus::Merged);
    assert!(std::fs::read_to_string(repo_dir.join("auth.py"))
        .unwrap()
        .contains("def revoke_token"));

    let _ = rt_mac.unload_model().await;
    let _ = rt_deck.unload_model().await;
    let _ = rt_android.unload_model().await;
    mesh_mac.shutdown();
    mesh_deck.shutdown();
    mesh_pop.shutdown();
    mesh_android.shutdown();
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
            "prompt": "Summarize git status and tests",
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
            "prompt": "Summarize git status and tests",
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
