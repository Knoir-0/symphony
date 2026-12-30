//! Platform hook for Android Storage Access Framework (SAF) folder workspaces.
//!
//! `symphony-exec` stays pure Rust with zero Android/JNI dependencies; `symphony-app` registers
//! the Kotlin/JNI-backed implementation at startup on `#[cfg(target_os = "android")]`.

use std::sync::{Arc, OnceLock, RwLock};

use symphony_core::Result;

/// Maximum byte size read from a single SAF document in `read_file`.
pub const MAX_SAF_READ_BYTES: usize = 512 * 1024;

/// Maximum byte size written to a single SAF document in `write_file`/`edit_file`.
pub const MAX_SAF_WRITE_BYTES: usize = 512 * 1024;

/// Workspace inspection and scoped file mutation primitives backed by Android's Storage Access
/// Framework (`DocumentsContract` / `ContentResolver`).
pub trait SafWorkspaceProvider: Send + Sync {
    fn folder_display_name(&self, tree_uri: &str) -> Option<String> {
        let _ = tree_uri;
        None
    }

    fn list_dir(&self, tree_uri: &str, rel_path: &str, max_depth: usize) -> Result<String>;

    fn find_files(&self, tree_uri: &str, pattern: &str, max_results: usize) -> Result<String>;

    fn read_file_bytes(&self, tree_uri: &str, rel_path: &str, max_bytes: usize) -> Result<Vec<u8>>;

    #[allow(clippy::too_many_arguments)]
    fn grep_search(
        &self,
        tree_uri: &str,
        query: &str,
        path_filter: Option<&str>,
        file_glob: Option<&str>,
        context_lines: usize,
        case_sensitive: bool,
        max_matches: usize,
    ) -> Result<String>;

    fn write_file_bytes(&self, tree_uri: &str, rel_path: &str, content: &[u8]) -> Result<()>;

    fn delete_file(&self, tree_uri: &str, rel_path: &str) -> Result<()>;

    fn move_file(&self, tree_uri: &str, src_rel_path: &str, dest_rel_path: &str) -> Result<()>;
}

static SAF_PROVIDER: OnceLock<RwLock<Option<Arc<dyn SafWorkspaceProvider>>>> = OnceLock::new();

fn saf_provider_cell() -> &'static RwLock<Option<Arc<dyn SafWorkspaceProvider>>> {
    SAF_PROVIDER.get_or_init(|| RwLock::new(None))
}

/// Returns `true` when `path` is an Android SAF `content://` tree URI.
pub fn is_saf_tree_uri(path: &str) -> bool {
    path.trim().starts_with("content://")
}

/// Registers the platform SAF workspace provider (called once from Android JNI initialization).
pub fn register_saf_workspace_provider(provider: Arc<dyn SafWorkspaceProvider>) {
    if let Ok(mut guard) = saf_provider_cell().write() {
        *guard = Some(provider);
    }
}

