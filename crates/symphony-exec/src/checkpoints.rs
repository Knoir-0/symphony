use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use symphony_core::{Result, SymphonyError};
use uuid::Uuid;

use crate::tools::resolve_confined_relative_path;

/// Maximum single-file size ingested into automatic turn baseline snapshots (10 MiB).
pub const MAX_BASELINE_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// Maximum number of files ingested into a single automatic turn baseline snapshot.
const MAX_BASELINE_FILES: usize = 20_000;

/// Chunk size for `git add` invocations so we never exceed OS `ARG_MAX`.
const GIT_ADD_CHUNK_SIZE: usize = 200;

const EXCLUDED_DIRS: &[&str] = &[
    ".git",
    ".symphony",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "dist",
    "build",
    ".next",
    ".nuxt",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".gradle",
    ".cache",
    ".build",
    ".turbo",
    ".parcel-cache",
    "Pods",
    "coverage",
];

const EXCLUDED_BASELINE_EXTENSIONS: &[&str] = &[
    ".gguf",
    ".safetensors",
    ".onnx",
    ".pt",
    ".pth",
    ".ckpt",
    ".zip",
    ".tar",
    ".gz",
    ".tgz",
    ".xz",
    ".zst",
    ".7z",
    ".dmg",
    ".apk",
    ".ipa",
    ".iso",
    ".mp4",
    ".mov",
    ".mkv",
    ".wav",
];

#[cfg(windows)]
const NULL_DEVICE: &str = "NUL";
#[cfg(not(windows))]
const NULL_DEVICE: &str = "/dev/null";

/// Parameters for creating an atomic checkpoint commit in Symphony's isolated internal Git store.
#[derive(Debug, Clone)]
pub struct CreateCheckpointCommitRequest {
    pub checkpoint_id: Uuid,
    pub goal_id: Uuid,
    pub run_id: Option<Uuid>,
    pub agent_role: String,
    pub agent_label: String,
    pub summary: String,
    pub modified_files: Vec<String>,
}

/// Per-file diff stat captured when committing a checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointFileStat {
    pub file_path: String,
    pub additions: u32,
    pub deletions: u32,
}

/// Metadata returned after creating an atomic checkpoint commit in the internal store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedCheckpointCommit {
    pub commit_sha: String,
    pub parent_sha: Option<String>,
    pub store_git_dir: PathBuf,
    pub files: Vec<CheckpointFileStat>,
}

/// A single commit (or subset of files in that commit) to reverse-apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoTargetCommit {
    pub checkpoint_id: Uuid,
    pub commit_sha: String,
    pub parent_sha: Option<String>,
    /// When `Some`, only these workspace-relative paths are reversed; when `None`, the full commit is reversed.
    pub file_paths: Option<Vec<String>>,
}

/// Raw conflict reported when a reverse-patch cannot apply cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitUndoConflict {
    pub file_path: String,
    pub conflicting_commit_sha: String,
}

/// Outcome of attempting a clean reverse-patch undo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitUndoOutcome {
    Reverted {
        revert_commit_sha: String,
        reverted_files: Vec<String>,
    },
    Conflict {
        conflicts: Vec<GitUndoConflict>,
        detail: String,
    },
}

