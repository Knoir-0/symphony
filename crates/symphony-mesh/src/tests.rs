use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;

use symphony_core::crypto::sha256_hex;
use symphony_inference::SupervisorState;

use symphony_core::config::{NodeConfig, SymphonyPaths};
use symphony_core::domain::{LlamaServerSource, ModelCatalogEntry, PlatformTarget};
use symphony_core::SymphonyStore;

use super::*;

async fn spawn_test_mesh_node(
    root: &Path,
    name: &str,
    platform: PlatformTarget,
    llama_bin: Option<std::path::PathBuf>,
) -> MeshManager {
    let paths = SymphonyPaths::from_root(root);
    paths.ensure_dirs().unwrap();
    let store = SymphonyStore::open(&paths.db_path).unwrap();
    let mut cfg = NodeConfig::default_for_local_host(name, platform);
    if let Some(bin) = llama_bin {
        cfg.llama_server_source = LlamaServerSource::SystemPreferred {
            explicit_path: Some(bin),
        };
    } else {
        // Ensure test node B has no local llama-server unless explicitly given one.
        cfg.llama_server_source = LlamaServerSource::SymphonyManaged {
            version_tag: "none-installed".into(),
        };
    }
    cfg.save(&paths).unwrap();
    let runtime = LocalInferenceRuntime::new(paths, store, cfg).unwrap();

    let ep_cfg = MeshEndpointConfig {
        bind_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        service_type: MDNS_SERVICE_TYPE,
        static_peers: Vec::new(),
        enable_mdns: false,
    };
    MeshManager::start(runtime, ep_cfg, true).await.unwrap()
}

