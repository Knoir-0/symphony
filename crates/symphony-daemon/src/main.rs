//! `symphony-daemon` — Headless background runtime, mTLS 1.3 LAN mesh server, and
//! loopback control server for macOS (`launchd`) and Linux (`systemd --user`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Context;
use symphony_core::config::{NodeConfig, SymphonyPaths};
use symphony_core::domain::{ConductorWeights, CpuArch, OsFamily, PlatformTarget};
use symphony_core::error_log::attach_global_error_log_file;
use symphony_core::protocol::MDNS_SERVICE_TYPE;
use symphony_core::SymphonyStore;
use symphony_daemon::error_log_layer::init_tracing_with_error_log;
use symphony_daemon::http_api::{build_daemon_router, DaemonHttpState};
use symphony_daemon::load_or_bootstrap_node_credentials;
use symphony_daemon::scheduler::AutomationScheduler;
use symphony_daemon::service::{
    install_user_service, query_service_status, uninstall_user_service,
};
use symphony_exec::goal_worktree_path;
use symphony_idle::{create_platform_idle_monitor, evaluate_idle_guardrails, PlatformIdleMonitor};
use symphony_inference::{profile_local_hardware, LocalInferenceRuntime};
use symphony_mesh::{MeshEndpointConfig, MeshManager};
use symphony_orchestrator::elect_conductor;
use tracing::info;
use uuid::Uuid;

#[derive(Default)]
struct CliOverrides {
    data_root: Option<PathBuf>,
    daemon_port: Option<u16>,
    mesh_port: Option<u16>,
    node_name: Option<String>,
    platform: Option<PlatformTarget>,
    idle_poll_ms: Option<u64>,
    enable_code_exec: bool,
    no_mdns: bool,
}

fn parse_platform_target(raw: &str) -> Option<PlatformTarget> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "macos" => Some(PlatformTarget::Macos),
        "linux_x86_64" | "linux-x86_64" | "linux_x86" => Some(PlatformTarget::LinuxX86_64),
        "linux_arm64" | "linux-arm64" | "linux_aarch64" => Some(PlatformTarget::LinuxArm64),
        "android" => Some(PlatformTarget::Android),
        _ => None,
    }
}