/// Returns the registered SAF workspace provider, if any.
pub fn saf_workspace_provider() -> Option<Arc<dyn SafWorkspaceProvider>> {
    saf_provider_cell()
        .read()
        .ok()
        .and_then(|guard| guard.clone())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use serde_json::json;
    use symphony_core::domain::{
        CapabilityManifest, ComputeTelemetry, CpuArch, NodeCapability, NodeId, NodeLifecycleState,
        OsFamily, PowerTelemetry, ThermalStatus,
    };
    use symphony_core::{Result, SymphonyError};

    use super::{is_saf_tree_uri, register_saf_workspace_provider, SafWorkspaceProvider};
    use crate::execute_exec_tool;

    struct MockSafProvider {
        files: Mutex<BTreeMap<String, Vec<u8>>>,
    }

    impl MockSafProvider {
        fn with_initial_files() -> Self {
            let mut map = BTreeMap::new();
            map.insert("todo.md".into(), b"# Notes\nBuy milk\n".to_vec());
            Self {
                files: Mutex::new(map),
            }
        }
    }

    impl SafWorkspaceProvider for MockSafProvider {
        fn folder_display_name(&self, _tree_uri: &str) -> Option<String> {
            Some("Notes".into())
        }

        fn list_dir(&self, _tree_uri: &str, _rel_path: &str, _max_depth: usize) -> Result<String> {
            let guard = self.files.lock().unwrap();
            let mut names: Vec<String> = guard.keys().cloned().collect();
            names.push("journal/".into());
            Ok(names.join("\n"))
        }

        fn find_files(
            &self,
            _tree_uri: &str,
            _pattern: &str,
            _max_results: usize,
        ) -> Result<String> {
            let guard = self.files.lock().unwrap();
            Ok(guard.keys().cloned().collect::<Vec<_>>().join("\n"))
        }

        fn read_file_bytes(
            &self,
            _tree_uri: &str,
            rel_path: &str,
            _max_bytes: usize,
        ) -> Result<Vec<u8>> {
            let guard = self.files.lock().unwrap();
            guard
                .get(rel_path)
                .cloned()
                .ok_or_else(|| SymphonyError::NotFound(format!("file '{rel_path}' not found")))
        }

        fn grep_search(
            &self,
            _tree_uri: &str,
            _query: &str,
            _path_filter: Option<&str>,
            _file_glob: Option<&str>,
            _context_lines: usize,
            _case_sensitive: bool,
            _max_matches: usize,
        ) -> Result<String> {
            Ok("todo.md:2: Buy milk".into())
        }

        fn write_file_bytes(&self, _tree_uri: &str, rel_path: &str, content: &[u8]) -> Result<()> {
            if rel_path.contains("..") {
                return Err(SymphonyError::Validation(
                    "path traversal ('..') is not allowed".into(),
                ));
            }
            let mut guard = self.files.lock().unwrap();
            guard.insert(rel_path.to_string(), content.to_vec());
            Ok(())
        }

        fn delete_file(&self, _tree_uri: &str, rel_path: &str) -> Result<()> {
            let mut guard = self.files.lock().unwrap();
            guard
                .remove(rel_path)
                .map(|_| ())
                .ok_or_else(|| SymphonyError::NotFound(format!("file '{rel_path}' not found")))
        }

        fn move_file(
            &self,
            _tree_uri: &str,
            src_rel_path: &str,
            dest_rel_path: &str,
        ) -> Result<()> {
            let mut guard = self.files.lock().unwrap();
            let bytes = guard.remove(src_rel_path).ok_or_else(|| {
                SymphonyError::NotFound(format!("file '{src_rel_path}' not found"))
            })?;
            guard.insert(dest_rel_path.to_string(), bytes);
            Ok(())
        }
    }

    fn android_manifest_without_code_exec() -> CapabilityManifest {
        CapabilityManifest {
            node_id: NodeId::new("node_android_saf_test").unwrap(),
            display_name: "Pixel".into(),
            os: OsFamily::Android,
            arch: CpuArch::Arm64,
            state: NodeLifecycleState::IdleEligible,
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 90,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: None,
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
            compute: ComputeTelemetry {
                share_enabled: false,
                loaded_model: None,
                param_billions: 4,
                context_length: 8_192,
                bench_tok_per_sec: 12.0,
                free_mem_mb: 6_000,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: vec![NodeCapability::Inference],
        }
    }

    #[tokio::test]
    async fn saf_tools_allow_file_mutations_without_code_exec_and_block_shell_and_git() {
        assert!(is_saf_tree_uri(
            "content://com.android.externalstorage.documents/tree/primary%3ANotes"
        ));
        assert!(!is_saf_tree_uri("/Users/dev/notes"));

        register_saf_workspace_provider(Arc::new(MockSafProvider::with_initial_files()));
        let manifest = android_manifest_without_code_exec();
        let uri = Path::new("content://com.android.externalstorage.documents/tree/primary%3ANotes");

        let list_out = execute_exec_tool(&manifest, uri, uri, "list_dir", &json!({}))
            .await
            .unwrap();
        assert!(list_out.success);
        assert!(list_out.output.contains("todo.md"));

        let read_out = execute_exec_tool(
            &manifest,
            uri,
            uri,
            "file",
            &json!({"action": "read", "path": "todo.md"}),
        )
        .await
        .unwrap();
        assert!(read_out.success);
        assert!(read_out.output.contains("1 | # Notes"));
        assert!(read_out.output.contains("2 | Buy milk"));

        // Edit existing file
        let edit_out = execute_exec_tool(
            &manifest,
            uri,
            uri,
            "file",
            &json!({"action": "edit", "path": "todo.md", "target": "Buy milk", "replacement": "Buy oat milk"}),
        )
        .await
        .unwrap();
        assert!(edit_out.success, "edit failed: {}", edit_out.output);
        assert_eq!(edit_out.modified_files, vec!["todo.md"]);

        let read_after_edit = execute_exec_tool(
            &manifest,
            uri,
            uri,
            "file",
            &json!({"action": "read", "path": "todo.md"}),
        )
        .await
        .unwrap();
        assert!(read_after_edit.output.contains("2 | Buy oat milk"));

        // Write new file
        let write_out = execute_exec_tool(
            &manifest,
            uri,
            uri,
            "file",
            &json!({"action": "write", "path": "journal/today.md", "content": "Hello SAF\n"}),
        )
        .await
        .unwrap();
        assert!(write_out.success, "write failed: {}", write_out.output);
        assert_eq!(write_out.modified_files, vec!["journal/today.md"]);

        // Move file
        let move_out = execute_exec_tool(
            &manifest,
            uri,
            uri,
            "file",
            &json!({"action": "move", "path": "journal/today.md", "dest_path": "journal/2026.md"}),
        )
        .await
        .unwrap();
        assert!(move_out.success, "move failed: {}", move_out.output);
        assert_eq!(
            move_out.modified_files,
            vec!["journal/today.md", "journal/2026.md"]
        );

        // Copy file on SAF
        let copy_out = execute_exec_tool(
            &manifest,
            uri,
            uri,
            "file",
            &json!({"action": "copy", "path": "journal/2026.md", "dest_path": "journal/2026_copy.md"}),
        )
        .await
        .unwrap();
        assert!(copy_out.success, "copy failed: {}", copy_out.output);
        assert_eq!(copy_out.modified_files, vec!["journal/2026_copy.md"]);

        // Checkpoint-backed diff/snapshot/revert return explicit errors on SAF
        let saf_revert = execute_exec_tool(
            &manifest,
            uri,
            uri,
            "file",
            &json!({"action": "revert", "path": "journal/2026.md"}),
        )
        .await
        .unwrap();
        assert!(!saf_revert.success);
        assert!(saf_revert
            .output
            .contains("desktop internal checkpoint storage"));

        // Delete file
        let del_out = execute_exec_tool(
            &manifest,
            uri,
            uri,
            "file",
            &json!({"action": "delete", "path": "journal/2026.md"}),
        )
        .await
        .unwrap();
        assert!(del_out.success, "delete failed: {}", del_out.output);
        assert_eq!(del_out.modified_files, vec!["journal/2026.md"]);

        // Shell and git remain strictly blocked
        let shell_out =
            execute_exec_tool(&manifest, uri, uri, "run_shell", &json!({"command": "ls"}))
                .await
                .unwrap();
        assert!(!shell_out.success);

        let git_out = execute_exec_tool(&manifest, uri, uri, "git", &json!({"action": "status"}))
            .await
            .unwrap();
        assert!(!git_out.success);
    }
}