#[tokio::test]
async fn unpaired_and_rogue_clients_are_blocked_from_mesh_rpcs() {
    let tmp = tempfile::tempdir().unwrap();
    let host_a = spawn_test_mesh_node(
        &tmp.path().join("host_a"),
        "MacBook Host",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let rogue_b = spawn_test_mesh_node(
        &tmp.path().join("rogue_b"),
        "Unpaired Laptop",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    // 1. Unpaired TLS 1.3 client (no client cert) must get HTTP 401 Unauthorized on `/mesh/v1/*`.
    let (unauthed_client, base_url) =
        build_pairing_http_client(Some(host_a.mesh_fingerprint()), host_a.bound_addr()).unwrap();
    let resp = unauthed_client
        .get(format!("{base_url}/mesh/v1/manifest"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::UNAUTHORIZED);

    let blobs_resp = unauthed_client
        .get(format!("{base_url}/mesh/v1/models/blobs"))
        .send()
        .await
        .unwrap();
    assert_eq!(blobs_resp.status(), reqwest::StatusCode::UNAUTHORIZED);

    // 2. Client presenting a certificate from a *different* Mesh Root CA must fail TLS 1.3 handshake!
    let rogue_id = rogue_b.inner.current_identity().unwrap();
    let host_node_id = host_a.runtime().node_config().unwrap().node_id;
    let (rogue_mtls_client, rogue_url) =
        build_mtls_http_client(&rogue_id, Some(&host_node_id), host_a.bound_addr()).unwrap();
    let rogue_attempt = rogue_mtls_client
        .get(format!("{rogue_url}/mesh/v1/manifest"))
        .send()
        .await;
    assert!(
        rogue_attempt.is_err(),
        "rogue CA client cert must be rejected at TLS 1.3 handshake"
    );

    host_a.shutdown();
    rogue_b.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn two_nodes_pair_route_remote_chat_and_pull_gguf_from_lan_peer_cache() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();

    // Create a mock `llama-server` on Node A (MacBook) so Node A has a warm/loadable 14B model,
    // while Node B (Pop!_OS) has ZERO models and NO `llama-server`!
    let mock_bin = tmp.path().join("mock-llama-server.py");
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
        for piece in ["Routed ", "across ", "mTLS ", "LAN!"]:
            pkt = {"choices": [{"delta": {"content": piece}}], "timings": {"predicted_n": 4, "predicted_per_second": 62.5}}
            self.wfile.write(f"data: {json.dumps(pkt)}\n\n".encode())
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
    std::fs::write(&mock_bin, script).unwrap();
    let mut perms = std::fs::metadata(&mock_bin).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&mock_bin, perms).unwrap();

    let gguf_bytes: Vec<u8> = (0..180_000u32).flat_map(|n| n.to_le_bytes()).collect();
    let gguf_sha = sha256_hex(&gguf_bytes);
    let host_gguf_path = tmp.path().join("qwen2.5-coder-14b-q4_k_m.gguf");
    std::fs::write(&host_gguf_path, &gguf_bytes).unwrap();

    let macbook = spawn_test_mesh_node(
        &tmp.path().join("macbook"),
        "MacBook Pro M3",
        PlatformTarget::Macos,
        Some(mock_bin),
    )
    .await;
    let pop_os = spawn_test_mesh_node(
        &tmp.path().join("pop_os"),
        "Pop!_OS Laptop",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    // Install the GGUF model on MacBook ONLY.
    let imported_on_mac = macbook
        .runtime()
        .import_local_gguf(host_gguf_path, Some("Qwen 2.5 Coder 14B".into()))
        .await
        .unwrap();
    assert_eq!(imported_on_mac.sha256, gguf_sha);

    // 1. MacBook generates a 2-minute QR + 6-digit PIN pairing ticket (verify SVG QR code renders).
    let ticket = macbook.generate_pairing_ticket().await.unwrap();
    assert_eq!(ticket.pin_code.len(), 6);
    assert!(ticket.qr_svg.contains("<svg"));

    // 2. Pop!_OS joins MacBook's mesh using the 6-digit PIN + endpoint!
    let paired_view = pop_os
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: macbook.bound_addr().to_string(),
            pin_code: ticket.pin_code.clone(),
            expected_mesh_fingerprint: None,
            sync_scope: Default::default(),
        })
        .await
        .expect("PIN pairing succeeds over TLS 1.3");
    assert!(paired_view.online);
    assert_eq!(paired_view.display_name, "MacBook Pro M3");
    assert_eq!(pop_os.mesh_fingerprint(), macbook.mesh_fingerprint());

    // Single-use ticket must reject replay!
    let replay = pop_os
        .join_mesh(JoinMeshRequest::QrUri {
            qr_uri: ticket.qr_uri.clone(),
            sync_scope: Default::default(),
        })
        .await;
    assert!(replay.is_err(), "consumed pairing ticket cannot be reused");

    // Sync MacBook so both sides see full fleet state + WebSocket RTT.
    macbook.sync_peers_now().await.unwrap();
    pop_os.sync_peers_now().await.unwrap();

    let pop_fleet = pop_os.fleet_overview().await.unwrap();
    let elected = pop_fleet
        .elected_conductor
        .expect("MacBook elected as Conductor");
    assert!(!elected.is_local);
    assert_eq!(elected.display_name, "MacBook Pro M3");

    // 3. Remote Chat Routing: Pop!_OS has NO local model and NO llama-server,
    //    yet creating a chat thread on Pop!_OS and sending a prompt seamlessly streams from MacBook over mTLS 1.3!
    let chat_goal = pop_os
        .runtime()
        .create_chat_session(Some("Cross-LAN Chat".into()))
        .unwrap();
    let mut streamed_deltas = String::new();
    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let turn = pop_os
        .send_chat_turn(
            SendChatTurnRequest {
                goal_id: chat_goal.id,
                content: "Hello across the mesh!".into(),
                model_id: None,
                target_node_id: None,
                agent_mode: None,
                thinking_level: None,
                attachments: Vec::new(),
                trust_profile_override: None,
                approval_timeout_secs: None,
            },
            None,
            Some(ev_tx),
        )
        .await
        .expect("remote mTLS chat routing succeeds");
    while let Ok(ev) = ev_rx.try_recv() {
        if let RemoteAgentChatSseEvent::Delta { delta } = ev {
            streamed_deltas.push_str(&delta);
        }
    }

    assert_eq!(streamed_deltas, "Routed across mTLS LAN!");
    assert_eq!(turn.assistant_message.content, "Routed across mTLS LAN!");
    assert_eq!(turn.routed_display_name.as_deref(), Some("MacBook Pro M3"));
    assert_eq!(
        pop_os
            .runtime()
            .list_chat_messages(chat_goal.id)
            .unwrap()
            .len(),
        2
    );

    // 4. LAN Peer Model Cache: Pop!_OS downloads the GGUF model whose upstream URL is completely unreachable
    //    (`http://127.0.0.1:9/offline.gguf`), pulling 100% of bytes from MacBook over mTLS 1.3 (including Range resume!)
    //    and verifying SHA-256!
    let part_path = pop_os
        .runtime()
        .paths()
        .models_dir
        .join("lan-cached-qwen-14b.gguf.part");
    // Seed partial `.part` file (first 64 KB) to verify HTTP Range `206 Partial Content` over mTLS!
    tokio::fs::write(&part_path, &gguf_bytes[..65_536])
        .await
        .unwrap();

    let offline_catalog_entry = ModelCatalogEntry {
        model_id: "lan-cached-qwen-14b".into(),
        display_name: "LAN Cached Qwen 14B".into(),
        quantization: "Q4_K_M".into(),
        param_billions: 14,
        size_bytes: gguf_bytes.len() as u64,
        sha256: gguf_sha.clone(),
        recommended_context: 16_384,
        download_url: "http://127.0.0.1:9/unreachable-internet.gguf".into(),
        resident_size_bytes: None,
        primary_filename: None,
        extra_shards: Vec::new(),
        mmproj: None,
        supports_vision: false,
        supports_audio: false,
        thinking_levels: None,
    };

    assert_eq!(
        pop_os.runtime().downloader().peers_having_sha256(&gguf_sha),
        vec!["MacBook Pro M3".to_string()]
    );

    let lan_installed = pop_os
        .runtime()
        .downloader()
        .download_blocking(offline_catalog_entry)
        .await
        .expect("GGUF pulled from MacBook over LAN Peer Model Cache");

    assert_eq!(lan_installed.sha256, gguf_sha);
    assert_eq!(lan_installed.size_bytes, gguf_bytes.len() as u64);
    assert!(lan_installed
        .source_url
        .as_deref()
        .unwrap_or_default()
        .starts_with("symphony-lan://"));

    // 5. Verify unpairing/revoking Pop!_OS on MacBook immediately blocks further mTLS RPCs!
    let pop_node_id = pop_os.runtime().node_config().unwrap().node_id;
    assert!(macbook.remove_paired_peer(pop_node_id.as_str()).unwrap());
    assert!(pop_os
        .probe_single_peer(
            &pop_os.inner.current_identity().unwrap(),
            Some(&macbook.runtime().node_config().unwrap().node_id),
            macbook.bound_addr(),
            &pop_os.inner.build_local_announcement().await.unwrap(),
        )
        .await
        .is_err());

    let _ = macbook.runtime().unload_model().await;
    macbook.shutdown();
    pop_os.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn linux_x86_worker_joins_idle_serves_subtask_and_yields_under_500ms_on_game_start() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;
    use symphony_core::domain::{PowerTelemetry, ThermalStatus, YieldReason};
    use symphony_idle::{create_platform_idle_monitor, HostActivitySnapshot};

    let tmp = tempfile::tempdir().unwrap();

    // Slow-streaming mock `llama-server` for Steam Deck (streams 8 chunks spaced 120ms apart so a game launch interrupts mid-generation)
    let deck_bin = tmp.path().join("mock-deck-vulkan-llama.py");
    let deck_script = r#"#!/usr/bin/env python3
import http.server, json, sys, time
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
        try:
            for i in range(1, 10):
                pkt = {"choices": [{"delta": {"content": f"deck_chunk_{i} "}}]}
                self.wfile.write(f"data: {json.dumps(pkt)}\n\n".encode())
                self.wfile.flush()
                time.sleep(0.12)
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
        except BrokenPipeError:
            pass

http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
    std::fs::write(&deck_bin, deck_script).unwrap();
    let mut perms = std::fs::metadata(&deck_bin).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&deck_bin, perms).unwrap();

    // Fast mock `llama-server` for MacBook Conductor (picks up re-queued subtask immediately after Steam Deck yields)
    let mac_bin = tmp.path().join("mock-mac-metal-llama.py");
    let mac_script = r#"#!/usr/bin/env python3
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
        for piece in ["Completed ", "on ", "MacBook ", "after ", "Deck ", "yield!"]:
            pkt = {"choices": [{"delta": {"content": piece}}]}
            self.wfile.write(f"data: {json.dumps(pkt)}\n\n".encode())
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
    std::fs::write(&mac_bin, mac_script).unwrap();
    let mut mac_perms = std::fs::metadata(&mac_bin).unwrap().permissions();
    mac_perms.set_mode(0o755);
    std::fs::set_permissions(&mac_bin, mac_perms).unwrap();

    // Build MacBook Conductor
    let macbook = spawn_test_mesh_node(
        &tmp.path().join("macbook_c"),
        "MacBook Conductor",
        PlatformTarget::Macos,
        Some(mac_bin),
    )
    .await;
    let mac_gguf = tmp.path().join("qwen2.5-coder-32b.gguf");
    std::fs::write(&mac_gguf, b"GGUF-mac-32b").unwrap();
    macbook
        .runtime()
        .import_local_gguf(mac_gguf, Some("Qwen 32B".into()))
        .await
        .unwrap();

    // Build Linux (x86_64) worker with `game_guard` enabled and 30ms fast preemption poll interval!
    let deck_paths = SymphonyPaths::from_root(tmp.path().join("linux_x86_worker"));
    deck_paths.ensure_dirs().unwrap();
    let deck_store = SymphonyStore::open(&deck_paths.db_path).unwrap();
    let mut deck_cfg =
        NodeConfig::default_for_local_host("Linux (x86_64) Worker", PlatformTarget::LinuxX86_64);
    deck_cfg.llama_server_source = LlamaServerSource::SystemPreferred {
        explicit_path: Some(deck_bin),
    };
    deck_cfg.save(&deck_paths).unwrap();

    let deck_monitor = create_platform_idle_monitor();
    // Start with user actively playing / navigating Steam UI -> `ACTIVE_USER`
    deck_monitor.set_memory_override(Some(HostActivitySnapshot {
        user_idle_secs: 5,
        screen_interactive: true,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: false,
        free_mem_mb: Some(9_400),
        power: PowerTelemetry {
            on_ac: true,
            battery_pct: 98,
            thermal: ThermalStatus::Nominal,
            battery_temp_c: Some(34.0),
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }));

    let deck_runtime = LocalInferenceRuntime::with_idle_monitor(
        deck_paths,
        deck_store,
        deck_cfg,
        deck_monitor.clone(),
        Duration::from_millis(30),
    )
    .unwrap();
    let deck_gguf = tmp.path().join("qwen2.5-coder-7b.gguf");
    std::fs::write(&deck_gguf, b"GGUF-deck-7b").unwrap();
    deck_runtime
        .import_local_gguf(deck_gguf, Some("Qwen 7B Vulkan".into()))
        .await
        .unwrap();

    let steam_deck = MeshManager::start(
        deck_runtime.clone(),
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

    // Pair Steam Deck <-> MacBook Conductor
    let ticket = macbook.generate_pairing_ticket().await.unwrap();
    steam_deck
        .join_mesh(JoinMeshRequest::QrUri {
            qr_uri: ticket.qr_uri,
            sync_scope: Default::default(),
        })
        .await
        .unwrap();
    macbook.sync_peers_now().await.unwrap();

    assert_eq!(
        deck_runtime.idle_status().state,
        NodeLifecycleState::ActiveUser
    );

    // 1. Steam Deck sits docked & idle for 6 minutes -> auto-warms 7B model (`MODEL_WARM`) and announces to MacBook!
    deck_monitor.set_memory_override(Some(HostActivitySnapshot {
        user_idle_secs: 360,
        screen_interactive: false,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: false,
        free_mem_mb: Some(9_400),
        power: PowerTelemetry {
            on_ac: true,
            battery_pct: 100,
            thermal: ThermalStatus::Nominal,
            battery_temp_c: Some(33.5),
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }));

    let warm_deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < warm_deadline {
        if deck_runtime.idle_status().state == NodeLifecycleState::ModelWarm {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert_eq!(
        deck_runtime.idle_status().state,
        NodeLifecycleState::ModelWarm
    );
    assert_eq!(
        deck_runtime.supervisor().status().await.state,
        SupervisorState::Ready
    );
    steam_deck.sync_peers_now().await.unwrap();
    macbook.sync_peers_now().await.unwrap();

    // 2. MacBook Conductor dispatches Subtask A; once Steam Deck streams its first chunk, launch Cyberpunk (`AppId=1091500`)!
    let deck_monitor_for_wake = deck_monitor.clone();
    let mut saw_deck_chunk = false;
    let mut game_launched_at: Option<Instant> = None;

    let result = macbook
        .dispatch_inference_subtask(
            SubtaskDispatchRequest {
                prompt: "Draft OAuth refresh token unit tests".into(),
                system_prompt: None,
                model_id: None,
                preferred_worker_id: None,
            },
            |delta| {
                if delta.starts_with("deck_chunk_") && !saw_deck_chunk {
                    saw_deck_chunk = true;
                    game_launched_at = Some(Instant::now());
                    deck_monitor_for_wake.set_memory_override(Some(HostActivitySnapshot {
                        user_idle_secs: 0,
                        screen_interactive: true,
                        active_game_detected: true,
                        active_game_label: Some("Steam AppId 1091500".into()),
                        memory_pressure: false,
                        free_mem_mb: Some(9_400),
                        power: PowerTelemetry {
                            on_ac: true,
                            battery_pct: 100,
                            thermal: ThermalStatus::Nominal,
                            battery_temp_c: Some(36.0),
                            silicon_temp_c: None,
                            gpu_temp_c: None,
                        },
                    }));
                }
            },
        )
        .await
        .expect("Conductor seamlessly re-queues and finishes subtask after Steam Deck yields");

    assert!(
        saw_deck_chunk,
        "Steam Deck served initial tokens while idle"
    );
    assert!(game_launched_at.is_some());
    assert_eq!(result.yield_history.len(), 1);

    let yield_ev = &result.yield_history[0];
    assert_eq!(yield_ev.reason, YieldReason::GameStarted);
    assert!(
        yield_ev.abort_latency_ms < 500,
        "Steam Deck abort/unload took {}ms (must be <500ms)",
        yield_ev.abort_latency_ms
    );
    assert!(yield_ev
        .partial_output
        .as_deref()
        .unwrap_or("")
        .contains("deck_chunk_1"));

    // Verify Steam Deck immediately unloaded VRAM/RAM (`SupervisorState::Stopped`) and returned to `ACTIVE_USER`!
    assert_eq!(
        deck_runtime.supervisor().status().await.state,
        SupervisorState::Stopped
    );
    assert_eq!(
        deck_runtime.idle_status().state,
        NodeLifecycleState::ActiveUser
    );

    // Verify MacBook Conductor picked up the re-queued subtask and completed it!
    assert_eq!(result.completed_by_display_name, "MacBook Conductor");
    assert_eq!(result.content, "Completed on MacBook after Deck yield!");

    let _ = macbook.runtime().unload_model().await;
    let _ = deck_runtime.unload_model().await;
    macbook.shutdown();
    steam_deck.shutdown();
}

#[tokio::test]
async fn projects_sync_across_paired_devices_including_same_path_and_removal() {
    let tmp = tempfile::tempdir().unwrap();
    let proj_a_dir = tmp.path().join("project-alpha");
    let proj_b_dir = tmp.path().join("project-beta");
    std::fs::create_dir_all(&proj_a_dir).unwrap();
    std::fs::create_dir_all(&proj_b_dir).unwrap();

    let macbook = spawn_test_mesh_node(
        &tmp.path().join("macbook"),
        "MacBook Pro",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let android = spawn_test_mesh_node(
        &tmp.path().join("android"),
        "Android Phone",
        PlatformTarget::Android,
        None,
    )
    .await;
    let linux_pc = spawn_test_mesh_node(
        &tmp.path().join("linux"),
        "Linux Desktop",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    // 1. Register project-alpha on MacBook BEFORE pairing Android.
    let alpha = macbook
        .register_workspace(
            &proj_a_dir.display().to_string(),
            Some("Alpha".into()),
            None,
        )
        .await
        .unwrap();

    // 2. Pair Android and Linux Desktop with MacBook.
    let ticket_android = macbook.generate_pairing_ticket().await.unwrap();
    android
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: format!("127.0.0.1:{}", macbook.mesh_port()),
            pin_code: ticket_android.pin_code,
            expected_mesh_fingerprint: Some(ticket_android.mesh_fingerprint),
            sync_scope: Default::default(),
        })
        .await
        .unwrap();

    let ticket_linux = macbook.generate_pairing_ticket().await.unwrap();
    linux_pc
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: format!("127.0.0.1:{}", macbook.mesh_port()),
            pin_code: ticket_linux.pin_code,
            expected_mesh_fingerprint: Some(ticket_linux.mesh_fingerprint),
            sync_scope: Default::default(),
        })
        .await
        .unwrap();

    // Android immediately sees Alpha after pairing.
    let android_ws = android.list_workspaces().unwrap();
    assert!(
        android_ws
            .iter()
            .any(|w| w.id == alpha.id && w.name == "Alpha"),
        "Android should receive MacBook's project immediately on pairing, got: {android_ws:?}"
    );

    // 3. Register project-beta on MacBook after pairing -> syncs to Android.
    let beta = macbook
        .register_workspace(&proj_b_dir.display().to_string(), Some("Beta".into()), None)
        .await
        .unwrap();
    macbook.sync_peers_now().await.unwrap();
    android.sync_peers_now().await.unwrap();

    let android_ws = android.list_workspaces().unwrap();
    assert!(android_ws.iter().any(|w| w.id == alpha.id));
    assert!(android_ws.iter().any(|w| w.id == beta.id));

    // 4. Register the EXACT SAME folder path on Linux Desktop -> both MacBook and Linux keep both projects!
    let linux_alpha = linux_pc
        .register_workspace(
            &proj_a_dir.display().to_string(),
            Some("Linux Alpha".into()),
            None,
        )
        .await
        .unwrap();
    linux_pc.sync_peers_now().await.unwrap();
    macbook.sync_peers_now().await.unwrap();

    let mac_ws = macbook.list_workspaces().unwrap();
    let linux_ws = linux_pc.list_workspaces().unwrap();
    assert!(
        mac_ws.iter().any(|w| w.id == alpha.id) && mac_ws.iter().any(|w| w.id == linux_alpha.id),
        "MacBook must keep both its own and Linux's same-path projects, got: {mac_ws:?}"
    );
    assert!(
        linux_ws.iter().any(|w| w.id == alpha.id)
            && linux_ws.iter().any(|w| w.id == linux_alpha.id),
        "Linux must keep both its own and MacBook's same-path projects, got: {linux_ws:?}"
    );

    // 5. Remove Alpha on MacBook -> deletion propagates to Android and is NOT resurrected on MacBook!
    assert!(macbook.remove_workspace(alpha.id).await.unwrap());
    macbook.sync_peers_now().await.unwrap();
    android.sync_peers_now().await.unwrap();
    macbook.sync_peers_now().await.unwrap();

    let mac_ws_after = macbook.list_workspaces().unwrap();
    let android_ws_after = android.list_workspaces().unwrap();
    assert!(
        !mac_ws_after.iter().any(|w| w.id == alpha.id),
        "Removed project must not be resurrected on owner MacBook, got: {mac_ws_after:?}"
    );
    assert!(
        !android_ws_after.iter().any(|w| w.id == alpha.id),
        "Removed project must be pruned from paired Android, got: {android_ws_after:?}"
    );
    assert!(
        android_ws_after.iter().any(|w| w.id == beta.id),
        "Unremoved project Beta must remain on Android"
    );

    // 6. Remove MacBook's last/only remaining project (Beta) -> zero MacBook projects locally & on Android.
    assert!(macbook.remove_workspace(beta.id).await.unwrap());
    macbook.sync_peers_now().await.unwrap();
    android.sync_peers_now().await.unwrap();

    let mac_ws_after_last = macbook.list_workspaces().unwrap();
    let android_ws_after_last = android.list_workspaces().unwrap();
    assert!(
        !mac_ws_after_last.iter().any(|w| w.id == beta.id),
        "Last local project must stay deleted on owner MacBook, got: {mac_ws_after_last:?}"
    );
    assert!(
        !android_ws_after_last.iter().any(|w| w.id == beta.id),
        "Deleting owner's last project must prune it on Android, got: {android_ws_after_last:?}"
    );

    // 7. Unpairing Linux Desktop on MacBook immediately prunes Linux's synced project so none are orphaned.
    let linux_node_id = linux_alpha
        .owner_node_id
        .as_ref()
        .expect("linux workspace owner_node_id")
        .to_string();
    assert!(macbook.remove_paired_peer(&linux_node_id).unwrap());
    let mac_ws_after_unpair = macbook.list_workspaces().unwrap();
    assert!(
        mac_ws_after_unpair.is_empty(),
        "Unpairing peer must prune its synced projects, got: {mac_ws_after_unpair:?}"
    );

    macbook.shutdown();
    android.shutdown();
    linux_pc.shutdown();
}

#[tokio::test]
async fn registering_subfolder_inside_git_repo_stays_confined_to_subfolder() {
    let dir = tempfile::tempdir().unwrap();
    let node = spawn_test_mesh_node(
        &dir.path().join("mac"),
        "MacBook",
        PlatformTarget::Macos,
        None,
    )
    .await;

    let parent_repo = dir.path().join("parent-repo");
    let subfolder = parent_repo.join("playground");
    std::fs::create_dir_all(&subfolder).unwrap();
    std::fs::write(parent_repo.join("secret.txt"), "top-level repo file\n").unwrap();
    std::fs::write(subfolder.join("index.html"), "<h1>Playground</h1>\n").unwrap();

    assert!(std::process::Command::new("git")
        .args(["init", "-b", "main"])
        .current_dir(&parent_repo)
        .status()
        .unwrap()
        .success());

    let ws = node
        .register_workspace(&subfolder.display().to_string(), None, None)
        .await
        .unwrap();

    let canon_sub = subfolder.canonicalize().unwrap();
    assert_eq!(ws.name, "playground");
    assert_eq!(ws.root_path, canon_sub.display().to_string());
    assert!(
        node.inner.runtime.code_exec_enabled(),
        "registering a local workspace on a desktop host should enable code_exec"
    );

    node.shutdown();
}

#[tokio::test]
async fn android_agent_chat_routes_to_workspace_owner_streams_tools_and_syncs_all_peers() {
    let tmp = tempfile::tempdir().unwrap();
    let proj_dir = tmp.path().join("demo-project");
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::write(proj_dir.join("hello.txt"), "symphony_sync_verified_42\n").unwrap();

    // Mock llama-server on Desktop that emits a native `read_file` tool call on turn 1
    // and reads the tool output to produce the final answer on turn 2.
    let mock_bin = tmp.path().join("mock-agent-llama");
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
        msgs = body.get("messages", [])
        sys_text = " ".join(m.get("content", "") or "" for m in msgs if m.get("role") == "system")
        has_tool_result = any(m.get("role") == "tool" for m in msgs)

        if "Generate a concise 3 to 6 word title" in sys_text:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            chunk = {"choices": [{"delta": {"content": "Inspect Hello File"}}]}
            self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
            self.wfile.write(b"data: [DONE]\n\n")
            return

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        if not has_tool_result:
            # Turn 1: stream brief prose + request `read_file` tool on hello.txt
            c1 = {"choices": [{"delta": {"content": "Checking hello.txt... "}}]}
            c2 = {"choices": [{"delta": {"tool_calls": [{
                "index": 0,
                "id": "call_read_hello",
                "type": "function",
                "function": {"name": "read_file", "arguments": "{\"path\":\"hello.txt\"}"}
            }]}}]}
            self.wfile.write(f"data: {json.dumps(c1)}\n\n".encode())
            self.wfile.write(f"data: {json.dumps(c2)}\n\n".encode())
            self.wfile.write(b"data: [DONE]\n\n")
        else:
            tool_out = " ".join(m.get("content", "") or "" for m in msgs if m.get("role") == "tool")
            marker = "symphony_sync_verified_42" if "symphony_sync_verified_42" in tool_out else "missing"
            c1 = {"choices": [{"delta": {"content": f"File contains: {marker}"}}]}
            self.wfile.write(f"data: {json.dumps(c1)}\n\n".encode())
            self.wfile.write(b"data: [DONE]\n\n")

http.server.ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
    std::fs::write(&mock_bin, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&mock_bin, perms).unwrap();
    }

    let desktop = spawn_test_mesh_node(
        &tmp.path().join("desktop"),
        "MacBook Pro",
        PlatformTarget::Macos,
        Some(mock_bin),
    )
    .await;
    let gguf = tmp.path().join("qwen-desktop-9b.gguf");
    std::fs::write(&gguf, b"GGUF-desktop-9b").unwrap();
    desktop
        .runtime()
        .import_local_gguf(gguf, Some("Qwen 9B Desktop".into()))
        .await
        .unwrap();

    let ws = desktop
        .register_workspace(&proj_dir.display().to_string(), Some("Demo".into()), None)
        .await
        .unwrap();

    // Android node has NO real local inference binary (mimicking production APK without native llama.cpp)
    let android = spawn_test_mesh_node(
        &tmp.path().join("android"),
        "Android Phone",
        PlatformTarget::Android,
        None,
    )
    .await;

    // Third passive observer device (Linux Laptop) watching Orchestrate
    let observer = spawn_test_mesh_node(
        &tmp.path().join("observer"),
        "Linux Laptop",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    // Pair both Android and Observer with Desktop
    let t_android = desktop.generate_pairing_ticket().await.unwrap();
    android
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: format!("127.0.0.1:{}", desktop.mesh_port()),
            pin_code: t_android.pin_code,
            expected_mesh_fingerprint: Some(t_android.mesh_fingerprint),
            sync_scope: Default::default(),
        })
        .await
        .unwrap();

    let t_obs = desktop.generate_pairing_ticket().await.unwrap();
    observer
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: format!("127.0.0.1:{}", desktop.mesh_port()),
            pin_code: t_obs.pin_code,
            expected_mesh_fingerprint: Some(t_obs.mesh_fingerprint),
            sync_scope: Default::default(),
        })
        .await
        .unwrap();

    desktop.sync_peers_now().await.unwrap();
    android.sync_peers_now().await.unwrap();
    observer.sync_peers_now().await.unwrap();

    // Subscribe to live events on BOTH Android (initiator) and Observer (passive viewer)
    let mut android_rx = android.subscribe_live_chat_events();
    let mut observer_rx = observer.subscribe_live_chat_events();

    let desktop_node_id = desktop.runtime().node_config().unwrap().node_id.to_string();

    // Android creates a new chat inside Desktop's synced workspace and sends an Agent-mode prompt
    // passing a stale local model hint that Desktop does NOT have!
    let session = android
        .create_chat_session(Some(ws.id), Some("New Chat".into()))
        .await
        .unwrap();

    let turn = android
        .send_chat_turn(
            SendChatTurnRequest {
                goal_id: session.id,
                content: "Read hello.txt and tell me what is inside".into(),
                attachments: Vec::new(),
                model_id: Some("stale-android-2b-model".into()),
                target_node_id: Some(desktop_node_id.clone()),
                agent_mode: Some("agent".into()),
                thinking_level: None,
                trust_profile_override: None,
                approval_timeout_secs: None,
            },
            None,
            None,
        )
        .await
        .expect("Android agent turn should route to Desktop and complete");

    assert_eq!(
        turn.routed_node_id.as_deref(),
        Some(desktop_node_id.as_str())
    );
    assert!(
        turn.assistant_message
            .content
            .contains("symphony_sync_verified_42"),
        "Expected Desktop tool execution result in reply, got: {}",
        turn.assistant_message.content
    );

    // Collect live events received on Android
    let mut android_events = Vec::new();
    while let Ok(ev) = android_rx.try_recv() {
        if ev.goal_id() == session.id {
            android_events.push(ev);
        }
    }
    assert!(
            android_events
                .iter()
                .any(|e| matches!(e, MeshLiveChatEvent::ToolStart { tool_name, .. } if tool_name == "read_file")),
            "Android must receive live ToolStart for read_file, got: {android_events:?}"
        );
    assert!(
            android_events
                .iter()
                .any(|e| matches!(e, MeshLiveChatEvent::ToolEnd { tool_name, success: true, .. } if tool_name == "read_file")),
            "Android must receive live ToolEnd for read_file, got: {android_events:?}"
        );
    assert!(
            android_events
                .iter()
                .any(|e| matches!(e, MeshLiveChatEvent::Delta { delta, .. } if delta.contains("symphony_sync_verified_42"))),
            "Android must receive live streamed output deltas, got: {android_events:?}"
        );

    // Verify Android SQLite DB immediately has both messages AND tool invocation records
    let android_tools = android
        .runtime()
        .store()
        .list_tool_invocations_for_goal(session.id)
        .unwrap();
    assert!(
        android_tools.iter().any(|t| t.tool_name == "read_file"
            && t.success
            && t.output_preview.contains("symphony_sync_verified_42")),
        "Android SQLite must contain synced tool invocations, got: {android_tools:?}"
    );

    // Verify passive Linux Observer ALSO received live events in real time via mesh fanout!
    let mut observer_events = Vec::new();
    let obs_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < obs_deadline {
        match tokio::time::timeout(Duration::from_millis(200), observer_rx.recv()).await {
            Ok(Ok(ev)) if ev.goal_id() == session.id => {
                let is_done = matches!(ev, MeshLiveChatEvent::TurnFinished { .. });
                observer_events.push(ev);
                if is_done {
                    break;
                }
            }
            _ => {
                if observer_events
                    .iter()
                    .any(|e| matches!(e, MeshLiveChatEvent::TurnFinished { .. }))
                {
                    break;
                }
            }
        }
    }
    assert!(
            observer_events
                .iter()
                .any(|e| matches!(e, MeshLiveChatEvent::ToolStart { tool_name, .. } if tool_name == "read_file")),
            "Passive Observer must receive live ToolStart via mesh sync, got: {observer_events:?}"
        );
    assert!(
            observer_events
                .iter()
                .any(|e| matches!(e, MeshLiveChatEvent::ToolEnd { tool_name, success: true, .. } if tool_name == "read_file")),
            "Passive Observer must receive live ToolEnd via mesh sync, got: {observer_events:?}"
        );

    // Verify explicit `"local"` on Android without native inference returns a clear error (never stub text)
    let local_err = android
        .send_chat_turn(
            SendChatTurnRequest {
                goal_id: session.id,
                content: "Hello local".into(),
                attachments: Vec::new(),
                model_id: None,
                target_node_id: Some("local".into()),
                agent_mode: Some("agent".into()),
                thinking_level: None,
                trust_profile_override: None,
                approval_timeout_secs: None,
            },
            None,
            None,
        )
        .await;
    assert!(
            local_err.is_err(),
            "Explicit local execution on Android without native llama.cpp must error instead of emitting stub text"
        );

    // Verify Auto mode on Android (with workspace + stale local model hint) also routes cleanly to Desktop!
    let auto_turn = android
        .send_chat_turn(
            SendChatTurnRequest {
                goal_id: session.id,
                content: "Check hello.txt again".into(),
                attachments: Vec::new(),
                model_id: Some("stale-android-2b-model".into()),
                target_node_id: None,
                agent_mode: Some("agent".into()),
                thinking_level: None,
                trust_profile_override: None,
                approval_timeout_secs: None,
            },
            None,
            None,
        )
        .await
        .expect("Auto mode on Android should route cleanly to Desktop");
    assert_eq!(
        auto_turn.routed_node_id.as_deref(),
        Some(desktop_node_id.as_str())
    );

    let _ = desktop.runtime().unload_model().await;
    desktop.shutdown();
    android.shutdown();
    observer.shutdown();
}

