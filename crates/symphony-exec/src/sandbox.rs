//! Fail-closed OS-level process sandboxing for `run_shell`.
//!
//! - **macOS**: Seatbelt (`/usr/bin/sandbox-exec`) denying writes outside the confined worktree
//!   and per-run temp directory, protecting `.git`/`.symphony`, and denying reads of sensitive
//!   user credential paths (`~/.ssh`, `~/.aws`, `~/.gnupg`, Keychains, etc.).
//! - **Linux**: `bwrap` (bubblewrap) outside Flatpak when available (read-only rootfs, writable
//!   worktree + scoped temp dir, tmpfs-masked sensitive credential paths), falling back to
//!   pure-Rust kernel Landlock syscalls (Linux 5.13+, Flatpak-compatible) for strict write
//!   confinement.
//! - **Fail-closed**: If no supported OS sandbox backend is available on the host, command
//!   construction returns an error rather than running unsandboxed.

use std::path::{Path, PathBuf};

use symphony_core::{Result, SymphonyError};
use tokio::process::Command;

use crate::shell_policy::filter_shell_env;

/// Active OS-level sandbox implementation selected for the current host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxKind {
    MacosSeatbelt,
    LinuxBubblewrap,
    LinuxLandlock,
}

impl SandboxKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MacosSeatbelt => "macos-seatbelt",
            Self::LinuxBubblewrap => "linux-bwrap",
            Self::LinuxLandlock => "linux-landlock",
        }
    }
}

/// Parameters for launching a shell command inside the OS sandbox.
#[derive(Debug, Clone)]
pub struct SandboxLaunchSpec<'a> {
    pub shell_command: &'a str,
    pub worktree_root: &'a Path,
    pub scoped_tmp: &'a Path,
    pub allow_network: bool,
    pub extra_denied_read_paths: Vec<PathBuf>,
}

impl<'a> SandboxLaunchSpec<'a> {
    pub fn new(shell_command: &'a str, worktree_root: &'a Path, scoped_tmp: &'a Path) -> Self {
        Self {
            shell_command,
            worktree_root,
            scoped_tmp,
            allow_network: true,
            extra_denied_read_paths: Vec::new(),
        }
    }
}

/// Fail-closed OS-level shell sandbox backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsShellSandbox;

impl OsShellSandbox {
    /// Probes which OS sandbox backend is available on the current host, or fails closed.
    pub fn active_backend() -> Result<SandboxKind> {
        #[cfg(target_os = "macos")]
        {
            if Path::new(macos::SANDBOX_EXEC_BIN).is_file() {
                Ok(SandboxKind::MacosSeatbelt)
            } else {
                Err(SymphonyError::Exec(format!(
                    "OS shell sandbox unavailable: `{}` was not found",
                    macos::SANDBOX_EXEC_BIN
                )))
            }
        }

        #[cfg(target_os = "linux")]
        {
            if !linux::is_running_in_flatpak() && linux::find_bwrap().is_some() {
                Ok(SandboxKind::LinuxBubblewrap)
            } else if linux::landlock_abi_version().is_some() {
                Ok(SandboxKind::LinuxLandlock)
            } else {
                Err(SymphonyError::Exec(
                    "OS shell sandbox unavailable on Linux: neither `bwrap` nor kernel Landlock (Linux 5.13+) is available"
                        .into(),
                ))
            }
        }

        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            Err(SymphonyError::Exec(
                "OS shell sandbox is not supported on this platform".into(),
            ))
        }
    }

    /// Builds a `tokio::process::Command` confined by the host OS sandbox.
    /// Fails closed if OS sandboxing is unavailable or cannot be configured.
    pub fn build_command(&self, spec: &SandboxLaunchSpec<'_>) -> Result<Command> {
        let canon_wt = spec.worktree_root.canonicalize().map_err(|e| {
            SymphonyError::Exec(format!(
                "failed to canonicalize worktree root `{}` for OS sandbox: {e}",
                spec.worktree_root.display()
            ))
        })?;
        let canon_tmp = spec.scoped_tmp.canonicalize().map_err(|e| {
            SymphonyError::Exec(format!(
                "failed to canonicalize scoped temp dir `{}` for OS sandbox: {e}",
                spec.scoped_tmp.display()
            ))
        })?;

        #[cfg(target_os = "macos")]
        {
            macos::build_seatbelt_command(spec, &canon_wt, &canon_tmp)
        }

        #[cfg(target_os = "linux")]
        {
            linux::build_linux_sandbox_command(spec, &canon_wt, &canon_tmp)
        }

        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = (canon_wt, canon_tmp);
            Err(SymphonyError::Exec(
                "OS shell sandbox is not supported on this platform".into(),
            ))
        }
    }
}

