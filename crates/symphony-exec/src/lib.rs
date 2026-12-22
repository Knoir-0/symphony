//! `symphony-exec` — Git worktree isolation and scoped file/shell/test tools
//! for explicitly authorized `code_exec` hosts (`PLAN.md` §4.3, §6.4, §9 Phase 4).

pub mod agent_tools;
pub mod ingest;
pub mod runner;
pub mod saf;
pub mod shell_policy;
pub mod tools;
pub mod worktree;

use std::path::{Path, PathBuf};

use symphony_core::domain::{CapabilityManifest, NodeCapability};
use symphony_core::{Result, SymphonyError};
use uuid::Uuid;

pub use agent_tools::{
    detect_default_linter_command, execute_exec_tool, ToolExecutionOutput, MAX_TOOL_OUTPUT_CHARS,
};
pub use ingest::truncate_head_tail;
pub use runner::{
    detect_default_test_command, run_sandboxed_verification, validate_verification_command,
    VerificationReport,
};
pub use saf::{
    is_saf_tree_uri, register_saf_workspace_provider, saf_workspace_provider, SafWorkspaceProvider,
    MAX_SAF_READ_BYTES,
};
pub use shell_policy::{
    evaluate_shell_command, parse_shell_command, DirectWorktreeSandbox, ParsedShellCommand,
    ParsedShellSegment, ShellSandboxBackend,
};
pub use tools::{
    apply_coder_llm_output, apply_file_changes, apply_unified_diff_patch, extract_interface_hints,
    extract_unified_diff_block, parse_coder_file_changes, read_confined_files,
    resolve_confined_relative_path, snapshot_workspace_files, ApplyChangesResult, FileChangeSpec,
    WorkspaceFileContent, WorkspaceFileSummary, WorkspaceSnapshot,
};
pub use worktree::{
    capture_worktree_diff, commit_worktree_checkpoint, discard_goal_worktree,
    ensure_symphony_git_exclude, goal_branch_name, inspect_git_repository, merge_goal_worktree,
    provision_goal_worktree, DiscardWorktreeResult, GitRepoMetadata, MergeWorktreeResult,
    WorktreeDiffSummary, WorktreeProvisionResult,
};

/// Computes the isolated git worktree directory path for an autonomous goal (`PLAN.md` §6.4).
pub fn goal_worktree_path(workspace_root: impl AsRef<Path>, goal_id: Uuid) -> PathBuf {
    workspace_root
        .as_ref()
        .join(".symphony")
        .join("worktrees")
        .join(format!("goal-{goal_id}"))
}