#[tokio::test]
async fn reconcile_peer_live_streams_prunes_finished_remote_streams() {
    let dir = tempfile::tempdir().unwrap();
    let mesh = spawn_test_mesh_node(
        &dir.path().join("observer"),
        "Observer",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let mut rx = mesh.subscribe_live_chat_events();

    let peer_id = NodeId::new("node_remote_peer_1").unwrap();
    let goal_id = Uuid::new_v4();
    let snap = ActiveChatStreamSnapshot {
        goal_id,
        origin_node_id: peer_id.to_string(),
        started_at: Utc::now(),
        events: Vec::new(),
    };

    mesh.inner.reconcile_peer_live_streams(&peer_id, vec![snap]);
    assert_eq!(mesh.list_active_chat_streams().len(), 1);
    assert_eq!(mesh.list_active_chat_streams()[0].goal_id, goal_id);

    // Drain the TurnStarted emitted by reconciliation.
    let started_evt = rx.try_recv().expect("expected TurnStarted");
    assert!(matches!(
        started_evt,
        MeshLiveChatEvent::TurnStarted { goal_id: gid, .. } if gid == goal_id
    ));

    // Peer announces no active streams: stale stream must be pruned and TurnFinished emitted.
    mesh.inner.reconcile_peer_live_streams(&peer_id, Vec::new());
    assert!(mesh.list_active_chat_streams().is_empty());
    let finished_evt = rx.try_recv().expect("expected TurnFinished on prune");
    assert!(matches!(
        finished_evt,
        MeshLiveChatEvent::TurnFinished { goal_id: gid, error: None } if gid == goal_id
    ));

    mesh.shutdown();
}

#[tokio::test]
async fn pre_cancelled_agent_turn_exits_immediately_before_model_loading() {
    let dir = tempfile::tempdir().unwrap();
    let ws_dir = dir.path().join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let mesh = spawn_test_mesh_node(
        &dir.path().join("host"),
        "Host",
        PlatformTarget::Macos,
        None,
    )
    .await;

    let ws = mesh
        .register_workspace(&ws_dir.to_string_lossy(), Some("TestWS".to_string()), None)
        .await
        .unwrap();
    let goal = mesh
        .create_chat_session(Some(ws.id), Some("Cancel Test".into()))
        .await
        .unwrap();

    let token = CancellationToken::new();
    token.cancel();

    let mcp = mesh.mcp_manager().clone();
    let err = crate::agent_chat::run_workspace_agent_turn_on_node(
        &mesh,
        &mcp,
        goal.id,
        ws,
        "Hello agent".into(),
        Vec::new(),
        None,
        None,
        None,
        false,
        None,
        None,
        Some(token),
        None,
        None,
    )
    .await
    .expect_err("pre-cancelled agent turn should abort immediately");
    assert!(
        err.to_string().contains("generation cancelled"),
        "unexpected error: {err}"
    );

    mesh.shutdown();
}

#[tokio::test]
async fn remote_tool_subtask_rpc_surfaces_endpoint_and_root_cause_chain() {
    use symphony_inference::AgentChatMessage;
    use symphony_orchestrator::InferenceMeshPort;

    let tmp = tempfile::tempdir().unwrap();
    let host = spawn_test_mesh_node(
        &tmp.path().join("host"),
        "MacBook Host",
        PlatformTarget::Macos,
        None,
    )
    .await;

    // Bind and immediately drop a loopback listener to obtain a closed port.
    let closed_addr = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap()
    };

    let android_id = NodeId::new("node_android_af32505c").unwrap();
    let ident = host.inner.current_identity().unwrap();
    let (client, base_url) =
        build_mtls_http_client(&ident, Some(&android_id), closed_addr).unwrap();
    let req_err = client
        .post(format!("{base_url}/mesh/v1/subtasks/execute"))
        .send()
        .await
        .expect_err("closed port must fail");
    let formatted = crate::transport::format_reqwest_error(&req_err);
    assert!(
        formatted.len() > req_err.to_string().len() + 5,
        "expected source error chain beyond top-level message, got: {formatted}"
    );
    assert!(
        formatted.to_ascii_lowercase().contains("connect")
            || formatted.to_ascii_lowercase().contains("refused"),
        "expected TCP connect cause in formatted error, got: {formatted}"
    );

    // Seed a live_peers entry pointing at the closed endpoint and exercise the orchestrator bridge.
    let mut manifest = host.inner.build_local_capability_manifest().await.unwrap();
    manifest.node_id = android_id.clone();
    manifest.display_name = "Android".into();
    if let Ok(mut guard) = host.inner.live_peers.write() {
        guard.insert(
            android_id.clone(),
            LivePeerEntry {
                node_id: android_id.clone(),
                cert_sha256: "deadbeef".into(),
                endpoint: closed_addr,
                platform: PlatformTarget::Android,
                is_ca_issuer: false,
                manifest,
                cached_models: Vec::new(),
                shared_external_providers: Vec::new(),
                online: true,
                latency_ms: None,
                last_seen_at: Utc::now(),
                last_inbound_at: Some(Utc::now()),
                last_subtask_completed_at: None,
                outbound_probe_failing: false,
                remote_sync_scope: symphony_core::domain::PeerSyncScope::ComputeAndWorkspaces,
            },
        );
    }

    let adapter = crate::orchestrator_bridge::MeshOrchestratorInferenceAdapter {
        inner: host.inner.clone(),
    };
    let err = adapter
        .execute_on_remote_worker_with_tools(
            android_id,
            Uuid::new_v4(),
            Uuid::new_v4(),
            vec![AgentChatMessage::user("scan for bugs")],
            Vec::new(),
        )
        .await
        .expect_err("subtask RPC to closed endpoint must fail");
    let err_str = err.to_string();
    assert!(
        err_str.contains(&closed_addr.to_string()),
        "error should include resolved endpoint {closed_addr}, got: {err_str}"
    );
    assert!(
        err_str.to_ascii_lowercase().contains("connect")
            || err_str.to_ascii_lowercase().contains("refused"),
        "error should include root TCP cause, got: {err_str}"
    );

    host.shutdown();
}