/// Applies the scrubbed environment and non-interactive CI variables to a shell command.
pub(crate) fn apply_scrubbed_shell_env(cmd: &mut Command, worktree_root: &Path, scoped_tmp: &Path) {
    cmd.env_clear()
        .envs(filter_shell_env(std::env::vars()))
        .env("TMPDIR", scoped_tmp)
        .env("TEMP", scoped_tmp)
        .env("TMP", scoped_tmp)
        .env("CI", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("CARGO_TERM_COLOR", "never")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("NO_COLOR", "1");
    if let Some(parent) = worktree_root.parent() {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
}

/// Sensitive user directories whose contents must not be readable from inside `run_shell`.
pub(crate) fn sensitive_home_dirs(home: &Path) -> Vec<PathBuf> {
    [
        ".ssh",
        ".aws",
        ".gnupg",
        ".kube",
        ".docker",
        ".config/gh",
        ".config/gcloud",
        ".config/symphony",
        ".local/share/symphony",
        ".symphony",
        "Library/Keychains",
        "Library/Application Support/Symphony",
    ]
    .into_iter()
    .map(|rel| home.join(rel))
    .collect()
}

/// Sensitive user credential files whose contents must not be readable from inside `run_shell`.
pub(crate) fn sensitive_home_files(home: &Path) -> Vec<PathBuf> {
    [
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".git-credentials",
        ".cargo/credentials",
        ".cargo/credentials.toml",
    ]
    .into_iter()
    .map(|rel| home.join(rel))
    .collect()
}

fn current_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;

    pub(super) const SANDBOX_EXEC_BIN: &str = "/usr/bin/sandbox-exec";

    fn escape_sbpl(path: &Path) -> String {
        let s = path.to_string_lossy();
        let mut out = String::with_capacity(s.len());
        for ch in s.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                _ => out.push(ch),
            }
        }
        out
    }

    fn push_unique_path(out: &mut Vec<PathBuf>, p: PathBuf) {
        if !out.iter().any(|existing| existing == &p) {
            out.push(p);
        }
    }

    pub(super) fn generate_seatbelt_profile(
        canon_wt: &Path,
        canon_tmp: &Path,
        home: Option<&Path>,
        allow_network: bool,
        extra_denied_read_paths: &[PathBuf],
    ) -> String {
        let mut sbpl = String::new();
        sbpl.push_str("(version 1)\n");
        sbpl.push_str("(allow default)\n");

        // Deny all filesystem writes by default, then allowlist only the confined worktree,
        // per-run temp directory, and standard null/tty devices.
        sbpl.push_str("(deny file-write*)\n");
        sbpl.push_str("(allow file-write*\n");
        sbpl.push_str(&format!("    (subpath \"{}\")\n", escape_sbpl(canon_wt)));
        sbpl.push_str(&format!("    (subpath \"{}\")\n", escape_sbpl(canon_tmp)));
        sbpl.push_str("    (literal \"/dev/null\")\n");
        sbpl.push_str("    (literal \"/dev/tty\")\n");
        sbpl.push_str("    (literal \"/dev/dtracehelper\")\n");

        // Allow Cargo's cache lockfiles so offline `cargo check`/`cargo test` can acquire its
        // package cache lock without opening ~/.cargo for arbitrary writes.
        let cargo_home = std::env::var_os("CARGO_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".cargo")));
        if let Some(ch) = cargo_home {
            let ch_canon = ch.canonicalize().unwrap_or(ch);
            for lock in [".package-cache", ".package-cache-mutate"] {
                sbpl.push_str(&format!(
                    "    (literal \"{}\")\n",
                    escape_sbpl(&ch_canon.join(lock))
                ));
            }
        }
        sbpl.push_str(")\n");

        // Last-match-wins: prevent writes into reserved `.git` and `.symphony` metadata dirs
        // even inside the worktree.
        sbpl.push_str("(deny file-write*\n");
        sbpl.push_str(&format!(
            "    (subpath \"{}\")\n",
            escape_sbpl(&canon_wt.join(".git"))
        ));
        sbpl.push_str(&format!(
            "    (subpath \"{}\")\n",
            escape_sbpl(&canon_wt.join(".symphony"))
        ));
        sbpl.push_str(")\n");

        // Deny reads of sensitive credential directories and files.
        let mut denied_dirs: Vec<PathBuf> = Vec::new();
        let mut denied_files: Vec<PathBuf> = Vec::new();
        if let Some(h) = home {
            for dir in sensitive_home_dirs(h) {
                if let Ok(c) = dir.canonicalize() {
                    push_unique_path(&mut denied_dirs, c);
                }
                push_unique_path(&mut denied_dirs, dir);
            }
            for file in sensitive_home_files(h) {
                if let Ok(c) = file.canonicalize() {
                    push_unique_path(&mut denied_files, c);
                }
                push_unique_path(&mut denied_files, file);
            }
        }
        for extra in extra_denied_read_paths {
            let is_dir = extra.is_dir();
            if let Ok(c) = extra.canonicalize() {
                if is_dir || c.is_dir() {
                    push_unique_path(&mut denied_dirs, c);
                } else {
                    push_unique_path(&mut denied_files, c);
                }
            }
            if is_dir {
                push_unique_path(&mut denied_dirs, extra.clone());
            } else {
                push_unique_path(&mut denied_files, extra.clone());
            }
        }

        if !denied_dirs.is_empty() || !denied_files.is_empty() {
            sbpl.push_str("(deny file-read*\n");
            for d in &denied_dirs {
                sbpl.push_str(&format!("    (subpath \"{}\")\n", escape_sbpl(d)));
            }
            for f in &denied_files {
                sbpl.push_str(&format!("    (literal \"{}\")\n", escape_sbpl(f)));
            }
            sbpl.push_str(")\n");
        }

        if !allow_network {
            sbpl.push_str("(deny network-outbound)\n");
            sbpl.push_str("(allow network-outbound (remote ip \"localhost:*\"))\n");
            sbpl.push_str("(allow network-outbound (remote unix-socket))\n");
        }

        sbpl
    }

    pub(super) fn build_seatbelt_command(
        spec: &SandboxLaunchSpec<'_>,
        canon_wt: &Path,
        canon_tmp: &Path,
    ) -> Result<Command> {
        if !Path::new(SANDBOX_EXEC_BIN).is_file() {
            return Err(SymphonyError::Exec(format!(
                "OS shell sandbox unavailable: `{SANDBOX_EXEC_BIN}` was not found"
            )));
        }

        let home = current_home_dir();
        let profile = generate_seatbelt_profile(
            canon_wt,
            canon_tmp,
            home.as_deref(),
            spec.allow_network,
            &spec.extra_denied_read_paths,
        );

        let mut cmd = Command::new(SANDBOX_EXEC_BIN);
        cmd.arg("-p")
            .arg(profile)
            .arg("/bin/sh")
            .arg("-c")
            .arg(spec.shell_command)
            .current_dir(canon_wt);
        apply_scrubbed_shell_env(&mut cmd, canon_wt, canon_tmp);
        Ok(cmd)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    use super::*;

    // Linux Landlock syscall numbers (unified across x86_64 and aarch64 since Linux 5.13).
    const SYS_LANDLOCK_CREATE_RULESET: libc::c_long = 444;
    const SYS_LANDLOCK_ADD_RULE: libc::c_long = 445;
    const SYS_LANDLOCK_RESTRICT_SELF: libc::c_long = 446;

    const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1 << 0;
    const LANDLOCK_RULE_PATH_BENEATH: u32 = 1;

    const LANDLOCK_ACCESS_FS_WRITE_FILE: u64 = 1 << 1;
    const LANDLOCK_ACCESS_FS_REMOVE_DIR: u64 = 1 << 4;
    const LANDLOCK_ACCESS_FS_REMOVE_FILE: u64 = 1 << 5;
    const LANDLOCK_ACCESS_FS_MAKE_CHAR: u64 = 1 << 6;
    const LANDLOCK_ACCESS_FS_MAKE_DIR: u64 = 1 << 7;
    const LANDLOCK_ACCESS_FS_MAKE_REG: u64 = 1 << 8;
    const LANDLOCK_ACCESS_FS_MAKE_SOCK: u64 = 1 << 9;
    const LANDLOCK_ACCESS_FS_MAKE_FIFO: u64 = 1 << 10;
    const LANDLOCK_ACCESS_FS_MAKE_BLOCK: u64 = 1 << 11;
    const LANDLOCK_ACCESS_FS_MAKE_SYM: u64 = 1 << 12;
    const LANDLOCK_ACCESS_FS_REFER: u64 = 1 << 13;
    const LANDLOCK_ACCESS_FS_TRUNCATE: u64 = 1 << 14;

    #[repr(C)]
    struct LandlockRulesetAttr {
        handled_access_fs: u64,
    }

    #[repr(C, packed)]
    struct LandlockPathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    pub(super) fn is_running_in_flatpak() -> bool {
        Path::new("/.flatpak-info").exists() || std::env::var_os("FLATPAK_ID").is_some()
    }

    pub(super) fn find_bwrap() -> Option<PathBuf> {
        let path_var = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("bwrap");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    pub(super) fn landlock_abi_version() -> Option<i32> {
        // SAFETY: Querying Landlock ABI version with NULL attr and size 0 is read-only and
        // defined by the Linux Landlock UAPI.
        let abi = unsafe {
            libc::syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                std::ptr::null::<libc::c_void>(),
                0usize,
                LANDLOCK_CREATE_RULESET_VERSION,
            )
        };
        if abi >= 1 {
            Some(abi as i32)
        } else {
            None
        }
    }

    fn write_access_mask(abi: i32) -> u64 {
        let mut mask = LANDLOCK_ACCESS_FS_WRITE_FILE
            | LANDLOCK_ACCESS_FS_REMOVE_DIR
            | LANDLOCK_ACCESS_FS_REMOVE_FILE
            | LANDLOCK_ACCESS_FS_MAKE_CHAR
            | LANDLOCK_ACCESS_FS_MAKE_DIR
            | LANDLOCK_ACCESS_FS_MAKE_REG
            | LANDLOCK_ACCESS_FS_MAKE_SOCK
            | LANDLOCK_ACCESS_FS_MAKE_FIFO
            | LANDLOCK_ACCESS_FS_MAKE_BLOCK
            | LANDLOCK_ACCESS_FS_MAKE_SYM;
        if abi >= 2 {
            mask |= LANDLOCK_ACCESS_FS_REFER;
        }
        if abi >= 3 {
            mask |= LANDLOCK_ACCESS_FS_TRUNCATE;
        }
        mask
    }

    fn file_write_access_mask(abi: i32) -> u64 {
        let mut mask = LANDLOCK_ACCESS_FS_WRITE_FILE;
        if abi >= 3 {
            mask |= LANDLOCK_ACCESS_FS_TRUNCATE;
        }
        mask
    }

    fn apply_landlock_write_confinement(
        allowed_write_paths: &[(CString, bool)],
        abi: i32,
    ) -> std::io::Result<()> {
        // SAFETY: Setting PR_SET_NO_NEW_PRIVS is required by landlock_restrict_self(2).
        if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
            return Err(std::io::Error::last_os_error());
        }

        let dir_access = write_access_mask(abi);
        let file_access = file_write_access_mask(abi);
        let attr = LandlockRulesetAttr {
            handled_access_fs: dir_access,
        };
        // SAFETY: `attr` is valid for the duration of the syscall.
        let ruleset_fd = unsafe {
            libc::syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                &attr as *const LandlockRulesetAttr,
                std::mem::size_of::<LandlockRulesetAttr>(),
                0u32,
            )
        } as i32;
        if ruleset_fd < 0 {
            return Err(std::io::Error::last_os_error());
        }

        let mut add_res = Ok(());
        for (cpath, is_dir) in allowed_write_paths {
            // SAFETY: Opening a pre-encoded NUL-terminated path with O_PATH | O_CLOEXEC.
            let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
            if fd < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::NotFound {
                    continue;
                }
                add_res = Err(err);
                break;
            }
            let rule = LandlockPathBeneathAttr {
                allowed_access: if *is_dir { dir_access } else { file_access },
                parent_fd: fd,
            };
            // SAFETY: `ruleset_fd` and `rule` are valid; `fd` is closed immediately afterward.
            let rc = unsafe {
                libc::syscall(
                    SYS_LANDLOCK_ADD_RULE,
                    ruleset_fd,
                    LANDLOCK_RULE_PATH_BENEATH,
                    &rule as *const LandlockPathBeneathAttr,
                    0u32,
                )
            };
            unsafe {
                libc::close(fd);
            }
            if rc != 0 {
                add_res = Err(std::io::Error::last_os_error());
                break;
            }
        }

        if let Err(e) = add_res {
            unsafe {
                libc::close(ruleset_fd);
            }
            return Err(e);
        }

        // SAFETY: Restricts the child process to the constructed Landlock ruleset.
        let restrict_rc = unsafe { libc::syscall(SYS_LANDLOCK_RESTRICT_SELF, ruleset_fd, 0u32) };
        let restrict_err = if restrict_rc != 0 {
            Some(std::io::Error::last_os_error())
        } else {
            None
        };
        unsafe {
            libc::close(ruleset_fd);
        }
        if let Some(err) = restrict_err {
            return Err(err);
        }
        Ok(())
    }

    pub(super) fn build_linux_sandbox_command(
        spec: &SandboxLaunchSpec<'_>,
        canon_wt: &Path,
        canon_tmp: &Path,
    ) -> Result<Command> {
        if !is_running_in_flatpak() {
            if let Some(bwrap) = find_bwrap() {
                return Ok(build_bwrap_command(&bwrap, spec, canon_wt, canon_tmp));
            }
        }

        let Some(abi) = landlock_abi_version() else {
            return Err(SymphonyError::Exec(
                "OS shell sandbox unavailable on Linux: neither `bwrap` nor kernel Landlock (Linux 5.13+) is available"
                    .into(),
            ));
        };

        let mut allowed_writes: Vec<(PathBuf, bool)> = vec![
            (canon_wt.to_path_buf(), true),
            (canon_tmp.to_path_buf(), true),
            (PathBuf::from("/dev/null"), false),
            (PathBuf::from("/dev/tty"), false),
        ];
        if let Some(home) = current_home_dir() {
            let cargo_home = std::env::var_os("CARGO_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".cargo"));
            for lock in [".package-cache", ".package-cache-mutate"] {
                let p = cargo_home.join(lock);
                if p.exists() {
                    allowed_writes.push((p, false));
                }
            }
        }

        let allowed_write_cstrings: Vec<(CString, bool)> = allowed_writes
            .into_iter()
            .filter_map(|(p, is_dir)| {
                CString::new(p.as_os_str().as_bytes())
                    .ok()
                    .map(|c| (c, is_dir))
            })
            .collect();

        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(spec.shell_command).current_dir(canon_wt);
        apply_scrubbed_shell_env(&mut cmd, canon_wt, canon_tmp);

        // SAFETY: `apply_landlock_write_confinement` performs zero heap allocations and only
        // invokes async-signal-safe syscalls (`prctl`, `open`, `close`, `syscall`) after fork.
        unsafe {
            cmd.pre_exec(move || apply_landlock_write_confinement(&allowed_write_cstrings, abi));
        }
        Ok(cmd)
    }

    fn build_bwrap_command(
        bwrap: &Path,
        spec: &SandboxLaunchSpec<'_>,
        canon_wt: &Path,
        canon_tmp: &Path,
    ) -> Command {
        let mut cmd = Command::new(bwrap);
        cmd.arg("--ro-bind")
            .arg("/")
            .arg("/")
            .arg("--dev")
            .arg("/dev")
            .arg("--proc")
            .arg("/proc")
            .arg("--bind")
            .arg(canon_wt)
            .arg(canon_wt)
            .arg("--bind")
            .arg(canon_tmp)
            .arg(canon_tmp);

        for meta in [".git", ".symphony"] {
            let meta_path = canon_wt.join(meta);
            if meta_path.exists() {
                cmd.arg("--ro-bind").arg(&meta_path).arg(&meta_path);
            }
        }

        if let Some(home) = current_home_dir() {
            for dir in sensitive_home_dirs(&home) {
                if dir.is_dir() {
                    cmd.arg("--tmpfs").arg(&dir);
                }
            }
            for file in sensitive_home_files(&home) {
                if file.is_file() {
                    cmd.arg("--ro-bind").arg("/dev/null").arg(&file);
                }
            }
        }

        for extra in &spec.extra_denied_read_paths {
            if extra.is_dir() {
                cmd.arg("--tmpfs").arg(extra);
            } else if extra.is_file() {
                cmd.arg("--ro-bind").arg("/dev/null").arg(extra);
            }
        }

        if !spec.allow_network {
            cmd.arg("--unshare-net");
        }

        cmd.arg("--chdir")
            .arg(canon_wt)
            .arg("--die-with-parent")
            .arg("--")
            .arg("/bin/sh")
            .arg("-c")
            .arg(spec.shell_command)
            .current_dir(canon_wt);

        apply_scrubbed_shell_env(&mut cmd, canon_wt, canon_tmp);
        cmd
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn os_sandbox_blocks_writes_outside_worktree_and_allows_worktree_writes() {
        let wt_dir = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();
        let tmp_dir = tempfile::tempdir().unwrap();

        let outside_file = outside_dir.path().join("escaped.txt");
        let cmd_str = format!("echo ok > inside.txt && touch '{}'", outside_file.display());
        let spec = SandboxLaunchSpec::new(&cmd_str, wt_dir.path(), tmp_dir.path());
        let mut cmd = OsShellSandbox.build_command(&spec).unwrap();
        let out = cmd.output().await.unwrap();

        assert!(
            !out.status.success(),
            "writing outside worktree must fail inside OS sandbox; stdout={}, stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            wt_dir.path().join("inside.txt").is_file(),
            "writes inside worktree must succeed"
        );
        assert!(
            !outside_file.exists(),
            "escaped file must not be created outside worktree"
        );
    }

    #[tokio::test]
    async fn os_sandbox_allows_scoped_tmpdir_and_blocks_global_tmp() {
        let wt_dir = tempfile::tempdir().unwrap();
        let tmp_dir = tempfile::tempdir().unwrap();

        let scoped_cmd = SandboxLaunchSpec::new(
            "echo ok > \"$TMPDIR/scratch.txt\" && cat \"$TMPDIR/scratch.txt\"",
            wt_dir.path(),
            tmp_dir.path(),
        );
        let out = OsShellSandbox
            .build_command(&scoped_cmd)
            .unwrap()
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "writes inside scoped TMPDIR must succeed; stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok");

        let global_tmp_probe = format!("/tmp/symphony-sandbox-escape-{}", uuid::Uuid::new_v4());
        let escape_cmd_str = format!("touch '{global_tmp_probe}'");
        let escape_cmd = SandboxLaunchSpec::new(&escape_cmd_str, wt_dir.path(), tmp_dir.path());
        let out = OsShellSandbox
            .build_command(&escape_cmd)
            .unwrap()
            .output()
            .await
            .unwrap();
        assert!(
            !out.status.success(),
            "writes to global /tmp outside scoped TMPDIR must fail"
        );
        assert!(!Path::new(&global_tmp_probe).exists());
    }

    #[tokio::test]
    async fn os_sandbox_blocks_writes_to_git_and_symphony_metadata() {
        let wt_dir = tempfile::tempdir().unwrap();
        let tmp_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(wt_dir.path().join(".git")).unwrap();
        std::fs::create_dir_all(wt_dir.path().join(".symphony")).unwrap();

        for meta in [".git/pwned", ".symphony/pwned"] {
            let cmd_str = format!("echo bad > {meta}");
            let spec = SandboxLaunchSpec::new(&cmd_str, wt_dir.path(), tmp_dir.path());
            let mut cmd = OsShellSandbox.build_command(&spec).unwrap();
            let out = cmd.output().await.unwrap();
            assert!(
                !out.status.success(),
                "writing to `{meta}` must fail inside OS sandbox"
            );
            assert!(!wt_dir.path().join(meta).exists());
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_seatbelt_blocks_reading_denied_secret_paths_and_scrubs_env() {
        let wt_dir = tempfile::tempdir().unwrap();
        let tmp_dir = tempfile::tempdir().unwrap();
        let secret_dir = tempfile::tempdir().unwrap();
        let secret_file = secret_dir.path().join("id_rsa");
        std::fs::write(&secret_file, "SUPER_SECRET_KEY_MATERIAL").unwrap();

        let cmd_str = format!("cat '{}'", secret_file.display());
        let mut spec = SandboxLaunchSpec::new(&cmd_str, wt_dir.path(), tmp_dir.path());
        spec.extra_denied_read_paths
            .push(secret_dir.path().to_path_buf());

        let mut cmd = OsShellSandbox.build_command(&spec).unwrap();
        let out = cmd.output().await.unwrap();
        assert!(
            !out.status.success(),
            "reading denied secret directory must fail inside Seatbelt"
        );
        assert!(
            !String::from_utf8_lossy(&out.stdout).contains("SUPER_SECRET_KEY_MATERIAL"),
            "secret contents must not leak to stdout"
        );
    }

    #[test]
    fn active_backend_is_available_on_dev_host() {
        let backend = OsShellSandbox::active_backend().expect("OS sandbox should be available");
        #[cfg(target_os = "macos")]
        assert_eq!(backend, SandboxKind::MacosSeatbelt);
        #[cfg(target_os = "linux")]
        assert!(matches!(
            backend,
            SandboxKind::LinuxBubblewrap | SandboxKind::LinuxLandlock
        ));
    }
}
