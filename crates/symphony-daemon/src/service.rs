use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use symphony_core::config::SymphonyPaths;
use symphony_core::domain::OsFamily;
use symphony_core::{Result, SymphonyError};

pub const LAUNCHD_LABEL: &str = "dev.symphony.daemon";
pub const SYSTEMD_UNIT_NAME: &str = "symphony-daemon.service";
pub const FLATPAK_APP_ID: &str = "dev.knoir.symphony";

/// OS background service manager kind used by `symphony-daemon` (or Android Foreground Service).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceManagerKind {
    Launchd,
    SystemdUser,
    AndroidForegroundService,
    Unsupported,
}

impl ServiceManagerKind {
    pub fn current() -> Self {
        match OsFamily::current() {
            OsFamily::Macos => Self::Launchd,
            OsFamily::Linux => Self::SystemdUser,
            OsFamily::Android => Self::AndroidForegroundService,
        }
    }
}

/// Installation and runtime registration status of the user-level background daemon service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonServiceStatus {
    pub manager: ServiceManagerKind,
    pub unit_path: Option<String>,
    pub installed: bool,
    pub loaded_or_active: bool,
    pub daemon_binary_path: Option<String>,
}

/// Locates the `symphony-daemon` executable across sibling app directories, `PATH`, and Cargo dirs.
pub fn discover_daemon_binary() -> Option<PathBuf> {
    let bin_name = if cfg!(windows) {
        "symphony-daemon.exe"
    } else {
        "symphony-daemon"
    };

    if let Ok(curr) = env::current_exe() {
        if curr
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == bin_name)
        {
            return Some(curr);
        }
        if let Some(sibling_dir) = curr.parent() {
            let sibling = sibling_dir.join(bin_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }

    if let Some(path_os) = env::var_os("PATH") {
        for dir in env::split_paths(&path_os) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    if let Some(home) = user_home_dir() {
        for rel in [".cargo/bin/symphony-daemon", ".local/bin/symphony-daemon"] {
            let candidate = home.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    for sys_dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        let candidate = Path::new(sys_dir).join(bin_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

/// Resolves the canonical service unit file path (`~/Library/LaunchAgents/dev.symphony.daemon.plist`
/// on macOS, `~/.config/systemd/user/symphony-daemon.service` on Linux).
pub fn default_service_unit_path() -> Option<PathBuf> {
    let home = user_home_dir()?;
    match ServiceManagerKind::current() {
        ServiceManagerKind::Launchd => Some(
            home.join("Library")
                .join("LaunchAgents")
                .join(format!("{LAUNCHD_LABEL}.plist")),
        ),
        ServiceManagerKind::SystemdUser => Some(
            home.join(".config")
                .join("systemd")
                .join("user")
                .join(SYSTEMD_UNIT_NAME),
        ),
        ServiceManagerKind::AndroidForegroundService | ServiceManagerKind::Unsupported => None,
    }
}

/// Renders the macOS `launchd` user agent plist XML.
pub fn render_launchd_plist(daemon_bin: &Path, logs_dir: &Path) -> String {
    let bin_escaped = xml_escape(&daemon_bin.display().to_string());
    let out_log = xml_escape(&logs_dir.join("symphony-daemon.out.log").display().to_string());
    let err_log = xml_escape(&logs_dir.join("symphony-daemon.err.log").display().to_string());

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LAUNCHD_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{bin_escaped}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ProcessType</key>
    <string>Background</string>
    <key>StandardOutPath</key>
    <string>{out_log}</string>
    <key>StandardErrorPath</key>
    <string>{err_log}</string>
    <key>EnvironmentVariables</key>
    <dict>
        <key>PATH</key>
        <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
    </dict>
</dict>
</plist>
"#
    )
}

/// Renders the Linux `systemd --user` service unit file (supporting native ELF, AppImage, and SteamOS/Bazzite).
pub fn render_systemd_unit(daemon_bin: &Path) -> String {
    let bin_str = daemon_bin.display().to_string().replace('"', "\\\"");
    let exec_start = if bin_str.ends_with(".AppImage") {
        format!("\"{bin_str}\" --daemon")
    } else {
        format!("\"{bin_str}\"")
    };
    format!(
        r#"[Unit]
Description=Symphony Local Compute Mesh Daemon
After=network-online.target

[Service]
Type=simple
ExecStart={exec_start}
Nice=10
IOSchedulingClass=idle
Restart=on-failure
RestartSec=3
Environment="PATH=%h/.cargo/bin:%h/.local/bin:/app/bin:/usr/local/bin:/usr/bin:/bin"

[Install]
WantedBy=default.target
"#
    )
}

/// Renders a host `systemd --user` service unit for immutable SteamOS / Bazzite systems
/// where Symphony and Vulkan `llama-server` are installed as a Flatpak (`dev.knoir.symphony`).
pub fn render_flatpak_systemd_unit(flatpak_app_id: &str) -> String {
    format!(
        r#"[Unit]
Description=Symphony Local Compute Mesh Daemon (Flatpak Vulkan Worker)
After=network-online.target

[Service]
Type=simple
ExecStart=/usr/bin/flatpak run --command=symphony-daemon {flatpak_app_id}
ExecStop=/usr/bin/flatpak kill {flatpak_app_id}
Nice=10
IOSchedulingClass=idle
Restart=on-failure
RestartSec=4

[Install]
WantedBy=default.target
"#
    )
}

/// Queries whether the OS user service is installed and currently loaded/active.
pub fn query_service_status() -> DaemonServiceStatus {
    let manager = ServiceManagerKind::current();
    if manager == ServiceManagerKind::AndroidForegroundService {
        let fgs = symphony_idle::get_android_bridge_state();
        return DaemonServiceStatus {
            manager,
            unit_path: Some("dev.knoir.symphony.SymphonyMeshForegroundService".to_string()),
            installed: true,
            loaded_or_active: fgs.service_running,
            daemon_binary_path: Some("in-process://symphony_app_lib".to_string()),
        };
    }

    let unit_path = default_service_unit_path();
    let installed = unit_path.as_ref().is_some_and(|p| p.is_file());
    let daemon_bin = discover_daemon_binary();

    let loaded_or_active = match manager {
        ServiceManagerKind::Launchd => Command::new("launchctl")
            .args(["list", LAUNCHD_LABEL])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success()),
        ServiceManagerKind::SystemdUser => Command::new("systemctl")
            .args(["--user", "is-active", "--quiet", SYSTEMD_UNIT_NAME])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success()),
        ServiceManagerKind::AndroidForegroundService | ServiceManagerKind::Unsupported => false,
    };

    DaemonServiceStatus {
        manager,
        unit_path: unit_path.map(|p| p.display().to_string()),
        installed,
        loaded_or_active,
        daemon_binary_path: daemon_bin.map(|p| p.display().to_string()),
    }
}

/// Installs and activates `symphony-daemon` as a `launchd` user agent (macOS) or `systemd --user` unit (Linux).
pub fn install_user_service(
    explicit_daemon_bin: Option<&Path>,
    paths: &SymphonyPaths,
) -> Result<DaemonServiceStatus> {
    paths.ensure_dirs()?;
    let daemon_bin = match explicit_daemon_bin {
        Some(p) => p.to_path_buf(),
        None => discover_daemon_binary().ok_or_else(|| {
            SymphonyError::NotFound(
                "symphony-daemon binary not found; build `cargo build -p symphony-daemon` first".into(),
            )
        })?,
    };
    let canon_bin = daemon_bin.canonicalize().unwrap_or(daemon_bin);
    let unit_path = default_service_unit_path().ok_or_else(|| {
        SymphonyError::Validation(
            "OS user service installer is only supported on macOS and Linux".into(),
        )
    })?;

    if let Some(parent) = unit_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    match ServiceManagerKind::current() {
        ServiceManagerKind::Launchd => {
            let plist = render_launchd_plist(&canon_bin, &paths.logs_dir);
            std::fs::write(&unit_path, plist)?;
            let _ = Command::new("launchctl")
                .args(["unload", &unit_path.display().to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let status = Command::new("launchctl")
                .args(["load", "-w", &unit_path.display().to_string()])
                .status()?;
            if !status.success() {
                return Err(SymphonyError::Validation(format!(
                    "launchctl load failed with status {status}"
                )));
            }
        }
        ServiceManagerKind::SystemdUser => {
            let unit = if env::var("FLATPAK_ID").is_ok() {
                render_flatpak_systemd_unit(FLATPAK_APP_ID)
            } else if let Ok(appimage_path) = env::var("APPIMAGE") {
                let p = PathBuf::from(appimage_path);
                render_systemd_unit(if p.is_file() { &p } else { &canon_bin })
            } else {
                render_systemd_unit(&canon_bin)
            };
            std::fs::write(&unit_path, unit)?;
            let reload = Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .status()?;
            if !reload.success() {
                return Err(SymphonyError::Validation(
                    "systemctl --user daemon-reload failed".into(),
                ));
            }
            let enable = Command::new("systemctl")
                .args(["--user", "enable", "--now", SYSTEMD_UNIT_NAME])
                .status()?;
            if !enable.success() {
                return Err(SymphonyError::Validation(
                    "systemctl --user enable --now symphony-daemon.service failed".into(),
                ));
            }
        }
        ServiceManagerKind::AndroidForegroundService | ServiceManagerKind::Unsupported => {
            return Err(SymphonyError::Validation(
                "background service manager not supported on this OS".into(),
            ));
        }
    }

    Ok(query_service_status())
}

/// Stops and removes the `symphony-daemon` user service file.
pub fn uninstall_user_service() -> Result<DaemonServiceStatus> {
    let Some(unit_path) = default_service_unit_path() else {
        return Ok(query_service_status());
    };

    match ServiceManagerKind::current() {
        ServiceManagerKind::Launchd => {
            if unit_path.is_file() {
                let _ = Command::new("launchctl")
                    .args(["unload", "-w", &unit_path.display().to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let _ = std::fs::remove_file(&unit_path);
            }
        }
        ServiceManagerKind::SystemdUser => {
            let _ = Command::new("systemctl")
                .args(["--user", "disable", "--now", SYSTEMD_UNIT_NAME])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if unit_path.is_file() {
                let _ = std::fs::remove_file(&unit_path);
            }
            let _ = Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        ServiceManagerKind::AndroidForegroundService | ServiceManagerKind::Unsupported => {}
    }

    Ok(query_service_status())
}

/// Spawns `symphony-daemon` as a detached background process for immediate session use.
pub fn spawn_detached_daemon(paths: &SymphonyPaths) -> Result<u32> {
    paths.ensure_dirs()?;
    let daemon_bin = discover_daemon_binary().ok_or_else(|| {
        SymphonyError::NotFound(
            "symphony-daemon binary not found in PATH or adjacent directory".into(),
        )
    })?;
    let out_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.logs_dir.join("symphony-daemon.out.log"))?;
    let err_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.logs_dir.join("symphony-daemon.err.log"))?;

    let child = Command::new(daemon_bin)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::from(err_file))
        .spawn()?;
    Ok(child.id())
}

fn user_home_dir() -> Option<PathBuf> {
    env::var_os("HOME").map(PathBuf::from)
}

fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