#[tokio::test]
async fn peer_announce_never_echoes_or_resurrects_stopped_local_stream() {
    let dir = tempfile::tempdir().unwrap();
    let node_a = spawn_test_mesh_node(
        &dir.path().join("node_a"),
        "Node A",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let node_b = spawn_test_mesh_node(
        &dir.path().join("node_b"),
        "Node B",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    let id_a = node_a.runtime().node_config().unwrap().node_id;
    let id_b = node_b.runtime().node_config().unwrap().node_id;
    let id_c = NodeId::new("node_third_peer_c").unwrap();
    let goal_id = Uuid::new_v4();

    // Node B mirrors Node A's stream via live events.
    node_b.inner.ingest_remote_live_chat_events(
        &id_a,
        RemoteLiveChatEventsBatch {
            events: vec![
                MeshLiveChatEvent::TurnStarted {
                    goal_id,
                    origin_node_id: id_a.to_string(),
                },
                MeshLiveChatEvent::Delta {
                    goal_id,
                    delta: "partial output".into(),
                },
            ],
            bundles: Vec::new(),
        },
    );
    assert_eq!(node_b.list_active_chat_streams().len(), 1);

    // Node B's announcement must NOT re-advertise streams originated by Node A.
    let ann_b = node_b.inner.build_local_announcement().await.unwrap();
    assert!(
        ann_b.active_chat_streams.is_empty(),
        "peer announcement must only include locally originated streams, got: {:?}",
        ann_b.active_chat_streams
    );

    // Even if an older peer echoes Node A's stopped stream (or a 3rd peer's stream) back to Node A,
    // Node A must ignore non-authoritative snapshots and never emit TurnStarted / resurrect it.
    let mut rx_a = node_a.subscribe_live_chat_events();
    let echoed_local = ActiveChatStreamSnapshot {
        goal_id,
        origin_node_id: id_a.to_string(),
        started_at: Utc::now(),
        events: vec![MeshLiveChatEvent::Delta {
            goal_id,
            delta: "partial output".into(),
        }],
    };
    let echoed_third = ActiveChatStreamSnapshot {
        goal_id: Uuid::new_v4(),
        origin_node_id: id_c.to_string(),
        started_at: Utc::now(),
        events: Vec::new(),
    };
    node_a
        .inner
        .reconcile_peer_live_streams(&id_b, vec![echoed_local, echoed_third]);
    assert!(
        node_a.list_active_chat_streams().is_empty(),
        "echoed streams must never resurrect in active_chat_streams"
    );
    assert!(
        rx_a.try_recv().is_err(),
        "echoed streams must not emit TurnStarted or Delta events"
    );

    node_a.shutdown();
    node_b.shutdown();
}

#[tokio::test]
async fn aborting_remote_stream_suppresses_teardown_echo_and_accepts_subsequent_new_turn() {
    let dir = tempfile::tempdir().unwrap();
    let observer = spawn_test_mesh_node(
        &dir.path().join("observer"),
        "Observer",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let mut rx = observer.subscribe_live_chat_events();

    let peer_b = NodeId::new("node_remote_host_b").unwrap();
    let goal_id = Uuid::new_v4();

    // Peer B starts a turn and streams a delta to Observer.
    observer.inner.ingest_remote_live_chat_events(
        &peer_b,
        RemoteLiveChatEventsBatch {
            events: vec![
                MeshLiveChatEvent::TurnStarted {
                    goal_id,
                    origin_node_id: peer_b.to_string(),
                },
                MeshLiveChatEvent::Delta {
                    goal_id,
                    delta: "hello ".into(),
                },
            ],
            bundles: Vec::new(),
        },
    );
    assert_eq!(observer.list_active_chat_streams().len(), 1);
    while rx.try_recv().is_ok() {}

    // User presses Stop on Observer.
    let _ = observer.abort_chat_for_goal(Some(goal_id)).await;
    assert!(
        observer.list_active_chat_streams().is_empty(),
        "mirrored remote stream should clear immediately on local Stop"
    );
    let stopped_evt = rx.try_recv().expect("expected local TurnFinished on Stop");
    assert!(matches!(
        stopped_evt,
        MeshLiveChatEvent::TurnFinished { goal_id: gid, .. } if gid == goal_id
    ));

    // Stale in-flight announce snapshot and trailing deltas from Peer B during teardown must be suppressed.
    observer.inner.reconcile_peer_live_streams(
        &peer_b,
        vec![ActiveChatStreamSnapshot {
            goal_id,
            origin_node_id: peer_b.to_string(),
            started_at: Utc::now(),
            events: vec![MeshLiveChatEvent::Delta {
                goal_id,
                delta: "hello ".into(),
            }],
        }],
    );
    observer.inner.ingest_remote_live_chat_events(
        &peer_b,
        RemoteLiveChatEventsBatch {
            events: vec![
                MeshLiveChatEvent::Delta {
                    goal_id,
                    delta: "stale tail".into(),
                },
                MeshLiveChatEvent::TurnStarted {
                    goal_id,
                    origin_node_id: peer_b.to_string(),
                },
            ],
            bundles: Vec::new(),
        },
    );
    assert!(
        observer.list_active_chat_streams().is_empty(),
        "stale teardown events/announces must not resurrect aborted remote stream"
    );
    assert!(
        rx.try_recv().is_err(),
        "no TurnStarted/Delta should be emitted during teardown suppression"
    );

    // Once Peer B's ordered TurnFinished arrives, a genuinely new TurnStarted + Delta IS accepted.
    observer.inner.ingest_remote_live_chat_events(
        &peer_b,
        RemoteLiveChatEventsBatch {
            events: vec![
                MeshLiveChatEvent::TurnFinished {
                    goal_id,
                    error: Some("generation cancelled".into()),
                },
                MeshLiveChatEvent::TurnStarted {
                    goal_id,
                    origin_node_id: peer_b.to_string(),
                },
                MeshLiveChatEvent::Delta {
                    goal_id,
                    delta: "fresh turn".into(),
                },
            ],
            bundles: Vec::new(),
        },
    );
    assert_eq!(observer.list_active_chat_streams().len(), 1);
    let mut seen_new_delta = false;
    while let Ok(evt) = rx.try_recv() {
        if matches!(evt, MeshLiveChatEvent::Delta { delta, .. } if delta == "fresh turn") {
            seen_new_delta = true;
        }
    }
    assert!(
        seen_new_delta,
        "new turn started after TurnFinished must stream normally"
    );

    observer.shutdown();
}

#[tokio::test]
async fn subtask_completion_reconciles_stale_computing_state_and_blocks_late_poll_regression() {
    let dir = tempfile::tempdir().unwrap();
    let host = spawn_test_mesh_node(dir.path(), "macOS", PlatformTarget::Macos, None).await;
    let android_id = NodeId::new("node_android_worker").unwrap();
    let android_addr: SocketAddr = "127.0.0.1:51740".parse().unwrap();

    let mut manifest = host.inner.build_local_capability_manifest().await.unwrap();
    manifest.node_id = android_id.clone();
    manifest.display_name = "Android".into();
    manifest.state = NodeLifecycleState::Computing;
    manifest.compute.loaded_model = Some("gemma-4-e4b".into());
    manifest.compute.bench_tok_per_sec = 9.0;

    if let Ok(mut guard) = host.inner.live_peers.write() {
        guard.insert(
            android_id.clone(),
            LivePeerEntry {
                node_id: android_id.clone(),
                cert_sha256: "abc123".into(),
                endpoint: android_addr,
                platform: PlatformTarget::Android,
                is_ca_issuer: false,
                manifest: manifest.clone(),
                cached_models: Vec::new(),
                shared_external_providers: Vec::new(),
                online: true,
                latency_ms: Some(8),
                last_seen_at: Utc::now(),
                last_inbound_at: Some(Utc::now()),
                last_subtask_completed_at: None,
                outbound_probe_failing: false,
                remote_sync_scope: symphony_core::domain::PeerSyncScope::ComputeAndWorkspaces,
            },
        );
    }

    // 1. Subtask completes on SSE stream -> immediately flips stale Computing -> ModelWarm
    //    and smooths `bench_tok_per_sec` via EMA instead of single-sample overwrite.
    host.inner
        .mark_peer_subtask_completed(&android_id, "gemma-4-e4b", 12.5);
    {
        let guard = host.inner.live_peers.read().unwrap();
        let entry = guard.get(&android_id).unwrap();
        assert_eq!(entry.manifest.state, NodeLifecycleState::ModelWarm);
        let expected = symphony_core::domain::smooth_tok_per_sec(Some(9.0), 12.5);
        assert!(
            (entry.manifest.compute.bench_tok_per_sec - expected).abs() < 0.01,
            "expected EMA-smoothed tok/s {expected}, got {}",
            entry.manifest.compute.bench_tok_per_sec
        );
    }

    // 1b. A single low outlier (e.g. background-throttled 0.5 tok/s turn) is damped instead of
    //     immediately pinning the peer at 0.5 tok/s; switching models resets cleanly.
    host.inner
        .mark_peer_subtask_completed(&android_id, "gemma-4-e4b", 0.5);
    {
        let guard = host.inner.live_peers.read().unwrap();
        let tps = guard
            .get(&android_id)
            .unwrap()
            .manifest
            .compute
            .bench_tok_per_sec;
        assert!(
            tps > 6.0 && tps < 9.0,
            "single low outlier should damp smoothly without collapsing to 0.5 (got {tps})"
        );
    }
    host.inner
        .mark_peer_subtask_completed(&android_id, "gemma-4-e2b", 18.0);
    {
        let guard = host.inner.live_peers.read().unwrap();
        let entry = guard.get(&android_id).unwrap();
        assert_eq!(
            entry.manifest.compute.loaded_model.as_deref(),
            Some("gemma-4-e2b")
        );
        assert!((entry.manifest.compute.bench_tok_per_sec - 18.0).abs() < 0.01);
    }

    // 2. An in-flight peer-sync manifest carrying stale Computing arrives milliseconds later ->
    //    must NOT regress Android back to Computing during the post-completion grace window.
    let stale_signed = symphony_core::protocol::SignedCapabilityManifest {
        manifest: manifest.clone(),
        issued_at: Utc::now(),
        public_key_hex: String::new(),
        signature_hex: String::new(),
    };
    host.inner
        .update_peer_manifest_only(&android_id, "abc123", stale_signed.clone())
        .unwrap();
    {
        let guard = host.inner.live_peers.read().unwrap();
        assert_eq!(
            guard.get(&android_id).unwrap().manifest.state,
            NodeLifecycleState::ModelWarm,
            "late in-flight Computing poll must not regress just-completed worker"
        );
    }

    // 3. Once the next subtask turn starts, real Computing manifests are accepted again.
    host.inner.mark_peer_subtask_started(&android_id);
    host.inner
        .update_peer_manifest_only(&android_id, "abc123", stale_signed)
        .unwrap();
    {
        let guard = host.inner.live_peers.read().unwrap();
        assert_eq!(
            guard.get(&android_id).unwrap().manifest.state,
            NodeLifecycleState::Computing
        );
    }

    // 4. Yield immediately transitions cached peer state to ActiveUser so failover doesn't re-pick it.
    host.inner.mark_peer_subtask_yielded(&android_id);
    {
        let guard = host.inner.live_peers.read().unwrap();
        assert_eq!(
            guard.get(&android_id).unwrap().manifest.state,
            NodeLifecycleState::ActiveUser
        );
    }

    host.shutdown();
}

#[tokio::test]
async fn external_provider_chat_title_prefers_warm_local_model_and_falls_back_to_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let mock_bin = tmp.path().join("mock-llama-server-title");
    let script = r#"#!/usr/bin/env python3
import http.server, json, sys

port = 8080
for i, a in enumerate(sys.argv):
    if a in ("--port", "-p") and i + 1 < len(sys.argv):
        port = int(sys.argv[i + 1])

class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"status":"ok"}')
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        _ = json.loads(self.rfile.read(length).decode("utf-8"))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        chunk = {"choices": [{"delta": {"content": "On-Device Cloud Summary"}}]}
        self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")

http.server.ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
    std::fs::write(&mock_bin, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&mock_bin, perms).unwrap();
    }

    let node = spawn_test_mesh_node(
        &tmp.path().join("node"),
        "Cloud Chat Node",
        PlatformTarget::Macos,
        Some(mock_bin),
    )
    .await;
    let gguf = tmp.path().join("local-small.gguf");
    std::fs::write(&gguf, b"GGUF-local-small").unwrap();
    let installed = node
        .runtime()
        .import_local_gguf(gguf, Some("Local Small".into()))
        .await
        .unwrap();

    let mut live_rx = node.subscribe_live_chat_events();

    // 1. Local model is installed but COLD -> must NOT auto-load llama-server; falls back to prompt truncation.
    let cold_session = node
        .create_chat_session(None, Some("New Chat".into()))
        .await
        .unwrap();
    let cold_title = node
        .summarize_chat_session_title(
            cold_session.id,
            "Explain how QUIC 0-RTT handshakes work. Include replay protection details.",
            Some(symphony_core::domain::format_external_model_id(
                "openai", "gpt-4o",
            )),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        cold_title.as_deref(),
        Some("Explain how QUIC 0-RTT handshakes work")
    );
    assert_ne!(
        node.runtime().supervisor().status().await.state,
        symphony_inference::SupervisorState::Ready,
        "cold local model must not be spun up just to title an external-provider chat"
    );
    assert_eq!(
        node.runtime()
            .store()
            .get_goal(cold_session.id)
            .unwrap()
            .unwrap()
            .title,
        "Explain how QUIC 0-RTT handshakes work"
    );

    // 2. Warm the on-device model -> external-provider chat title should use the warm on-device model.
    node.runtime()
        .load_model(&installed.model_id, None)
        .await
        .unwrap();
    let warm_session = node
        .create_chat_session(None, Some("New Chat".into()))
        .await
        .unwrap();
    let warm_title = node
        .summarize_chat_session_title(
            warm_session.id,
            "Compare Raft and Paxos consensus protocols in distributed storage",
            Some(symphony_core::domain::format_external_model_id(
                "anthropic",
                "claude-sonnet-4-5",
            )),
            None,
        )
        .await
        .unwrap();
    assert_eq!(warm_title.as_deref(), Some("On-Device Cloud Summary"));
    assert_eq!(
        node.runtime()
            .store()
            .get_goal(warm_session.id)
            .unwrap()
            .unwrap()
            .title,
        "On-Device Cloud Summary"
    );

    let mut title_events = Vec::new();
    while let Ok(ev) = live_rx.try_recv() {
        if let MeshLiveChatEvent::TitleUpdated { goal_id, title } = ev {
            title_events.push((goal_id, title));
        }
    }
    assert!(title_events.contains(&(
        cold_session.id,
        "Explain how QUIC 0-RTT handshakes work".to_string()
    )));
    assert!(title_events.contains(&(warm_session.id, "On-Device Cloud Summary".to_string())));

    node.shutdown();
}