/// Ensures the target host explicitly advertises the opt-in `code_exec` capability
/// and that `requested_path` stays strictly inside `workspace_root`.
pub fn authorize_workspace_access(
    host_manifest: &CapabilityManifest,
    workspace_root: &Path,
    requested_path: &Path,
) -> Result<PathBuf> {
    if !host_manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "node {} does not have opt-in code_exec authorization",
            host_manifest.node_id
        )));
    }
    let canon_root = workspace_root.canonicalize()?;
    let canon_req = requested_path.canonicalize()?;
    if !canon_req.starts_with(&canon_root) {
        return Err(SymphonyError::Validation(
            "requested tool path escapes registered workspace root".into(),
        ));
    }
    Ok(canon_req)
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Duration;

    use chrono::Utc;
    use symphony_core::domain::{
        ComputeTelemetry, CpuArch, NodeId, NodeLifecycleState, OsFamily, PowerTelemetry,
        RegisteredWorkspace, ThermalStatus,
    };

    use super::*;

    fn test_manifest(with_code_exec: bool) -> CapabilityManifest {
        let mut caps = vec![NodeCapability::Inference];
        if with_code_exec {
            caps.push(NodeCapability::CodeExec);
        }
        CapabilityManifest {
            node_id: NodeId::new("node_dev_host").unwrap(),
            display_name: "Dev Host".into(),
            os: OsFamily::Macos,
            arch: CpuArch::Arm64,
            state: NodeLifecycleState::IdleEligible,
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: None,
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
            compute: ComputeTelemetry {
                share_enabled: true,
                loaded_model: None,
                param_billions: 32,
                context_length: 32_768,
                bench_tok_per_sec: 28.0,
                free_mem_mb: 24_000,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: caps,
        }
    }

    fn init_temp_git_repo(dir: &Path) -> RegisteredWorkspace {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/math.py"),
            "def add(a: int, b: int) -> int:\n    return a + b\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("test_math.py"),
            "import unittest\nfrom src.math import add\n\nclass MathTest(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n\nif __name__ == '__main__':\n    unittest.main()\n",
        )
        .unwrap();

        let run = |args: &[&str]| {
            let st = Command::new("git")
                .current_dir(dir)
                .args(args)
                .status()
                .unwrap();
            assert!(st.success(), "git {:?} failed", args);
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.name", "Test User"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["add", "."]);
        run(&["commit", "-m", "Initial commit"]);

        let meta = inspect_git_repository(dir).unwrap();
        RegisteredWorkspace {
            id: Uuid::now_v7(),
            name: meta.repo_name,
            root_path: meta.root_path,
            default_branch: meta.default_branch,
            test_command: Some("python3 -m unittest -v".into()),
            owner_node_id: Some(NodeId::new("node_dev_host").unwrap()),
            owner_display_name: Some("Dev Host".into()),
            owner_platform: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn rejects_unauthorized_hosts_and_workspace_escapes() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("repo");
        let outside = tmp.path().join("secret.txt");
        std::fs::create_dir_all(&ws).unwrap();
        let inside = ws.join("README.md");
        std::fs::write(&inside, "ok").unwrap();
        std::fs::write(&outside, "nope").unwrap();

        let unauthorized = test_manifest(false);
        assert!(authorize_workspace_access(&unauthorized, &ws, &inside).is_err());

        let authorized = test_manifest(true);
        assert!(authorize_workspace_access(&authorized, &ws, &inside).is_ok());
        assert!(authorize_workspace_access(&authorized, &ws, &outside).is_err());
        assert!(resolve_confined_relative_path(&ws, "../secret.txt").is_err());
        assert!(resolve_confined_relative_path(&ws, ".git/config").is_err());
        assert!(resolve_confined_relative_path(&ws, "/etc/passwd").is_err());
    }

    #[tokio::test]
    async fn full_isolated_worktree_edit_test_diff_and_merge_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_dir = tmp.path().join("sample-service");
        let ws = init_temp_git_repo(&repo_dir);
        let manifest = test_manifest(true);

        // 1. Snapshot workspace files & interface hints
        let snap = snapshot_workspace_files(&manifest, Path::new(&ws.root_path), 50, 2048).unwrap();
        assert_eq!(snap.total_tracked_files, 2);
        assert!(snap
            .files
            .iter()
            .any(|f| f.path == "src/math.py"
                && f.interface_hints.iter().any(|h| h.contains("def add"))));

        // 2. Provision isolated git worktree for goal A
        let goal_id = Uuid::now_v7();
        let provisioned = provision_goal_worktree(&manifest, &ws, goal_id).unwrap();
        let wt_path = PathBuf::from(&provisioned.worktree_path);
        assert!(wt_path.is_dir());

        // Verify `.symphony/` does NOT dirty `git status` in the main workspace!
        let main_porcelain = worktree::run_git_sync(&repo_dir, &["status", "--porcelain"]).unwrap();
        assert!(
            main_porcelain.trim().is_empty(),
            "main repo git status must stay clean: {main_porcelain}"
        );

        // 3. Apply multi-file Coder LLM output (`<file path="...">`) inside worktree
        let coder_output = r#"
Here are the updated multi-file changes:

<file path="src/math.py">
def add(a: int, b: int) -> int:
    return a + b

def multiply(a: int, b: int) -> int:
    return a * b
</file>

<file path="test_math.py">
import unittest
from src.math import add, multiply

class MathTest(unittest.TestCase):
    def test_add(self):
        self.assertEqual(add(2, 3), 5)

    def test_multiply(self):
        self.assertEqual(multiply(4, 6), 24)

if __name__ == '__main__':
    unittest.main()
</file>
"#;
        let applied = apply_coder_llm_output(&manifest, &wt_path, coder_output).unwrap();
        assert_eq!(applied.modified_files.len(), 2);

        // Main branch in `repo_dir` must STILL not contain `multiply` before approval!
        let main_math = std::fs::read_to_string(repo_dir.join("src/math.py")).unwrap();
        assert!(!main_math.contains("multiply"));

        // 4. Run sandboxed verification tests inside isolated worktree
        let report = run_sandboxed_verification(
            &manifest,
            Path::new(&ws.root_path),
            &wt_path,
            ws.test_command.as_deref(),
            Duration::from_secs(15),
        )
        .await
        .unwrap();
        assert!(
            report.passed,
            "tests failed: {} {}",
            report.stdout, report.stderr
        );

        // 5. Capture unified diff & commit worktree checkpoint
        let diff = capture_worktree_diff(&wt_path, &ws.default_branch).unwrap();
        assert_eq!(diff.changed_files.len(), 2);
        assert!(diff.unified_diff.contains("+def multiply"));
        assert!(diff.insertions >= 5);

        let checkpoint =
            commit_worktree_checkpoint(&wt_path, "Implement multiply and tests").unwrap();
        assert!(checkpoint.is_some());

        // 6. Approve & Merge worktree into `main`
        let merged = merge_goal_worktree(&manifest, &ws, goal_id, "Add multiply helper").unwrap();
        assert!(merged.worktree_removed);
        assert!(!wt_path.exists());

        // Now `main` in `repo_dir` has the merged code!
        let main_math_after = std::fs::read_to_string(repo_dir.join("src/math.py")).unwrap();
        assert!(main_math_after.contains("def multiply"));

        // 7. Also verify Discard Worktree on a second goal leaves `main` untouched
        let goal_discard = Uuid::now_v7();
        let prov2 = provision_goal_worktree(&manifest, &ws, goal_discard).unwrap();
        let wt2 = PathBuf::from(&prov2.worktree_path);
        apply_file_changes(
            &manifest,
            &wt2,
            &[FileChangeSpec::Write {
                path: "src/bad.py".into(),
                content: "raise RuntimeError('discard me')\n".into(),
            }],
        )
        .unwrap();
        let discarded = discard_goal_worktree(&manifest, &ws, goal_discard).unwrap();
        assert!(discarded.worktree_removed);
        assert!(!repo_dir.join("src/bad.py").exists());
    }

    #[test]
    fn detects_tier1_language_test_and_linter_commands() {
        // Gradle with wrapper
        let gradle = tempfile::tempdir().unwrap();
        std::fs::write(gradle.path().join("build.gradle.kts"), "").unwrap();
        std::fs::write(gradle.path().join("gradlew"), "#!/bin/sh\n").unwrap();
        assert_eq!(
            detect_default_test_command(gradle.path()).as_deref(),
            Some("./gradlew test")
        );
        assert_eq!(
            detect_default_linter_command(gradle.path()).as_deref(),
            Some("./gradlew check")
        );

        // Maven without wrapper
        let maven = tempfile::tempdir().unwrap();
        std::fs::write(maven.path().join("pom.xml"), "<project/>").unwrap();
        assert_eq!(
            detect_default_test_command(maven.path()).as_deref(),
            Some("mvn test")
        );
        assert_eq!(
            detect_default_linter_command(maven.path()).as_deref(),
            Some("mvn test-compile")
        );

        // SwiftPM
        let swift = tempfile::tempdir().unwrap();
        std::fs::write(
            swift.path().join("Package.swift"),
            "// swift-tools-version: 5.9\n",
        )
        .unwrap();
        assert_eq!(
            detect_default_test_command(swift.path()).as_deref(),
            Some("swift test")
        );
        assert_eq!(
            detect_default_linter_command(swift.path()).as_deref(),
            Some("swift build")
        );

        // .NET
        let dotnet = tempfile::tempdir().unwrap();
        std::fs::write(dotnet.path().join("Demo.csproj"), "<Project/>").unwrap();
        assert_eq!(
            detect_default_test_command(dotnet.path()).as_deref(),
            Some("dotnet test")
        );
        assert_eq!(
            detect_default_linter_command(dotnet.path()).as_deref(),
            Some("dotnet build --nologo")
        );

        // CMake
        let cmake = tempfile::tempdir().unwrap();
        std::fs::write(cmake.path().join("CMakeLists.txt"), "project(demo)\n").unwrap();
        assert_eq!(
            detect_default_test_command(cmake.path()).as_deref(),
            Some("cmake -B build && cmake --build build && ctest --test-dir build --output-on-failure")
        );
        std::fs::create_dir_all(cmake.path().join("build")).unwrap();
        assert_eq!(
            detect_default_test_command(cmake.path()).as_deref(),
            Some("cmake --build build && ctest --test-dir build --output-on-failure")
        );
        assert_eq!(
            detect_default_linter_command(cmake.path()).as_deref(),
            Some("cmake --build build")
        );
    }

    #[test]
    fn extracts_tier1_language_symbols_and_skips_build_artifacts() {
        // Kotlin / Java
        let kotlin = r#"
package com.example.app
data class User(val id: Long)
sealed class LoadState
object Registry
public suspend fun fetchUser(id: Long): User {
    val count = 1
}
"#;
        let kt_hints = extract_interface_hints(kotlin, 10);
        assert!(kt_hints.iter().any(|h| h.contains("data class User")));
        assert!(kt_hints
            .iter()
            .any(|h| h.contains("sealed class LoadState")));
        assert!(kt_hints.iter().any(|h| h.contains("object Registry")));
        assert!(kt_hints.iter().any(|h| h.contains("fetchUser")));
        assert!(!kt_hints.iter().any(|h| h.contains("val count")));

        // Swift
        let swift = r#"
public protocol CacheStore {}
public actor SessionManager {
    public func refresh(token: String) async throws {}
    init(url: URL) {}
}
extension SessionManager: Sendable {}
"#;
        let sw_hints = extract_interface_hints(swift, 10);
        assert!(sw_hints.iter().any(|h| h.contains("protocol CacheStore")));
        assert!(sw_hints.iter().any(|h| h.contains("actor SessionManager")));
        assert!(sw_hints.iter().any(|h| h.contains("func refresh")));
        assert!(sw_hints
            .iter()
            .any(|h| h.contains("extension SessionManager")));

        // C#
        let csharp = r#"
namespace Demo.Api;
public record UserDto(int Id, string Name);
public class UserService {
    public int Count = 0;
    public async Task<UserDto> GetUserAsync(int id, CancellationToken ct) {
        return new UserDto(id, "a");
    }
}
"#;
        let cs_hints = extract_interface_hints(csharp, 10);
        assert!(cs_hints.iter().any(|h| h.contains("namespace Demo.Api")));
        assert!(cs_hints.iter().any(|h| h.contains("public record UserDto")));
        assert!(cs_hints.iter().any(|h| h.contains("GetUserAsync")));
        assert!(!cs_hints.iter().any(|h| h.contains("Count = 0")));

        // C++
        let cpp = r#"
namespace engine {
template<typename T>
class RingBuffer {
    struct Slot { int value; };
};
}
"#;
        let cpp_hints = extract_interface_hints(cpp, 10);
        assert!(cpp_hints.iter().any(|h| h.contains("namespace engine")));
        assert!(cpp_hints.iter().any(|h| h.contains("template<typename T>")));
        assert!(cpp_hints.iter().any(|h| h.contains("class RingBuffer")));

        // Build artifact filtering (skips Tier 1 caches/binaries, preserves src/bin/)
        assert!(tools::should_skip_repo_path(".gradle/caches/foo.jar"));
        assert!(tools::should_skip_repo_path(".build/debug/App"));
        assert!(tools::should_skip_repo_path(
            "src/Api/obj/Debug/net8.0/Api.dll"
        ));
        assert!(tools::should_skip_repo_path(
            "src/Api/bin/Debug/net8.0/Api.pdb"
        ));
        assert!(tools::should_skip_repo_path("build/CMakeFiles/main.cpp.o"));
        assert!(tools::should_skip_repo_path("DerivedData/App/Info.plist"));
        assert!(!tools::should_skip_repo_path("src/bin/symphony.rs"));
        assert!(!tools::should_skip_repo_path("src/Main.kt"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_verification_command_kills_entire_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let manifest = test_manifest(true);

        let cmd_str = format!("sleep 30 & echo $! > {}; wait", pid_file.display());
        let handle = tokio::spawn({
            let wt = dir.path().to_path_buf();
            async move {
                run_sandboxed_verification(
                    &manifest,
                    &wt,
                    &wt,
                    Some(&cmd_str),
                    Duration::from_secs(30),
                )
                .await
            }
        });

        let mut child_pid: Option<i32> = None;
        for _ in 0..50 {
            if let Ok(raw) = std::fs::read_to_string(&pid_file) {
                if let Ok(pid) = raw.trim().parse::<i32>() {
                    child_pid = Some(pid);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let pid = child_pid.expect("expected grandchild sleep PID to be recorded");

        handle.abort();
        let _ = handle.await;

        let mut exited = false;
        for _ in 0..25 {
            // SAFETY: signal 0 checks process existence without sending a signal.
            let rc = unsafe { libc::kill(pid, 0) };
            if rc != 0 {
                exited = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            exited,
            "grandchild process {pid} should be killed when verification runner is dropped"
        );
    }
}