/// Returns a per-store mutex so concurrent goals, automations, or subagents sharing the same
/// workspace serialize all internal Git index/commit operations cleanly without `index.lock` races.
fn store_mutex(store_git_dir: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = store_git_dir
        .canonicalize()
        .unwrap_or_else(|_| store_git_dir.to_path_buf());
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(guard.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

/// Returns the isolated internal Git store directory for a workspace under Symphony's `data_dir`.
///
/// This directory lives strictly under Symphony's app data dir (`<data_dir>/checkpoints/<ws_id>.git`)
/// and NEVER touches any external `.git` directory, branch, index, or `.gitignore` in the workspace.
pub fn checkpoint_store_dir(data_dir: &Path, workspace_id: Uuid) -> PathBuf {
    data_dir
        .join("checkpoints")
        .join(format!("{workspace_id}.git"))
}

/// Returns an isolated internal Git store path scoped to a specific worktree directory so
/// autonomous goal worktrees never share or mix scratch refs with the main workspace store.
pub fn worktree_checkpoint_store_dir(data_dir: &Path, worktree_root: &Path) -> PathBuf {
    let key = worktree_root
        .canonicalize()
        .unwrap_or_else(|_| worktree_root.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in key.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    data_dir
        .join("checkpoints")
        .join("worktrees")
        .join(format!("{hash:016x}.git"))
}

/// Validates and normalizes a checkpoint-relative path, rejecting empty paths, absolute paths,
/// `..` traversal, `.git`/`.symphony`, and symlink escapes (including dangling symlinks).
pub fn validate_confined_checkpoint_path(workspace_root: &Path, raw_path: &str) -> Result<String> {
    let trimmed = raw_path.trim().replace('\\', "/");
    let stripped = trimmed.trim_start_matches("./");
    let resolved = resolve_confined_relative_path(workspace_root, stripped)?;

    // Also reject symlinks at the target itself (even dangling symlinks where `.exists()` is false).
    if let Ok(meta) = std::fs::symlink_metadata(&resolved) {
        if meta.file_type().is_symlink() {
            return Err(SymphonyError::Validation(format!(
                "checkpoint path '{raw_path}' cannot target a symlink"
            )));
        }
    }

    // Reconstruct a clean normalized relative path using `/` separators.
    let mut parts = Vec::new();
    for comp in Path::new(stripped).components() {
        match comp {
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => {
                return Err(SymphonyError::Validation(format!(
                    "checkpoint path '{raw_path}' escapes confined workspace"
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(SymphonyError::Validation(
            "checkpoint path cannot be empty".into(),
        ));
    }
    Ok(parts.join("/"))
}

fn should_skip_baseline_rel(rel: &str) -> bool {
    if rel.split('/').any(|seg| EXCLUDED_DIRS.contains(&seg)) {
        return true;
    }
    if rel.ends_with(".DS_Store") || rel == ".DS_Store" {
        return true;
    }
    let lower = rel.to_ascii_lowercase();
    EXCLUDED_BASELINE_EXTENSIONS
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn collect_bounded_baseline_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    if out.len() >= MAX_BASELINE_FILES {
        return Ok(());
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= MAX_BASELINE_FILES {
            break;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel.is_empty() || should_skip_baseline_rel(&rel) {
            continue;
        }
        if file_type.is_dir() {
            collect_bounded_baseline_files(root, &path, out)?;
        } else if file_type.is_file() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.len() <= MAX_BASELINE_FILE_BYTES {
                out.push(rel);
            }
        }
    }
    Ok(())
}

/// Metadata returned after creating a hidden agent-private scratch snapshot in the internal store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScratchSnapshotInfo {
    pub name: String,
    pub ref_name: String,
    pub commit_sha: String,
}

/// Outcome of reverting a single confined file from an internal baseline or scratch snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevertFileOutcome {
    Restored {
        path: String,
        bytes: usize,
        from_label: String,
    },
    RemovedCreatedFile {
        path: String,
        from_label: String,
    },
    Unchanged {
        path: String,
        from_label: String,
    },
}

/// Builds a hermetically isolated `git` command targeting `store_git_dir` + `workspace_root`.
/// Ignores system and user `~/.gitconfig` (`GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`),
/// disables hooks, external diff drivers, and path quoting.
fn build_isolated_git_command(
    store_git_dir: &Path,
    workspace_root: &Path,
    args: &[&str],
) -> Command {
    build_isolated_git_command_with_index(store_git_dir, workspace_root, None, args)
}

fn build_isolated_git_command_with_index(
    store_git_dir: &Path,
    workspace_root: &Path,
    index_file: Option<&Path>,
    args: &[&str],
) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(workspace_root)
        .env_remove("GIT_EXTERNAL_DIFF")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_DIR", store_git_dir)
        .env("GIT_WORK_TREE", workspace_root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", NULL_DEVICE)
        .env("GIT_ATTR_NOSYSTEM", "1");
    if let Some(idx) = index_file {
        cmd.env("GIT_INDEX_FILE", idx);
    }
    cmd.args([
        "-c",
        &format!("core.hooksPath={NULL_DEVICE}"),
        "-c",
        &format!("core.excludesFile={NULL_DEVICE}"),
        "-c",
        "core.autocrlf=false",
        "-c",
        "core.quotepath=false",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "user.name=Symphony",
        "-c",
        "user.email=symphony@local",
    ])
    .args(args);
    cmd
}

fn run_internal_git_with_index(
    store_git_dir: &Path,
    workspace_root: &Path,
    index_file: Option<&Path>,
    args: &[&str],
) -> Result<String> {
    let output =
        build_isolated_git_command_with_index(store_git_dir, workspace_root, index_file, args)
            .output()
            .map_err(|e| {
                SymphonyError::Exec(format!("failed invoking internal git {:?}: {e}", args))
            })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(SymphonyError::Exec(format!(
            "internal git {} failed: {detail}",
            args.join(" ")
        )));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn run_internal_git_raw_with_index(
    store_git_dir: &Path,
    workspace_root: &Path,
    index_file: Option<&Path>,
    args: &[&str],
) -> Result<Vec<u8>> {
    let output =
        build_isolated_git_command_with_index(store_git_dir, workspace_root, index_file, args)
            .output()
            .map_err(|e| {
                SymphonyError::Exec(format!("failed invoking internal git {:?}: {e}", args))
            })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(SymphonyError::Exec(format!(
            "internal git {} failed: {detail}",
            args.join(" ")
        )));
    }

    Ok(output.stdout)
}

struct TempIndexGuard(PathBuf);

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let lock = self.0.with_extension("tmp.lock");
        let _ = std::fs::remove_file(lock);
    }
}

fn sanitize_scratch_scope(scope: &str) -> String {
    let cleaned: String = scope
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

fn sanitize_scratch_name(raw: Option<&str>) -> Result<String> {
    let trimmed = raw.map(str::trim).filter(|s| !s.is_empty());
    let Some(name) = trimmed else {
        return Ok("latest".to_string());
    };
    if name.len() > 64
        || name.starts_with('.')
        || name.ends_with('.')
        || name.contains("..")
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(SymphonyError::Validation(format!(
            "invalid snapshot name '{name}'; use 1-64 ASCII letters, digits, '.', '-', or '_'"
        )));
    }
    Ok(name.to_string())
}

fn scratch_ref_prefix(scope: &str) -> String {
    format!("refs/symphony/scratch/{}/", sanitize_scratch_scope(scope))
}

fn list_scratch_snapshot_names_locked(
    store_git_dir: &Path,
    workspace_root: &Path,
    scope: &str,
) -> Vec<String> {
    let prefix = scratch_ref_prefix(scope);
    let Ok(out) = run_internal_git(
        store_git_dir,
        workspace_root,
        &["for-each-ref", "--format=%(refname)", &prefix],
    ) else {
        return Vec::new();
    };
    out.lines()
        .filter_map(|line| line.trim().strip_prefix(&prefix))
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// Lists all hidden scratch snapshot names currently saved for `scope` in Symphony's isolated
/// internal checkpoint store. Returns an empty `Vec` if the internal store has not been initialized.
pub fn list_scratch_snapshots(
    store_git_dir: &Path,
    workspace_root: &Path,
    scope: &str,
) -> Vec<String> {
    if !store_git_dir.exists() {
        return Vec::new();
    }
    let lock = store_mutex(store_git_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(canon_root) = workspace_root.canonicalize() else {
        return Vec::new();
    };
    list_scratch_snapshot_names_locked(store_git_dir, &canon_root, scope)
}

fn resolve_internal_target_ref_locked(
    store_git_dir: &Path,
    workspace_root: &Path,
    scope: &str,
    snapshot: Option<&str>,
) -> Result<(String, String)> {
    let raw = snapshot.map(str::trim).filter(|s| !s.is_empty());
    let Some(snap) = raw else {
        return Ok(("HEAD".to_string(), "turn baseline".to_string()));
    };
    if snap.eq_ignore_ascii_case("baseline") || snap == "HEAD" {
        return Ok(("HEAD".to_string(), "turn baseline".to_string()));
    }
    let clean = sanitize_scratch_name(Some(snap))?;
    let ref_name = format!("{}{clean}", scratch_ref_prefix(scope));
    if run_internal_git(
        store_git_dir,
        workspace_root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{ref_name}^{{commit}}"),
        ],
    )
    .is_err()
    {
        let available = list_scratch_snapshot_names_locked(store_git_dir, workspace_root, scope);
        let hint = if available.is_empty() {
            "no hidden snapshots exist yet in this turn (omit 'snapshot' to target the turn baseline, or call file action='snapshot' first)".to_string()
        } else {
            format!(
                "available snapshots: {} (or omit 'snapshot' for the turn baseline)",
                available.join(", ")
            )
        };
        return Err(SymphonyError::NotFound(format!(
            "snapshot '{clean}' not found; {hint}"
        )));
    }
    Ok((ref_name, format!("snapshot '{clean}'")))
}

fn run_internal_git(store_git_dir: &Path, workspace_root: &Path, args: &[&str]) -> Result<String> {
    let output = build_isolated_git_command(store_git_dir, workspace_root, args)
        .output()
        .map_err(|e| {
            SymphonyError::Exec(format!("failed invoking internal git {:?}: {e}", args))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(SymphonyError::Exec(format!(
            "internal git {} failed: {detail}",
            args.join(" ")
        )));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn run_internal_git_raw(
    store_git_dir: &Path,
    workspace_root: &Path,
    args: &[&str],
) -> Result<Vec<u8>> {
    let output = build_isolated_git_command(store_git_dir, workspace_root, args)
        .output()
        .map_err(|e| {
            SymphonyError::Exec(format!("failed invoking internal git {:?}: {e}", args))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(SymphonyError::Exec(format!(
            "internal git {} failed: {detail}",
            args.join(" ")
        )));
    }

    Ok(output.stdout)
}

fn run_internal_git_apply(
    store_git_dir: &Path,
    workspace_root: &Path,
    args: &[&str],
    patch: &str,
) -> std::result::Result<(), String> {
    let mut child = build_isolated_git_command(store_git_dir, workspace_root, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed spawning internal git apply: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(patch.as_bytes())
            .map_err(|e| format!("failed writing patch to internal git apply: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("failed waiting for internal git apply: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Err(if !stderr.is_empty() { stderr } else { stdout })
    }
}

fn ensure_internal_checkpoint_repo_locked(
    store_git_dir: &Path,
    workspace_root: &Path,
) -> Result<()> {
    if !workspace_root.exists() {
        return Err(SymphonyError::NotFound(format!(
            "workspace '{}' does not exist",
            workspace_root.display()
        )));
    }

    if !store_git_dir.join("HEAD").exists() {
        std::fs::create_dir_all(store_git_dir)?;
        let init_out = Command::new("git")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", NULL_DEVICE)
            .env("GIT_ATTR_NOSYSTEM", "1")
            .args(["init", "--bare", &store_git_dir.to_string_lossy()])
            .output()
            .map_err(|e| SymphonyError::Exec(format!("failed initializing internal store: {e}")))?;
        if !init_out.status.success() {
            return Err(SymphonyError::Exec(format!(
                "internal git init failed: {}",
                String::from_utf8_lossy(&init_out.stderr).trim()
            )));
        }
        run_internal_git(
            store_git_dir,
            workspace_root,
            &["config", "core.bare", "false"],
        )?;
        run_internal_git(
            store_git_dir,
            workspace_root,
            &["config", "user.name", "Symphony"],
        )?;
        run_internal_git(
            store_git_dir,
            workspace_root,
            &["config", "user.email", "symphony@local"],
        )?;
        run_internal_git(
            store_git_dir,
            workspace_root,
            &["config", "commit.gpgsign", "false"],
        )?;
    }

    // Exclude external `.git/` and heavy build/dependency folders inside the internal store.
    let info_dir = store_git_dir.join("info");
    std::fs::create_dir_all(&info_dir)?;
    let exclude_path = info_dir.join("exclude");
    let mut required_excludes: Vec<String> =
        EXCLUDED_DIRS.iter().map(|d| format!("{d}/")).collect();
    required_excludes.push(".DS_Store".to_string());
    for ext in EXCLUDED_BASELINE_EXTENSIONS {
        required_excludes.push(format!("*{ext}"));
    }

    let existing = std::fs::read_to_string(&exclude_path).unwrap_or_default();
    let mut updated = existing.clone();
    let mut changed = false;
    for entry in &required_excludes {
        if !existing.lines().any(|l| l.trim() == entry) {
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(entry);
            updated.push('\n');
            changed = true;
        }
    }
    if changed {
        std::fs::write(&exclude_path, updated)?;
    }

    Ok(())
}

/// Ensures Symphony's isolated internal Git repository exists at `store_git_dir` with `.git/`
/// and build-artifact directories excluded, without ever touching any external `.git` folder.
pub fn ensure_internal_checkpoint_repo(store_git_dir: &Path, workspace_root: &Path) -> Result<()> {
    let lock = store_mutex(store_git_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    ensure_internal_checkpoint_repo_locked(store_git_dir, workspace_root)
}

/// Synchronizes Symphony's isolated internal checkpoint store with the bounded current workspace
/// state right before an agent turn starts, so user edits made outside Symphony become the clean
/// baseline and are never attributed to the agent's checkpoint.
///
/// Uses a bounded Rust directory walk (skipping `.git/`, build dirs, symlinks, and files > 10 MiB)
/// and stages with `-f` so `.gitignore` rules in the user's repo do not hide files or break staging.
pub fn sync_turn_baseline(store_git_dir: &Path, workspace_root: &Path) -> Result<()> {
    let lock = store_mutex(store_git_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    ensure_internal_checkpoint_repo_locked(store_git_dir, workspace_root)?;

    let has_head = run_internal_git(
        store_git_dir,
        workspace_root,
        &["rev-parse", "--verify", "HEAD"],
    )
    .is_ok();

    if has_head {
        // Stage deletions / updates to already-tracked baseline files first.
        run_internal_git(store_git_dir, workspace_root, &["add", "-u", "--", "."])?;
    }

    let canon_root = workspace_root.canonicalize()?;
    let mut bounded_files = Vec::new();
    collect_bounded_baseline_files(&canon_root, &canon_root, &mut bounded_files)?;

    for chunk in bounded_files.chunks(GIT_ADD_CHUNK_SIZE) {
        let mut add_args: Vec<&str> = Vec::with_capacity(chunk.len() + 3);
        add_args.push("add");
        add_args.push("-f");
        add_args.push("--");
        for p in chunk {
            add_args.push(p.as_str());
        }
        run_internal_git(store_git_dir, &canon_root, &add_args)?;
    }

    let dirty = run_internal_git(
        store_git_dir,
        &canon_root,
        &["diff", "--cached", "--name-only"],
    )?;
    if !dirty.trim().is_empty() || !has_head {
        let mut args = vec!["commit", "--no-verify", "-m", "[symphony] baseline"];
        if !has_head {
            args.push("--allow-empty");
        }
        run_internal_git(store_git_dir, &canon_root, &args)?;
    }

    Ok(())
}

/// Lists all workspace-relative files modified, added, deleted, or untracked relative to the
/// isolated internal checkpoint store's `HEAD`, filtered by workspace confinement and size bounds.
pub fn list_dirty_internal_files(store_git_dir: &Path, workspace_root: &Path) -> Vec<String> {
    let lock = store_mutex(store_git_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let Ok(stdout) = run_internal_git_raw(
        store_git_dir,
        workspace_root,
        &["status", "--porcelain", "-z", "-uall", "--", "."],
    ) else {
        return Vec::new();
    };

    let mut out = BTreeSet::new();
    let mut entries = stdout.split(|&b| b == 0).peekable();
    while let Some(raw_entry) = entries.next() {
        if raw_entry.len() < 4 {
            continue;
        }
        let status_x = raw_entry[0];
        let status_y = raw_entry[1];
        let raw_rel = String::from_utf8_lossy(&raw_entry[3..]);
        if matches!(status_x, b'R' | b'C') || matches!(status_y, b'R' | b'C') {
            let _ = entries.next();
        }
        let Ok(clean_rel) = validate_confined_checkpoint_path(workspace_root, &raw_rel) else {
            continue;
        };
        if should_skip_baseline_rel(&clean_rel) {
            continue;
        }
        let full = workspace_root.join(&clean_rel);
        if let Ok(meta) = std::fs::metadata(&full) {
            if meta.is_file() && meta.len() > MAX_BASELINE_FILE_BYTES {
                continue;
            }
        }
        out.insert(clean_rel);
    }
    out.into_iter().collect()
}

/// Stages only `req.modified_files` in Symphony's isolated internal Git store and records an
/// atomic checkpoint commit. Returns `Ok(None)` if no staged diff exists.
///
/// Rejects any path that attempts traversal (`..`), absolute paths, `.git`/`.symphony`, or
/// symlink escapes, and forces staging (`-f`) so `.gitignore` never blocks checkpointing.
pub fn create_checkpoint_commit(
    store_git_dir: &Path,
    workspace_root: &Path,
    req: &CreateCheckpointCommitRequest,
) -> Result<Option<CreatedCheckpointCommit>> {
    if req.modified_files.is_empty() || !workspace_root.exists() {
        return Ok(None);
    }

    let lock = store_mutex(store_git_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    ensure_internal_checkpoint_repo_locked(store_git_dir, workspace_root)?;

    let mut candidate_set = BTreeSet::new();
    for raw in &req.modified_files {
        let clean = validate_confined_checkpoint_path(workspace_root, raw)?;
        candidate_set.insert(clean);
    }
    let candidate_paths: Vec<String> = candidate_set.into_iter().collect();
    if candidate_paths.is_empty() {
        return Ok(None);
    }

    // Filter out ephemeral untracked files created and deleted within the same turn.
    let mut unique_paths = Vec::new();
    for p in &candidate_paths {
        let on_disk = workspace_root.join(p).exists();
        let tracked = on_disk
            || run_internal_git(
                store_git_dir,
                workspace_root,
                &["ls-files", "--error-unmatch", "--", p],
            )
            .is_ok();
        if tracked {
            unique_paths.push(p.clone());
        }
    }
    if unique_paths.is_empty() {
        return Ok(None);
    }

    // Reset internal index to HEAD before staging just this checkpoint's files so partial
    // staging from an earlier failed call can never leak in.
    let _ = run_internal_git(store_git_dir, workspace_root, &["reset", "--quiet", "HEAD"]);

    // Stage with `-f` so user `.gitignore` rules cannot cause agent-modified files to fail staging.
    for chunk in unique_paths.chunks(GIT_ADD_CHUNK_SIZE) {
        let mut add_args: Vec<&str> = Vec::with_capacity(chunk.len() + 4);
        add_args.push("add");
        add_args.push("-f");
        add_args.push("--all");
        add_args.push("--");
        for p in chunk {
            add_args.push(p.as_str());
        }
        run_internal_git(store_git_dir, workspace_root, &add_args)?;
    }

    let mut numstat_args: Vec<&str> = vec!["diff", "--cached", "--numstat", "--"];
    for p in &unique_paths {
        numstat_args.push(p.as_str());
    }
    let numstat_raw = run_internal_git(store_git_dir, workspace_root, &numstat_args)?;
    let mut file_stats = Vec::new();
    for line in numstat_raw.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 3 {
            let additions = parts[0].trim().parse::<u32>().unwrap_or(0);
            let deletions = parts[1].trim().parse::<u32>().unwrap_or(0);
            let path = parts[2].trim().to_string();
            if !path.is_empty() {
                file_stats.push(CheckpointFileStat {
                    file_path: path,
                    additions,
                    deletions,
                });
            }
        }
    }

    if file_stats.is_empty() {
        return Ok(None);
    }

    let parent_sha = run_internal_git(store_git_dir, workspace_root, &["rev-parse", "HEAD"]).ok();

    let clean_summary = req
        .summary
        .lines()
        .next()
        .unwrap_or("Agent changes")
        .trim()
        .chars()
        .take(72)
        .collect::<String>();
    let mut message = format!(
        "[symphony] {}: {}\n\nSymphony-Checkpoint: {}\nSymphony-Goal: {}\nSymphony-Agent: {}\nSymphony-Role: {}",
        req.agent_label,
        if clean_summary.is_empty() {
            "Agent changes"
        } else {
            &clean_summary
        },
        req.checkpoint_id,
        req.goal_id,
        req.agent_label,
        req.agent_role,
    );
    if let Some(run_id) = req.run_id {
        message.push_str(&format!("\nSymphony-Run: {run_id}"));
    }

    run_internal_git(
        store_git_dir,
        workspace_root,
        &["commit", "--no-verify", "-m", &message],
    )?;

    let commit_sha = run_internal_git(store_git_dir, workspace_root, &["rev-parse", "HEAD"])?;

    Ok(Some(CreatedCheckpointCommit {
        commit_sha,
        parent_sha,
        store_git_dir: store_git_dir.to_path_buf(),
        files: file_stats,
    }))
}

/// Extracts the unified diff for a specific file in a checkpoint commit from the internal store.
pub fn get_checkpoint_file_diff(
    store_git_dir: &Path,
    workspace_root: &Path,
    commit_sha: &str,
    parent_sha: Option<&str>,
    file_path: &str,
) -> Result<String> {
    let clean_path = validate_confined_checkpoint_path(workspace_root, file_path)?;
    let lock = store_mutex(store_git_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let raw = if let Some(parent) = parent_sha.filter(|s| !s.trim().is_empty()) {
        run_internal_git_raw(
            store_git_dir,
            workspace_root,
            &[
                "diff",
                "--no-ext-diff",
                parent,
                commit_sha,
                "--",
                &clean_path,
            ],
        )?
    } else {
        run_internal_git_raw(
            store_git_dir,
            workspace_root,
            &[
                "show",
                "--no-ext-diff",
                "--format=",
                commit_sha,
                "--",
                &clean_path,
            ],
        )?
    };
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn extract_commit_patch(
    store_git_dir: &Path,
    workspace_root: &Path,
    commit_sha: &str,
    parent_sha: Option<&str>,
    file_paths: Option<&[String]>,
) -> Result<String> {
    let mut args: Vec<&str> = if let Some(parent) = parent_sha.filter(|s| !s.trim().is_empty()) {
        vec!["diff", "--no-ext-diff", "--binary", parent, commit_sha]
    } else {
        vec!["show", "--no-ext-diff", "--binary", "--format=", commit_sha]
    };
    if let Some(paths) = file_paths {
        if !paths.is_empty() {
            args.push("--");
            for p in paths {
                args.push(p.as_str());
            }
        }
    }
    let raw = run_internal_git_raw(store_git_dir, workspace_root, &args)?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn list_commit_files(
    store_git_dir: &Path,
    workspace_root: &Path,
    commit_sha: &str,
    parent_sha: Option<&str>,
) -> Result<Vec<String>> {
    let raw = if let Some(parent) = parent_sha.filter(|s| !s.trim().is_empty()) {
        run_internal_git(
            store_git_dir,
            workspace_root,
            &["diff", "--name-only", parent, commit_sha],
        )?
    } else {
        run_internal_git(
            store_git_dir,
            workspace_root,
            &[
                "diff-tree",
                "--no-commit-id",
                "--name-only",
                "-r",
                commit_sha,
            ],
        )?
    };
    Ok(raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToString::to_string)
        .collect())
}

fn find_later_commits_touching_file(
    store_git_dir: &Path,
    workspace_root: &Path,
    commit_sha: &str,
    file_path: &str,
) -> Vec<String> {
    let range = format!("{commit_sha}..HEAD");
    match run_internal_git(
        store_git_dir,
        workspace_root,
        &["log", "--format=%H", &range, "--", file_path],
    ) {
        Ok(out) => out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToString::to_string)
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Cleanly reverse-applies one or more checkpoint commits (or individual files within them)
/// against `workspace_root` using Symphony's isolated internal Git store.
///
/// Never touches any external `.git` directory. All paths are strictly confined to `workspace_root`.
/// If any hunk overlaps a later edit, zero files are modified and [`GitUndoOutcome::Conflict`]
/// is returned with the conflicting commit SHAs.
pub fn undo_checkpoint_commits(
    store_git_dir: &Path,
    workspace_root: &Path,
    targets: &[UndoTargetCommit],
    commit_message: &str,
) -> Result<GitUndoOutcome> {
    if targets.is_empty() {
        return Err(SymphonyError::Validation(
            "no checkpoint commits provided to undo".into(),
        ));
    }

    let lock = store_mutex(store_git_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    if !store_git_dir.join("HEAD").exists() {
        return Err(SymphonyError::Validation(
            "internal checkpoint store not initialized for this workspace".into(),
        ));
    }

    let mut prepared: Vec<(&UndoTargetCommit, Vec<String>, String)> = Vec::new();
    let mut all_target_files: BTreeSet<String> = BTreeSet::new();

    for target in targets {
        let raw_files = match &target.file_paths {
            Some(list) if !list.is_empty() => list.clone(),
            _ => list_commit_files(
                store_git_dir,
                workspace_root,
                &target.commit_sha,
                target.parent_sha.as_deref(),
            )?,
        };
        let mut confined_files = Vec::with_capacity(raw_files.len());
        for f in &raw_files {
            confined_files.push(validate_confined_checkpoint_path(workspace_root, f)?);
        }
        let patch = extract_commit_patch(
            store_git_dir,
            workspace_root,
            &target.commit_sha,
            target.parent_sha.as_deref(),
            Some(confined_files.as_slice()),
        )?;
        if patch.trim().is_empty() {
            continue;
        }
        for f in &confined_files {
            all_target_files.insert(f.clone());
        }
        prepared.push((target, confined_files, patch));
    }

    if prepared.is_empty() {
        return Err(SymphonyError::Validation(
            "selected checkpoint contains no diffable changes to undo".into(),
        ));
    }

    // Snapshot pre-undo bytes of all target files in memory so multi-target undo is 100% atomic.
    let mut pre_undo_bytes: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    for f in &all_target_files {
        let full = resolve_confined_relative_path(workspace_root, f)?;
        let bytes = if full.exists() {
            Some(std::fs::read(&full)?)
        } else {
            None
        };
        pre_undo_bytes.insert(f.clone(), bytes);
    }

    let mut applied_files: BTreeSet<String> = BTreeSet::new();

    for (target, files, patch) in &prepared {
        if let Err(err_detail) = run_internal_git_apply(
            store_git_dir,
            workspace_root,
            &["apply", "--reverse", "--check"],
            patch,
        ) {
            restore_files_from_memory(workspace_root, &applied_files, &pre_undo_bytes);

            let mut conflicts = Vec::new();
            for file in files {
                let single_patch = extract_commit_patch(
                    store_git_dir,
                    workspace_root,
                    &target.commit_sha,
                    target.parent_sha.as_deref(),
                    Some(std::slice::from_ref(file)),
                )
                .unwrap_or_default();
                let file_failed = single_patch.trim().is_empty()
                    || run_internal_git_apply(
                        store_git_dir,
                        workspace_root,
                        &["apply", "--reverse", "--check"],
                        &single_patch,
                    )
                    .is_err();
                if file_failed {
                    let later = find_later_commits_touching_file(
                        store_git_dir,
                        workspace_root,
                        &target.commit_sha,
                        file,
                    );
                    let sha = later
                        .first()
                        .cloned()
                        .unwrap_or_else(|| target.commit_sha.clone());
                    conflicts.push(GitUndoConflict {
                        file_path: file.clone(),
                        conflicting_commit_sha: sha,
                    });
                }
            }

            return Ok(GitUndoOutcome::Conflict {
                conflicts,
                detail: err_detail,
            });
        }

        if let Err(err_detail) = run_internal_git_apply(
            store_git_dir,
            workspace_root,
            &["apply", "--reverse"],
            patch,
        ) {
            restore_files_from_memory(workspace_root, &applied_files, &pre_undo_bytes);
            return Err(SymphonyError::Exec(format!(
                "failed applying reverse patch: {err_detail}"
            )));
        }
        for f in files {
            applied_files.insert(f.clone());
        }
    }

    // Record the revert in Symphony's isolated internal store (never touching external `.git`).
    let reverted_files: Vec<String> = applied_files.into_iter().collect();
    let _ = run_internal_git(store_git_dir, workspace_root, &["reset", "--quiet", "HEAD"]);
    for chunk in reverted_files.chunks(GIT_ADD_CHUNK_SIZE) {
        let mut add_args: Vec<&str> = Vec::with_capacity(chunk.len() + 4);
        add_args.push("add");
        add_args.push("-f");
        add_args.push("--all");
        add_args.push("--");
        for f in chunk {
            add_args.push(f.as_str());
        }
        run_internal_git(store_git_dir, workspace_root, &add_args)?;
    }
    run_internal_git(
        store_git_dir,
        workspace_root,
        &[
            "commit",
            "--no-verify",
            "--allow-empty",
            "-m",
            commit_message,
        ],
    )?;

    let revert_commit_sha =
        run_internal_git(store_git_dir, workspace_root, &["rev-parse", "HEAD"])?;
    Ok(GitUndoOutcome::Reverted {
        revert_commit_sha,
        reverted_files,
    })
}

/// Creates a hidden, agent-private scratch snapshot in Symphony's isolated internal Git store
/// under `refs/symphony/scratch/<scope>/<name>` using a temporary index file.
///
/// Never advances `HEAD`, never mutates the main index, never writes to SQLite `change_checkpoints`,
/// and never touches any external `.git` directory.
pub fn create_scratch_snapshot(
    store_git_dir: &Path,
    workspace_root: &Path,
    scope: &str,
    name: Option<&str>,
) -> Result<ScratchSnapshotInfo> {
    let clean_name = sanitize_scratch_name(name)?;
    let lock = store_mutex(store_git_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    ensure_internal_checkpoint_repo_locked(store_git_dir, workspace_root)?;

    let canon_root = workspace_root.canonicalize()?;

    // Ensure `HEAD` exists so scratch commits always have a clean parent.
    let head_sha = match run_internal_git(
        store_git_dir,
        &canon_root,
        &["rev-parse", "--verify", "HEAD"],
    ) {
        Ok(sha) => sha,
        Err(_) => {
            let mut baseline_files = Vec::new();
            collect_bounded_baseline_files(&canon_root, &canon_root, &mut baseline_files)?;
            for chunk in baseline_files.chunks(GIT_ADD_CHUNK_SIZE) {
                let mut add_args: Vec<&str> = Vec::with_capacity(chunk.len() + 3);
                add_args.push("add");
                add_args.push("-f");
                add_args.push("--");
                for p in chunk {
                    add_args.push(p.as_str());
                }
                run_internal_git(store_git_dir, &canon_root, &add_args)?;
            }
            run_internal_git(
                store_git_dir,
                &canon_root,
                &[
                    "commit",
                    "--no-verify",
                    "--allow-empty",
                    "-m",
                    "[symphony] baseline",
                ],
            )?;
            run_internal_git(store_git_dir, &canon_root, &["rev-parse", "HEAD"])?
        }
    };

    let tmp_index =
        TempIndexGuard(store_git_dir.join(format!("scratch-index-{}.tmp", Uuid::now_v7())));
    run_internal_git_with_index(
        store_git_dir,
        &canon_root,
        Some(&tmp_index.0),
        &["read-tree", &head_sha],
    )?;
    run_internal_git_with_index(
        store_git_dir,
        &canon_root,
        Some(&tmp_index.0),
        &["add", "-u", "--", "."],
    )?;

    let mut bounded_files = Vec::new();
    collect_bounded_baseline_files(&canon_root, &canon_root, &mut bounded_files)?;
    for chunk in bounded_files.chunks(GIT_ADD_CHUNK_SIZE) {
        let mut add_args: Vec<&str> = Vec::with_capacity(chunk.len() + 3);
        add_args.push("add");
        add_args.push("-f");
        add_args.push("--");
        for p in chunk {
            add_args.push(p.as_str());
        }
        run_internal_git_with_index(store_git_dir, &canon_root, Some(&tmp_index.0), &add_args)?;
    }

    let tree_sha = run_internal_git_with_index(
        store_git_dir,
        &canon_root,
        Some(&tmp_index.0),
        &["write-tree"],
    )?;
    let msg = format!("[symphony] scratch: {clean_name}");
    let commit_sha = run_internal_git(
        store_git_dir,
        &canon_root,
        &["commit-tree", &tree_sha, "-p", &head_sha, "-m", &msg],
    )?;

    let ref_name = format!("{}{clean_name}", scratch_ref_prefix(scope));
    run_internal_git(
        store_git_dir,
        &canon_root,
        &["update-ref", &ref_name, &commit_sha],
    )?;

    Ok(ScratchSnapshotInfo {
        name: clean_name,
        ref_name,
        commit_sha,
    })
}

/// Computes a unified diff (for a single confined `path`) or a `--stat` summary (when `path` is
/// omitted) of the current workspace against the turn baseline (`HEAD`) or a named hidden scratch
/// snapshot in Symphony's isolated internal Git store.
pub fn diff_against_internal_ref(
    store_git_dir: &Path,
    workspace_root: &Path,
    scope: &str,
    snapshot: Option<&str>,
    path: Option<&str>,
) -> Result<String> {
    let lock = store_mutex(store_git_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    if !store_git_dir.join("HEAD").exists() {
        return Err(SymphonyError::Validation(
            "no workspace baseline exists yet for diffing".into(),
        ));
    }

    let canon_root = workspace_root.canonicalize()?;
    if run_internal_git(
        store_git_dir,
        &canon_root,
        &["rev-parse", "--verify", "HEAD"],
    )
    .is_err()
    {
        return Err(SymphonyError::Validation(
            "no workspace baseline exists yet for diffing".into(),
        ));
    }

    let (target_ref, label) =
        resolve_internal_target_ref_locked(store_git_dir, &canon_root, scope, snapshot)?;

    let tmp_index =
        TempIndexGuard(store_git_dir.join(format!("diff-index-{}.tmp", Uuid::now_v7())));
    run_internal_git_with_index(
        store_git_dir,
        &canon_root,
        Some(&tmp_index.0),
        &["read-tree", &target_ref],
    )?;

    if let Some(raw_path) = path.map(str::trim).filter(|s| !s.is_empty()) {
        let clean_path = validate_confined_checkpoint_path(&canon_root, raw_path)?;
        let full = resolve_confined_relative_path(&canon_root, &clean_path)?;
        if full.is_file() {
            let meta = std::fs::metadata(&full)?;
            if meta.len() > MAX_BASELINE_FILE_BYTES {
                return Err(SymphonyError::Validation(format!(
                    "file '{clean_path}' exceeds diff size limit ({MAX_BASELINE_FILE_BYTES} bytes)"
                )));
            }
            run_internal_git_with_index(
                store_git_dir,
                &canon_root,
                Some(&tmp_index.0),
                &["add", "-f", "--", &clean_path],
            )?;
        } else {
            let _ = run_internal_git_with_index(
                store_git_dir,
                &canon_root,
                Some(&tmp_index.0),
                &["rm", "--cached", "--ignore-unmatch", "--", &clean_path],
            );
        }

        let raw = run_internal_git_raw_with_index(
            store_git_dir,
            &canon_root,
            Some(&tmp_index.0),
            &[
                "diff",
                "--cached",
                "--no-ext-diff",
                &target_ref,
                "--",
                &clean_path,
            ],
        )?;
        let diff_text = String::from_utf8_lossy(&raw).into_owned();
        if diff_text.trim().is_empty() {
            Ok(format!("No changes in `{clean_path}` relative to {label}."))
        } else {
            Ok(diff_text)
        }
    } else {
        run_internal_git_with_index(
            store_git_dir,
            &canon_root,
            Some(&tmp_index.0),
            &["add", "-u", "--", "."],
        )?;
        let mut bounded_files = Vec::new();
        collect_bounded_baseline_files(&canon_root, &canon_root, &mut bounded_files)?;
        for chunk in bounded_files.chunks(GIT_ADD_CHUNK_SIZE) {
            let mut add_args: Vec<&str> = Vec::with_capacity(chunk.len() + 3);
            add_args.push("add");
            add_args.push("-f");
            add_args.push("--");
            for p in chunk {
                add_args.push(p.as_str());
            }
            run_internal_git_with_index(store_git_dir, &canon_root, Some(&tmp_index.0), &add_args)?;
        }
        let raw = run_internal_git_raw_with_index(
            store_git_dir,
            &canon_root,
            Some(&tmp_index.0),
            &["diff", "--cached", "--stat", "--no-ext-diff", &target_ref],
        )?;
        let stat_text = String::from_utf8_lossy(&raw).trim().to_string();
        if stat_text.is_empty() {
            Ok(format!("No workspace changes relative to {label}."))
        } else {
            Ok(format!("Changes relative to {label}:\n{stat_text}"))
        }
    }
}

/// Reverts a single confined workspace file back to its exact state in the turn baseline (`HEAD`)
/// or a named hidden scratch snapshot in Symphony's isolated internal Git store.
///
/// If the file existed in the target ref, its exact bytes are restored; if the file did not exist
/// in the target ref (i.e. it was newly created after that point), the regular file is removed.
pub fn revert_file_from_internal_ref(
    store_git_dir: &Path,
    workspace_root: &Path,
    scope: &str,
    snapshot: Option<&str>,
    path: &str,
) -> Result<RevertFileOutcome> {
    let lock = store_mutex(store_git_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let canon_root = workspace_root.canonicalize()?;
    let clean_path = validate_confined_checkpoint_path(&canon_root, path)?;

    if !store_git_dir.join("HEAD").exists()
        || run_internal_git(
            store_git_dir,
            &canon_root,
            &["rev-parse", "--verify", "HEAD"],
        )
        .is_err()
    {
        return Err(SymphonyError::Validation(
            "no workspace baseline exists yet to revert from".into(),
        ));
    }

    let (target_ref, label) =
        resolve_internal_target_ref_locked(store_git_dir, &canon_root, scope, snapshot)?;

    let ls_tree = run_internal_git(
        store_git_dir,
        &canon_root,
        &["ls-tree", &target_ref, "--", &clean_path],
    )?;

    let full = resolve_confined_relative_path(&canon_root, &clean_path)?;
    if let Some(entry_line) = ls_tree.lines().find(|l| !l.trim().is_empty()) {
        // Entry format: `<mode> <type> <sha>\t<path>`
        let entry_type = entry_line.split_whitespace().nth(1).unwrap_or("");
        if entry_type != "blob" {
            return Err(SymphonyError::Validation(format!(
                "cannot revert '{clean_path}': target is a {entry_type}, not a regular file"
            )));
        }
        let spec = format!("{target_ref}:{clean_path}");
        let bytes = run_internal_git_raw(store_git_dir, &canon_root, &["show", &spec])?;
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let byte_len = bytes.len();
        std::fs::write(&full, &bytes)?;
        Ok(RevertFileOutcome::Restored {
            path: clean_path,
            bytes: byte_len,
            from_label: label,
        })
    } else if !full.exists() {
        Ok(RevertFileOutcome::Unchanged {
            path: clean_path,
            from_label: label,
        })
    } else if full.is_file() {
        std::fs::remove_file(&full)?;
        Ok(RevertFileOutcome::RemovedCreatedFile {
            path: clean_path,
            from_label: label,
        })
    } else {
        Err(SymphonyError::Validation(format!(
            "cannot revert '{clean_path}': path is not a regular file"
        )))
    }
}

/// Removes all hidden scratch snapshots under `refs/symphony/scratch/<scope>/` (or all scopes when
/// `scope` is `None`). Never touches `HEAD` or user-visible checkpoints.
pub fn prune_scratch_snapshots(
    store_git_dir: &Path,
    workspace_root: &Path,
    scope: Option<&str>,
) -> Result<usize> {
    let lock = store_mutex(store_git_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    if !store_git_dir.join("HEAD").exists() || !workspace_root.exists() {
        return Ok(0);
    }

    let prefix = match scope {
        Some(s) => scratch_ref_prefix(s),
        None => "refs/symphony/scratch/".to_string(),
    };
    let Ok(out) = run_internal_git(
        store_git_dir,
        workspace_root,
        &["for-each-ref", "--format=%(refname)", &prefix],
    ) else {
        return Ok(0);
    };

    let mut pruned = 0usize;
    for ref_name in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if run_internal_git(
            store_git_dir,
            workspace_root,
            &["update-ref", "-d", ref_name],
        )
        .is_ok()
        {
            pruned += 1;
        }
    }
    Ok(pruned)
}

fn restore_files_from_memory(
    workspace_root: &Path,
    applied_files: &BTreeSet<String>,
    pre_undo_bytes: &BTreeMap<String, Option<Vec<u8>>>,
) {
    for f in applied_files {
        let Ok(full) = resolve_confined_relative_path(workspace_root, f) else {
            continue;
        };
        match pre_undo_bytes.get(f) {
            Some(Some(bytes)) => {
                if let Some(parent) = full.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&full, bytes);
            }
            Some(None) => {
                let _ = std::fs::remove_file(&full);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn run_test_external_git(cwd: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", NULL_DEVICE)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "external git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn isolated_store_never_touches_external_git_and_handles_selective_undo_and_conflicts() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("symphony-data");
        let ext_repo = tmp.path().join("external-repo");
        let workspace = ext_repo.join("playground");
        std::fs::create_dir_all(workspace.join("games")).unwrap();

        // Initialize an external user Git repo with a subdirectory workspace and a `.gitignore`.
        run_test_external_git(&ext_repo, &["init", "-b", "main"]);
        run_test_external_git(&ext_repo, &["config", "user.name", "User"]);
        run_test_external_git(&ext_repo, &["config", "user.email", "user@example.com"]);
        std::fs::write(workspace.join(".gitignore"), "ignored.local\n").unwrap();
        std::fs::write(
            workspace.join("games/auth.rs"),
            "fn check() -> bool {\n    false\n}\n",
        )
        .unwrap();
        run_test_external_git(&ext_repo, &["add", "."]);
        run_test_external_git(&ext_repo, &["commit", "-m", "user initial commit"]);

        let ext_head_before = run_test_external_git(&ext_repo, &["rev-parse", "HEAD"]);
        let ext_branches_before = run_test_external_git(&ext_repo, &["branch", "--list"]);

        let ws_id = Uuid::now_v7();
        let store_dir = checkpoint_store_dir(&data_dir, ws_id);

        // Turn 1 baseline
        sync_turn_baseline(&store_dir, &workspace).unwrap();

        // Subagent 1 edits games/auth.rs, creates pairing.rs, and creates a gitignored file.
        std::fs::write(
            workspace.join("games/auth.rs"),
            "fn check() -> bool {\n    true // subagent 1\n}\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("pairing.rs"),
            "pub fn pin_ok(p: &str) -> bool { p.len() == 6 }\n",
        )
        .unwrap();
        std::fs::write(workspace.join("ignored.local"), "secret=1\n").unwrap();

        let dirty = list_dirty_internal_files(&store_dir, &workspace);
        assert!(dirty.contains(&"games/auth.rs".to_string()));
        assert!(dirty.contains(&"pairing.rs".to_string()));

        let cp1_id = Uuid::now_v7();
        let cp1 = create_checkpoint_commit(
            &store_dir,
            &workspace,
            &CreateCheckpointCommitRequest {
                checkpoint_id: cp1_id,
                goal_id: Uuid::now_v7(),
                run_id: None,
                agent_role: "subagent".into(),
                agent_label: "Subagent · Auth".into(),
                summary: "Update auth, pairing, and gitignored file".into(),
                modified_files: vec![
                    "games/auth.rs".into(),
                    "pairing.rs".into(),
                    "ignored.local".into(),
                    "ephemeral-deleted.tmp".into(),
                ],
            },
        )
        .unwrap()
        .expect("cp1 should commit in isolated store");
        // All 3 real files (including gitignored `ignored.local`) were staged and committed!
        assert_eq!(cp1.files.len(), 3);

        // Later agent modifies overlapping line in games/auth.rs
        std::fs::write(
            workspace.join("games/auth.rs"),
            "fn check() -> bool {\n    true // later main agent\n}\n",
        )
        .unwrap();
        let cp2_id = Uuid::now_v7();
        let cp2 = create_checkpoint_commit(
            &store_dir,
            &workspace,
            &CreateCheckpointCommitRequest {
                checkpoint_id: cp2_id,
                goal_id: Uuid::now_v7(),
                run_id: None,
                agent_role: "conductor".into(),
                agent_label: "Main Agent".into(),
                summary: "Refine auth".into(),
                modified_files: vec!["games/auth.rs".into()],
            },
        )
        .unwrap()
        .expect("cp2 should commit in isolated store");

        // Verify external user Git repo is 100% UNTOUCHED (same HEAD, same branches, no .symphony dir).
        assert_eq!(
            run_test_external_git(&ext_repo, &["rev-parse", "HEAD"]),
            ext_head_before
        );
        assert_eq!(
            run_test_external_git(&ext_repo, &["branch", "--list"]),
            ext_branches_before
        );
        assert!(!workspace.join(".symphony").exists());

        // 1. Undoing cp1 as a whole detects overlap on games/auth.rs and leaves pairing.rs intact.
        let outcome = undo_checkpoint_commits(
            &store_dir,
            &workspace,
            &[UndoTargetCommit {
                checkpoint_id: cp1_id,
                commit_sha: cp1.commit_sha.clone(),
                parent_sha: cp1.parent_sha.clone(),
                file_paths: None,
            }],
            "[symphony] Revert Subagent · Auth",
        )
        .unwrap();
        match outcome {
            GitUndoOutcome::Conflict { conflicts, .. } => {
                assert_eq!(conflicts.len(), 1);
                assert_eq!(conflicts[0].file_path, "games/auth.rs");
                assert_eq!(conflicts[0].conflicting_commit_sha, cp2.commit_sha);
            }
            other => panic!("expected Conflict, got {other:?}"),
        }
        assert!(workspace.join("pairing.rs").exists());

        // 2. Single-file undo of pairing.rs and gitignored ignored.local both succeed cleanly.
        let file_undo = undo_checkpoint_commits(
            &store_dir,
            &workspace,
            &[UndoTargetCommit {
                checkpoint_id: cp1_id,
                commit_sha: cp1.commit_sha.clone(),
                parent_sha: cp1.parent_sha.clone(),
                file_paths: Some(vec!["pairing.rs".into(), "ignored.local".into()]),
            }],
            "[symphony] Revert pairing.rs and ignored.local",
        )
        .unwrap();
        assert!(matches!(file_undo, GitUndoOutcome::Reverted { .. }));
        assert!(!workspace.join("pairing.rs").exists());
        assert!(!workspace.join("ignored.local").exists());

        // 3. Undo cp2 first, then undo games/auth.rs from cp1 cleanly.
        let undo_cp2 = undo_checkpoint_commits(
            &store_dir,
            &workspace,
            &[UndoTargetCommit {
                checkpoint_id: cp2_id,
                commit_sha: cp2.commit_sha.clone(),
                parent_sha: cp2.parent_sha.clone(),
                file_paths: None,
            }],
            "[symphony] Revert Main Agent",
        )
        .unwrap();
        assert!(matches!(undo_cp2, GitUndoOutcome::Reverted { .. }));

        let undo_cp1_auth = undo_checkpoint_commits(
            &store_dir,
            &workspace,
            &[UndoTargetCommit {
                checkpoint_id: cp1_id,
                commit_sha: cp1.commit_sha.clone(),
                parent_sha: cp1.parent_sha.clone(),
                file_paths: Some(vec!["games/auth.rs".into()]),
            }],
            "[symphony] Revert games/auth.rs",
        )
        .unwrap();
        assert!(matches!(undo_cp1_auth, GitUndoOutcome::Reverted { .. }));
        assert_eq!(
            std::fs::read_to_string(workspace.join("games/auth.rs")).unwrap(),
            "fn check() -> bool {\n    false\n}\n"
        );

        // External Git repo is STILL 100% untouched after all undos!
        assert_eq!(
            run_test_external_git(&ext_repo, &["rev-parse", "HEAD"]),
            ext_head_before
        );
    }

    #[test]
    fn rejects_path_traversal_absolute_reserved_and_symlink_escapes() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let workspace = tmp.path().join("ws");
        let outside = tmp.path().join("outside.txt");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(&outside, "secret").unwrap();
        std::fs::write(workspace.join("ok.txt"), "v1\n").unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, workspace.join("escape_link.txt")).unwrap();

        let store_dir = checkpoint_store_dir(&data_dir, Uuid::now_v7());
        sync_turn_baseline(&store_dir, &workspace).unwrap();

        std::fs::write(workspace.join("ok.txt"), "v2\n").unwrap();
        let cp = create_checkpoint_commit(
            &store_dir,
            &workspace,
            &CreateCheckpointCommitRequest {
                checkpoint_id: Uuid::now_v7(),
                goal_id: Uuid::now_v7(),
                run_id: None,
                agent_role: "conductor".into(),
                agent_label: "Main Agent".into(),
                summary: "ok".into(),
                modified_files: vec!["ok.txt".into()],
            },
        )
        .unwrap()
        .unwrap();

        for bad in [
            "../outside.txt",
            "/etc/passwd",
            ".git/config",
            ".symphony/x",
        ] {
            assert!(
                validate_confined_checkpoint_path(&workspace, bad).is_err(),
                "expected {bad} to be rejected"
            );
            assert!(get_checkpoint_file_diff(
                &store_dir,
                &workspace,
                &cp.commit_sha,
                cp.parent_sha.as_deref(),
                bad
            )
            .is_err());
            assert!(undo_checkpoint_commits(
                &store_dir,
                &workspace,
                &[UndoTargetCommit {
                    checkpoint_id: Uuid::now_v7(),
                    commit_sha: cp.commit_sha.clone(),
                    parent_sha: cp.parent_sha.clone(),
                    file_paths: Some(vec![bad.into()]),
                }],
                "bad undo",
            )
            .is_err());
        }

        #[cfg(unix)]
        assert!(validate_confined_checkpoint_path(&workspace, "escape_link.txt").is_err());
    }

    #[test]
    fn bounded_baseline_skips_excluded_dirs_and_oversized_files() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(workspace.join(".venv/lib")).unwrap();
        std::fs::create_dir_all(workspace.join("dist")).unwrap();
        std::fs::create_dir_all(workspace.join("src")).unwrap();

        std::fs::write(workspace.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(workspace.join(".venv/lib/pkg.py"), "x = 1\n").unwrap();
        std::fs::write(workspace.join("dist/bundle.js"), "console.log(1)\n").unwrap();
        // > 10 MiB file should be skipped by baseline scan.
        let big = vec![b'a'; (MAX_BASELINE_FILE_BYTES as usize) + 1024];
        std::fs::write(workspace.join("src/huge.dat"), big).unwrap();

        let store_dir = checkpoint_store_dir(&data_dir, Uuid::now_v7());
        sync_turn_baseline(&store_dir, &workspace).unwrap();

        let tracked = run_internal_git(&store_dir, &workspace, &["ls-files"]).unwrap();
        let files: Vec<&str> = tracked.lines().collect();
        assert_eq!(files, vec!["src/main.rs"]);
    }

    #[test]
    fn concurrent_checkpoint_commits_serialize_cleanly() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();

        let store_dir = checkpoint_store_dir(&data_dir, Uuid::now_v7());
        sync_turn_baseline(&store_dir, &workspace).unwrap();

        let mut handles = Vec::new();
        for idx in 0..6 {
            let store = store_dir.clone();
            let ws = workspace.clone();
            handles.push(std::thread::spawn(move || {
                let fname = format!("file_{idx}.txt");
                std::fs::write(ws.join(&fname), format!("content {idx}\n")).unwrap();
                create_checkpoint_commit(
                    &store,
                    &ws,
                    &CreateCheckpointCommitRequest {
                        checkpoint_id: Uuid::now_v7(),
                        goal_id: Uuid::now_v7(),
                        run_id: None,
                        agent_role: "subagent".into(),
                        agent_label: format!("Subagent {idx}"),
                        summary: format!("Write {fname}"),
                        modified_files: vec![fname],
                    },
                )
            }));
        }

        for h in handles {
            let res = h.join().unwrap().expect("concurrent commit must succeed");
            assert!(res.is_some());
        }
    }

    #[test]
    fn scratch_snapshots_diff_revert_and_prune_leave_head_and_external_git_clean() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(workspace.join("src")).unwrap();

        std::fs::write(workspace.join("src/lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();
        let store_dir = checkpoint_store_dir(&data_dir, Uuid::now_v7());
        sync_turn_baseline(&store_dir, &workspace).unwrap();
        let head_before = run_internal_git(&store_dir, &workspace, &["rev-parse", "HEAD"]).unwrap();

        // Step 1 edit + new file -> save hidden snapshot "step1"
        std::fs::write(workspace.join("src/lib.rs"), "pub fn v() -> i32 { 2 }\n").unwrap();
        std::fs::write(workspace.join("src/helper.rs"), "pub fn h() {}\n").unwrap();
        let snap =
            create_scratch_snapshot(&store_dir, &workspace, "goal-1", Some("step1")).unwrap();
        assert_eq!(snap.name, "step1");
        assert_eq!(snap.ref_name, "refs/symphony/scratch/goal-1/step1");

        // HEAD must remain untouched by hidden snapshots.
        assert_eq!(
            run_internal_git(&store_dir, &workspace, &["rev-parse", "HEAD"]).unwrap(),
            head_before
        );

        // Diff against turn baseline includes both modified and newly created files.
        let stat = diff_against_internal_ref(&store_dir, &workspace, "goal-1", None, None).unwrap();
        assert!(stat.contains("src/lib.rs"), "stat: {stat}");
        assert!(stat.contains("src/helper.rs"), "stat: {stat}");

        // Step 2 experimental edit + another new file + deleting src/helper.rs
        std::fs::write(workspace.join("src/lib.rs"), "pub fn v() -> i32 { 999 }\n").unwrap();
        std::fs::write(workspace.join("src/scratch.rs"), "temp\n").unwrap();
        std::fs::remove_file(workspace.join("src/helper.rs")).unwrap();

        // Diff against "step1" shows only the Step 2 deltas.
        let lib_diff = diff_against_internal_ref(
            &store_dir,
            &workspace,
            "goal-1",
            Some("step1"),
            Some("src/lib.rs"),
        )
        .unwrap();
        assert!(
            lib_diff.contains("-pub fn v() -> i32 { 2 }"),
            "diff: {lib_diff}"
        );
        assert!(
            lib_diff.contains("+pub fn v() -> i32 { 999 }"),
            "diff: {lib_diff}"
        );

        // Revert src/lib.rs and src/helper.rs back to "step1", and remove src/scratch.rs.
        let r1 = revert_file_from_internal_ref(
            &store_dir,
            &workspace,
            "goal-1",
            Some("step1"),
            "src/lib.rs",
        )
        .unwrap();
        assert!(matches!(r1, RevertFileOutcome::Restored { .. }));
        assert_eq!(
            std::fs::read_to_string(workspace.join("src/lib.rs")).unwrap(),
            "pub fn v() -> i32 { 2 }\n"
        );

        let r2 = revert_file_from_internal_ref(
            &store_dir,
            &workspace,
            "goal-1",
            Some("step1"),
            "src/helper.rs",
        )
        .unwrap();
        assert!(matches!(r2, RevertFileOutcome::Restored { .. }));
        assert_eq!(
            std::fs::read_to_string(workspace.join("src/helper.rs")).unwrap(),
            "pub fn h() {}\n"
        );

        let r3 = revert_file_from_internal_ref(
            &store_dir,
            &workspace,
            "goal-1",
            Some("step1"),
            "src/scratch.rs",
        )
        .unwrap();
        assert!(matches!(r3, RevertFileOutcome::RemovedCreatedFile { .. }));
        assert!(!workspace.join("src/scratch.rs").exists());

        // Reverting src/helper.rs all the way to baseline removes it (since it didn't exist at baseline).
        let r4 =
            revert_file_from_internal_ref(&store_dir, &workspace, "goal-1", None, "src/helper.rs")
                .unwrap();
        assert!(matches!(r4, RevertFileOutcome::RemovedCreatedFile { .. }));
        assert!(!workspace.join("src/helper.rs").exists());

        // Path confinement rejects traversal.
        assert!(revert_file_from_internal_ref(
            &store_dir,
            &workspace,
            "goal-1",
            None,
            "../escape.rs"
        )
        .is_err());

        // End-of-turn user checkpoint still diffs cleanly against the original baseline HEAD!
        let cp = create_checkpoint_commit(
            &store_dir,
            &workspace,
            &CreateCheckpointCommitRequest {
                checkpoint_id: Uuid::now_v7(),
                goal_id: Uuid::now_v7(),
                run_id: None,
                agent_role: "conductor".into(),
                agent_label: "Main Agent".into(),
                summary: "Step 1 change".into(),
                modified_files: vec!["src/lib.rs".into()],
            },
        )
        .unwrap()
        .expect("checkpoint should record net Step 1 diff");
        assert_eq!(cp.parent_sha.as_deref(), Some(head_before.as_str()));
        assert_eq!(cp.files.len(), 1);
        assert_eq!(cp.files[0].file_path, "src/lib.rs");

        // Prune removes hidden scratch refs cleanly.
        let pruned = prune_scratch_snapshots(&store_dir, &workspace, Some("goal-1")).unwrap();
        assert_eq!(pruned, 1);
        assert!(
            diff_against_internal_ref(&store_dir, &workspace, "goal-1", Some("step1"), None)
                .is_err()
        );
    }
}