#[test]
fn remote_chat_request_cache_prompt_serde_roundtrip_and_backcompat() {
    // Older peers omit `cache_prompt`; deserialization must default to `None`.
    let legacy_json = serde_json::json!({
        "messages": [{ "role": "user", "content": "hi" }],
        "model_id": null,
        "temperature": 0.2,
        "stream": false
    });
    let parsed: crate::transport::RemoteChatRequest =
        serde_json::from_value(legacy_json).expect("legacy RemoteChatRequest should deserialize");
    assert_eq!(parsed.cache_prompt, None);

    // Explicitly disabling prompt caching (e.g. remote title summary) round-trips cleanly.
    let req = crate::transport::RemoteChatRequest {
        messages: vec![symphony_inference::ChatMessageInput::text(
            "user",
            "Summarize",
        )],
        model_id: None,
        temperature: Some(0.2),
        stream: false,
        thinking_level: None,
        agent_messages: Vec::new(),
        tools: Vec::new(),
        goal_id: None,
        cache_prompt: Some(false),
    };
    let serialized = serde_json::to_value(&req).unwrap();
    assert_eq!(serialized["cache_prompt"], serde_json::json!(false));
    let roundtrip: crate::transport::RemoteChatRequest =
        serde_json::from_value(serialized).unwrap();
    assert_eq!(roundtrip.cache_prompt, Some(false));
}

#[tokio::test]
async fn cached_agent_transcript_reuses_exact_history_and_invalidates_on_mismatch_or_delete() {
    let dir = tempfile::tempdir().unwrap();
    let node = spawn_test_mesh_node(
        &dir.path().join("cache-node"),
        "Cache Node",
        PlatformTarget::Macos,
        None,
    )
    .await;

    let goal_id = Uuid::new_v4();
    let last_msg_id = Uuid::new_v4();
    let transcript = vec![
        symphony_inference::AgentChatMessage::user("<turn_context>mem</turn_context>\n\nHi"),
        symphony_inference::AgentChatMessage::assistant("Hello!"),
    ];

    node.inner.put_cached_agent_transcript(
        goal_id,
        2,
        Some(last_msg_id),
        false,
        false,
        transcript.clone(),
    );

    // Exact match returns the cached transcript.
    let hit = node
        .inner
        .get_cached_agent_transcript(goal_id, 2, Some(last_msg_id), false, false);
    assert_eq!(hit.as_ref().map(|v| v.len()), Some(2));
    assert_eq!(
        hit.as_ref().and_then(|v| v[0].content.as_deref()),
        Some("<turn_context>mem</turn_context>\n\nHi")
    );

    // Mode switch, media flag change, or out-of-band synced message misses cleanly.
    assert!(node
        .inner
        .get_cached_agent_transcript(goal_id, 2, Some(last_msg_id), true, false)
        .is_none());
    assert!(node
        .inner
        .get_cached_agent_transcript(goal_id, 2, Some(last_msg_id), false, true)
        .is_none());
    assert!(node
        .inner
        .get_cached_agent_transcript(goal_id, 3, Some(Uuid::new_v4()), false, false)
        .is_none());

    // Explicit invalidation (e.g. goal deletion) clears the entry.
    node.inner.invalidate_cached_agent_transcript(goal_id);
    assert!(node
        .inner
        .get_cached_agent_transcript(goal_id, 2, Some(last_msg_id), false, false)
        .is_none());

    // Persisted SQLite fallback survives RAM cache clear (e.g. app restart).
    let persisted_goal = node
        .inner
        .runtime
        .store()
        .create_goal(None, "Restart Persist", "Hi", None)
        .unwrap();
    let rich_transcript = vec![
        symphony_inference::AgentChatMessage::user("<turn_context>mem</turn_context>\n\nHi"),
        symphony_inference::AgentChatMessage::assistant_with_reasoning(
            Some("Hello!".into()),
            Some("Persisted reasoning".into()),
        ),
    ];
    node.inner.put_cached_agent_transcript(
        persisted_goal.id,
        2,
        Some(last_msg_id),
        false,
        false,
        rich_transcript.clone(),
    );
    node.inner.cached_agent_transcripts.lock().unwrap().clear();
    let recovered = node
        .inner
        .get_cached_agent_transcript(persisted_goal.id, 2, Some(last_msg_id), false, false)
        .expect("should recover canonical transcript from SQLite after RAM eviction");
    assert_eq!(recovered, rich_transcript);

    node.shutdown();
}