fn parse_cli_overrides(args: &[String]) -> CliOverrides {
    let mut out = CliOverrides {
        data_root: std::env::var("SYMPHONY_DATA_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from),
        daemon_port: std::env::var("SYMPHONY_DAEMON_PORT")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok()),
        mesh_port: std::env::var("SYMPHONY_MESH_PORT")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok()),
        node_name: std::env::var("SYMPHONY_NODE_NAME")
            .ok()
            .filter(|s| !s.trim().is_empty()),
        platform: std::env::var("SYMPHONY_PLATFORM")
            .ok()
            .and_then(|s| parse_platform_target(&s)),
        idle_poll_ms: std::env::var("SYMPHONY_IDLE_POLL_MS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok()),
        enable_code_exec: std::env::var("SYMPHONY_CODE_EXEC")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"))
            .unwrap_or(false),
        no_mdns: false,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--data-root" if i + 1 < args.len() => {
                out.data_root = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--daemon-port" if i + 1 < args.len() => {
                out.daemon_port = args[i + 1].parse::<u16>().ok();
                i += 1;
            }
            "--mesh-port" if i + 1 < args.len() => {
                out.mesh_port = args[i + 1].parse::<u16>().ok();
                i += 1;
            }
            "--name" if i + 1 < args.len() => {
                out.node_name = Some(args[i + 1].clone());
                i += 1;
            }
            "--platform" if i + 1 < args.len() => {
                out.platform = parse_platform_target(&args[i + 1]);
                i += 1;
            }
            "--idle-poll-ms" if i + 1 < args.len() => {
                out.idle_poll_ms = args[i + 1].parse::<u64>().ok();
                i += 1;
            }
            "--enable-code-exec" => {
                out.enable_code_exec = true;
            }
            "--no-mdns" => {
                out.no_mdns = true;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let overrides = parse_cli_overrides(&args);

    let quiet_json_mode = args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--status-json" | "--check" | "service-status" | "--service-status"
        )
    });

    if !quiet_json_mode {
        init_tracing_with_error_log("info,symphony=debug");
    }

    let paths = match overrides.data_root {
        Some(ref root) => SymphonyPaths::from_root(root),
        None => SymphonyPaths::discover().context("failed to resolve Symphony directories")?,
    };
    paths
        .ensure_dirs()
        .context("failed to initialize Symphony directories")?;
    attach_global_error_log_file(paths.logs_dir.join("error-log.jsonl"));

    // Handle OS service installer subcommands (`launchd` on macOS, `systemd --user` on Linux).
    if args
        .iter()
        .any(|a| a == "install-service" || a == "--install-service")
    {
        let current_exe = std::env::current_exe().ok();
        let status = install_user_service(current_exe.as_deref(), &paths)
            .context("failed installing background user service")?;
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }

    if args
        .iter()
        .any(|a| a == "uninstall-service" || a == "--uninstall-service")
    {
        let status = uninstall_user_service().context("failed uninstalling user service")?;
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }

    if args
        .iter()
        .any(|a| a == "service-status" || a == "--service-status")
    {
        let status = query_service_status();
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }

    let store =
        SymphonyStore::open(&paths.db_path).context("failed to open Symphony SQLite WAL store")?;
    let mut hw = profile_local_hardware();
    if let Some(platform) = overrides.platform {
        hw.platform = platform;
    }
    let default_label = overrides
        .node_name
        .clone()
        .unwrap_or_else(|| symphony_core::config::detect_system_display_name(hw.platform));

    let mut node_cfg = NodeConfig::load_or_init(&paths, &default_label, hw.platform)
        .context("failed loading or initializing NodeConfig")?;

    let mut cfg_dirty = false;
    if let Some(platform) = overrides.platform {
        if node_cfg.platform != platform {
            node_cfg.platform = platform;
            node_cfg.idle_policy =
                symphony_core::domain::IdlePolicyConfig::default_for_platform(platform);
            cfg_dirty = true;
        }
    }
    if let Some(dp) = overrides.daemon_port {
        if node_cfg.daemon_port != dp {
            node_cfg.daemon_port = dp;
            cfg_dirty = true;
        }
    }
    if let Some(mp) = overrides.mesh_port {
        if node_cfg.mesh_port != mp {
            node_cfg.mesh_port = mp;
            cfg_dirty = true;
        }
    }
    if let Some(name) = overrides.node_name {
        if node_cfg.display_name != name {
            node_cfg.display_name = name;
            cfg_dirty = true;
        }
    }
    if overrides.enable_code_exec && node_cfg.platform.supports_code_exec_host() {
        let cap = symphony_core::domain::NodeCapability::CodeExec;
        if !node_cfg.capabilities.contains(&cap) {
            node_cfg.capabilities.push(cap);
            cfg_dirty = true;
        }
    }
    if cfg_dirty {
        node_cfg.save(&paths)?;
    }

    let creds = load_or_bootstrap_node_credentials(&paths, &node_cfg.node_id)
        .context("failed loading or initializing Mesh credentials")?;

    let idle_monitor = create_platform_idle_monitor();
    let poll_dur = Duration::from_millis(overrides.idle_poll_ms.unwrap_or(150).clamp(25, 2000));
    let runtime = LocalInferenceRuntime::with_idle_monitor(
        paths.clone(),
        store.clone(),
        node_cfg.clone(),
        idle_monitor.clone(),
        poll_dur,
    )
    .context("failed initializing LocalInferenceRuntime")?;

    let mesh_bind_addr = SocketAddr::from(([0, 0, 0, 0], node_cfg.mesh_port));

    // Support `--check` / `--status-json` for health checks, CI, and Tauri bridge inspection
    // without colliding with an already-running daemon's mesh/control ports.
    if args.iter().any(|a| a == "--status-json" || a == "--check") {
        let sample_snapshot = idle_monitor.sample().unwrap_or_default();
        let idle_eligible_now =
            evaluate_idle_guardrails(&node_cfg.idle_policy, &sample_snapshot).unwrap_or(false);
        let elected = elect_conductor(&[], &ConductorWeights::default());
        let sample_worktree = goal_worktree_path(&paths.data_dir, Uuid::nil());

        let status = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "node_id": node_cfg.node_id,
            "display_name": node_cfg.display_name,
            "os": OsFamily::current(),
            "arch": CpuArch::current(),
            "platform": node_cfg.platform,
            "hardware": hw,
            "idle_snapshot": sample_snapshot,
            "idle_policy": node_cfg.idle_policy,
            "db_path": paths.db_path,
            "journal_mode": store.journal_mode()?,
            "daemon_bind": format!("127.0.0.1:{}", node_cfg.daemon_port),
            "mesh_service": MDNS_SERVICE_TYPE,
            "mesh_bind": mesh_bind_addr,
            "mesh_fingerprint": creds.identity.mesh_fingerprint,
            "secret_backend": creds.secret_backend,
            "paired_peers_count": store.list_peers()?.len(),
            "idle_eligible_now": idle_eligible_now,
            "elected_conductor": elected,
            "worktree_example": sample_worktree,
            "llama_server": runtime.resolve_llama_binary(),
            "installed_models_count": store.list_installed_models()?.len(),
            "service": query_service_status(),
        });
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }

    let static_socks: Vec<SocketAddr> = node_cfg
        .static_peers
        .iter()
        .filter_map(|s| s.parse::<SocketAddr>().ok())
        .collect();

    let mesh_cfg = MeshEndpointConfig {
        bind_addr: mesh_bind_addr,
        service_type: MDNS_SERVICE_TYPE,
        static_peers: static_socks,
        enable_mdns: !overrides.no_mdns,
    };

    let mesh = MeshManager::start(runtime.clone(), mesh_cfg, false)
        .await
        .with_context(|| format!("failed starting Symphony mTLS mesh on {mesh_bind_addr}"))?;
    let _ = mesh.orchestrator();

    let scheduler = AutomationScheduler::start(runtime.clone(), mesh.clone());
    let bind_addr = SocketAddr::from(([127, 0, 0, 1], node_cfg.daemon_port));
    let router = build_daemon_router(DaemonHttpState {
        runtime: runtime.clone(),
        mesh: mesh.clone(),
        scheduler: scheduler.clone(),
        started_at: Instant::now(),
    });

    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .with_context(|| format!("failed binding symphony-daemon HTTP API on {bind_addr}"))?;

    info!(
        node_id = %node_cfg.node_id,
        display_name = %node_cfg.display_name,
        os = ?OsFamily::current(),
        arch = ?CpuArch::current(),
        daemon_http = %bind_addr,
        mesh_mtls = %mesh.bound_addr(),
        mesh_fingerprint = %mesh.mesh_fingerprint(),
        secret_backend = %mesh.secret_backend(),
        db = %paths.db_path.display(),
        gpu = %hw.gpu_name,
        usable_mem_mb = hw.usable_mem_mb,
        llama_detected = runtime.resolve_llama_binary().is_some(),
        "symphony-daemon started (Phase 4 Multi-Agent Orchestrator & Code Harness)"
    );

    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("symphony-daemon HTTP server terminated with error")?;

    info!("shutting down automation scheduler, mesh runtime, and supervised llama-server");
    scheduler.shutdown();
    mesh.shutdown();
    let _ = runtime.unload_model().await;
    info!("symphony-daemon shut down cleanly");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sigterm) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sigterm.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