#[tokio::test]
async fn workspace_memories_sync_bidirectionally_across_paired_mesh_nodes() {
    let tmp = tempfile::tempdir().unwrap();
    let proj_dir = tmp.path().join("project-mem");
    std::fs::create_dir_all(&proj_dir).unwrap();

    let host_a = spawn_test_mesh_node(
        &tmp.path().join("host_a"),
        "MacBook Host",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let peer_b = spawn_test_mesh_node(
        &tmp.path().join("peer_b"),
        "Android Phone",
        PlatformTarget::Android,
        None,
    )
    .await;

    let ws = host_a
        .register_workspace(
            &proj_dir.display().to_string(),
            Some("MemoryProj".into()),
            None,
        )
        .await
        .unwrap();

    // Seed a memory on Host A before pairing.
    host_a
        .runtime()
        .store()
        .upsert_workspace_memory(ws.id, "build-cmd", "cargo test", vec!["ci".into()])
        .unwrap();

    // Pair Peer B with Host A and sync -> Peer B should receive both the workspace and its memory.
    let ticket = host_a.generate_pairing_ticket().await.unwrap();
    peer_b
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: format!("127.0.0.1:{}", host_a.mesh_port()),
            pin_code: ticket.pin_code,
            expected_mesh_fingerprint: Some(ticket.mesh_fingerprint),
            sync_scope: Default::default(),
        })
        .await
        .unwrap();

    peer_b.sync_peers_now().await.unwrap();
    let b_mems = peer_b
        .runtime()
        .store()
        .list_workspace_memories(ws.id, None)
        .unwrap();
    assert_eq!(b_mems.len(), 1);
    assert_eq!(b_mems[0].key, "build-cmd");
    assert_eq!(b_mems[0].content, "cargo test");

    // Subscribe to memory update events on Host A, then edit + add on Peer B and broadcast.
    let mut host_a_rx = host_a.subscribe_workspace_memory_events();
    peer_b
        .runtime()
        .store()
        .upsert_workspace_memory(
            ws.id,
            "deploy-notes",
            "Always run migrations first",
            vec!["ops".into()],
        )
        .unwrap();
    peer_b.broadcast_workspace_memories(ws.id).await;

    let notified_ws = tokio::time::timeout(std::time::Duration::from_secs(5), host_a_rx.recv())
        .await
        .expect("timed out waiting for workspace memory sync event on host_a")
        .unwrap();
    assert_eq!(notified_ws, ws.id);

    let a_mems = host_a
        .runtime()
        .store()
        .list_workspace_memories(ws.id, None)
        .unwrap();
    assert_eq!(a_mems.len(), 2);
    assert!(a_mems
        .iter()
        .any(|m| m.key == "deploy-notes" && m.content == "Always run migrations first"));

    // Delete "build-cmd" on Peer B and broadcast -> Host A should reflect the tombstone.
    assert!(peer_b
        .runtime()
        .store()
        .delete_workspace_memory_by_key(ws.id, "build-cmd")
        .unwrap());
    peer_b.broadcast_workspace_memories(ws.id).await;

    let notified_del = tokio::time::timeout(std::time::Duration::from_secs(5), host_a_rx.recv())
        .await
        .expect("timed out waiting for workspace memory delete sync on host_a")
        .unwrap();
    assert_eq!(notified_del, ws.id);

    let a_after = host_a
        .runtime()
        .store()
        .list_workspace_memories(ws.id, None)
        .unwrap();
    assert_eq!(a_after.len(), 1);
    assert_eq!(a_after[0].key, "deploy-notes");

    host_a.shutdown();
    peer_b.shutdown();
}

#[tokio::test]
async fn permissions_sync_owner_only_workspace_and_bidirectional_global() {
    use symphony_core::permissions::{
        PermissionDecision, PermissionMatcher, PermissionRuleInput, PermissionScopeLevel,
        TrustProfile,
    };

    let tmp = tempfile::tempdir().unwrap();
    let proj_dir = tmp.path().join("project-perms");
    std::fs::create_dir_all(&proj_dir).unwrap();

    let host_a = spawn_test_mesh_node(
        &tmp.path().join("host_a"),
        "MacBook Host",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let peer_b = spawn_test_mesh_node(
        &tmp.path().join("peer_b"),
        "Android Phone",
        PlatformTarget::Android,
        None,
    )
    .await;

    let ws = host_a
        .register_workspace(
            &proj_dir.display().to_string(),
            Some("PermsProj".into()),
            None,
        )
        .await
        .unwrap();

    // Seed workspace + global rules and trust profiles on Host A before pairing.
    let ws_rule = host_a
        .upsert_permission_rule(&PermissionRuleInput {
            id: None,
            scope: PermissionScopeLevel::Workspace,
            workspace_id: Some(ws.id),
            matcher: PermissionMatcher::File {
                actions: vec![symphony_core::permissions::FileAction::Delete],
                glob: "tmp/**".into(),
            },
            decision: PermissionDecision::Allow,
            description: Some("Allow deleting tmp files".into()),
        })
        .unwrap();
    host_a
        .set_trust_profile(Some(ws.id), Some(TrustProfile::Trusted))
        .unwrap();
    host_a
        .upsert_permission_rule(&PermissionRuleInput {
            id: None,
            scope: PermissionScopeLevel::Global,
            workspace_id: None,
            matcher: PermissionMatcher::Web {
                actions: vec![symphony_core::permissions::WebAction::Search],
                domain_glob: None,
            },
            decision: PermissionDecision::Allow,
            description: None,
        })
        .unwrap();
    host_a
        .set_trust_profile(None, Some(TrustProfile::StandardDev))
        .unwrap();

    // Pair Peer B with Host A and sync.
    let ticket = host_a.generate_pairing_ticket().await.unwrap();
    peer_b
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: format!("127.0.0.1:{}", host_a.mesh_port()),
            pin_code: ticket.pin_code,
            expected_mesh_fingerprint: Some(ticket.mesh_fingerprint),
            sync_scope: Default::default(),
        })
        .await
        .unwrap();

    peer_b.sync_peers_now().await.unwrap();

    // Peer B receives both global and workspace rules & trust profiles.
    let b_rules = peer_b.list_permission_rules(Some(ws.id)).unwrap();
    assert_eq!(b_rules.len(), 2);
    assert!(b_rules.iter().any(|r| r.id == ws_rule.id));
    let b_tp = peer_b.get_trust_profile(Some(ws.id)).unwrap();
    assert_eq!(b_tp.global_profile, TrustProfile::StandardDev);
    assert_eq!(b_tp.workspace_profile, Some(TrustProfile::Trusted));

    // Peer B (non-owner) is blocked from modifying Host A's workspace permissions locally.
    assert!(peer_b
        .set_trust_profile(Some(ws.id), Some(TrustProfile::Strict))
        .is_err());
    assert!(peer_b
        .upsert_permission_rule(&PermissionRuleInput {
            id: None,
            scope: PermissionScopeLevel::Workspace,
            workspace_id: Some(ws.id),
            matcher: PermissionMatcher::File {
                actions: vec![symphony_core::permissions::FileAction::Delete],
                glob: "**".into(),
            },
            decision: PermissionDecision::Allow,
            description: None,
        })
        .is_err());
    assert!(peer_b.delete_permission_rule(ws_rule.id).is_err());

    // Peer B CAN edit Global permissions and broadcast them to Host A.
    let mut host_a_rx = host_a.subscribe_permission_events();
    let global_rule_from_b = peer_b
        .upsert_permission_rule(&PermissionRuleInput {
            id: None,
            scope: PermissionScopeLevel::Global,
            workspace_id: None,
            matcher: PermissionMatcher::Web {
                actions: vec![symphony_core::permissions::WebAction::Fetch],
                domain_glob: Some("docs.rs".into()),
            },
            decision: PermissionDecision::Allow,
            description: Some("Allow docs.rs".into()),
        })
        .unwrap();
    peer_b
        .set_trust_profile(None, Some(TrustProfile::Strict))
        .unwrap();
    peer_b.broadcast_permissions(None).await;

    let notified_global = tokio::time::timeout(std::time::Duration::from_secs(5), host_a_rx.recv())
        .await
        .expect("timed out waiting for global permission sync on host_a")
        .unwrap();
    assert_eq!(notified_global, None);

    // Wait briefly in case the second broadcast (profile) arrives right after the rule broadcast.
    let _ = tokio::time::timeout(std::time::Duration::from_millis(250), host_a_rx.recv()).await;
    assert!(host_a
        .list_permission_rules(None)
        .unwrap()
        .iter()
        .any(|r| r.id == global_rule_from_b.id));
    assert_eq!(
        host_a.get_trust_profile(None).unwrap().global_profile,
        TrustProfile::Strict
    );

    // Host A (owner) deletes the workspace rule & resets workspace profile -> Peer B mirrors tombstones.
    let mut peer_b_rx = peer_b.subscribe_permission_events();
    assert!(host_a.delete_permission_rule(ws_rule.id).unwrap());
    host_a.set_trust_profile(Some(ws.id), None).unwrap();
    host_a.broadcast_permissions(Some(ws.id)).await;

    let notified_ws = tokio::time::timeout(std::time::Duration::from_secs(5), peer_b_rx.recv())
        .await
        .expect("timed out waiting for workspace permission tombstone sync on peer_b")
        .unwrap();
    assert_eq!(notified_ws, Some(ws.id));
    let _ = tokio::time::timeout(std::time::Duration::from_millis(250), peer_b_rx.recv()).await;

    let b_ws_rules_after: Vec<_> = peer_b
        .list_permission_rules(Some(ws.id))
        .unwrap()
        .into_iter()
        .filter(|r| r.scope == PermissionScopeLevel::Workspace)
        .collect();
    assert!(b_ws_rules_after.is_empty());
    let b_tp_after = peer_b.get_trust_profile(Some(ws.id)).unwrap();
    assert_eq!(b_tp_after.workspace_profile, None);
    assert_eq!(b_tp_after.effective_profile, TrustProfile::Strict);

    host_a.shutdown();
    peer_b.shutdown();
}

#[tokio::test]
async fn compute_only_peer_sync_scope_enforces_isolation_and_prunes_on_downgrade() {
    use symphony_core::domain::PeerSyncScope;

    let tmp = tempfile::tempdir().unwrap();
    let ws_dir_a = tmp.path().join("repo-a");
    std::fs::create_dir_all(&ws_dir_a).unwrap();

    let host_a = spawn_test_mesh_node(
        &tmp.path().join("host_a"),
        "Host A",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let worker_b = spawn_test_mesh_node(
        &tmp.path().join("worker_b"),
        "Worker B",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    let ws_a = host_a
        .register_workspace(&ws_dir_a.display().to_string(), Some("Repo A".into()), None)
        .await
        .unwrap();
    let goal_a = host_a
        .runtime()
        .store()
        .create_goal(Some(ws_a.id), "Private Chat", "Keep private", None)
        .unwrap();

    // 1. Host A generates a ComputeOnly pairing ticket; Worker B joins asking for ComputeAndWorkspaces.
    let ticket = host_a
        .generate_pairing_ticket_with_scope(PeerSyncScope::ComputeOnly)
        .await
        .unwrap();
    let joined = worker_b
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: format!("127.0.0.1:{}", host_a.mesh_port()),
            pin_code: ticket.pin_code,
            expected_mesh_fingerprint: Some(ticket.mesh_fingerprint),
            sync_scope: PeerSyncScope::ComputeAndWorkspaces,
        })
        .await
        .unwrap();
    assert_eq!(joined.sync_scope, PeerSyncScope::ComputeAndWorkspaces);
    assert_eq!(joined.remote_sync_scope, PeerSyncScope::ComputeOnly);

    host_a.sync_peers_now().await.unwrap();
    worker_b.sync_peers_now().await.unwrap();

    // Independent enforcement: Worker B must NOT receive Host A's workspaces or chats.
    assert!(
        worker_b.list_workspaces().unwrap().is_empty(),
        "ComputeOnly host must not leak workspaces"
    );
    assert!(
        worker_b.runtime().store().list_goals().unwrap().is_empty(),
        "ComputeOnly host must not leak chats/goals"
    );

    // Direct mTLS requests from Worker B to Host A's workspace/state/delegate endpoints must return 403,
    // while compute/model endpoints (/manifest, /models/blobs) succeed with 200 OK.
    let ident_b = worker_b.inner.current_identity().unwrap();
    let host_a_id = host_a.runtime().node_config().unwrap().node_id;
    let worker_b_id = worker_b.runtime().node_config().unwrap().node_id;
    let (client_b, base_a) =
        build_mtls_http_client(&ident_b, Some(&host_a_id), host_a.bound_addr()).unwrap();

    let manifest_resp = client_b
        .get(format!("{base_a}/mesh/v1/manifest"))
        .send()
        .await
        .unwrap();
    assert_eq!(manifest_resp.status(), reqwest::StatusCode::OK);
    let manifest_bundle: NodeAnnouncementBundle = manifest_resp.json().await.unwrap();
    assert_eq!(
        manifest_bundle.granted_sync_scope,
        PeerSyncScope::ComputeOnly
    );
    assert!(manifest_bundle.workspaces.is_empty());
    assert!(manifest_bundle.chat_digests.is_empty());

    let blobs_resp = client_b
        .get(format!("{base_a}/mesh/v1/models/blobs"))
        .send()
        .await
        .unwrap();
    assert_eq!(blobs_resp.status(), reqwest::StatusCode::OK);

    let goals_resp = client_b
        .get(format!("{base_a}/mesh/v1/goals/{}", goal_a.id))
        .send()
        .await
        .unwrap();
    assert_eq!(goals_resp.status(), reqwest::StatusCode::FORBIDDEN);

    let perms_resp = client_b
        .get(format!("{base_a}/mesh/v1/permissions"))
        .send()
        .await
        .unwrap();
    assert_eq!(perms_resp.status(), reqwest::StatusCode::FORBIDDEN);

    let delegate_resp = client_b
        .post(format!("{base_a}/mesh/v1/pair/delegate-ticket"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(delegate_resp.status(), reqwest::StatusCode::FORBIDDEN);

    // 2. Host A upgrades Worker B to ComputeAndWorkspaces -> sync flows and endpoints unlock!
    let upgraded = host_a
        .set_peer_sync_scope(worker_b_id.as_str(), PeerSyncScope::ComputeAndWorkspaces)
        .await
        .unwrap();
    assert_eq!(upgraded.sync_scope, PeerSyncScope::ComputeAndWorkspaces);
    worker_b.sync_peers_now().await.unwrap();

    assert!(worker_b
        .list_workspaces()
        .unwrap()
        .iter()
        .any(|w| w.id == ws_a.id));
    let goals_after_upgrade = client_b
        .get(format!("{base_a}/mesh/v1/goals/{}", goal_a.id))
        .send()
        .await
        .unwrap();
    assert_eq!(goals_after_upgrade.status(), reqwest::StatusCode::OK);

    // 3. Worker B downgrades Host A to ComputeOnly -> immediately prunes Host A's remote workspace locally!
    let downgraded = worker_b
        .set_peer_sync_scope(host_a_id.as_str(), PeerSyncScope::ComputeOnly)
        .await
        .unwrap();
    assert_eq!(downgraded.sync_scope, PeerSyncScope::ComputeOnly);
    assert!(
        worker_b.list_workspaces().unwrap().is_empty(),
        "downgrading a peer to ComputeOnly must immediately prune its remote workspaces"
    );

    // And Host A downgrading Worker B re-blocks /mesh/v1/goals/:id with 403 Forbidden.
    host_a
        .set_peer_sync_scope(worker_b_id.as_str(), PeerSyncScope::ComputeOnly)
        .await
        .unwrap();
    let goals_after_downgrade = client_b
        .get(format!("{base_a}/mesh/v1/goals/{}", goal_a.id))
        .send()
        .await
        .unwrap();
    assert_eq!(
        goals_after_downgrade.status(),
        reqwest::StatusCode::FORBIDDEN
    );

    host_a.shutdown();
    worker_b.shutdown();
}

#[tokio::test]
async fn permission_approval_remote_resolution_and_question_dismissal_sync_across_mesh() {
    use symphony_core::domain::GoalQuestionInput;
    use symphony_core::permissions::{
        PermissionApprovalInput, PermissionApprovalStatus, PermissionMatcher,
    };

    let tmp = tempfile::tempdir().unwrap();
    let ws_dir_a = tmp.path().join("repo_a");
    std::fs::create_dir_all(&ws_dir_a).unwrap();

    let host_a = spawn_test_mesh_node(
        &tmp.path().join("host_a"),
        "Host A",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let peer_b = spawn_test_mesh_node(
        &tmp.path().join("peer_b"),
        "Peer B",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    let ticket = host_a.generate_pairing_ticket().await.unwrap();
    peer_b
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: format!("127.0.0.1:{}", host_a.mesh_port()),
            pin_code: ticket.pin_code,
            expected_mesh_fingerprint: Some(ticket.mesh_fingerprint),
            sync_scope: PeerSyncScope::ComputeAndWorkspaces,
        })
        .await
        .unwrap();

    let ws_a = host_a
        .register_workspace(&ws_dir_a.display().to_string(), Some("Repo A".into()), None)
        .await
        .unwrap();
    let goal = host_a
        .create_chat_session(Some(ws_a.id), Some("Approval Test".into()))
        .await
        .unwrap();

    // 1. Queue a pending permission approval + waiter on Host A and broadcast it to Peer B.
    let approval = host_a
        .runtime()
        .store()
        .insert_permission_approval(
            goal.id,
            &PermissionApprovalInput {
                call_id: "call_sync_1".into(),
                tool_name: "web".into(),
                arguments: serde_json::json!({ "action": "fetch", "url": "https://docs.rs" }),
                summary: "web fetch: https://docs.rs".into(),
                reason: "Strict profile requires approval".into(),
                suggested_rule: Some(PermissionMatcher::Web {
                    actions: vec![symphony_core::permissions::WebAction::Fetch],
                    domain_glob: Some("docs.rs".into()),
                }),
            },
        )
        .unwrap();
    let (waiter_tx, waiter_rx) = tokio::sync::oneshot::channel();
    host_a
        .inner
        .pending_approval_waiters
        .lock()
        .unwrap()
        .insert(approval.id, waiter_tx);

    host_a.broadcast_goal_bundle(goal.id).await;
    peer_b.sync_peers_now().await.unwrap();

    assert_eq!(
        peer_b.list_pending_approval_goal_ids().unwrap(),
        vec![goal.id],
        "Peer B should receive pending permission approval from Host A"
    );

    // 2. Peer B approves with ApprovedWorkspace -> forwards over mTLS to Host A, wakes waiter,
    //    and creates the workspace permission rule on Host A!
    let resolved = peer_b
        .resolve_permission_approval(approval.id, PermissionApprovalStatus::ApprovedWorkspace)
        .await
        .unwrap();
    assert_eq!(resolved.status, PermissionApprovalStatus::ApprovedWorkspace);

    let woken_status = tokio::time::timeout(Duration::from_secs(3), waiter_rx)
        .await
        .expect("Host A approval waiter should wake promptly")
        .expect("waiter channel should receive decision");
    assert_eq!(woken_status, PermissionApprovalStatus::ApprovedWorkspace);
    assert!(host_a.list_pending_approval_goal_ids().unwrap().is_empty());
    assert!(peer_b.list_pending_approval_goal_ids().unwrap().is_empty());
    assert!(
        host_a
            .list_permission_rules(Some(ws_a.id))
            .unwrap()
            .iter()
            .any(|r| r.workspace_id == Some(ws_a.id)),
        "ApprovedWorkspace from remote peer should create workspace rule on owner Host A"
    );

    // 3. Queue a goal question on Host A, sync to Peer B, then dismiss on Peer B -> syncs back to Host A.
    host_a
        .runtime()
        .store()
        .insert_goal_questions(
            goal.id,
            &[GoalQuestionInput {
                question: "Target branch?".into(),
                multi_select: false,
                options: vec![],
            }],
        )
        .unwrap();
    host_a.broadcast_goal_bundle(goal.id).await;
    peer_b.sync_peers_now().await.unwrap();
    assert_eq!(
        peer_b.list_pending_question_goal_ids().unwrap(),
        vec![goal.id]
    );

    assert_eq!(peer_b.dismiss_goal_questions(goal.id).await.unwrap(), 1);
    // Allow async broadcast to deliver (or reconcile).
    tokio::time::sleep(Duration::from_millis(150)).await;
    host_a.sync_peers_now().await.unwrap();
    assert!(
        host_a.list_pending_question_goal_ids().unwrap().is_empty(),
        "Question dismissal on Peer B must propagate to Host A"
    );

    host_a.shutdown();
    peer_b.shutdown();
}

#[tokio::test]
async fn chat_read_state_syncs_realtime_and_reconciles_across_peers() {
    let tmp = tempfile::tempdir().unwrap();
    let ws_dir_a = tmp.path().join("repo-read-sync");
    std::fs::create_dir_all(&ws_dir_a).unwrap();

    let host_a = spawn_test_mesh_node(
        &tmp.path().join("host_a"),
        "Read Sync Host A",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let peer_b = spawn_test_mesh_node(
        &tmp.path().join("peer_b"),
        "Read Sync Peer B",
        PlatformTarget::LinuxX86_64,
        None,
    )
    .await;

    let ticket = host_a.generate_pairing_ticket().await.unwrap();
    peer_b
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: format!("127.0.0.1:{}", host_a.mesh_port()),
            pin_code: ticket.pin_code,
            expected_mesh_fingerprint: Some(ticket.mesh_fingerprint),
            sync_scope: PeerSyncScope::ComputeAndWorkspaces,
        })
        .await
        .unwrap();

    let ws_a = host_a
        .register_workspace(
            &ws_dir_a.display().to_string(),
            Some("Repo Read Sync".into()),
            None,
        )
        .await
        .unwrap();
    let goal = host_a
        .create_chat_session(Some(ws_a.id), Some("Read Sync Chat".into()))
        .await
        .unwrap();

    // Append an assistant reply on Host A and sync to Peer B.
    tokio::time::sleep(Duration::from_millis(10)).await;
    host_a
        .runtime()
        .store()
        .append_message(
            goal.id,
            None,
            symphony_core::domain::MessageRole::Conductor,
            None,
            "Assistant response 1",
        )
        .unwrap();
    host_a.broadcast_goal_bundle(goal.id).await;
    peer_b.sync_peers_now().await.unwrap();

    assert!(
        host_a
            .runtime()
            .store()
            .get_goal(goal.id)
            .unwrap()
            .unwrap()
            .is_unread,
        "Host A should see unread after assistant reply"
    );
    assert!(
        peer_b
            .runtime()
            .store()
            .get_goal(goal.id)
            .unwrap()
            .unwrap()
            .is_unread,
        "Peer B should see unread after syncing bundle"
    );

    // Subscribe to Host A live events, then mark read on Peer B -> Host A clears unread in real time.
    let mut rx_a = host_a.subscribe_live_chat_events();
    let read_at = peer_b.mark_chat_read(goal.id).await.unwrap();
    assert!(read_at.is_some());

    let got_event = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match rx_a.recv().await {
                Ok(MeshLiveChatEvent::ReadStateUpdated { goal_id, .. }) if goal_id == goal.id => {
                    return true;
                }
                Ok(_) => continue,
                Err(_) => return false,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(
        got_event,
        "Host A should receive real-time ReadStateUpdated event when Peer B marks chat read"
    );
    assert!(
        !host_a
            .runtime()
            .store()
            .get_goal(goal.id)
            .unwrap()
            .unwrap()
            .is_unread,
        "Host A should no longer show chat as unread"
    );

    // Now test digest reconciliation via mark_all_goals_read:
    // append another assistant reply on Host A, sync to Peer B so both are unread,
    // mark read locally in Host A's store (simulating offline read), then reconcile via sync_peers_now.
    tokio::time::sleep(Duration::from_millis(10)).await;
    host_a
        .runtime()
        .store()
        .append_message(
            goal.id,
            None,
            symphony_core::domain::MessageRole::Conductor,
            None,
            "Assistant response 2",
        )
        .unwrap();
    peer_b.sync_peers_now().await.unwrap();
    assert!(
        peer_b
            .runtime()
            .store()
            .get_goal(goal.id)
            .unwrap()
            .unwrap()
            .is_unread
    );

    let cleared = host_a.runtime().store().mark_all_goals_read().unwrap();
    assert_eq!(cleared.len(), 1);
    peer_b.sync_peers_now().await.unwrap();
    assert!(
        !peer_b
            .runtime()
            .store()
            .get_goal(goal.id)
            .unwrap()
            .unwrap()
            .is_unread,
        "Peer B should reconcile read state via ChatSyncDigest on reconnect"
    );

    host_a.shutdown();
    peer_b.shutdown();
}

#[tokio::test]
async fn notification_dismiss_broadcasts_to_workspace_sync_peers_and_rejects_compute_only() {
    use symphony_core::domain::PeerSyncScope;

    let tmp = tempfile::tempdir().unwrap();
    let host_a = spawn_test_mesh_node(
        &tmp.path().join("host_a"),
        "Notif Host A",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let peer_b = spawn_test_mesh_node(
        &tmp.path().join("peer_b"),
        "Notif Peer B",
        PlatformTarget::Android,
        None,
    )
    .await;

    let ticket = host_a.generate_pairing_ticket().await.unwrap();
    peer_b
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: format!("127.0.0.1:{}", host_a.mesh_port()),
            pin_code: ticket.pin_code,
            expected_mesh_fingerprint: Some(ticket.mesh_fingerprint),
            sync_scope: PeerSyncScope::ComputeAndWorkspaces,
        })
        .await
        .unwrap();
    host_a.sync_peers_now().await.unwrap();
    peer_b.sync_peers_now().await.unwrap();

    let mut dismiss_rx_a = host_a.subscribe_notification_dismiss_events();
    peer_b
        .broadcast_notification_dismiss(vec!["goal:1234".into(), "approval:5678".into()])
        .await;

    let received = tokio::time::timeout(Duration::from_secs(3), dismiss_rx_a.recv())
        .await
        .expect("timed out waiting for notification dismiss")
        .expect("dismiss broadcast channel");
    assert_eq!(
        received,
        vec!["goal:1234".to_string(), "approval:5678".to_string()]
    );

    // Downgrade peer_b to ComputeOnly on host_a -> dismissal must be rejected (403) and not delivered.
    let peer_b_id = peer_b.runtime().node_config().unwrap().node_id;
    host_a
        .set_peer_sync_scope(peer_b_id.as_str(), PeerSyncScope::ComputeOnly)
        .await
        .unwrap();
    peer_b
        .broadcast_notification_dismiss(vec!["goal:blocked".into()])
        .await;
    let blocked = tokio::time::timeout(Duration::from_millis(350), dismiss_rx_a.recv()).await;
    assert!(
        blocked.is_err(),
        "ComputeOnly peer must not be allowed to dismiss workspace notifications"
    );

    host_a.shutdown();
    peer_b.shutdown();
}

#[tokio::test]
async fn lan_proxy_external_provider_respects_share_with_lan_independently_of_share_compute() {
    use axum::response::sse::{Event, Sse};
    use axum::routing::post;
    use axum::Router;
    use std::convert::Infallible;
    use symphony_core::domain::{
        format_peer_external_model_id, ExternalProviderModel, ExternalProviderPolicy,
        ExternalProviderProtocol, ExternalProviderRoutingMode, UpsertExternalProviderRequest,
    };

    // Spin up a tiny mock OpenAI-compatible SSE upstream server on localhost.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let mock_app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let chunk1 = serde_json::json!({
                "choices": [{
                    "delta": { "content": "Hello from " },
                    "finish_reason": null
                }]
            });
            let chunk2 = serde_json::json!({
                "choices": [{
                    "delta": { "content": "proxied cloud!" },
                    "finish_reason": "stop"
                }]
            });
            let events = vec![
                Ok::<Event, Infallible>(Event::default().data(chunk1.to_string())),
                Ok::<Event, Infallible>(Event::default().data(chunk2.to_string())),
                Ok::<Event, Infallible>(Event::default().data("[DONE]")),
            ];
            Sse::new(futures_util::stream::iter(events))
        }),
    );
    let mock_server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let tmp = tempfile::tempdir().unwrap();
    let host_desktop = spawn_test_mesh_node(
        &tmp.path().join("desktop_host"),
        "Desktop Host",
        PlatformTarget::Macos,
        None,
    )
    .await;
    let mobile_peer = spawn_test_mesh_node(
        &tmp.path().join("mobile_peer"),
        "Mobile Peer",
        PlatformTarget::Android,
        None,
    )
    .await;

    // Configure an external provider on Desktop Host with one exposed model and one disabled model.
    host_desktop
        .runtime()
        .upsert_external_provider(UpsertExternalProviderRequest {
            id: Some("mock-openai".into()),
            name: "Mock OpenAI".into(),
            preset: "custom".into(),
            protocol: ExternalProviderProtocol::OpenAiCompatible,
            base_url: format!("http://{mock_addr}/v1"),
            api_key: Some("sk-test-secret-never-leaves-desktop".into()),
            clear_api_key: false,
            enabled: true,
            models: vec![
                ExternalProviderModel {
                    id: "gpt-proxy-test".into(),
                    label: "GPT Proxy Test".into(),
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
            ],
        })
        .unwrap();

    // Pause local GPU compute sharing on Desktop Host (`share_enabled = false`) to verify
    // `share_with_lan` works independently of sharing local compute.
    let mut idle_policy = host_desktop.runtime().node_config().unwrap().idle_policy;
    idle_policy.share_enabled = false;
    host_desktop
        .runtime()
        .update_idle_policy(idle_policy)
        .unwrap();

    // Pair Mobile Peer with Desktop Host.
    let ticket = host_desktop.generate_pairing_ticket().await.unwrap();
    mobile_peer
        .join_mesh(JoinMeshRequest::EndpointPin {
            endpoint: format!("127.0.0.1:{}", host_desktop.mesh_port()),
            pin_code: ticket.pin_code,
            expected_mesh_fingerprint: Some(ticket.mesh_fingerprint),
            sync_scope: PeerSyncScope::ComputeAndWorkspaces,
        })
        .await
        .unwrap();

    let desktop_node_id = host_desktop.runtime().node_config().unwrap().node_id;
    let proxied_model_id =
        format_peer_external_model_id(desktop_node_id.as_str(), "mock-openai", "gpt-proxy-test");

    // 1. Default (`share_with_lan = false`): Desktop must NOT advertise external providers,
    //    and direct proxied requests must be rejected.
    let overview_before = mobile_peer.fleet_overview().await.unwrap();
    let peer_view_before = overview_before
        .paired_peers
        .iter()
        .find(|p| p.node_id == desktop_node_id.as_str())
        .expect("desktop peer present");
    assert!(
        peer_view_before.shared_external_providers.is_empty(),
        "share_with_lan=false must not advertise external providers"
    );

    let goal = mobile_peer
        .create_chat_session(None, Some("Proxy Test Chat".into()))
        .await
        .unwrap();
    let denied = mobile_peer
        .send_chat_turn(
            SendChatTurnRequest {
                goal_id: goal.id,
                content: "hello".into(),
                attachments: Vec::new(),
                model_id: Some(proxied_model_id.clone()),
                target_node_id: Some("auto".into()),
                agent_mode: Some("chat".into()),
                thinking_level: None,
                trust_profile_override: None,
                approval_timeout_secs: None,
            },
            None,
            None,
        )
        .await
        .expect_err("proxied request must be rejected when share_with_lan is false");
    assert!(
        denied.to_string().contains("LAN proxying is disabled"),
        "unexpected error: {denied}"
    );

    // 2. Enable `share_with_lan = true` on Desktop Host (while `share_enabled` remains `false`).
    host_desktop
        .runtime()
        .set_external_provider_policy(ExternalProviderPolicy {
            routing_mode: ExternalProviderRoutingMode::Explicit,
            confirm_workspace_files: true,
            share_with_lan: true,
        })
        .unwrap();
    mobile_peer.sync_peers_now().await.unwrap();

    let overview_after = mobile_peer.fleet_overview().await.unwrap();
    let peer_view_after = overview_after
        .paired_peers
        .iter()
        .find(|p| p.node_id == desktop_node_id.as_str())
        .expect("desktop peer present");
    assert_eq!(peer_view_after.shared_external_providers.len(), 1);
    let shared_prov = &peer_view_after.shared_external_providers[0];
    assert_eq!(shared_prov.id, "mock-openai");
    assert_eq!(shared_prov.models.len(), 1);
    assert_eq!(shared_prov.models[0].id, "gpt-proxy-test");

    // 3. Mobile Peer streams a chat turn via Desktop Host's proxied external provider.
    let resp = mobile_peer
        .send_chat_turn(
            SendChatTurnRequest {
                goal_id: goal.id,
                content: "Say hello via proxy".into(),
                attachments: Vec::new(),
                model_id: Some(proxied_model_id.clone()),
                target_node_id: Some("auto".into()),
                agent_mode: Some("chat".into()),
                thinking_level: None,
                trust_profile_override: None,
                approval_timeout_secs: None,
            },
            None,
            None,
        )
        .await
        .expect("proxied external provider chat must succeed even when share_enabled is false");
    assert_eq!(resp.assistant_message.content, "Hello from proxied cloud!");
    assert_eq!(resp.model_id, proxied_model_id);

    // 4. Disabled model on Desktop Host must still be rejected over LAN proxy.
    let disabled_model_id =
        format_peer_external_model_id(desktop_node_id.as_str(), "mock-openai", "gpt-disabled");
    let disabled_err = mobile_peer
        .send_chat_turn(
            SendChatTurnRequest {
                goal_id: goal.id,
                content: "Try disabled model".into(),
                attachments: Vec::new(),
                model_id: Some(disabled_model_id),
                target_node_id: Some("auto".into()),
                agent_mode: Some("chat".into()),
                thinking_level: None,
                trust_profile_override: None,
                approval_timeout_secs: None,
            },
            None,
            None,
        )
        .await
        .expect_err("unexposed model must be rejected over LAN proxy");
    assert!(
        disabled_err
            .to_string()
            .contains("not exposed for LAN proxying"),
        "unexpected error: {disabled_err}"
    );

    mock_server.abort();
    host_desktop.shutdown();
    mobile_peer.shutdown();
}
