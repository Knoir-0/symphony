use super::context::build_tool_output_preview;
use super::*;
use chrono::Utc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use symphony_core::domain::{
    ComputeTelemetry, CpuArch, NodeCapability, NodeId, NodeLifecycleState, OsFamily,
    PowerTelemetry, ThermalStatus,
};
use symphony_exec::{
    execute_exec_tool, ApplyChangesResult, WorkspaceFileContent, WorkspaceSnapshot,
};
use symphony_inference::ToolCallRequest;

struct LocalTestExecPort;

impl WorkspaceExecPort for LocalTestExecPort {
    fn snapshot_files(
        &self,
        _ws: RegisteredWorkspace,
        _wt: String,
    ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
        unimplemented!()
    }
    fn read_files(
        &self,
        _ws: RegisteredWorkspace,
        _wt: String,
        _p: Vec<String>,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
        unimplemented!()
    }
    fn apply_coder_output(
        &self,
        _ws: RegisteredWorkspace,
        _wt: String,
        _o: String,
    ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
        unimplemented!()
    }
    fn execute_tool(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        tool_name: String,
        arguments: Value,
    ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
        Box::pin(async move {
            let manifest = symphony_core::domain::CapabilityManifest {
                node_id: NodeId::new("node_local_test").unwrap(),
                display_name: "Test".into(),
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
                    param_billions: 14,
                    context_length: 16_384,
                    bench_tok_per_sec: 30.0,
                    free_mem_mb: 16_000,
                    supports_vision: false,
                    supports_audio: false,
                },
                capabilities: vec![NodeCapability::Inference, NodeCapability::CodeExec],
            };
            execute_exec_tool(
                &manifest,
                std::path::Path::new(&workspace.root_path),
                std::path::Path::new(&worktree_path),
                &tool_name,
                &arguments,
            )
            .await
        })
    }
}

struct ScriptedMultiTurnLlm {
    step: AtomicUsize,
}

impl AgentLlmPort for ScriptedMultiTurnLlm {
    fn complete_turn<'a>(
        &'a self,
        _messages: Vec<AgentChatMessage>,
        _openai_tools: Vec<Value>,
    ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
        let turn = self.step.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            match turn {
                0 => Ok(ToolChatCompletionOutput {
                    content: "I will load the debugger skill and read app.py.".into(),
                    tool_calls: vec![
                        ToolCallRequest {
                            id: "c1".into(),
                            name: "load_skill".into(),
                            arguments: json!({"name": "bug-hunter-debugger"}),
                            thought_signature: None,
                        },
                        ToolCallRequest {
                            id: "c2".into(),
                            name: "read_file".into(),
                            arguments: json!({"path": "app.py"}),
                            thought_signature: None,
                        },
                    ],
                    tokens_generated: 24,
                    tok_per_sec: 40.0,
                    model_id: "mock-14b".into(),
                    ..Default::default()
                }),
                1 => Ok(ToolChatCompletionOutput {
                    content: "Found the bug! Editing app.py and saving a memory note.".into(),
                    tool_calls: vec![
                        ToolCallRequest {
                            id: "c3".into(),
                            name: "edit_file".into(),
                            arguments: json!({
                                "path": "app.py",
                                "target": "return a - b",
                                "replacement": "return a + b"
                            }),
                            thought_signature: None,
                        },
                        ToolCallRequest {
                            id: "c4".into(),
                            name: "memory".into(),
                            arguments: json!({
                                "action": "save",
                                "key": "math-module",
                                "content": "app.py contains core addition helper",
                                "scope": "workspace"
                            }),
                            thought_signature: None,
                        },
                    ],
                    tokens_generated: 30,
                    tok_per_sec: 42.0,
                    model_id: "mock-14b".into(),
                    ..Default::default()
                }),
                _ => Ok(ToolChatCompletionOutput {
                    content: "Fixed `add` in `app.py` and verified.".into(),
                    tool_calls: vec![],
                    tokens_generated: 12,
                    tok_per_sec: 45.0,
                    model_id: "mock-14b".into(),
                    ..Default::default()
                }),
            }
        })
    }
}

#[tokio::test]
async fn multi_turn_react_loop_loads_skill_reads_edits_and_persists_invocations() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("app.py"), "def add(a, b):\n    return a - b\n").unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Fix add bug", "Fix add bug in app.py", None)
        .unwrap();

    let cfg = AgentLoopConfig {
        max_turns: None,
        context_length: Some(16_384),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: true,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let llm = ScriptedMultiTurnLlm {
        step: AtomicUsize::new(0),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    let mut events = Vec::new();
    let res = run_agent_loop(
        &cfg,
        "You are Symphony Coder.",
        "Fix the bug in app.py",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| events.push(ev),
    )
    .await
    .unwrap();

    assert_eq!(res.tool_calls_executed, 4);
    assert_eq!(res.modified_files, vec!["app.py".to_string()]);
    assert!(res.final_content.contains("Fixed `add`"));

    let updated_file = std::fs::read_to_string(repo.join("app.py")).unwrap();
    assert!(updated_file.contains("return a + b"));

    let invocations = store.list_tool_invocations_for_goal(goal.id).unwrap();
    let executed: Vec<_> = invocations
        .iter()
        .filter(|i| i.tool_name != SESSION_CONTEXT_TOOL_NAME)
        .collect();
    assert_eq!(executed.len(), 4);
    assert!(executed.iter().all(|i| i.success));
    assert!(invocations
        .iter()
        .any(|i| i.tool_name == SESSION_CONTEXT_TOOL_NAME && i.success));

    let memories = store.list_workspace_memories(ws.id, Some("math")).unwrap();
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0].key, "math-module");
    let _ = Utc::now();
}

#[tokio::test]
async fn uncapped_loop_runs_past_former_12_turn_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for i in 0..15 {
        std::fs::write(repo.join(format!("f{i}.txt")), format!("content {i}")).unwrap();
    }

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Long task", "Read 15 files", None)
        .unwrap();

    struct FifteenTurnLlm {
        step: AtomicUsize,
    }

    impl AgentLlmPort for FifteenTurnLlm {
        fn complete_turn<'a>(
            &'a self,
            _messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let turn = self.step.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if turn < 15 {
                    Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: format!("c{turn}"),
                            name: "read_file".into(),
                            arguments: json!({"path": format!("f{turn}.txt")}),
                            thought_signature: None,
                        }],
                        tokens_generated: 5,
                        tok_per_sec: 50.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    })
                } else {
                    Ok(ToolChatCompletionOutput {
                        content: "Read all 15 files successfully.".into(),
                        tool_calls: vec![],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    })
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: None,
        context_length: Some(32_768),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let llm = FifteenTurnLlm {
        step: AtomicUsize::new(0),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    let res = run_agent_loop(
        &cfg,
        "You are a coder.",
        "Read 15 files",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(res.tool_calls_executed, 15);
    assert_eq!(res.turns_used, 16);
    assert!(res.final_content.contains("Read all 15 files"));
}

#[tokio::test]
async fn intra_turn_read_only_tools_execute_concurrently_and_preserve_order() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Concurrent reads", "Read 3 files", None)
        .unwrap();

    struct DelayedReadExecPort;

    impl WorkspaceExecPort for DelayedReadExecPort {
        fn snapshot_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
        ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
            unimplemented!()
        }
        fn read_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _p: Vec<String>,
        ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
            unimplemented!()
        }
        fn apply_coder_output(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _o: String,
        ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
            unimplemented!()
        }
        fn execute_tool(
            &self,
            _workspace: RegisteredWorkspace,
            _worktree_path: String,
            tool_name: String,
            arguments: Value,
        ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
            Box::pin(async move {
                let path = arguments
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                tokio::time::sleep(Duration::from_millis(120)).await;
                Ok(ToolExecutionOutput::ok(
                    tool_name,
                    format!("contents:{path}"),
                    120,
                ))
            })
        }
    }

    struct ParallelBatchLlm {
        step: AtomicUsize,
        observed_order: std::sync::Mutex<Vec<String>>,
    }

    impl AgentLlmPort for ParallelBatchLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                let s = self.step.fetch_add(1, Ordering::SeqCst);
                if s == 0 {
                    Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![
                            ToolCallRequest {
                                id: "c1".into(),
                                name: "read_file".into(),
                                arguments: json!({ "path": "a.rs" }),
                                thought_signature: None,
                            },
                            ToolCallRequest {
                                id: "c2".into(),
                                name: "read_file".into(),
                                arguments: json!({ "path": "b.rs" }),
                                thought_signature: None,
                            },
                            ToolCallRequest {
                                id: "c3".into(),
                                name: "read_file".into(),
                                arguments: json!({ "path": "c.rs" }),
                                thought_signature: None,
                            },
                        ],
                        tokens_generated: 15,
                        tok_per_sec: 40.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    })
                } else {
                    let tool_results: Vec<String> = messages
                        .iter()
                        .filter(|m| m.role == "tool")
                        .filter_map(|m| m.content.clone())
                        .collect();
                    *self.observed_order.lock().unwrap() = tool_results;
                    Ok(ToolChatCompletionOutput {
                        content: "All 3 files read concurrently.".into(),
                        tool_calls: vec![],
                        tokens_generated: 10,
                        tok_per_sec: 40.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    })
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: true,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: true,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: Some(0),
        trust_profile_override: Some(symphony_core::permissions::TrustProfile::StandardDev),
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(DelayedReadExecPort);
    let llm = ParallelBatchLlm {
        step: AtomicUsize::new(0),
        observed_order: std::sync::Mutex::new(Vec::new()),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    let started = Instant::now();
    let res = run_agent_loop(
        &cfg,
        "You are a researcher.",
        "Read a.rs, b.rs, c.rs",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(res.tool_calls_executed, 3);
    assert!(
        elapsed < Duration::from_millis(300),
        "expected 3x120ms reads to run concurrently in <300ms, took {:?}",
        elapsed
    );
    assert_eq!(
        *llm.observed_order.lock().unwrap(),
        vec!["contents:a.rs", "contents:b.rs", "contents:c.rs"]
    );
}

#[tokio::test]
async fn slow_tool_auto_backgrounds_after_grace_and_delivers_on_subsequent_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(
            Some(ws.id),
            "Async grace test",
            "Run tests and read file",
            None,
        )
        .unwrap();

    struct SlowTestExecPort;

    impl WorkspaceExecPort for SlowTestExecPort {
        fn snapshot_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
        ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
            unimplemented!()
        }
        fn read_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _p: Vec<String>,
        ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
            unimplemented!()
        }
        fn apply_coder_output(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _o: String,
        ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
            unimplemented!()
        }
        fn execute_tool(
            &self,
            _workspace: RegisteredWorkspace,
            _worktree_path: String,
            tool_name: String,
            _arguments: Value,
        ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
            Box::pin(async move {
                if tool_name == "web" {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    Ok(ToolExecutionOutput::ok(
                        "web",
                        "PASSED 42 tests in 120ms",
                        120,
                    ))
                } else {
                    // Simulate doing other work while tests finish in background.
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    Ok(ToolExecutionOutput::ok(tool_name, "README contents", 150))
                }
            })
        }
    }

    struct AsyncGraceLlm {
        step: AtomicUsize,
        saw_running_handle: std::sync::atomic::AtomicBool,
        saw_auto_delivered_result: std::sync::atomic::AtomicBool,
    }

    impl AgentLlmPort for AsyncGraceLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                let s = self.step.fetch_add(1, Ordering::SeqCst);
                match s {
                    0 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "t1".into(),
                            name: "web".into(),
                            arguments: json!({"action": "search", "query": "rust test"}),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    1 => {
                        let has_handle = messages.iter().any(|m| {
                            m.role == "tool"
                                && m.content
                                    .as_deref()
                                    .map(|c| {
                                        c.contains("\"status\":\"running\"") && c.contains("job-1")
                                    })
                                    .unwrap_or(false)
                        });
                        if has_handle {
                            self.saw_running_handle.store(true, Ordering::SeqCst);
                        }
                        // Continue processing with another tool while `run_tests` finishes.
                        Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![ToolCallRequest {
                                id: "t2".into(),
                                name: "read_file".into(),
                                arguments: json!({ "path": "README.md" }),
                                thought_signature: None,
                            }],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                            ..Default::default()
                        })
                    }
                    _ => {
                        let has_completed = messages.iter().any(|m| {
                            m.role == "user"
                                && m.content
                                    .as_deref()
                                    .map(|c| {
                                        c.contains("[Background Job Completed: job-1")
                                            && c.contains("PASSED 42 tests")
                                    })
                                    .unwrap_or(false)
                        });
                        if has_completed {
                            self.saw_auto_delivered_result.store(true, Ordering::SeqCst);
                        }
                        Ok(ToolChatCompletionOutput {
                            content: "Tests passed and README reviewed!".into(),
                            tool_calls: vec![],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                            ..Default::default()
                        })
                    }
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(6),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: true,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: Some(30),
        trust_profile_override: Some(symphony_core::permissions::TrustProfile::StandardDev),
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(SlowTestExecPort);
    let llm = AsyncGraceLlm {
        step: AtomicUsize::new(0),
        saw_running_handle: std::sync::atomic::AtomicBool::new(false),
        saw_auto_delivered_result: std::sync::atomic::AtomicBool::new(false),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));
    let mut saw_bg_event = false;
    let mut saw_completed_event = false;

    let res = run_agent_loop(
        &cfg,
        "You are a coder.",
        "Run tests and check README",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| match ev {
            AgentLoopEvent::ToolBackgrounded {
                job_id, tool_name, ..
            } => {
                assert_eq!(job_id, "job-1");
                assert_eq!(tool_name, "web");
                saw_bg_event = true;
            }
            AgentLoopEvent::BackgroundJobCompleted {
                job_id,
                tool_name,
                success,
                ..
            } => {
                assert_eq!(job_id, "job-1");
                assert_eq!(tool_name, "web");
                assert!(success);
                saw_completed_event = true;
            }
            _ => {}
        },
    )
    .await
    .unwrap();

    assert!(llm.saw_running_handle.load(Ordering::SeqCst));
    assert!(llm.saw_auto_delivered_result.load(Ordering::SeqCst));
    assert!(saw_bg_event);
    assert!(saw_completed_event);
    assert_eq!(res.tool_calls_executed, 2);
    assert!(res.final_content.contains("Tests passed"));
}

#[tokio::test]
async fn explicit_background_flag_detaches_and_wakes_reactively_on_idle_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(
            Some(ws.id),
            "Reactive background job test",
            "Start and reactively await background jobs",
            None,
        )
        .unwrap();

    struct VariableDelayExecPort;

    impl WorkspaceExecPort for VariableDelayExecPort {
        fn snapshot_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
        ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
            unimplemented!()
        }
        fn read_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _p: Vec<String>,
        ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
            unimplemented!()
        }
        fn apply_coder_output(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _o: String,
        ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
            unimplemented!()
        }
        fn execute_tool(
            &self,
            _workspace: RegisteredWorkspace,
            _worktree_path: String,
            tool_name: String,
            arguments: Value,
        ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
            Box::pin(async move {
                let cmd = arguments.get("query").and_then(Value::as_str).unwrap_or("");
                if cmd == "short-bg" {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    Ok(ToolExecutionOutput::ok(tool_name, "short-bg done!", 30))
                } else {
                    tokio::time::sleep(Duration::from_millis(90)).await;
                    Ok(ToolExecutionOutput::ok(tool_name, "second-bg done!", 90))
                }
            })
        }
    }

    struct ReactiveWaitLlm {
        step: AtomicUsize,
        saw_first_output: std::sync::atomic::AtomicBool,
        saw_second_output: std::sync::atomic::AtomicBool,
    }

    impl AgentLlmPort for ReactiveWaitLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                let s = self.step.fetch_add(1, Ordering::SeqCst);
                let has_notice = |needle: &str| {
                    messages.iter().any(|m| {
                        m.role == "user"
                            && m.content
                                .as_deref()
                                .map(|c| c.contains(needle))
                                .unwrap_or(false)
                    })
                };
                if has_notice("short-bg done!") {
                    self.saw_first_output.store(true, Ordering::SeqCst);
                }
                if has_notice("second-bg done!") {
                    self.saw_second_output.store(true, Ordering::SeqCst);
                }
                match s {
                    0 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![
                            ToolCallRequest {
                                id: "bg1".into(),
                                name: "web".into(),
                                arguments: json!({ "action": "search", "query": "short-bg", "background": true }),
                                thought_signature: None,
                            },
                            ToolCallRequest {
                                id: "bg2".into(),
                                name: "web".into(),
                                arguments: json!({ "action": "search", "query": "second-bg", "background": true }),
                                thought_signature: None,
                            },
                        ],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    _ => {
                        let both_done = self.saw_first_output.load(Ordering::SeqCst)
                            && self.saw_second_output.load(Ordering::SeqCst);
                        Ok(ToolChatCompletionOutput {
                            content: if both_done {
                                "Both background jobs completed cleanly.".into()
                            } else {
                                "Waiting for remaining background job.".into()
                            },
                            tool_calls: vec![],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                            ..Default::default()
                        })
                    }
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(6),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: true,
        allow_git_push: false,
        model_tier: None,
        // Even with auto-grace disabled (`Some(0)`), explicit `background: true` detaches!
        background_tool_grace_ms: Some(0),
        trust_profile_override: Some(symphony_core::permissions::TrustProfile::StandardDev),
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(VariableDelayExecPort);
    let llm = ReactiveWaitLlm {
        step: AtomicUsize::new(0),
        saw_first_output: std::sync::atomic::AtomicBool::new(false),
        saw_second_output: std::sync::atomic::AtomicBool::new(false),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    let res = run_agent_loop(
        &cfg,
        "You are a coder.",
        "Run background jobs",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert!(llm.saw_first_output.load(Ordering::SeqCst));
    assert!(llm.saw_second_output.load(Ordering::SeqCst));
    assert!(res
        .final_content
        .contains("Both background jobs completed cleanly"));
}

#[tokio::test]
async fn delegate_subtasks_can_run_in_background_and_be_awaited() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Bg delegation", "Delegate in background", None)
        .unwrap();

    struct MockDelegationPort;
    impl SubagentDelegationPort for MockDelegationPort {
        fn delegate_subtasks(
            &self,
            subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(60)).await;
                Ok(subtasks
                    .into_iter()
                    .map(|s| SubagentTaskResult {
                        title: s.title,
                        allow_writes: s.allow_writes,
                        content: "Peer analysis complete".into(),
                        responder_display_name: "Mac Studio".into(),
                        model_id: "qwen-32b".into(),
                        tok_per_sec: 55.0,
                        modified_files: Vec::new(),
                        routing_notes: Vec::new(),
                        turn_history: Vec::new(),
                        attachment_summary: Vec::new(),
                        yielded_partial_output: None,
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                    .collect())
            })
        }

        fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
            Box::pin(async {
                Ok(MeshStatusReport {
                    local_node_id: "node_local".into(),
                    local_display_name: "MacBook".into(),
                    devices: vec![MeshDeviceStatus {
                        node_id: "node_peer".into(),
                        display_name: "Mac Studio".into(),
                        online: true,
                        platform: Some(PlatformTarget::LinuxX86_64),
                        state: Some(NodeLifecycleState::ModelWarm),
                        share_enabled: true,
                        available_for_work: true,
                        capabilities: vec![NodeCapability::Inference],
                        loaded_model: Some("qwen-32b".into()),
                        has_cached_models: true,
                        param_billions: 32,
                        context_length: 32_768,
                        bench_tok_per_sec: 55.0,
                        free_mem_mb: 24_000,
                        on_ac: Some(true),
                        battery_pct: None,
                        thermal: Some(ThermalStatus::Nominal),
                        peak_silicon_temp_c: Some(50.0),
                        battery_temp_c: None,
                        in_flight_slots: 0,
                        max_slots: 1,
                        peer_profile: None,
                    }],
                    active_delegations: Vec::new(),
                })
            })
        }
    }

    struct BgDelegationLlm {
        step: AtomicUsize,
        saw_peer_result: std::sync::atomic::AtomicBool,
    }

    impl AgentLlmPort for BgDelegationLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                let s = self.step.fetch_add(1, Ordering::SeqCst);
                match s {
                    0 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "d1".into(),
                            name: "delegate_subtasks".into(),
                            arguments: json!({
                                "background": true,
                                "subtasks": [{ "title": "Audit auth", "prompt": "Check auth flow" }]
                            }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    1 => Ok(ToolChatCompletionOutput {
                        content: "Waiting for background delegation...".into(),
                        tool_calls: vec![],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    _ => {
                        if messages.iter().any(|m| {
                            m.role == "user"
                                && m.content
                                    .as_deref()
                                    .map(|c| c.contains("Peer analysis complete"))
                                    .unwrap_or(false)
                        }) {
                            self.saw_peer_result.store(true, Ordering::SeqCst);
                        }
                        Ok(ToolChatCompletionOutput {
                            content: "Delegation complete.".into(),
                            tool_calls: vec![],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                            ..Default::default()
                        })
                    }
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(5),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: true,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let delegation_port: Arc<dyn SubagentDelegationPort> = Arc::new(MockDelegationPort);
    let llm = BgDelegationLlm {
        step: AtomicUsize::new(0),
        saw_peer_result: std::sync::atomic::AtomicBool::new(false),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    let res = run_agent_loop(
        &cfg,
        "You are a researcher.",
        "Audit auth in background",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: Some(delegation_port),
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert!(llm.saw_peer_result.load(Ordering::SeqCst));
    assert!(res.final_content.contains("Delegation complete"));
}

#[tokio::test]
async fn delegate_subtasks_runs_synchronously_when_solo() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Solo delegation", "Run solo subtask", None)
        .unwrap();

    struct SoloDelegationPort;
    impl SubagentDelegationPort for SoloDelegationPort {
        fn delegate_subtasks(
            &self,
            subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(60)).await;
                Ok(subtasks
                    .into_iter()
                    .map(|s| SubagentTaskResult {
                        title: s.title,
                        allow_writes: s.allow_writes,
                        content: "Solo isolated findings".into(),
                        responder_display_name: "MacBook".into(),
                        model_id: "qwen-32b".into(),
                        tok_per_sec: 45.0,
                        modified_files: Vec::new(),
                        routing_notes: Vec::new(),
                        turn_history: Vec::new(),
                        attachment_summary: Vec::new(),
                        yielded_partial_output: None,
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                    .collect())
            })
        }
    }

    struct SoloDelegationLlm {
        step: AtomicUsize,
        saw_inline_result: std::sync::atomic::AtomicBool,
    }
    impl AgentLlmPort for SoloDelegationLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                let s = self.step.fetch_add(1, Ordering::SeqCst);
                match s {
                    0 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "d-solo".into(),
                            name: "delegate_subtasks".into(),
                            arguments: json!({
                                "background": true,
                                "subtasks": [{ "title": "Audit auth", "prompt": "Check auth flow" }]
                            }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    _ => {
                        if messages.iter().any(|m| {
                            m.role == "tool"
                                && m.content
                                    .as_deref()
                                    .map(|c| {
                                        c.contains("Solo isolated findings")
                                            && !c.contains("MacBook")
                                            && !c.contains("tok/s")
                                    })
                                    .unwrap_or(false)
                        }) {
                            self.saw_inline_result.store(true, Ordering::SeqCst);
                        }
                        Ok(ToolChatCompletionOutput {
                            content: "Solo delegation done.".into(),
                            tool_calls: vec![],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                            ..Default::default()
                        })
                    }
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(5),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: true,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: Some(10),
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let delegation_port: Arc<dyn SubagentDelegationPort> = Arc::new(SoloDelegationPort);
    let llm = SoloDelegationLlm {
        step: AtomicUsize::new(0),
        saw_inline_result: std::sync::atomic::AtomicBool::new(false),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));
    let mut events = Vec::new();

    let res = run_agent_loop(
        &cfg,
        "You are a researcher.",
        "Audit auth solo",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: Some(delegation_port),
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| events.push(ev),
    )
    .await
    .unwrap();

    assert_eq!(res.final_content, "Solo delegation done.");
    assert!(llm.saw_inline_result.load(Ordering::SeqCst));
    assert!(
        !events
            .iter()
            .any(|ev| matches!(ev, AgentLoopEvent::ToolBackgrounded { .. })),
        "solo delegate_subtasks must run synchronously without detaching"
    );
}

#[tokio::test]
async fn concurrent_delegate_subtasks_works_when_auto_background_disabled() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(
            Some(ws.id),
            "Concurrent delegation",
            "Read and delegate",
            None,
        )
        .unwrap();

    struct FastDelegationPort;
    impl SubagentDelegationPort for FastDelegationPort {
        fn delegate_subtasks(
            &self,
            subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            Box::pin(async move {
                Ok(subtasks
                    .into_iter()
                    .map(|s| SubagentTaskResult {
                        title: s.title,
                        allow_writes: s.allow_writes,
                        content: "Subagent brief ready".into(),
                        responder_display_name: "Peer".into(),
                        model_id: "qwen".into(),
                        tok_per_sec: 40.0,
                        modified_files: Vec::new(),
                        routing_notes: Vec::new(),
                        turn_history: Vec::new(),
                        attachment_summary: Vec::new(),
                        yielded_partial_output: None,
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                    .collect())
            })
        }
    }

    struct ConcurrentLlm {
        step: AtomicUsize,
        saw_subagent: std::sync::atomic::AtomicBool,
    }
    impl AgentLlmPort for ConcurrentLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                match self.step.fetch_add(1, Ordering::SeqCst) {
                    0 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![
                            ToolCallRequest {
                                id: "c1".into(),
                                name: "read_file".into(),
                                arguments: json!({ "path": "README.md" }),
                                thought_signature: None,
                            },
                            ToolCallRequest {
                                id: "c2".into(),
                                name: "delegate_subtasks".into(),
                                arguments: json!({
                                    "subtasks": [{ "title": "Audit", "prompt": "Check docs" }]
                                }),
                                thought_signature: None,
                            },
                        ],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    _ => {
                        if messages.iter().any(|m| {
                            m.role == "tool"
                                && m.tool_call_id.as_deref() == Some("c2")
                                && m.content
                                    .as_deref()
                                    .map(|c| c.contains("Subagent brief ready"))
                                    .unwrap_or(false)
                        }) {
                            self.saw_subagent.store(true, Ordering::SeqCst);
                        }
                        Ok(ToolChatCompletionOutput {
                            content: "Done.".into(),
                            tool_calls: vec![],
                            tokens_generated: 5,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                            ..Default::default()
                        })
                    }
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: true,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: true,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: Some(0),
        trust_profile_override: Some(symphony_core::permissions::TrustProfile::StandardDev),
        approval_timeout_secs: None,
    };
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let delegation_port: Arc<dyn SubagentDelegationPort> = Arc::new(FastDelegationPort);
    let llm = ConcurrentLlm {
        step: AtomicUsize::new(0),
        saw_subagent: std::sync::atomic::AtomicBool::new(false),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    let res = run_agent_loop(
        &cfg,
        "You are a researcher.",
        "Read README and delegate audit",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: Some(delegation_port),
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert!(llm.saw_subagent.load(Ordering::SeqCst));
    assert_eq!(res.final_content, "Done.");
}

#[tokio::test]
async fn reactive_wait_delivers_all_completed_jobs_without_consecutive_user_messages() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "BG notices", "Run two bg jobs", None)
        .unwrap();

    struct TwoJobExecPort;
    impl WorkspaceExecPort for TwoJobExecPort {
        fn snapshot_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
        ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
            unimplemented!()
        }
        fn read_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _p: Vec<String>,
        ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
            unimplemented!()
        }
        fn apply_coder_output(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _o: String,
        ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
            unimplemented!()
        }
        fn execute_tool(
            &self,
            _workspace: RegisteredWorkspace,
            _worktree_path: String,
            tool_name: String,
            arguments: Value,
        ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
            Box::pin(async move {
                let cmd = arguments.get("query").and_then(Value::as_str).unwrap_or("");
                match cmd {
                    "job-a" => {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        Ok(ToolExecutionOutput::ok(tool_name, "result-from-job-1", 40))
                    }
                    "job-b" => {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Ok(ToolExecutionOutput::ok(tool_name, "result-from-job-2", 20))
                    }
                    _ => {
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        Ok(ToolExecutionOutput::ok(tool_name, "result-from-job-3", 60))
                    }
                }
            })
        }
    }

    struct BgPreserveLlm {
        step: AtomicUsize,
        saw_job2_notice: std::sync::atomic::AtomicBool,
        saw_job3_after_exit_wait: std::sync::atomic::AtomicBool,
    }
    impl AgentLlmPort for BgPreserveLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                // Assert no consecutive user messages on any turn.
                for pair in messages.windows(2) {
                    assert!(
                        !(pair[0].role == "user" && pair[1].role == "user"),
                        "consecutive user messages found: {:?}",
                        messages
                    );
                }
                match self.step.fetch_add(1, Ordering::SeqCst) {
                    0 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![
                            ToolCallRequest {
                                id: "j1".into(),
                                name: "web".into(),
                                arguments: json!({ "action": "search", "query": "job-a", "background": true }),
                                thought_signature: None,
                            },
                            ToolCallRequest {
                                id: "j2".into(),
                                name: "web".into(),
                                arguments: json!({ "action": "search", "query": "job-b", "background": true }),
                                thought_signature: None,
                            },
                        ],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    1 => Ok(ToolChatCompletionOutput {
                        content: "Waiting for job-1 and job-2...".into(),
                        tool_calls: vec![],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    2 => {
                        if messages.iter().any(|m| {
                            m.role == "user"
                                && m.content
                                    .as_deref()
                                    .map(|c| c.contains("result-from-job-2"))
                                    .unwrap_or(false)
                        }) {
                            self.saw_job2_notice.store(true, Ordering::SeqCst);
                        }
                        // Launch job-3 in background, then on turn 3 emit no tool calls
                        // to verify the loop waits for job-3 before exiting.
                        Ok(ToolChatCompletionOutput {
                            content: String::new(),
                            tool_calls: vec![ToolCallRequest {
                                id: "j3".into(),
                                name: "web".into(),
                                arguments: json!({ "action": "search", "query": "job-c", "background": true }),
                                thought_signature: None,
                            }],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                            ..Default::default()
                        })
                    }
                    3 => Ok(ToolChatCompletionOutput {
                        content: "Waiting for job-3...".into(),
                        tool_calls: vec![],
                        tokens_generated: 5,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    _ => {
                        if messages.iter().any(|m| {
                            m.role == "user"
                                && m.content
                                    .as_deref()
                                    .map(|c| c.contains("result-from-job-3"))
                                    .unwrap_or(false)
                        }) {
                            self.saw_job3_after_exit_wait.store(true, Ordering::SeqCst);
                        }
                        Ok(ToolChatCompletionOutput {
                            content: "All three background jobs observed!".into(),
                            tool_calls: vec![],
                            tokens_generated: 10,
                            tok_per_sec: 50.0,
                            model_id: "test-model".into(),
                            ..Default::default()
                        })
                    }
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(8),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: true,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: Some(0),
        trust_profile_override: Some(symphony_core::permissions::TrustProfile::StandardDev),
        approval_timeout_secs: None,
    };
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(TwoJobExecPort);
    let llm = BgPreserveLlm {
        step: AtomicUsize::new(0),
        saw_job2_notice: std::sync::atomic::AtomicBool::new(false),
        saw_job3_after_exit_wait: std::sync::atomic::AtomicBool::new(false),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    let res = run_agent_loop(
        &cfg,
        "You are a coder.",
        "Run background jobs",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert!(llm.saw_job2_notice.load(Ordering::SeqCst));
    assert!(llm.saw_job3_after_exit_wait.load(Ordering::SeqCst));
    assert!(res
        .final_content
        .contains("All three background jobs observed"));
}

#[tokio::test]
async fn mutating_tool_clears_duplicate_detection() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Edit and re-read", "Update lib.rs", None)
        .unwrap();

    struct EditRereadLlm {
        step: AtomicUsize,
        saw_duplicate_warning: std::sync::atomic::AtomicBool,
    }
    impl AgentLlmPort for EditRereadLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                // Verify no mid-conversation system messages and no consecutive user messages.
                for (idx, m) in messages.iter().enumerate() {
                    if idx > 0 {
                        assert_ne!(m.role, "system", "unexpected mid-conversation system msg");
                    }
                }
                for pair in messages.windows(2) {
                    assert!(
                        !(pair[0].role == "user" && pair[1].role == "user"),
                        "consecutive user messages found: {:?}",
                        messages
                    );
                }
                if messages.iter().any(|m| {
                    m.content
                        .as_deref()
                        .map(|c| c.contains("You repeated identical tool calls"))
                        .unwrap_or(false)
                }) {
                    self.saw_duplicate_warning.store(true, Ordering::SeqCst);
                }
                match self.step.fetch_add(1, Ordering::SeqCst) {
                    0 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "r1".into(),
                            name: "read_file".into(),
                            arguments: json!({ "path": "lib.rs" }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    1 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "e1".into(),
                            name: "edit_file".into(),
                            arguments: json!({
                                "path": "lib.rs",
                                "target": "1",
                                "replacement": "2"
                            }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    2 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "r2".into(),
                            name: "read_file".into(),
                            arguments: json!({ "path": "lib.rs" }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    3 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "e2".into(),
                            name: "edit_file".into(),
                            arguments: json!({
                                "path": "lib.rs",
                                "target": "2",
                                "replacement": "3"
                            }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    _ => Ok(ToolChatCompletionOutput {
                        content: "Updated lib.rs to 3.".into(),
                        tool_calls: vec![],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(8),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let llm = EditRereadLlm {
        step: AtomicUsize::new(0),
        saw_duplicate_warning: std::sync::atomic::AtomicBool::new(false),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    // Include a mid-conversation system message in history to verify sanitization.
    let history = vec![
        AgentChatMessage::user("Earlier question"),
        AgentChatMessage::system("Background note from daemon"),
        AgentChatMessage::assistant("Earlier answer"),
    ];

    let res = run_agent_loop(
        &cfg,
        "You are a coder.",
        "Update lib.rs",
        history,
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert!(!llm.saw_duplicate_warning.load(Ordering::SeqCst));
    assert!(res.final_content.contains("Updated lib.rs to 3"));
}

#[tokio::test]
async fn tier1_and_tier2_orchestration_tools_execute_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo-repo", repo.display().to_string(), "main")
        .unwrap();
    let other_ws = store
        .register_workspace("other-repo", "/tmp/other-repo", "develop")
        .unwrap();
    let chat_goal = store
        .create_goal(Some(ws.id), "Chat Session", "Inspect fleet & goals", None)
        .unwrap();
    let coding_goal = store
        .create_goal(
            Some(ws.id),
            "Add Auth Middleware",
            "Implement JWT auth",
            None,
        )
        .unwrap();
    store
        .update_goal_status(
            coding_goal.id,
            symphony_core::domain::GoalStatus::ReadyForReview,
        )
        .unwrap();
    store
        .set_goal_worktree(
            coding_goal.id,
            Some("/tmp/wt/auth"),
            Some("symphony/goal-auth"),
        )
        .unwrap();
    let _task = store
        .create_task(
            coding_goal.id,
            None,
            "Implement auth layer",
            vec![],
            symphony_core::domain::TaskPacket {
                instructions: "Implement JWT auth".into(),
                target_files: vec![],
                interfaces_summary: String::new(),
                constraints: vec![],
                acceptance_checks: vec![],
                max_context_tokens: 4096,
            },
        )
        .unwrap();

    struct FullOrchestrationMockPort;

    impl SubagentDelegationPort for FullOrchestrationMockPort {
        fn delegate_subtasks(
            &self,
            _subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            Box::pin(async { Ok(vec![]) })
        }

        fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
            Box::pin(async {
                Ok(MeshStatusReport {
                    local_node_id: "node_local_mac".into(),
                    local_display_name: "Mac Studio".into(),
                    devices: vec![
                        MeshDeviceStatus {
                            node_id: "node_gpu_rig".into(),
                            display_name: "Linux GPU Rig".into(),
                            online: true,
                            platform: Some(PlatformTarget::LinuxX86_64),
                            state: Some(NodeLifecycleState::ModelWarm),
                            share_enabled: true,
                            available_for_work: true,
                            capabilities: vec![NodeCapability::Inference, NodeCapability::CodeExec],
                            loaded_model: Some("qwen2.5-coder-32b".into()),
                            has_cached_models: true,
                            param_billions: 32,
                            context_length: 32_768,
                            bench_tok_per_sec: 54.2,
                            free_mem_mb: 24_576,
                            on_ac: Some(true),
                            battery_pct: Some(100),
                            thermal: Some(ThermalStatus::Nominal),
                            peak_silicon_temp_c: Some(61.5),
                            battery_temp_c: None,
                            in_flight_slots: 0,
                            max_slots: 1,
                            peer_profile: None,
                        },
                        MeshDeviceStatus {
                            node_id: "node_pixel_offline".into(),
                            display_name: "Pixel 9".into(),
                            online: false,
                            platform: None,
                            state: None,
                            share_enabled: false,
                            available_for_work: false,
                            capabilities: vec![],
                            loaded_model: None,
                            has_cached_models: false,
                            param_billions: 0,
                            context_length: 0,
                            bench_tok_per_sec: 0.0,
                            free_mem_mb: 0,
                            on_ac: None,
                            battery_pct: None,
                            thermal: None,
                            peak_silicon_temp_c: None,
                            battery_temp_c: Some(34.2),
                            in_flight_slots: 0,
                            max_slots: 1,
                            peer_profile: None,
                        },
                    ],
                    active_delegations: vec![],
                })
            })
        }

        fn local_node_identity(&self) -> Option<(String, String)> {
            Some(("node_local_mac".into(), "Mac Studio".into()))
        }
    }

    struct OrchestrationTestLlm {
        step: AtomicUsize,
        coding_goal_id: Uuid,
        observed_tool_outputs: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl AgentLlmPort for OrchestrationTestLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let step = self.step.fetch_add(1, Ordering::SeqCst);
            let _goal_id = self.coding_goal_id;
            let observed = Arc::clone(&self.observed_tool_outputs);
            Box::pin(async move {
                for msg in messages.iter().filter(|m| m.role == "tool") {
                    if let Some(c) = &msg.content {
                        observed.lock().unwrap().push(c.clone());
                    }
                }
                match step {
                    0 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        // Batch both Tier-1 read-only context scopes concurrently.
                        tool_calls: vec![
                            ToolCallRequest {
                                id: "c1".into(),
                                name: "symphony_status".into(),
                                arguments: json!({ "scope": "mesh", "include_offline": true }),
                                thought_signature: None,
                            },
                            ToolCallRequest {
                                id: "c2".into(),
                                name: "symphony_status".into(),
                                arguments: json!({ "scope": "workspace", "include_all_workspaces": true }),
                                thought_signature: None,
                            },
                        ],
                        tokens_generated: 15,
                        tok_per_sec: 40.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    _ => Ok(ToolChatCompletionOutput {
                        content: "All orchestration checks complete.".into(),
                        tool_calls: vec![],
                        tokens_generated: 10,
                        tok_per_sec: 40.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                }
            })
        }
    }

    let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let delegation_port: Arc<dyn SubagentDelegationPort> = Arc::new(FullOrchestrationMockPort);
    let cfg = AgentLoopConfig {
        max_turns: Some(6),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: false,
        goal_id: chat_goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let llm = OrchestrationTestLlm {
        step: AtomicUsize::new(0),
        coding_goal_id: coding_goal.id,
        observed_tool_outputs: Arc::clone(&observed),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    let res = run_agent_loop(
        &cfg,
        "You are a helpful orchestrator.",
        "Check fleet, inspect goal, revise it, and run queued goals.",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: Some(delegation_port),
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(res.tool_calls_executed, 2);
    assert!(res
        .final_content
        .contains("All orchestration checks complete"));

    let all_outputs = observed.lock().unwrap().join("\n");
    assert!(all_outputs.contains("Linux GPU Rig"));
    assert!(all_outputs.contains("qwen2.5-coder-32b"));
    assert!(all_outputs.contains("Pixel 9"));
    assert!(all_outputs.contains("OFFLINE"));
    assert!(all_outputs.contains(&other_ws.name));
    assert!(!all_outputs.contains(&ws.root_path));
    assert!(!all_outputs.contains(&other_ws.root_path));
}

#[tokio::test]
async fn agent_loop_injects_fleet_aware_orchestration_guidance() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace(
            "orchestration-guidance-ws",
            repo.display().to_string(),
            "main",
        )
        .unwrap();
    let chat_goal = store
        .create_goal(Some(ws.id), "Chat", "Chat", None)
        .unwrap();

    struct FleetMockPort {
        devices: Vec<MeshDeviceStatus>,
    }

    impl SubagentDelegationPort for FleetMockPort {
        fn delegate_subtasks(
            &self,
            _subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            Box::pin(async { Ok(vec![]) })
        }

        fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
            let devices = self.devices.clone();
            Box::pin(async move {
                Ok(MeshStatusReport {
                    local_node_id: "node_local".into(),
                    local_display_name: "MacBook".into(),
                    devices,
                    active_delegations: vec![],
                })
            })
        }
    }

    struct CaptureSystemPromptLlm {
        captured_system: Arc<std::sync::Mutex<String>>,
        captured_user: Arc<std::sync::Mutex<String>>,
    }

    impl AgentLlmPort for CaptureSystemPromptLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let captured = Arc::clone(&self.captured_system);
            let captured_user = Arc::clone(&self.captured_user);
            Box::pin(async move {
                if let Some(sys) = messages
                    .iter()
                    .find(|m| m.role == "system")
                    .and_then(|m| m.content.clone())
                {
                    *captured.lock().unwrap() = sys;
                }
                if let Some(user) = messages
                    .iter()
                    .rev()
                    .find(|m| m.role == "user")
                    .and_then(|m| m.content.clone())
                {
                    *captured_user.lock().unwrap() = user;
                }
                Ok(ToolChatCompletionOutput {
                    content: "done".into(),
                    tool_calls: vec![],
                    tokens_generated: 4,
                    tok_per_sec: 40.0,
                    model_id: "test-model".into(),
                    ..Default::default()
                })
            })
        }
    }

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    // 1. Agent mode with an idle remote peer online -> static rules in system, live peer in turn_context.
    let captured_agent = Arc::new(std::sync::Mutex::new(String::new()));
    let captured_agent_user = Arc::new(std::sync::Mutex::new(String::new()));
    let llm_agent = CaptureSystemPromptLlm {
        captured_system: Arc::clone(&captured_agent),
        captured_user: Arc::clone(&captured_agent_user),
    };
    let port_ready: Arc<dyn SubagentDelegationPort> = Arc::new(FleetMockPort {
        devices: vec![MeshDeviceStatus {
            node_id: "node_gpu".into(),
            display_name: "Linux GPU Rig".into(),
            online: true,
            platform: Some(PlatformTarget::LinuxX86_64),
            state: Some(NodeLifecycleState::ModelWarm),
            share_enabled: true,
            available_for_work: true,
            capabilities: vec![NodeCapability::Inference],
            loaded_model: Some("qwen2.5-coder-32b".into()),
            has_cached_models: true,
            param_billions: 32,
            context_length: 32_768,
            bench_tok_per_sec: 55.0,
            free_mem_mb: 24_000,
            on_ac: Some(true),
            battery_pct: Some(100),
            thermal: Some(ThermalStatus::Nominal),
            peak_silicon_temp_c: Some(58.0),
            battery_temp_c: None,
            in_flight_slots: 0,
            max_slots: 1,
            peer_profile: None,
        }],
    });
    let cfg_agent = AgentLoopConfig {
        max_turns: Some(2),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: false,
        goal_id: chat_goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };
    run_agent_loop(
        &cfg_agent,
        "Base prompt.",
        "Audit this codebase.",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm_agent,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: Some(port_ready.clone()),
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    let sys_agent = captured_agent.lock().unwrap().clone();
    let user_agent = captured_agent_user.lock().unwrap().clone();
    assert!(sys_agent.contains("Subagent Delegation (`delegate_subtasks`):"));
    assert!(sys_agent.contains("fresh-context subagents"));
    assert!(!sys_agent.contains("Live Mesh Fleet:"));
    assert!(!user_agent.contains("Live Mesh Fleet:"));
    assert!(!user_agent.contains("Linux GPU Rig"));
    assert!(!user_agent.contains("Uncalibrated Peer Probing:"));
    assert!(!user_agent.contains("Edge/Mobile Peer Sizing"));
    assert!(!sys_agent.contains("manage_goal"));

    // 2. Plan mode (read_only=true) -> keeps mesh-agnostic delegate_subtasks guidance.
    let captured_plan = Arc::new(std::sync::Mutex::new(String::new()));
    let captured_plan_user = Arc::new(std::sync::Mutex::new(String::new()));
    let llm_plan = CaptureSystemPromptLlm {
        captured_system: Arc::clone(&captured_plan),
        captured_user: Arc::clone(&captured_plan_user),
    };
    let cfg_plan = AgentLoopConfig {
        read_only: true,
        ..cfg_agent.clone()
    };
    run_agent_loop(
        &cfg_plan,
        "Base prompt.",
        "Plan this change.",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm_plan,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: Some(port_ready),
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    let sys_plan = captured_plan.lock().unwrap().clone();
    assert!(sys_plan.contains("Subagent Delegation (`delegate_subtasks`):"));
    assert!(sys_plan.contains("fresh-context subagents"));
    assert!(!sys_plan.contains("- Autonomous Coding Goals ("));

    // 3. No remote peers online -> messages[0] stays identical and turn_context exposes no peer status!
    let captured_local = Arc::new(std::sync::Mutex::new(String::new()));
    let captured_local_user = Arc::new(std::sync::Mutex::new(String::new()));
    let llm_local = CaptureSystemPromptLlm {
        captured_system: Arc::clone(&captured_local),
        captured_user: Arc::clone(&captured_local_user),
    };
    let port_empty: Arc<dyn SubagentDelegationPort> = Arc::new(FleetMockPort { devices: vec![] });
    run_agent_loop(
        &cfg_agent,
        "Base prompt.",
        "Hello.",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm_local,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: Some(port_empty),
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    let sys_local = captured_local.lock().unwrap().clone();
    let user_local = captured_local_user.lock().unwrap().clone();
    assert_eq!(
        sys_agent, sys_local,
        "messages[0] must remain byte-identical regardless of live mesh peer availability"
    );
    assert!(!user_local.contains("Live Mesh Fleet:"));
    assert!(!user_local.contains("No remote peers"));
    assert!(!user_local.contains("Current Mode:"));
}

#[tokio::test]
async fn delegate_subtasks_supports_large_batches_warns_on_cap_and_budgets_output() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("batch-ws", repo.display().to_string(), "main")
        .unwrap();

    struct EchoBatchPort {
        payload_len: usize,
    }

    impl SubagentDelegationPort for EchoBatchPort {
        fn delegate_subtasks(
            &self,
            subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            let len = self.payload_len;
            Box::pin(async move {
                Ok(subtasks
                    .into_iter()
                    .map(|s| SubagentTaskResult {
                        title: s.title,
                        allow_writes: s.allow_writes,
                        content: "x".repeat(len),
                        responder_display_name: "Worker".into(),
                        model_id: "qwen2.5-coder".into(),
                        tok_per_sec: 42.0,
                        modified_files: Vec::new(),
                        routing_notes: Vec::new(),
                        turn_history: Vec::new(),
                        attachment_summary: Vec::new(),
                        yielded_partial_output: None,
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                    .collect())
            })
        }
    }

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);

    // 1. 10 subtasks (above former cap of 6) all execute and render without truncation note.
    let port_10: Arc<dyn SubagentDelegationPort> = Arc::new(EchoBatchPort { payload_len: 32 });
    let ten_items: Vec<Value> = (1..=10)
        .map(|i| json!({ "title": format!("Slice {i}"), "prompt": format!("Inspect slice {i}") }))
        .collect();
    let out_10 = execute_delegate_subtasks(
        port_10,
        Arc::clone(&exec_port),
        ws.clone(),
        repo.display().to_string(),
        json!({ "subtasks": ten_items }),
        Some(16_384),
        None,
        false,
        false,
        "call-10".into(),
        None,
    )
    .await;
    assert!(out_10.success);
    assert!(out_10.output.contains("### Subagent 10: Slice 10"));
    assert!(!out_10.output.contains("skipped"));
    assert!(!out_10.output.contains("[truncated to fit parent context]"));

    // 2. 26 subtasks (> MAX_DELEGATED_SUBTASKS) executes 24, emits explicit note, and budgets verbose output.
    let port_26: Arc<dyn SubagentDelegationPort> = Arc::new(EchoBatchPort { payload_len: 3_000 });
    let twenty_six_items: Vec<Value> = (1..=26)
        .map(|i| json!({ "title": format!("Slice {i}"), "prompt": format!("Inspect slice {i}") }))
        .collect();
    let out_26 = execute_delegate_subtasks(
        port_26,
        Arc::clone(&exec_port),
        ws.clone(),
        repo.display().to_string(),
        json!({ "subtasks": twenty_six_items }),
        Some(8_192),
        None,
        false,
        false,
        "call-26".into(),
        None,
    )
    .await;
    assert!(out_26.success);
    assert!(out_26
        .output
        .contains("26 subtasks were requested; executed the first 24 and skipped 2"));
    assert!(out_26.output.contains("### Subagent 24: Slice 24"));
    assert!(!out_26.output.contains("### Subagent 25:"));
    assert!(out_26
        .output
        .contains("...[truncated to fit parent context]"));

    // 3. Single subagent can use up to 24,000 chars without being prematurely capped at 6,000.
    let port_1: Arc<dyn SubagentDelegationPort> = Arc::new(EchoBatchPort {
        payload_len: 12_000,
    });
    let out_1 = execute_delegate_subtasks(
        port_1,
        exec_port,
        ws,
        repo.display().to_string(),
        json!({ "subtasks": [{ "title": "Single deep brief", "prompt": "Return full code" }] }),
        Some(32_768),
        None,
        false,
        false,
        "call-1".into(),
        None,
    )
    .await;
    assert!(out_1.success);
    assert!(!out_1.output.contains("[truncated to fit parent context]"));
    assert!(out_1.output.len() >= 12_000);
}

#[test]
fn strip_think_blocks_removes_reasoning_and_handles_unclosed_fallback() {
    assert_eq!(
        strip_think_blocks("<think>step 1\nstep 2</think>\nFinal answer here."),
        "Final answer here."
    );
    assert_eq!(
        strip_think_blocks("<THINK>hidden</THINK> Visible <think>more</think> end."),
        "Visible  end."
    );
    assert_eq!(
        strip_think_blocks("Prefix answer.<think>trailing unclosed reasoning"),
        "Prefix answer."
    );
    let fallback = strip_think_blocks("<think>only unclosed reasoning");
    assert!(fallback.contains("[Incomplete reasoning — no final answer emitted]"));
    assert!(fallback.contains("only unclosed reasoning"));

    // Gemma 4 / prefilled-think outputs with a closing tag but no opening tag:
    assert_eq!(
        strip_think_blocks("Need to check script.js.<channel|>Bug #1: off-by-one."),
        "Bug #1: off-by-one."
    );
    assert_eq!(
        strip_think_blocks("Prefilled thought</think>\nFinal summary."),
        "Final summary."
    );
    let lone_channel = strip_think_blocks("Thinking only without final answer.<channel|>");
    assert!(lone_channel.contains("[Incomplete reasoning — no final answer emitted]"));
    assert!(lone_channel.contains("Thinking only without final answer."));
}

#[test]
fn build_tool_output_preview_truncates_cleanly_with_ellipsis() {
    assert_eq!(build_tool_output_preview("short text", 50), "short text");
    let long = "alpha beta gamma delta epsilon zeta eta theta";
    let preview = build_tool_output_preview(long, 20);
    assert!(preview.ends_with('…'));
    assert!(preview.chars().count() <= 20);
}

#[tokio::test]
async fn delegate_subtasks_strips_think_before_budget_and_reads_beyond_250_lines() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    // Create a 400-line file so we verify target_files attachment reads past the 250-line default!
    let mut big_js = String::new();
    for i in 1..=400 {
        big_js.push_str(&format!("const line_{i} = {i};\n"));
    }
    std::fs::write(repo.join("script.js"), &big_js).unwrap();

    let ws = RegisteredWorkspace {
        id: Uuid::new_v4(),
        name: "games".into(),
        root_path: repo.display().to_string(),
        default_branch: "main".into(),
        test_command: None,
        owner_node_id: Some(NodeId::new("node_local").unwrap()),
        owner_display_name: Some("Local".into()),
        owner_platform: None,
        created_at: Utc::now(),
    };

    struct InspectingPort {
        captured_prompts: Arc<std::sync::Mutex<Vec<String>>>,
    }
    impl SubagentDelegationPort for InspectingPort {
        fn delegate_subtasks(
            &self,
            subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            let captured = Arc::clone(&self.captured_prompts);
            Box::pin(async move {
                let mut guard = captured.lock().unwrap();
                let mut results = Vec::new();
                for s in subtasks {
                    assert!(s.workspace.is_some());
                    assert!(s.worktree_path.is_some());
                    guard.push(s.user_prompt.clone());
                    // Simulate a thinking model emitting a huge <think> block before a concise answer.
                    let huge_think = "reasoning ".repeat(400);
                    results.push(SubagentTaskResult {
                        title: s.title,
                        allow_writes: s.allow_writes,
                        content: format!("<think>{huge_think}</think>\nBug 1: script.js:399"),
                        responder_display_name: "macOS".into(),
                        model_id: "qwen4-35b".into(),
                        tok_per_sec: 60.0,
                        modified_files: Vec::new(),
                        routing_notes: Vec::new(),
                        turn_history: Vec::new(),
                        attachment_summary: Vec::new(),
                        yielded_partial_output: None,
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    });
                }
                Ok(results)
            })
        }
    }

    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let port: Arc<dyn SubagentDelegationPort> = Arc::new(InspectingPort {
        captured_prompts: Arc::clone(&captured),
    });
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);

    let out = execute_delegate_subtasks(
        port,
        exec_port,
        ws,
        repo.display().to_string(),
        json!({
            "subtasks": [{
                "title": "Audit game",
                "prompt": "Find bugs in script.js",
                "target_files": ["script.js", "missing.css"]
            }]
        }),
        Some(8_192),
        None,
        false,
        false,
        "call-audit".into(),
        None,
    )
    .await;

    assert!(out.success);
    // Output should contain the real answer, NOT <think>, and NOT be truncated by the huge think block!
    assert!(out.output.contains("Bug 1: script.js:399"));
    assert!(!out.output.contains("<think>"));
    assert!(!out.output.contains("[truncated to fit parent context]"));

    // Verify the subagent received lines past 250 AND an explicit unavailable note for missing.css!
    let prompts = captured.lock().unwrap();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("const line_400 = 400;"));
    assert!(prompts[0].contains("`missing.css` (unavailable:"));
}

#[tokio::test]
async fn delegate_subtasks_rejects_overlapping_or_unauthorized_scoped_writes() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("a.js"), "const a = 1;\n").unwrap();
    std::fs::write(repo.join("b.js"), "const b = 2;\n").unwrap();

    let ws = RegisteredWorkspace {
        id: Uuid::new_v4(),
        name: "games".into(),
        root_path: repo.display().to_string(),
        default_branch: "main".into(),
        test_command: None,
        owner_node_id: Some(NodeId::new("node_local").unwrap()),
        owner_display_name: Some("Local".into()),
        owner_platform: None,
        created_at: Utc::now(),
    };

    struct PanicPort;
    impl SubagentDelegationPort for PanicPort {
        fn delegate_subtasks(
            &self,
            _subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            panic!("validation should fail before dispatching to workers")
        }
    }

    let port: Arc<dyn SubagentDelegationPort> = Arc::new(PanicPort);
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);

    // 1. Overlapping target_files across two write-enabled Coder subagents must fail!
    let overlap = execute_delegate_subtasks(
        Arc::clone(&port),
        Arc::clone(&exec_port),
        ws.clone(),
        repo.display().to_string(),
        json!({
            "allow_writes": true,
            "subtasks": [
                { "title": "Fix A", "role": "coder", "prompt": "Edit a.js", "target_files": ["./a.js"] },
                { "title": "Fix A2", "role": "coder", "prompt": "Also edit a.js", "target_files": ["a.js"] }
            ]
        }),
        Some(8_192),
        None,
        false,
        false,
        "c-overlap".into(),
        None,
    )
    .await;
    assert!(!overlap.success);
    assert!(overlap
        .output
        .contains("overlapping write target_file 'a.js'"));

    // 2. Write-enabled subtask without target_files must fail!
    let missing_targets = execute_delegate_subtasks(
        Arc::clone(&port),
        Arc::clone(&exec_port),
        ws.clone(),
        repo.display().to_string(),
        json!({
            "subtasks": [
                { "title": "Write without targets", "allow_writes": true, "prompt": "Edit a.js" }
            ]
        }),
        Some(8_192),
        None,
        false,
        false,
        "c-res".into(),
        None,
    )
    .await;
    assert!(!missing_targets.success);
    assert!(missing_targets
        .output
        .contains("must declare at least one target_file"));

    // 3. Read-only session rejects allow_writes=true!
    let ro_session = execute_delegate_subtasks(
        port,
        exec_port,
        ws,
        repo.display().to_string(),
        json!({
            "allow_writes": true,
            "subtasks": [
                { "title": "Fix A", "prompt": "Edit a.js", "target_files": ["a.js"] }
            ]
        }),
        Some(8_192),
        None,
        true,
        false,
        "c-ro".into(),
        None,
    )
    .await;
    assert!(!ro_session.success);
    assert!(ro_session
        .output
        .contains("not permitted in a read-only session"));
}

#[tokio::test]
async fn delegate_subtasks_auto_enables_coder_writes_and_renders_routing_notes() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let ws = RegisteredWorkspace {
        id: Uuid::new_v4(),
        name: "arcade".into(),
        root_path: repo.display().to_string(),
        default_branch: "main".into(),
        test_command: None,
        owner_node_id: Some(NodeId::new("node_local").unwrap()),
        owner_display_name: Some("Local".into()),
        owner_platform: None,
        created_at: Utc::now(),
    };

    let captured = Arc::new(std::sync::Mutex::new(Vec::<SubagentTaskSpec>::new()));
    struct CapturePort {
        captured: Arc<std::sync::Mutex<Vec<SubagentTaskSpec>>>,
    }
    impl SubagentDelegationPort for CapturePort {
        fn delegate_subtasks(
            &self,
            subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            let captured = Arc::clone(&self.captured);
            Box::pin(async move {
                captured.lock().unwrap().extend(subtasks.clone());
                Ok(subtasks
                    .into_iter()
                    .map(|s| SubagentTaskResult {
                        title: s.title,
                        allow_writes: s.allow_writes,
                        content: "Done.".into(),
                        responder_display_name: "macOS".into(),
                        model_id: "qwen4-35b".into(),
                        tok_per_sec: 60.0,
                        modified_files: Vec::new(),
                        routing_notes: vec!["Android failed (HTTP 500)".into()],
                        turn_history: Vec::new(),
                        attachment_summary: Vec::new(),
                        yielded_partial_output: None,
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                    .collect())
            })
        }
    }

    let port: Arc<dyn SubagentDelegationPort> = Arc::new(CapturePort {
        captured: Arc::clone(&captured),
    });
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);

    let out = execute_delegate_subtasks(
        port,
        exec_port,
        ws,
        repo.display().to_string(),
        json!({
            "subtasks": [
                {
                    "title": "Build game",
                    "allow_writes": true,
                    "prompt": "Create the game files",
                    "target_files": ["games/gw/index.html", "games/gw/script.js"]
                },
                {
                    "title": "Read-only review",
                    "prompt": "Review only",
                    "target_files": ["games/gw/styles.css"]
                }
            ]
        }),
        Some(32_768),
        Some(symphony_core::domain::ThinkingLevel::Low),
        false,
        false,
        "c-auto".into(),
        None,
    )
    .await;

    assert!(out.success);
    assert!(out.output.contains("### Subagent 1: Build game (write)"));
    assert!(out
        .output
        .contains("### Subagent 2: Read-only review (read-only)"));
    assert!(!out.output.contains("[Routing:"));
    assert!(!out.output.contains("Android"));
    assert!(!out.output.contains("macOS"));
    assert!(!out.output.contains("qwen4-35b"));
    assert!(!out.output.contains("tok/s"));

    let specs = captured.lock().unwrap();
    assert_eq!(specs.len(), 2);
    assert!(specs[0].allow_writes);
    assert_eq!(
        specs[0].thinking_level,
        Some(symphony_core::domain::ThinkingLevel::Low)
    );
    assert_eq!(
        specs[1].thinking_level,
        Some(symphony_core::domain::ThinkingLevel::Low)
    );
    assert!(!specs[0].system_prompt.contains("`git`"));
    assert!(!specs[1].system_prompt.contains("`git`"));
    assert_eq!(
        specs[0].owned_target_files,
        vec!["games/gw/index.html", "games/gw/script.js"]
    );
    assert!(specs[0]
        .user_prompt
        .contains("new file — does not exist yet; create it with `file` (`action: \"write\"`)"));
    assert!(!specs[1].allow_writes);
    assert!(specs[1].owned_target_files.is_empty());
}

#[tokio::test]
async fn cancel_token_aborts_in_flight_tool_quickly_and_emits_tool_end() {
    struct SlowToolExecPort;
    impl WorkspaceExecPort for SlowToolExecPort {
        fn snapshot_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
        ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
            unimplemented!()
        }
        fn read_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _p: Vec<String>,
        ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
            unimplemented!()
        }
        fn apply_coder_output(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _o: String,
        ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
            unimplemented!()
        }
        fn execute_tool(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            tool_name: String,
            _args: Value,
        ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_secs(10)).await;
                Ok(ToolExecutionOutput::ok(&tool_name, "slow done", 10_000))
            })
        }
    }

    struct SingleToolCallLlm;
    impl AgentLlmPort for SingleToolCallLlm {
        fn complete_turn<'a>(
            &'a self,
            _messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                Ok(ToolChatCompletionOutput {
                    content: String::new(),
                    tool_calls: vec![ToolCallRequest {
                        id: "call_slow_1".into(),
                        name: "read_file".into(),
                        arguments: json!({ "path": "README.md" }),
                        thought_signature: None,
                    }],
                    tokens_generated: 5,
                    tok_per_sec: 10.0,
                    model_id: "test-model".into(),
                    ..Default::default()
                })
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("cancel-ws", dir.path().display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Cancel test", "run slow tool", None)
        .unwrap();

    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(8192),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: dir.path().display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: true,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: Some(0),
        trust_profile_override: Some(symphony_core::permissions::TrustProfile::StandardDev),
        approval_timeout_secs: None,
    };

    let cancel_token = CancellationToken::new();
    let cancel_trigger = cancel_token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        cancel_trigger.cancel();
    });

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(SlowToolExecPort);
    let llm = SingleToolCallLlm;
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, None);
    let mut events = Vec::new();
    let started = Instant::now();

    let res = run_agent_loop(
        &cfg,
        "You are a test agent.",
        "List files",
        Vec::new(),
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: Some(cancel_token),
        },
        |ev| events.push(ev),
    )
    .await
    .expect("cancelled loop should return cleanly");

    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "expected cancellation within 500ms, took {elapsed:?}"
    );
    assert_eq!(res.turns_used, 1);
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            AgentLoopEvent::ToolEnd {
                call_id,
                success: false,
                ..
            } if call_id == "call_slow_1"
        )),
        "expected cancelled ToolEnd event for in-flight tool"
    );
}

#[tokio::test]
async fn failed_parent_turn_records_aborted_background_jobs_in_store_and_events() {
    struct SlowBgExecPort;
    impl WorkspaceExecPort for SlowBgExecPort {
        fn execute_tool(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            tool_name: String,
            _args: Value,
        ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(ToolExecutionOutput::ok(
                    &tool_name,
                    "never finishes",
                    30_000,
                ))
            })
        }
    }

    struct FailOnTurn2Llm {
        turn: std::sync::atomic::AtomicUsize,
    }
    impl AgentLlmPort for FailOnTurn2Llm {
        fn complete_turn<'a>(
            &'a self,
            _messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let n = self.turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    Ok(ToolChatCompletionOutput {
                        content: "Launching background web search...".into(),
                        tool_calls: vec![ToolCallRequest {
                            id: "call_bg_1".into(),
                            name: "web".into(),
                            arguments: json!({ "action": "search", "query": "sleep 30", "background": true }),
                            thought_signature: None,
                        }],
                        tokens_generated: 8,
                        tok_per_sec: 40.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    })
                } else {
                    Err(SymphonyError::Inference(
                        "no local model is currently loaded in llama-server".into(),
                    ))
                }
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("bg-abort-ws", dir.path().display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "BG abort test", "launch bg job", None)
        .unwrap();

    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(8192),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: dir.path().display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: true,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: Some(100),
        trust_profile_override: Some(symphony_core::permissions::TrustProfile::StandardDev),
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(SlowBgExecPort);
    let llm = FailOnTurn2Llm {
        turn: std::sync::atomic::AtomicUsize::new(0),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, None);
    let mut events = Vec::new();

    let err = run_agent_loop(
        &cfg,
        "You are a test agent.",
        "Run command",
        Vec::new(),
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| events.push(ev),
    )
    .await
    .expect_err("turn 2 failure should propagate error");
    assert!(err.to_string().contains("no local model"));

    assert!(
        events.iter().any(|ev| matches!(
            ev,
            AgentLoopEvent::BackgroundJobCompleted {
                tool_name,
                success: false,
                output_preview,
                ..
            } if tool_name == "web" && output_preview.contains("Aborted because parent agent turn failed")
        )),
        "expected failed BackgroundJobCompleted event for aborted background job"
    );

    let bundle = store.get_goal_bundle(goal.id).unwrap().unwrap();
    assert!(
        bundle.tool_invocations.iter().any(|t| t.tool_name == "web"
            && !t.success
            && t.output_preview
                .contains("Aborted because parent agent turn failed")),
        "expected persisted failed tool_invocation row for aborted background job"
    );
}

#[tokio::test]
async fn backgrounded_delegate_subtasks_streams_progress_while_waiting_reactively() {
    let dir = tempfile::tempdir().unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", dir.path().to_str().unwrap(), "main")
        .unwrap();
    let goal = store
        .create_goal(
            Some(ws.id),
            "Stream progress",
            "Delegate",
            Some(NodeId::new("node_conductor").unwrap()),
        )
        .unwrap();

    struct DelayedProgressDelegationPort;
    impl SubagentDelegationPort for DelayedProgressDelegationPort {
        fn delegate_subtasks(
            &self,
            _subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn delegate_subtasks_with_progress(
            &self,
            subtasks: Vec<SubagentTaskSpec>,
            call_id: String,
            progress_tx: Option<tokio::sync::mpsc::UnboundedSender<SubagentProgressUpdate>>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            Box::pin(async move {
                let title = subtasks
                    .first()
                    .map(|s| s.title.clone())
                    .unwrap_or_else(|| "Audit".into());
                if let Some(ref tx) = progress_tx {
                    let _ = tx.send(SubagentProgressUpdate {
                        call_id: call_id.clone(),
                        subagent_index: 0,
                        total_subagents: 1,
                        title: title.clone(),
                        allow_writes: false,
                        status: "running".into(),
                        worker_display_name: Some("Android".into()),
                        model_id: Some("gemma-4-e4b".into()),
                        tok_per_sec: None,
                        duration_ms: None,
                        tool_name: None,
                        tool_detail: None,
                        handoff_note: None,
                        output_preview: None,
                        turn: None,
                        max_turns: None,
                        tokens_generated: None,
                    });
                }
                // Wait past the 40ms background grace window so the tool detaches into `job-1`.
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                if let Some(ref tx) = progress_tx {
                    let _ = tx.send(SubagentProgressUpdate {
                        call_id: call_id.clone(),
                        subagent_index: 0,
                        total_subagents: 1,
                        title: title.clone(),
                        allow_writes: false,
                        status: "tool_call".into(),
                        worker_display_name: Some("Android".into()),
                        model_id: Some("gemma-4-e4b".into()),
                        tok_per_sec: None,
                        duration_ms: None,
                        tool_name: Some("read_file".into()),
                        tool_detail: Some("games/2048/script.js".into()),
                        handoff_note: None,
                        output_preview: None,
                        turn: None,
                        max_turns: None,
                        tokens_generated: None,
                    });
                    let _ = tx.send(SubagentProgressUpdate {
                        call_id,
                        subagent_index: 0,
                        total_subagents: 1,
                        title: title.clone(),
                        allow_writes: false,
                        status: "completed".into(),
                        worker_display_name: Some("Android".into()),
                        model_id: Some("gemma-4-e4b".into()),
                        tok_per_sec: Some(14.0),
                        duration_ms: Some(120),
                        tool_name: None,
                        tool_detail: None,
                        handoff_note: None,
                        output_preview: Some("Found 1 bug.".into()),
                        turn: None,
                        max_turns: None,
                        tokens_generated: None,
                    });
                }
                Ok(vec![SubagentTaskResult {
                    title,
                    allow_writes: false,
                    content: "Found 1 bug.".into(),
                    responder_display_name: "Android".into(),
                    model_id: "gemma-4-e4b".into(),
                    tok_per_sec: 14.0,
                    modified_files: Vec::new(),
                    routing_notes: Vec::new(),
                    turn_history: Vec::new(),
                    attachment_summary: Vec::new(),
                    yielded_partial_output: None,
                    prompt_tokens: None,
                    prefill_ms: None,
                    truncated: false,
                }])
            })
        }

        fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
            Box::pin(async {
                Ok(MeshStatusReport {
                    local_node_id: "node_conductor".into(),
                    local_display_name: "macOS".into(),
                    devices: vec![MeshDeviceStatus {
                        node_id: "node_android".into(),
                        display_name: "Android".into(),
                        online: true,
                        platform: Some(PlatformTarget::Android),
                        state: Some(NodeLifecycleState::ModelWarm),
                        share_enabled: true,
                        available_for_work: true,
                        capabilities: vec![NodeCapability::Inference],
                        loaded_model: Some("gemma-4-e4b".into()),
                        has_cached_models: true,
                        param_billions: 4,
                        context_length: 8_192,
                        bench_tok_per_sec: 14.0,
                        free_mem_mb: 4_000,
                        on_ac: Some(true),
                        battery_pct: Some(90),
                        thermal: Some(ThermalStatus::Nominal),
                        peak_silicon_temp_c: None,
                        battery_temp_c: None,
                        in_flight_slots: 0,
                        max_slots: 1,
                        peer_profile: None,
                    }],
                    active_delegations: Vec::new(),
                })
            })
        }

        fn active_delegations(&self) -> Vec<ActiveDelegationView> {
            Vec::new()
        }
    }

    struct WaitForDelegationLlm {
        turn: std::sync::atomic::AtomicUsize,
    }
    impl AgentLlmPort for WaitForDelegationLlm {
        fn complete_turn(
            &self,
            _messages: Vec<AgentChatMessage>,
            _tools: Vec<Value>,
        ) -> BoxFuture<'_, Result<ToolChatCompletionOutput>> {
            let t = self.turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                match t {
                    0 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "call_del".into(),
                            name: "delegate_subtasks".into(),
                            arguments: json!({
                                "subtasks": [{ "title": "Audit 2048", "prompt": "Check 2048" }]
                            }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 40.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    1 => Ok(ToolChatCompletionOutput {
                        content: "Waiting for delegated audit...".into(),
                        tool_calls: Vec::new(),
                        tokens_generated: 8,
                        tok_per_sec: 40.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                    _ => Ok(ToolChatCompletionOutput {
                        content: "All done.".into(),
                        tool_calls: Vec::new(),
                        tokens_generated: 5,
                        tok_per_sec: 40.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    }),
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(5),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: dir.path().display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: Some(40),
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let delegation_port: Arc<dyn SubagentDelegationPort> = Arc::new(DelayedProgressDelegationPort);
    let llm = WaitForDelegationLlm {
        turn: std::sync::atomic::AtomicUsize::new(0),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, None);
    let mut events = Vec::new();

    let res = run_agent_loop(
        &cfg,
        "You are a test agent.",
        "Delegate audit",
        Vec::new(),
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: Some(delegation_port),
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| events.push(ev),
    )
    .await
    .unwrap();

    assert_eq!(res.final_content, "All done.");
    assert!(
        events.iter().any(
            |ev| matches!(ev, AgentLoopEvent::ToolBackgrounded { job_id, .. } if job_id == "job-1")
        ),
        "expected delegate_subtasks to detach into job-1"
    );
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            AgentLoopEvent::SubagentProgress(u)
                if u.status == "tool_call" && u.tool_name.as_deref() == Some("read_file")
        )),
        "expected post-detach SubagentProgress tool_call event to stream during reactive wait"
    );
    assert!(
        events.iter().any(|ev| matches!(
            ev,
            AgentLoopEvent::SubagentProgress(u) if u.status == "completed"
        )),
        "expected post-detach SubagentProgress completed event to stream during reactive wait"
    );
}

#[tokio::test]
async fn delegate_subtasks_output_fits_parent_context_cap_without_dropping_tail() {
    struct VerboseBatchPort;
    impl SubagentDelegationPort for VerboseBatchPort {
        fn delegate_subtasks(
            &self,
            subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            Box::pin(async move {
                Ok(subtasks
                    .into_iter()
                    .enumerate()
                    .map(|(i, s)| SubagentTaskResult {
                        title: s.title,
                        allow_writes: s.allow_writes,
                        content: format!(
                            "FINDING_{}_START {} FINDING_{}_END",
                            i + 1,
                            "x".repeat(5_000),
                            i + 1
                        ),
                        responder_display_name: "macOS".into(),
                        model_id: "qwen4-35b".into(),
                        tok_per_sec: 48.0,
                        modified_files: Vec::new(),
                        routing_notes: vec!["Android skipped (busy 1/1)".into()],
                        turn_history: Vec::new(),
                        attachment_summary: Vec::new(),
                        yielded_partial_output: None,
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                    .collect())
            })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let port: Arc<dyn SubagentDelegationPort> = Arc::new(VerboseBatchPort);

    let items: Vec<Value> = (1..=10)
        .map(|i| json!({ "title": format!("Game {i}"), "prompt": format!("Scan game {i}") }))
        .collect();
    let out = execute_delegate_subtasks(
        port,
        exec_port,
        ws,
        repo.display().to_string(),
        json!({ "subtasks": items }),
        Some(65_536),
        None,
        false,
        false,
        "call-10-verbose".into(),
        None,
    )
    .await;
    assert!(out.success);
    assert!(out.output.contains("### Subagent 10: Game 10"));
    assert!(out.output.contains("FINDING_10_START"));

    // Passing through `cap_tool_output_for_context` must NOT amputate the tail subagent.
    let capped = super::context::cap_tool_output_for_context(&out.output, Some(65_536));
    assert!(
        capped.contains("### Subagent 10: Game 10") && capped.contains("FINDING_10_START"),
        "expected Subagent 10 to survive parent context cap; got len={}",
        capped.len()
    );
    assert!(
        !capped.contains("to fit 65536-token context window"),
        "delegate_subtasks output should already fit within cap_tool_output_for_context"
    );
}

#[tokio::test]
async fn agent_loop_surfaces_malformed_tool_args_error_without_executing() {
    struct MalformedArgsLlm {
        turn: std::sync::atomic::AtomicUsize,
        saw_error: std::sync::atomic::AtomicBool,
    }
    impl AgentLlmPort for MalformedArgsLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                let t = self.turn.fetch_add(1, Ordering::SeqCst);
                if t == 0 {
                    Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "bad-1".into(),
                            name: "grep_search".into(),
                            arguments: json!({
                                symphony_inference::MALFORMED_TOOL_ARGS_ERROR_KEY:
                                    "detected runaway repetition loop in tool call arguments for 'grep_search'"
                            }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    })
                } else {
                    if messages.iter().any(|m| {
                        m.role == "tool"
                            && m.content
                                .as_deref()
                                .is_some_and(|c| c.contains("runaway repetition loop"))
                    }) {
                        self.saw_error.store(true, Ordering::SeqCst);
                    }
                    Ok(ToolChatCompletionOutput {
                        content: "Recovered cleanly.".into(),
                        tool_calls: Vec::new(),
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    })
                }
            })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Malformed args", "Test recovery", None)
        .unwrap();

    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(32_768),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: true,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: Some(0),
        trust_profile_override: Some(symphony_core::permissions::TrustProfile::StandardDev),
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let llm = MalformedArgsLlm {
        turn: std::sync::atomic::AtomicUsize::new(0),
        saw_error: std::sync::atomic::AtomicBool::new(false),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, None);

    let res = run_agent_loop(
        &cfg,
        "You are a test agent.",
        "Find vx",
        Vec::new(),
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(res.final_content, "Recovered cleanly.");
    assert!(llm.saw_error.load(Ordering::SeqCst));
}

#[tokio::test]
async fn mesh_status_shows_android_battery_temp_and_guidance_specs() {
    struct RichProgressAndMeshPort;
    impl SubagentDelegationPort for RichProgressAndMeshPort {
        fn delegate_subtasks(
            &self,
            _subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
            Box::pin(async {
                Ok(MeshStatusReport {
                    local_node_id: "node_macos".into(),
                    local_display_name: "macOS".into(),
                    devices: vec![MeshDeviceStatus {
                        node_id: "node_android_phone".into(),
                        display_name: "Android".into(),
                        online: true,
                        platform: Some(PlatformTarget::Android),
                        state: Some(NodeLifecycleState::ModelWarm),
                        share_enabled: true,
                        available_for_work: true,
                        capabilities: vec![NodeCapability::Inference],
                        loaded_model: Some("gemma-4-e4b-it-qat-ud-q4_k_xl".into()),
                        has_cached_models: true,
                        param_billions: 4,
                        context_length: 8_192,
                        bench_tok_per_sec: 7.8,
                        free_mem_mb: 5_047,
                        on_ac: Some(true),
                        battery_pct: Some(91),
                        thermal: Some(ThermalStatus::Fair),
                        peak_silicon_temp_c: None,
                        battery_temp_c: Some(38.4),
                        in_flight_slots: 0,
                        max_slots: 1,
                        peer_profile: None,
                    }],
                    active_delegations: Vec::new(),
                })
            })
        }
    }

    struct InspectTelemetryLlm {
        turn: std::sync::atomic::AtomicUsize,
        saw_guidance_specs: std::sync::atomic::AtomicBool,
        saw_battery_temp: std::sync::atomic::AtomicBool,
    }
    impl AgentLlmPort for InspectTelemetryLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                let t = self.turn.fetch_add(1, Ordering::SeqCst);
                if t == 0 {
                    let tail_user = messages
                        .iter()
                        .rev()
                        .find(|m| m.role == "user")
                        .and_then(|m| m.content.as_deref())
                        .unwrap_or("");
                    if !tail_user.contains("8192 ctx")
                        && !tail_user.contains("7.8 tok/s")
                        && !tail_user.contains("Edge/Mobile Peer Sizing")
                        && !tail_user.contains("Live Mesh Fleet:")
                    {
                        self.saw_guidance_specs.store(true, Ordering::SeqCst);
                    }
                    return Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "mesh-1".into(),
                            name: "symphony_status".into(),
                            arguments: json!({"scope": "mesh"}),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "test-model".into(),
                        ..Default::default()
                    });
                }
                for m in &messages {
                    if m.role == "tool" {
                        let text = m.content.as_deref().unwrap_or("");
                        if m.tool_call_id.as_deref() == Some("mesh-1")
                            && text.contains("Fair (battery 38.4°C)")
                        {
                            self.saw_battery_temp.store(true, Ordering::SeqCst);
                        }
                    }
                }
                Ok(ToolChatCompletionOutput {
                    content: "Telemetry verified.".into(),
                    tool_calls: Vec::new(),
                    tokens_generated: 10,
                    tok_per_sec: 50.0,
                    model_id: "test-model".into(),
                    ..Default::default()
                })
            })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Rich telemetry", "Check Android", None)
        .unwrap();

    let cfg = AgentLoopConfig {
        max_turns: Some(6),
        context_length: Some(32_768),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: Some(50),
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let delegation_port: Arc<dyn SubagentDelegationPort> = Arc::new(RichProgressAndMeshPort);
    let llm = InspectTelemetryLlm {
        turn: std::sync::atomic::AtomicUsize::new(0),
        saw_guidance_specs: std::sync::atomic::AtomicBool::new(false),
        saw_battery_temp: std::sync::atomic::AtomicBool::new(false),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, None);

    let res = run_agent_loop(
        &cfg,
        "You are a test agent.",
        "Scan pong on Android",
        Vec::new(),
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: Some(delegation_port),
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(res.final_content, "Telemetry verified.");
    assert!(
        llm.saw_guidance_specs.load(Ordering::SeqCst),
        "expected prompts to stay mesh-agnostic without leaking remote peer telemetry"
    );
    assert!(
        llm.saw_battery_temp.load(Ordering::SeqCst),
        "expected get_mesh_status to show Android battery_temp_c"
    );
}

#[test]
fn render_subagent_user_prompt_waterfills_small_files_and_scales_by_worker_ctx() {
    let files = vec![
        SubagentAttachedFile {
            path: "games/2048/index.html".into(),
            content: Some(format!("<html>{}END_HTML</html>", "a".repeat(2_000))),
            truncated_by_tool: false,
            status_note: None,
        },
        SubagentAttachedFile {
            path: "games/2048/script.js".into(),
            content: Some(format!("// head\n{}END_JS", "b".repeat(8_600))),
            truncated_by_tool: false,
            status_note: None,
        },
    ];

    // 8K worker (9,830-char budget): index.html takes ~2,021 chars, leaving ~7,809 chars for
    // script.js via water-filling (far better than equal split's 4,915 chars!).
    let mobile_prompt =
        super::context::render_subagent_user_prompt("Scan 2048", &files, Some(8_192));
    assert!(mobile_prompt.contains("END_HTML"));
    assert!(!mobile_prompt.contains("END_JS"));
    assert!(mobile_prompt.contains("partially truncated to fit the initial attachment budget"));
    assert!(
        mobile_prompt.len() > 9_500 && mobile_prompt.len() < 11_000,
        "expected water-filled 8K prompt to utilize nearly full ~9.8K budget, got {}",
        mobile_prompt.len()
    );

    // 65K worker (48,000-char budget): both files fit 100% with no truncation note.
    let desktop_prompt =
        super::context::render_subagent_user_prompt("Scan 2048", &files, Some(65_536));
    assert!(desktop_prompt.contains("END_HTML"));
    assert!(desktop_prompt.contains("END_JS"));
    assert!(!desktop_prompt.contains("partially truncated to fit the initial attachment budget"));
}

#[test]
fn render_subagent_user_prompt_snaps_to_line_boundary_and_emits_continuation_summary() {
    let mut numbered_js = String::from("File: games/pong/script.js (lines 1-300 of 300)\n");
    for i in 1..=300 {
        numbered_js.push_str(&format!(
            "{i:>5} | const line_{i:03} = \"{}\";\n",
            "x".repeat(40)
        ));
    }
    let html = "File: games/pong/index.html (lines 1-2 of 2)\n    1 | <html>\n    2 | </html>\n"
        .to_string();

    let files = vec![
        SubagentAttachedFile {
            path: "games/pong/index.html".into(),
            content: Some(html),
            truncated_by_tool: false,
            status_note: None,
        },
        SubagentAttachedFile {
            path: "games/pong/script.js".into(),
            content: Some(numbered_js),
            truncated_by_tool: false,
            status_note: None,
        },
    ];

    let rendered =
        super::context::render_subagent_user_prompt_with_summary("Scan pong", &files, Some(8_192));
    // Must snap cleanly at a line boundary (no dangling partial line right before `[Note:`).
    let js_section = rendered
        .prompt
        .split("--- File: `games/pong/script.js` ---\n")
        .nth(1)
        .expect("script.js section");
    let before_note = js_section
        .split("\n[Note:")
        .next()
        .expect("truncation note");
    let last_line = before_note.lines().last().expect("last delivered line");
    assert!(
        last_line.ends_with("\";"),
        "expected clean line-boundary clip ending with complete statement, got: {last_line:?}"
    );
    assert!(
        rendered.prompt.contains("delivered lines 1-")
            && rendered
                .prompt
                .contains(" of 300). Call `read_file` with `start_line=")
            && rendered.prompt.contains("end_line="),
        "expected explicit line-range continuation hint in prompt: {}",
        rendered.prompt
    );
    assert_eq!(rendered.attachment_summaries.len(), 2);
    assert_eq!(
        rendered.attachment_summaries[0],
        "games/pong/index.html (1-2/2)"
    );
    assert!(
        rendered.attachment_summaries[1].starts_with("games/pong/script.js (1-")
            && rendered.attachment_summaries[1].ends_with("/300 truncated)"),
        "unexpected script.js summary: {:?}",
        rendered.attachment_summaries
    );
}

#[test]
fn parse_target_file_spec_handles_line_ranges_and_plain_paths() {
    assert_eq!(
        super::context::parse_target_file_spec("games/pong/script.js"),
        ("games/pong/script.js".into(), None)
    );
    assert_eq!(
        super::context::parse_target_file_spec("games/pong/script.js:1-200"),
        ("games/pong/script.js".into(), Some((1, 200)))
    );
    assert_eq!(
        super::context::parse_target_file_spec("games/pong/script.js:201-399"),
        ("games/pong/script.js".into(), Some((201, 399)))
    );
    assert_eq!(
        super::context::parse_target_file_spec("games/pong/script.js:42"),
        ("games/pong/script.js".into(), Some((42, 42)))
    );
    assert_eq!(
        super::context::parse_target_file_spec("games/pong/script.js:200-100"),
        ("games/pong/script.js:200-100".into(), None)
    );
    assert_eq!(
        super::context::parse_target_file_spec("src/foo:bar.rs"),
        ("src/foo:bar.rs".into(), None)
    );
}

#[tokio::test]
async fn delegate_subtasks_supports_line_ranged_target_files_grounding_prompt_and_attached_trace() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().to_path_buf();
    let mut lines = String::new();
    for i in 1..=300 {
        lines.push_str(&format!("const line_{i:03} = {i};\n"));
    }
    std::fs::write(repo.join("script.js"), &lines).unwrap();

    let ws = RegisteredWorkspace {
        id: Uuid::new_v4(),
        name: "pong-ws".into(),
        root_path: repo.display().to_string(),
        default_branch: "main".into(),
        test_command: None,
        owner_node_id: None,
        owner_display_name: None,
        owner_platform: None,
        created_at: chrono::Utc::now(),
    };
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);

    struct CaptureSpecsPort {
        captured: std::sync::Mutex<Vec<SubagentTaskSpec>>,
    }
    impl SubagentDelegationPort for CaptureSpecsPort {
        fn delegate_subtasks(
            &self,
            subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            let mut results = Vec::new();
            let mut guard = self.captured.lock().unwrap();
            for s in subtasks {
                let rendered = super::context::render_subagent_user_prompt_with_summary(
                    s.base_user_prompt.as_deref().unwrap_or(&s.user_prompt),
                    &s.attached_files,
                    Some(8_192),
                );
                guard.push(s.clone());
                results.push(SubagentTaskResult {
                    title: s.title,
                    allow_writes: s.allow_writes,
                    content: "No verified bugs found in lines 151-220.".into(),
                    responder_display_name: "Android".into(),
                    model_id: "gemma-4-e4b".into(),
                    tok_per_sec: 8.5,
                    modified_files: Vec::new(),
                    routing_notes: Vec::new(),
                    turn_history: vec![
                        "Turn 1: Android (gemma-4-e4b, 80 tok, 8.5 tok/s) -> final response".into(),
                    ],
                    attachment_summary: rendered.attachment_summaries,
                    yielded_partial_output: None,
                    prompt_tokens: None,
                    prefill_ms: None,
                    truncated: false,
                });
            }
            Box::pin(async move { Ok(results) })
        }
    }

    let port = Arc::new(CaptureSpecsPort {
        captured: std::sync::Mutex::new(Vec::new()),
    });

    // 1. Read-only researcher with line-ranged target_files receives only lines 151-220,
    //    no false truncation warning, verbatim-line grounding prompt, and `[Attached: ...]` trace.
    let out = execute_delegate_subtasks(
        port.clone(),
        exec_port.clone(),
        ws.clone(),
        repo.display().to_string(),
        json!({
            "subtasks": [{
                "title": "Audit back half",
                "role": "researcher",
                "prompt": "Check physics",
                "target_files": ["script.js:151-220"]
            }]
        }),
        Some(65_536),
        None,
        false,
        false,
        "call-ranged-1".into(),
        None,
    )
    .await;
    assert!(out.success, "unexpected error: {}", out.output);
    assert!(
        out.output.contains("[Attached: script.js (151-220/300)]"),
        "expected [Attached: ...] coverage line, got: {}",
        out.output
    );

    {
        let specs = port.captured.lock().unwrap();
        assert_eq!(specs.len(), 1);
        assert!(specs[0].user_prompt.contains("const line_151 = 151;"));
        assert!(specs[0].user_prompt.contains("const line_220 = 220;"));
        assert!(!specs[0].user_prompt.contains("const line_150 = 150;"));
        assert!(!specs[0].user_prompt.contains("const line_221 = 221;"));
        assert!(!specs[0].user_prompt.contains("partially truncated"));
        assert!(
            specs[0]
                .system_prompt
                .contains("quote the exact verbatim source line(s)"),
            "expected verbatim-line grounding instruction in researcher prompt: {}",
            specs[0].system_prompt
        );
    }

    // 2. Write-enabled coders claiming two ranges of the same file must still be rejected as overlapping.
    let overlap = execute_delegate_subtasks(
        port,
        exec_port,
        ws,
        repo.display().to_string(),
        json!({
            "allow_writes": true,
            "subtasks": [
                { "title": "Edit A", "role": "coder", "prompt": "Edit top", "target_files": ["script.js:1-150"] },
                { "title": "Edit B", "role": "coder", "prompt": "Edit bottom", "target_files": ["script.js:151-300"] }
            ]
        }),
        Some(65_536),
        None,
        false,
        false,
        "call-ranged-overlap".into(),
        None,
    )
    .await;
    assert!(!overlap.success);
    assert!(overlap
        .output
        .contains("overlapping write target_file 'script.js'"));
}

#[tokio::test]
async fn history_and_turn_think_blocks_are_stripped_from_llm_messages_while_emitted_to_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("game.js"), "const TILE = 32;\n").unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Think strip", "Enhance game.js", None)
        .unwrap();

    struct ThinkSpyLlm {
        step: AtomicUsize,
        captured_turns: std::sync::Mutex<Vec<Vec<AgentChatMessage>>>,
    }

    impl AgentLlmPort for ThinkSpyLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let turn = self.step.fetch_add(1, Ordering::SeqCst);
            self.captured_turns.lock().unwrap().push(messages);
            Box::pin(async move {
                if turn == 0 {
                    let huge_thought = "draft_plan ".repeat(400);
                    Ok(ToolChatCompletionOutput {
                        content: format!("<think>{huge_thought}</think>\nReading game.js now."),
                        tool_calls: vec![ToolCallRequest {
                            id: "r1".into(),
                            name: "read_file".into(),
                            arguments: json!({"path": "game.js"}),
                            thought_signature: None,
                        }],
                        tokens_generated: 500,
                        tok_per_sec: 45.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    })
                } else {
                    Ok(ToolChatCompletionOutput {
                        content: "Done enhancing game.js.".into(),
                        tool_calls: vec![],
                        tokens_generated: 12,
                        tok_per_sec: 45.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    })
                }
            })
        }
    }

    let history = vec![
        AgentChatMessage::user("Earlier question"),
        AgentChatMessage::assistant("<think>ONLY_REASONING_HISTORY_SECRET</think>"),
        AgentChatMessage::assistant("<think>OLD_THINK_SECRET</think>\nVisible earlier answer."),
    ];

    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let llm = ThinkSpyLlm {
        step: AtomicUsize::new(0),
        captured_turns: std::sync::Mutex::new(Vec::new()),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));
    let mut ui_deltas: Vec<String> = Vec::new();

    let res = run_agent_loop(
        &cfg,
        "You are a coder.",
        "Enhance game.js",
        history,
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| {
            if let AgentLoopEvent::TextDelta { delta } = ev {
                ui_deltas.push(delta);
            }
        },
    )
    .await
    .unwrap();

    assert!(res.final_content.contains("Done enhancing"));
    // Live UI deltas MUST still include `<think>` for user visibility.
    assert!(
        ui_deltas.iter().any(|d| d.contains("<think>draft_plan")),
        "expected UI TextDelta to preserve live <think> stream"
    );

    let turns = llm.captured_turns.lock().unwrap();
    assert_eq!(turns.len(), 2);
    for (idx, msgs) in turns.iter().enumerate() {
        let joined: String = msgs
            .iter()
            .filter_map(|m| m.content.as_deref())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !joined.contains("ONLY_REASONING_HISTORY_SECRET"),
            "turn {idx} leaked think-only history block"
        );
        assert!(
            !joined.contains("OLD_THINK_SECRET"),
            "turn {idx} leaked old <think> block from history"
        );
        assert!(
            joined.contains("Visible earlier answer."),
            "turn {idx} dropped visible history text"
        );
        assert!(
            !joined.contains("draft_plan"),
            "turn {idx} leaked Turn-0 <think> block into prompt history"
        );
    }
    let turn1_assistant = turns[1]
        .iter()
        .find(|m| m.role == "assistant" && m.tool_calls.is_some())
        .expect("turn 1 should contain Turn 0 tool-calling assistant message");
    assert_eq!(
        turn1_assistant.content.as_deref(),
        Some("Reading game.js now.")
    );
}

#[tokio::test]
async fn truncated_empty_think_turn_exits_with_visible_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Repeated truncation", "Analyze repo", None)
        .unwrap();

    struct AlwaysTruncatedThinkLlm {
        calls: AtomicUsize,
    }

    impl AgentLlmPort for AlwaysTruncatedThinkLlm {
        fn complete_turn<'a>(
            &'a self,
            _messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                Ok(ToolChatCompletionOutput {
                    content: "<think>Endless reasoning cut off mid-sentence</think>\n\n".into(),
                    tool_calls: vec![],
                    tokens_generated: 512,
                    tok_per_sec: 30.0,
                    model_id: "mock".into(),
                    prompt_tokens: Some(7_680),
                    cached_prompt_tokens: None,
                    prefill_ms: Some(100),
                    truncated: true,
                })
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: None,
        context_length: Some(8_192),
        thinking_level: None,
        read_only: true,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let llm = AlwaysTruncatedThinkLlm {
        calls: AtomicUsize::new(0),
    };
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    let res = run_agent_loop(
        &cfg,
        "You are a researcher.",
        "Analyze repo",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(llm.calls.load(Ordering::SeqCst), 1);
    assert!(
        res.final_content
            .contains("Generation was truncated by the model's context/output limit"),
        "expected visible truncation notice when generation is truncated before visible output, got: {}",
        res.final_content
    );
}

#[test]
fn small_context_tool_output_limit_and_tool_aware_capping() {
    use super::context::{cap_tool_output_for_context_named, tool_output_context_char_limit};

    // <= 16K uses 25% single-tool budget; > 16K preserves 35% (clamped to MAX_TOOL_OUTPUT_CHARS).
    assert_eq!(tool_output_context_char_limit(Some(4_096)), Some(3_072));
    assert_eq!(tool_output_context_char_limit(Some(8_192)), Some(6_144));
    assert_eq!(tool_output_context_char_limit(Some(16_384)), Some(12_288));
    assert_eq!(tool_output_context_char_limit(Some(32_768)), Some(32_000));

    // Command/verification output preserves head + tail errors instead of amputating the end.
    let mut log_lines = vec!["FAILED in 120ms (`cargo test`, exit Some(1))".to_string()];
    for i in 0..300 {
        log_lines.push(format!(
            "verbose output line {i:03} with diagnostic padding"
        ));
    }
    log_lines.push("error[E0425]: cannot find value `missing_ident` in this scope".to_string());
    let big_log = log_lines.join("\n");

    let capped_cmd = cap_tool_output_for_context_named("run_tests", false, &big_log, Some(4_096));
    assert!(capped_cmd.starts_with("FAILED in 120ms"));
    assert!(capped_cmd.contains("cannot find value `missing_ident`"));
    assert!(capped_cmd.contains("truncated"));

    // `read_file` truncates at line boundary with a `start_line` continuation hint.
    let mut file_lines = vec!["File: src/main.rs (lines 1-200 of 200)".to_string()];
    for i in 1..=200 {
        file_lines.push(format!(
            "{i:4} | fn helper_{i:03}() -> usize {{ {i} + 42 }}"
        ));
    }
    let big_file = file_lines.join("\n");

    let capped_read = cap_tool_output_for_context_named("read_file", true, &big_file, Some(4_096));
    assert!(capped_read.contains("call `read_file` with `start_line="));
    assert!(capped_read.contains("of 200"));
}

#[test]
fn recall_context_tool_is_removed_from_registry() {
    let reg = ToolRegistry::with_builtins();
    assert!(
        reg.get("recall_context").is_none(),
        "recall_context should not be registered as a built-in tool"
    );
    assert!(
        reg.get("compact_context").is_none(),
        "compact_context should not be registered as a built-in tool"
    );
}

#[tokio::test]
async fn cyclic_same_file_reads_trigger_nudge_and_graceful_wrap_up() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let script = (1..=500)
        .map(|i| format!("var line_{i} = {i};\n"))
        .collect::<String>();
    std::fs::write(repo.join("script.js"), &script).unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Cyclic reads", "Improve script.js", None)
        .unwrap();

    struct CyclicReadLlm {
        step: AtomicUsize,
        saw_nudge: std::sync::atomic::AtomicBool,
        saw_wrap_up_without_tools: std::sync::atomic::AtomicBool,
    }

    impl AgentLlmPort for CyclicReadLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let turn = self.step.fetch_add(1, Ordering::SeqCst);
            if messages.iter().any(|m| {
                m.role == "user"
                    && m.content
                        .as_deref()
                        .unwrap_or("")
                        .contains("without making any edits. Stop re-reading")
            }) {
                self.saw_nudge.store(true, Ordering::SeqCst);
            }
            if openai_tools.is_empty() {
                self.saw_wrap_up_without_tools.store(true, Ordering::SeqCst);
                return Box::pin(async move {
                    Ok(ToolChatCompletionOutput {
                        content: "Wrapped up after cyclic read guard.".into(),
                        tool_calls: vec![],
                        tokens_generated: 10,
                        tok_per_sec: 40.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    })
                });
            }
            // Vary start_line/end_line every turn so consecutive_duplicate_turns never fires.
            let start_line = 1 + (turn * 25);
            Box::pin(async move {
                Ok(ToolChatCompletionOutput {
                    content: String::new(),
                    tool_calls: vec![ToolCallRequest {
                        id: format!("r_{turn}"),
                        name: "read_file".into(),
                        arguments: json!({
                            "path": "script.js",
                            "start_line": start_line,
                            "end_line": start_line + 20,
                        }),
                        thought_signature: None,
                    }],
                    tokens_generated: 10,
                    tok_per_sec: 40.0,
                    model_id: "mock".into(),
                    ..Default::default()
                })
            })
        }
    }

    let llm = CyclicReadLlm {
        step: AtomicUsize::new(0),
        saw_nudge: std::sync::atomic::AtomicBool::new(false),
        saw_wrap_up_without_tools: std::sync::atomic::AtomicBool::new(false),
    };
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));
    let cfg = AgentLoopConfig {
        max_turns: Some(30),
        context_length: Some(65_536),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let res = run_agent_loop(
        &cfg,
        "You are a coding assistant.",
        "Improve script.js",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .expect("loop should wrap up cleanly");

    assert!(
        llm.saw_nudge.load(Ordering::SeqCst),
        "expected cyclic read nudge after 8 reads of the same file"
    );
    assert!(
        llm.saw_wrap_up_without_tools.load(Ordering::SeqCst),
        "expected graceful wrap-up turn with tools disabled after 14 reads of the same file"
    );
    assert_eq!(res.tool_calls_executed, SAME_FILE_READ_WRAP_UP_THRESHOLD);
    assert_eq!(res.final_content, "Wrapped up after cyclic read guard.");
}

#[test]
fn concurrent_safe_tools_are_all_read_only_in_registry() {
    let reg = ToolRegistry::with_builtins();
    for tool in reg.list_all() {
        if is_concurrent_safe_tool(&tool.name, &Value::Null) {
            assert!(
                tool.is_read_only(),
                "concurrent-safe tool '{}' must only require Read/Network permissions, got {:?}",
                tool.name,
                tool.permissions
            );
        }
    }
    assert!(is_concurrent_safe_tool("file", &json!({"action": "read"})));
    assert!(!is_concurrent_safe_tool("file", &json!({"action": "edit"})));
    assert!(!is_concurrent_safe_tool(
        "file",
        &json!({"action": "delete"})
    ));
    assert!(is_concurrent_safe_tool(
        "memories",
        &json!({"action": "list"})
    ));
    assert!(is_concurrent_safe_tool(
        "memories",
        &json!({"action": "search", "query": "arch"})
    ));
    assert!(is_concurrent_safe_tool(
        "memory",
        &json!({"action": "read", "key": "arch"})
    ));
    assert!(!is_concurrent_safe_tool(
        "memory",
        &json!({"action": "write", "key": "arch", "content": "x"})
    ));
    assert!(!is_concurrent_safe_tool(
        "memory",
        &json!({"action": "edit", "key": "arch"})
    ));
    assert!(!is_concurrent_safe_tool(
        "memory",
        &json!({"action": "delete", "key": "arch"})
    ));
    assert!(is_concurrent_safe_tool("git", &json!({"action": "status"})));
    assert!(!is_concurrent_safe_tool(
        "git",
        &json!({"action": "commit"})
    ));
}

#[tokio::test]
async fn scoped_memory_defaults_to_conversation_and_injects_on_next_turn() {
    let dir = tempfile::tempdir().unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("mem-test", dir.path().to_str().unwrap(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Scoped memory", "Test working memory", None)
        .unwrap();

    struct WorkspaceMemoryMockLlm {
        turn: AtomicUsize,
        saw_workspace_memory_in_turn: std::sync::atomic::AtomicBool,
        saw_recall_workspace: std::sync::atomic::AtomicBool,
    }

    impl AgentLlmPort for WorkspaceMemoryMockLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<serde_json::Value>,
        ) -> BoxFuture<'a, symphony_core::error::Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                let n = self.turn.fetch_add(1, Ordering::SeqCst);
                if let Some(user_turn) = messages
                    .iter()
                    .rev()
                    .find(|m| m.role == "user")
                    .and_then(|m| m.content.as_deref())
                {
                    if user_turn.contains("Workspace Memories (")
                        && user_turn.contains("- `active-hypothesis`")
                        && !user_turn.contains("race in worker loop")
                    {
                        self.saw_workspace_memory_in_turn
                            .store(true, Ordering::SeqCst);
                    }
                }
                if messages.iter().any(|m| {
                    m.role == "tool"
                        && m.content.as_deref().is_some_and(|c| {
                            c.contains("Workspace Memories:")
                                && c.contains("`active-hypothesis`")
                                && c.contains("`repo-rule`")
                                && !c.contains("race in worker loop")
                        })
                }) && messages.iter().any(|m| {
                    m.role == "tool"
                        && m.content.as_deref().is_some_and(|c| {
                            c.contains("Workspace Memory `active-hypothesis`")
                                && c.contains("race in worker loop")
                        })
                }) {
                    self.saw_recall_workspace.store(true, Ordering::SeqCst);
                }

                match n {
                    0 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![
                            ToolCallRequest {
                                id: "m1".into(),
                                name: "memory".into(),
                                arguments: json!({
                                    "action": "write",
                                    "key": "active-hypothesis",
                                    "content": "race in worker loop"
                                }),
                                thought_signature: None,
                            },
                            ToolCallRequest {
                                id: "m2".into(),
                                name: "memory".into(),
                                arguments: json!({
                                    "action": "write",
                                    "key": "repo-rule",
                                    "content": "always run cargo fmt"
                                }),
                                thought_signature: None,
                            },
                        ],
                        tokens_generated: 20,
                        tok_per_sec: 40.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    }),
                    1 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![
                            ToolCallRequest {
                                id: "m3".into(),
                                name: "memories".into(),
                                arguments: json!({"action": "list"}),
                                thought_signature: None,
                            },
                            ToolCallRequest {
                                id: "m4".into(),
                                name: "memory".into(),
                                arguments: json!({
                                    "action": "read",
                                    "key": "active-hypothesis"
                                }),
                                thought_signature: None,
                            },
                        ],
                        tokens_generated: 10,
                        tok_per_sec: 40.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    }),
                    _ => Ok(ToolChatCompletionOutput {
                        content: "Done.".into(),
                        tool_calls: vec![],
                        tokens_generated: 5,
                        tok_per_sec: 40.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    }),
                }
            })
        }
    }

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let reg = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(dir.path()));
    let cfg = AgentLoopConfig {
        max_turns: Some(6),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: true,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: dir.path().to_str().unwrap().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let llm1 = WorkspaceMemoryMockLlm {
        turn: AtomicUsize::new(0),
        saw_workspace_memory_in_turn: std::sync::atomic::AtomicBool::new(false),
        saw_recall_workspace: std::sync::atomic::AtomicBool::new(false),
    };
    let _ = run_agent_loop(
        &cfg,
        "You are a coding agent.",
        "Investigate bug",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm1,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert!(llm1.saw_recall_workspace.load(Ordering::SeqCst));
    assert_eq!(store.list_workspace_memories(ws.id, None).unwrap().len(), 2);

    // Next user turn should inject workspace memory into the turn context
    let llm2 = WorkspaceMemoryMockLlm {
        turn: AtomicUsize::new(2),
        saw_workspace_memory_in_turn: std::sync::atomic::AtomicBool::new(false),
        saw_recall_workspace: std::sync::atomic::AtomicBool::new(false),
    };
    let _ = run_agent_loop(
        &cfg,
        "You are a coding agent.",
        "Continue",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm2,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert!(
        llm2.saw_workspace_memory_in_turn.load(Ordering::SeqCst),
        "expected workspace memory to be injected into next turn's context"
    );
}

#[tokio::test]
async fn load_skill_keeps_openai_tools_invariant_on_small_context_and_respects_runtime_exclusions()
{
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\n",
    )
    .unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("skill-invariant-ws", dir.path().to_str().unwrap(), "main")
        .unwrap();
    let goal = store
        .create_goal(
            Some(ws.id),
            "Skill invariance",
            "explore codebase then load skills",
            None,
        )
        .unwrap();

    struct SkillInvariantMockLlm {
        turn: AtomicUsize,
        tool_lists: Arc<std::sync::Mutex<Vec<Vec<String>>>>,
        saw_mesh_rejection: std::sync::atomic::AtomicBool,
    }

    impl AgentLlmPort for SkillInvariantMockLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            openai_tools: Vec<serde_json::Value>,
        ) -> BoxFuture<'a, symphony_core::error::Result<ToolChatCompletionOutput>> {
            let tool_lists = Arc::clone(&self.tool_lists);
            Box::pin(async move {
                let t = self.turn.fetch_add(1, Ordering::SeqCst);
                let names: Vec<String> = openai_tools
                    .iter()
                    .filter_map(|v| v["function"]["name"].as_str())
                    .map(str::to_string)
                    .collect();
                tool_lists.lock().unwrap().push(names);
                if t == 2 {
                    let rejected = messages.iter().any(|m| {
                        m.role == "tool"
                            && m.content.as_deref().is_some_and(|c| {
                                c.contains("mesh-delegation") && c.contains("not found")
                            })
                    });
                    self.saw_mesh_rejection.store(rejected, Ordering::SeqCst);
                }
                match t {
                    0 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "call-load-dep".into(),
                            name: "load_skill".into(),
                            arguments: json!({ "name": "dependency-upgrader" }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 40.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    }),
                    1 => Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "call-load-mesh".into(),
                            name: "load_skill".into(),
                            arguments: json!({ "name": "mesh-delegation" }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 40.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    }),
                    _ => Ok(ToolChatCompletionOutput {
                        content: "Checked skills.".into(),
                        tool_calls: vec![],
                        tokens_generated: 10,
                        tok_per_sec: 40.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    }),
                }
            })
        }
    }

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let reg = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(dir.path()));
    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(8_192),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: dir.path().to_str().unwrap().to_string(),
        include_xml_tool_guide: true,
        allow_web_tools: true,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let tool_lists = Arc::new(std::sync::Mutex::new(Vec::new()));
    let llm = SkillInvariantMockLlm {
        turn: AtomicUsize::new(0),
        tool_lists: Arc::clone(&tool_lists),
        saw_mesh_rejection: std::sync::atomic::AtomicBool::new(false),
    };

    let _ = run_agent_loop(
        &cfg,
        "You are a coding agent.",
        "explore codebase layout",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    let captured = tool_lists.lock().unwrap();
    assert_eq!(captured.len(), 3);
    assert!(captured[0].iter().any(|t| t == "web"));
    assert_eq!(
        captured[0], captured[1],
        "openai_tools must stay invariant across load_skill even on 8K context"
    );
    assert_eq!(captured[0], captured[2]);
    assert!(
        llm.saw_mesh_rejection.load(Ordering::SeqCst),
        "load_skill('mesh-delegation') must report not found now that mesh-delegation is removed"
    );
}

#[tokio::test]
async fn progressive_disclosure_skill_loading_indexes_without_eager_injection_and_loads_on_demand()
{
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\n",
    )
    .unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("prog-skill-ws", dir.path().to_str().unwrap(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Progressive skills", "debug rust panic", None)
        .unwrap();

    struct InspectAndLoadSkillLlm {
        turn: AtomicUsize,
        captured_messages: std::sync::Mutex<Vec<AgentChatMessage>>,
        saw_loaded_skill_body: std::sync::atomic::AtomicBool,
    }
    impl AgentLlmPort for InspectAndLoadSkillLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let t = self.turn.fetch_add(1, Ordering::SeqCst);
            if t == 0 {
                *self.captured_messages.lock().unwrap() = messages;
                Box::pin(async {
                    Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "call-load-skill-1".into(),
                            name: "load_skill".into(),
                            arguments: serde_json::json!({ "name": "bug-hunter-debugger" }),
                            thought_signature: None,
                        }],
                        tokens_generated: 8,
                        tok_per_sec: 40.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    })
                })
            } else {
                let saw_body = messages.iter().any(|m| {
                    m.role == "tool"
                        && m.content
                            .as_deref()
                            .is_some_and(|c| c.contains("# Skill: bug-hunter-debugger"))
                });
                self.saw_loaded_skill_body.store(saw_body, Ordering::SeqCst);
                Box::pin(async {
                    Ok(ToolChatCompletionOutput {
                        content: "done".into(),
                        tool_calls: vec![],
                        tokens_generated: 4,
                        tok_per_sec: 40.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    })
                })
            }
        }
    }

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let reg = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(dir.path()));
    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(32_768),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: dir.path().to_str().unwrap().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let llm = InspectAndLoadSkillLlm {
        turn: AtomicUsize::new(0),
        captured_messages: std::sync::Mutex::new(Vec::new()),
        saw_loaded_skill_body: std::sync::atomic::AtomicBool::new(false),
    };
    let mut loaded_events = Vec::new();
    let mut snapshot = None;
    let res = run_agent_loop(
        &cfg,
        "Base prompt.",
        "fix this rust clippy panic bug and refactor",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| match ev {
            AgentLoopEvent::SkillLoaded { skill_name, .. } => loaded_events.push(skill_name),
            AgentLoopEvent::SessionContextLoaded { snapshot: snap } => snapshot = Some(snap),
            _ => {}
        },
    )
    .await
    .unwrap();

    let captured = llm.captured_messages.lock().unwrap();
    let system_prompt = captured[0].content.as_deref().unwrap_or("");
    assert!(
        system_prompt.contains("Available Skills (call `load_skill`"),
        "system prompt should include the progressive-disclosure skill index"
    );
    assert!(system_prompt.contains("bug-hunter-debugger"));
    assert!(system_prompt.contains("rust-systems-engineer"));
    for msg in captured.iter() {
        let body = msg.content.as_deref().unwrap_or("");
        assert!(
            !body.contains("### Active Skill:"),
            "skills must not be eagerly injected into turn context: {body}"
        );
    }
    let snap = snapshot.expect("expected SessionContextLoaded snapshot");
    assert!(
        snap.skills.iter().all(|s| !s.auto_loaded),
        "no skills should be marked auto_loaded under pure progressive disclosure"
    );
    assert!(
        llm.saw_loaded_skill_body.load(Ordering::SeqCst),
        "explicit load_skill tool call must deliver full skill instructions"
    );
    assert_eq!(
        loaded_events,
        vec!["bug-hunter-debugger".to_string()],
        "SkillLoaded should fire only for explicit load_skill calls"
    );
    assert_eq!(res.loaded_skills, vec!["bug-hunter-debugger".to_string()]);
}

#[tokio::test]
async fn disabled_load_skill_tool_omits_skill_index_from_system_prompt_and_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("no-load-skill", dir.path().to_str().unwrap(), "main")
        .unwrap();
    let goal1 = store
        .create_goal(Some(ws.id), "No load_skill plain", "hello", None)
        .unwrap();
    let goal2 = store
        .create_goal(Some(ws.id), "No load_skill auto", "refactor", None)
        .unwrap();

    struct CaptureSystemLlm {
        system_prompt: std::sync::Mutex<String>,
    }
    impl AgentLlmPort for CaptureSystemLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<serde_json::Value>,
        ) -> BoxFuture<'a, symphony_core::error::Result<ToolChatCompletionOutput>> {
            if let Some(sys) = messages.first().and_then(|m| m.content.clone()) {
                *self.system_prompt.lock().unwrap() = sys;
            }
            Box::pin(async move {
                Ok(ToolChatCompletionOutput {
                    content: "ok".into(),
                    tool_calls: vec![],
                    tokens_generated: 2,
                    tok_per_sec: 40.0,
                    model_id: "mock".into(),
                    ..Default::default()
                })
            })
        }
    }

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let disabled = std::collections::BTreeSet::from(["load_skill".to_string()]);
    let reg = ToolRegistry::with_builtins_and_disabled(&disabled);
    let catalog = SkillCatalog::discover(None, Some(dir.path()));

    // 1. Plain prompt (no auto-match): no skill index in system prompt, empty skills in snapshot.
    let llm1 = CaptureSystemLlm {
        system_prompt: std::sync::Mutex::new(String::new()),
    };
    let cfg1 = AgentLoopConfig {
        max_turns: Some(2),
        context_length: Some(32_768),
        thinking_level: None,
        read_only: false,
        goal_id: goal1.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: dir.path().to_str().unwrap().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };
    let mut snapshot1 = None;
    let _ = run_agent_loop(
        &cfg1,
        "Base prompt.",
        "say hi",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm1,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| {
            if let AgentLoopEvent::SessionContextLoaded { snapshot } = ev {
                snapshot1 = Some(snapshot);
            }
        },
    )
    .await
    .unwrap();
    let sys1 = llm1.system_prompt.lock().unwrap().clone();
    assert!(
        !sys1.contains("Available Skills (call `load_skill`"),
        "skill index must be omitted when load_skill is disabled: {sys1}"
    );
    let snap1 = snapshot1.expect("expected SessionContextLoaded snapshot");
    assert!(
        !snap1.tools.iter().any(|t| t.name == "load_skill"),
        "load_skill must not appear in snapshot tools"
    );
    assert!(
        snap1.skills.is_empty(),
        "snapshot skills should be empty when load_skill is disabled and nothing auto-loaded: {:?}",
        snap1.skills
    );

    // 2. Prompt with skill keywords: still no index and no auto-loaded skills in snapshot when load_skill is disabled.
    let llm2 = CaptureSystemLlm {
        system_prompt: std::sync::Mutex::new(String::new()),
    };
    let cfg2 = AgentLoopConfig {
        goal_id: goal2.id,
        ..cfg1
    };
    let mut snapshot2 = None;
    let _ = run_agent_loop(
        &cfg2,
        "Base prompt.",
        "refactor this module cleanly",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm2,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| {
            if let AgentLoopEvent::SessionContextLoaded { snapshot } = ev {
                snapshot2 = Some(snapshot);
            }
        },
    )
    .await
    .unwrap();
    let sys2 = llm2.system_prompt.lock().unwrap().clone();
    assert!(
        !sys2.contains("Available Skills (call `load_skill`"),
        "skill index must stay omitted when load_skill is disabled"
    );
    let snap2 = snapshot2.expect("expected SessionContextLoaded snapshot");
    assert!(
        snap2.skills.is_empty(),
        "snapshot skills must stay empty when load_skill is disabled: {:?}",
        snap2.skills
    );
}

#[tokio::test]
async fn non_git_workspace_omits_git_tools_from_agent_loop() {
    let dir = tempfile::tempdir().unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("plain-folder", dir.path().to_str().unwrap(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Plain folder", "inspect files", None)
        .unwrap();

    struct InspectToolsLlm {
        saw_git_tool: std::sync::atomic::AtomicBool,
    }

    impl AgentLlmPort for InspectToolsLlm {
        fn complete_turn<'a>(
            &'a self,
            _messages: Vec<AgentChatMessage>,
            openai_tools: Vec<serde_json::Value>,
        ) -> BoxFuture<'a, symphony_core::error::Result<ToolChatCompletionOutput>> {
            let has_git = openai_tools.iter().any(|t| {
                t.get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|v| v.as_str())
                    .is_some_and(|name| name.starts_with("git_"))
            });
            self.saw_git_tool.store(has_git, Ordering::SeqCst);
            Box::pin(async move {
                Ok(ToolChatCompletionOutput {
                    content: "Done.".into(),
                    tool_calls: vec![],
                    tokens_generated: 5,
                    tok_per_sec: 40.0,
                    model_id: "mock".into(),
                    ..Default::default()
                })
            })
        }
    }

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let reg = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(dir.path()));
    let cfg = AgentLoopConfig {
        max_turns: Some(2),
        context_length: Some(65_536),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: dir.path().to_str().unwrap().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: true,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let llm = InspectToolsLlm {
        saw_git_tool: std::sync::atomic::AtomicBool::new(true),
    };
    let _ = run_agent_loop(
        &cfg,
        "You are a coding assistant.",
        "inspect files",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert!(
        !llm.saw_git_tool.load(Ordering::SeqCst),
        "git_* tools must be hidden when workspace is not a git repository root"
    );
}

#[tokio::test]
async fn disabled_skill_is_rejected_by_load_skill_and_omitted_from_system_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let global_skills = dir.path().join("global_skills");
    symphony_skills::set_skill_enabled(&global_skills, "bug-hunter-debugger", false).unwrap();

    let (store, ws, goal) = {
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("disabled-skill-ws", dir.path().to_str().unwrap(), "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Disabled skill", "fix crash bug", None)
            .unwrap();
        (store, ws, goal)
    };
    struct DisabledSkillMockLlm {
        turn: AtomicUsize,
        system_had_skill: std::sync::atomic::AtomicBool,
        saw_disabled_error: std::sync::atomic::AtomicBool,
    }
    impl AgentLlmPort for DisabledSkillMockLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<serde_json::Value>,
        ) -> BoxFuture<'a, symphony_core::error::Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                let t = self.turn.fetch_add(1, Ordering::SeqCst);
                if t == 0 {
                    let sys = messages
                        .first()
                        .and_then(|m| m.content.as_deref())
                        .unwrap_or("");
                    self.system_had_skill
                        .store(sys.contains("bug-hunter-debugger"), Ordering::SeqCst);
                    return Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "call-disabled-skill".into(),
                            name: "load_skill".into(),
                            arguments: json!({ "name": "bug-hunter-debugger" }),
                            thought_signature: None,
                        }],
                        tokens_generated: 8,
                        tok_per_sec: 40.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    });
                }
                let saw_err = messages.iter().any(|m| {
                    m.role == "tool"
                        && m.content
                            .as_deref()
                            .is_some_and(|c| c.contains("is disabled"))
                });
                self.saw_disabled_error.store(saw_err, Ordering::SeqCst);
                Ok(ToolChatCompletionOutput {
                    content: "Understood, continuing without disabled skill.".into(),
                    tool_calls: vec![],
                    tokens_generated: 8,
                    tok_per_sec: 40.0,
                    model_id: "mock".into(),
                    ..Default::default()
                })
            })
        }
    }

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let reg = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(Some(&global_skills), Some(dir.path()));
    let cfg = AgentLoopConfig {
        max_turns: Some(3),
        context_length: Some(8_192),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: dir.path().to_str().unwrap().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };
    let llm = DisabledSkillMockLlm {
        turn: AtomicUsize::new(0),
        system_had_skill: std::sync::atomic::AtomicBool::new(true),
        saw_disabled_error: std::sync::atomic::AtomicBool::new(false),
    };

    let mut loaded_events = Vec::new();
    let _ = run_agent_loop(
        &cfg,
        "You are a coding agent.",
        "fix this crash bug",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| {
            if let AgentLoopEvent::SkillLoaded { skill_name, .. } = ev {
                loaded_events.push(skill_name);
            }
        },
    )
    .await
    .unwrap();

    assert!(
        !llm.system_had_skill.load(Ordering::SeqCst),
        "disabled skill must not appear in system prompt index or auto-matched skills"
    );
    assert!(
        llm.saw_disabled_error.load(Ordering::SeqCst),
        "load_skill must reject disabled skill with an explicit error"
    );
    assert!(
        !loaded_events.iter().any(|n| n == "bug-hunter-debugger"),
        "SkillLoaded event must not fire for a disabled skill"
    );
}

#[tokio::test]
async fn mesh_delegation_playbook_hidden_without_free_remote_slot() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("mesh-gate-ws", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Mesh Gate", "Test", None)
        .unwrap();
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    struct CaptureSystemLlm {
        captured: Arc<std::sync::Mutex<String>>,
    }
    impl AgentLlmPort for CaptureSystemLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let captured = Arc::clone(&self.captured);
            Box::pin(async move {
                let combined = messages
                    .iter()
                    .filter(|m| m.role == "system" || m.role == "user")
                    .filter_map(|m| m.content.as_deref())
                    .collect::<Vec<_>>()
                    .join("\n");
                *captured.lock().unwrap() = combined;
                Ok(ToolChatCompletionOutput {
                    content: "ok".into(),
                    tool_calls: vec![],
                    tokens_generated: 4,
                    tok_per_sec: 40.0,
                    model_id: "mock".into(),
                    ..Default::default()
                })
            })
        }
    }

    struct StatusPort {
        devices: Vec<MeshDeviceStatus>,
    }
    impl SubagentDelegationPort for StatusPort {
        fn delegate_subtasks(
            &self,
            _subtasks: Vec<SubagentTaskSpec>,
        ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
            let devices = self.devices.clone();
            Box::pin(async move {
                Ok(MeshStatusReport {
                    local_node_id: "local_node".into(),
                    local_display_name: "Local".into(),
                    devices,
                    active_delegations: vec![],
                })
            })
        }
    }

    let make_peer =
        |available_for_work: bool, in_flight_slots: usize, max_slots: usize| MeshDeviceStatus {
            node_id: "remote_gpu".into(),
            display_name: "Remote GPU".into(),
            online: true,
            platform: Some(PlatformTarget::LinuxX86_64),
            state: Some(NodeLifecycleState::ModelWarm),
            share_enabled: available_for_work,
            available_for_work,
            capabilities: vec![NodeCapability::Inference],
            loaded_model: Some("qwen2.5-coder-32b".into()),
            has_cached_models: true,
            param_billions: 32,
            context_length: 32_768,
            bench_tok_per_sec: 50.0,
            free_mem_mb: 24_000,
            on_ac: Some(true),
            battery_pct: Some(100),
            thermal: Some(ThermalStatus::Nominal),
            peak_silicon_temp_c: Some(55.0),
            battery_temp_c: None,
            in_flight_slots,
            max_slots,
            peer_profile: None,
        };

    let cfg = AgentLoopConfig {
        max_turns: Some(1),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let run_with_devices = |devices: Vec<MeshDeviceStatus>| {
        let cfg = cfg.clone();
        let store = &store;
        let exec_port = &exec_port;
        let registry = &registry;
        let catalog = &catalog;
        async move {
            let captured = Arc::new(std::sync::Mutex::new(String::new()));
            let llm = CaptureSystemLlm {
                captured: Arc::clone(&captured),
            };
            let port: Arc<dyn SubagentDelegationPort> = Arc::new(StatusPort { devices });
            run_agent_loop(
                &cfg,
                "Base prompt.",
                "Delegate this audit in parallel across the mesh fleet.",
                vec![],
                AgentLoopContext {
                    store,
                    exec_port,
                    llm_port: &llm,
                    tool_registry: registry,
                    skill_catalog: catalog,
                    mcp_manager: None,
                    delegation_port: Some(port),
                    approval_waiter: None,
                    cancel_token: None,
                },
                |_| {},
            )
            .await
            .unwrap();
            let result = captured.lock().unwrap().clone();
            result
        }
    };

    // 1. No remote peers -> hidden from index, auto-match, and playbook hint.
    let sys_empty = run_with_devices(vec![]).await;
    assert!(!sys_empty.contains("- `mesh-delegation`:"));
    assert!(!sys_empty.contains("### Active Skill: `mesh-delegation`"));
    assert!(!sys_empty.contains("call `load_skill` with `mesh-delegation`"));

    // 2. Remote peer online & sharing, but 0 free slots -> hidden.
    let sys_busy = run_with_devices(vec![make_peer(true, 1, 1)]).await;
    assert!(!sys_busy.contains("- `mesh-delegation`:"));
    assert!(!sys_busy.contains("### Active Skill: `mesh-delegation`"));
    assert!(!sys_busy.contains("call `load_skill` with `mesh-delegation`"));

    // 3. Remote peer online, free slot, but not sharing compute -> hidden.
    let sys_not_sharing = run_with_devices(vec![make_peer(false, 0, 1)]).await;
    assert!(!sys_not_sharing.contains("- `mesh-delegation`:"));
    assert!(!sys_not_sharing.contains("### Active Skill: `mesh-delegation`"));
    assert!(!sys_not_sharing.contains("call `load_skill` with `mesh-delegation`"));

    // 4. Even when a remote peer is online, sharing compute, and has a free slot,
    // mesh-delegation is removed and never injected.
    let sys_ready = run_with_devices(vec![make_peer(true, 0, 1)]).await;
    assert!(!sys_ready.contains("Mesh Skill Available:"));
    assert!(!sys_ready.contains("- `mesh-delegation`:"));
    assert!(!sys_ready.contains("### Active Skill: `mesh-delegation`"));
}

#[tokio::test]
async fn system_prompt_and_tools_remain_cache_stable_across_volatile_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("cache-test", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(
            Some(ws.id),
            "Cache stability",
            "Verify prefix stability",
            None,
        )
        .unwrap();
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    struct CaptureTurnLlm {
        systems: Arc<std::sync::Mutex<Vec<String>>>,
        tool_lists: Arc<std::sync::Mutex<Vec<Vec<String>>>>,
        call_load_skill_once: std::sync::atomic::AtomicBool,
    }
    impl AgentLlmPort for CaptureTurnLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let systems = Arc::clone(&self.systems);
            let tool_lists = Arc::clone(&self.tool_lists);
            let should_load = self.call_load_skill_once.swap(false, Ordering::SeqCst);
            Box::pin(async move {
                if let Some(sys) = messages
                    .iter()
                    .find(|m| m.role == "system")
                    .and_then(|m| m.content.clone())
                {
                    systems.lock().unwrap().push(sys);
                }
                let names: Vec<String> = openai_tools
                    .iter()
                    .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect();
                tool_lists.lock().unwrap().push(names);
                if should_load {
                    Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "sk-1".into(),
                            name: "load_skill".into(),
                            arguments: json!({ "name": "code-review-auditor" }),
                            thought_signature: None,
                        }],
                        tokens_generated: 8,
                        tok_per_sec: 40.0,
                        model_id: "test".into(),
                        ..Default::default()
                    })
                } else {
                    Ok(ToolChatCompletionOutput {
                        content: "ok".into(),
                        tool_calls: vec![],
                        tokens_generated: 4,
                        tok_per_sec: 40.0,
                        model_id: "test".into(),
                        ..Default::default()
                    })
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(32_768),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let systems = Arc::new(std::sync::Mutex::new(Vec::new()));
    let tool_lists = Arc::new(std::sync::Mutex::new(Vec::new()));
    let llm1 = CaptureTurnLlm {
        systems: Arc::clone(&systems),
        tool_lists: Arc::clone(&tool_lists),
        call_load_skill_once: std::sync::atomic::AtomicBool::new(true),
    };
    run_agent_loop(
        &cfg,
        "Base prompt.",
        "explore codebase layout",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm1,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    // Mutate memory and send a different follow-up user prompt that matches a different skill.
    store
        .upsert_workspace_memory(ws.id, "finding", "checked layout", vec![])
        .unwrap();
    let llm2 = CaptureTurnLlm {
        systems: Arc::clone(&systems),
        tool_lists: Arc::clone(&tool_lists),
        call_load_skill_once: std::sync::atomic::AtomicBool::new(false),
    };
    run_agent_loop(
        &cfg,
        "Base prompt.",
        "commit changes and open a git PR",
        vec![
            AgentChatMessage::user("explore codebase layout"),
            AgentChatMessage::assistant("ok"),
        ],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm2,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    let captured_systems = systems.lock().unwrap();
    assert!(captured_systems.len() >= 3);
    for s in captured_systems.iter().skip(1) {
        assert_eq!(
            &captured_systems[0], s,
            "system prompt must stay byte-identical across turns and memory/skill changes"
        );
    }

    let captured_tools = tool_lists.lock().unwrap();
    assert!(captured_tools.len() >= 3);
    let mut sorted = captured_tools[0].clone();
    sorted.sort();
    assert_eq!(captured_tools[0], sorted, "openai_tools must be sorted");
    for t in captured_tools.iter().skip(1) {
        assert_eq!(
            &captured_tools[0], t,
            "openai_tools must stay invariant across load_skill on >16K context"
        );
    }
}

#[tokio::test]
async fn markdown_questions_block_queues_questions_and_strips_fence() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("ask-user-repo", tmp.path().display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Markdown questions test", "help me", None)
        .unwrap();
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, None);

    struct MarkdownQuestionsLlm {
        calls: AtomicUsize,
    }
    impl AgentLlmPort for MarkdownQuestionsLlm {
        fn complete_turn<'a>(
            &'a self,
            _messages: Vec<AgentChatMessage>,
            _tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                Ok(ToolChatCompletionOutput {
                    content: concat!(
                        "<think>Planning options</think>",
                        "Here is the blueprint for your build.\n\n",
                        "```questions\n",
                        "1. Which platforms should we target? [multi]\n",
                        "   - **macOS** — Apple Silicon\n",
                        "   - Linux\n",
                        "2. Any custom deployment notes?\n",
                        "```\n"
                    )
                    .into(),
                    tool_calls: vec![],
                    model_id: "test-model".into(),
                    tokens_generated: 42,
                    tok_per_sec: 40.0,
                    prompt_tokens: Some(120),
                    ..Default::default()
                })
            })
        }
    }

    let llm = MarkdownQuestionsLlm {
        calls: AtomicUsize::new(0),
    };

    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(32_768),
        thinking_level: None,
        read_only: true,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: tmp.path().display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: Some(ModelTier::Medium),
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let result = run_agent_loop(
        &cfg,
        "You are a helpful assistant.",
        "Set up the build",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(result.turns_used, 1);
    assert_eq!(llm.calls.load(Ordering::SeqCst), 1);
    assert!(result
        .final_content
        .contains("Here is the blueprint for your build."));
    assert!(
        !result.final_content.contains("```questions"),
        "parsed questions fence should be stripped from final_content"
    );
    let persisted = store.list_questions_for_goal(goal.id).unwrap();
    assert_eq!(persisted.len(), 2);
    assert_eq!(persisted[0].question, "Which platforms should we target?");
    assert!(persisted[0].multi_select);
    assert_eq!(persisted[0].options.len(), 2);
    assert_eq!(persisted[0].options[0].label, "macOS");
    assert_eq!(
        persisted[0].options[0].description.as_deref(),
        Some("Apple Silicon")
    );
    assert_eq!(persisted[0].options[1].label, "Linux");
    assert_eq!(persisted[0].options[1].description, None);
    assert_eq!(persisted[1].question, "Any custom deployment notes?");
    assert!(!persisted[1].multi_select);
    assert!(persisted[1].options.is_empty());
}

#[test]
fn extract_markdown_questions_gracefully_ignores_plain_markdown() {
    use super::context::extract_markdown_questions;

    let plain = "### Next steps\n1. Pick a stack\n2. Pick a database\n";
    let (cleaned, parsed) = extract_markdown_questions(plain);
    assert!(parsed.is_empty());
    assert_eq!(cleaned, plain);

    // Fence inside <think> must be ignored.
    let in_think = "<think>\n```questions\n1. Internal thought?\n```\n</think>Done.";
    let (cleaned_think, parsed_think) = extract_markdown_questions(in_think);
    assert!(parsed_think.is_empty());
    assert_eq!(cleaned_think, in_think);
}

#[tokio::test]
async fn in_flight_approval_suspends_and_resumes_transparently() {
    use symphony_core::permissions::PermissionApprovalStatus;

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    std::fs::write(repo.join("keep.txt"), "keep me\n").unwrap();
    std::fs::write(repo.join("drop.txt"), "drop me\n").unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("inflight-ws", repo.to_str().unwrap(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "In-flight approval", "Delete drop.txt", None)
        .unwrap();

    struct AutoResolveWaiter {
        decision: PermissionApprovalStatus,
    }
    impl ApprovalWaiterPort for AutoResolveWaiter {
        fn register_waiter(
            &self,
            _approval_id: Uuid,
        ) -> BoxFuture<'static, Option<PermissionApprovalStatus>> {
            let decision = self.decision;
            Box::pin(async move { Some(decision) })
        }
    }

    struct DeleteOnceLlm {
        turn: AtomicUsize,
        target: &'static str,
        saw_denied_error: Arc<std::sync::atomic::AtomicBool>,
    }
    impl AgentLlmPort for DeleteOnceLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<serde_json::Value>,
        ) -> BoxFuture<'a, symphony_core::error::Result<ToolChatCompletionOutput>> {
            let t = self.turn.fetch_add(1, Ordering::SeqCst);
            let target = self.target;
            let saw_denied = Arc::clone(&self.saw_denied_error);
            Box::pin(async move {
                if t == 0 {
                    Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: format!("call_del_{target}"),
                            name: "file".into(),
                            arguments: json!({
                                "action": "delete",
                                "path": target
                            }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    })
                } else {
                    if messages.iter().any(|m| {
                        m.content
                            .as_deref()
                            .is_some_and(|c| c.contains("Permission denied by user"))
                    }) {
                        saw_denied.store(true, Ordering::SeqCst);
                    }
                    Ok(ToolChatCompletionOutput {
                        content: format!("Finished handling {target}."),
                        tool_calls: vec![],
                        tokens_generated: 8,
                        tok_per_sec: 50.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    })
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(16_384),
        model_tier: None,
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: repo.to_str().unwrap().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(repo));

    // Case 1: Approved in-flight -> single run_agent_loop executes deletion transparently.
    let llm_ok = DeleteOnceLlm {
        turn: AtomicUsize::new(0),
        target: "drop.txt",
        saw_denied_error: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let waiter_ok: Arc<dyn ApprovalWaiterPort> = Arc::new(AutoResolveWaiter {
        decision: PermissionApprovalStatus::ApprovedOnce,
    });
    let res_ok = run_agent_loop(
        &cfg,
        "You are a coding agent.",
        "Delete drop.txt",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm_ok,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: Some(waiter_ok),
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(res_ok.turns_used, 2);
    assert_eq!(res_ok.final_content, "Finished handling drop.txt.");
    assert!(
        !repo.join("drop.txt").exists(),
        "drop.txt should be deleted"
    );

    // Case 2: Denied in-flight -> file stays intact and model receives denial error in same loop.
    let saw_denied = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let llm_deny = DeleteOnceLlm {
        turn: AtomicUsize::new(0),
        target: "keep.txt",
        saw_denied_error: Arc::clone(&saw_denied),
    };
    let waiter_deny: Arc<dyn ApprovalWaiterPort> = Arc::new(AutoResolveWaiter {
        decision: PermissionApprovalStatus::Denied,
    });
    let res_deny = run_agent_loop(
        &cfg,
        "You are a coding agent.",
        "Delete keep.txt",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm_deny,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: Some(waiter_deny),
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(res_deny.turns_used, 2);
    assert!(
        repo.join("keep.txt").exists(),
        "keep.txt must NOT be deleted when denied"
    );
    assert!(
        saw_denied.load(Ordering::SeqCst),
        "model should receive permission denied tool error in-flight"
    );
}

#[tokio::test]
async fn gated_file_delete_pauses_with_approval_and_executes_after_approved_once() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    std::fs::write(repo.join("obsolete.txt"), "old content\n").unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("approval-ws", repo.to_str().unwrap(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Delete file", "Remove obsolete.txt", None)
        .unwrap();

    struct DeleteFileLlm {
        turn: AtomicUsize,
    }
    impl AgentLlmPort for DeleteFileLlm {
        fn complete_turn<'a>(
            &'a self,
            _messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<serde_json::Value>,
        ) -> BoxFuture<'a, symphony_core::error::Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                let t = self.turn.fetch_add(1, Ordering::SeqCst);
                if t == 0 {
                    Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: "call_del_1".into(),
                            name: "file".into(),
                            arguments: json!({
                                "action": "delete",
                                "path": "obsolete.txt"
                            }),
                            thought_signature: None,
                        }],
                        tokens_generated: 10,
                        tok_per_sec: 50.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    })
                } else {
                    Ok(ToolChatCompletionOutput {
                        content: "Deleted obsolete.txt.".into(),
                        tool_calls: vec![],
                        tokens_generated: 8,
                        tok_per_sec: 50.0,
                        model_id: "mock".into(),
                        ..Default::default()
                    })
                }
            })
        }
    }

    let cfg = AgentLoopConfig {
        max_turns: Some(4),
        context_length: Some(16_384),
        model_tier: None,
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: repo.to_str().unwrap().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(repo));

    // Run 1: file(delete) evaluates to Ask -> pauses turn and queues PermissionApproval.
    let llm1 = DeleteFileLlm {
        turn: AtomicUsize::new(0),
    };
    let mut saw_approval_event = false;
    let res1 = run_agent_loop(
        &cfg,
        "You are a coding agent.",
        "Delete obsolete.txt",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm1,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| {
            if matches!(ev, AgentLoopEvent::ApprovalRequired { .. }) {
                saw_approval_event = true;
            }
        },
    )
    .await
    .unwrap();

    assert!(saw_approval_event, "expected ApprovalRequired event");
    assert_eq!(
        res1.turns_used, 1,
        "Ask decision must pause turn immediately"
    );
    assert!(
        repo.join("obsolete.txt").exists(),
        "file must NOT be deleted before user approves"
    );
    let approvals = store.list_permission_approvals(goal.id).unwrap();
    assert_eq!(approvals.len(), 1);
    assert_eq!(
        approvals[0].status,
        symphony_core::permissions::PermissionApprovalStatus::Pending
    );

    // User approves once -> Run 2 executes the deletion cleanly.
    store
        .resolve_permission_approval(
            approvals[0].id,
            symphony_core::permissions::PermissionApprovalStatus::ApprovedOnce,
        )
        .unwrap();

    let llm2 = DeleteFileLlm {
        turn: AtomicUsize::new(0),
    };
    let res2 = run_agent_loop(
        &cfg,
        "You are a coding agent.",
        "Continue after approval.",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm2,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(res2.final_content, "Deleted obsolete.txt.");
    assert!(
        !repo.join("obsolete.txt").exists(),
        "file should be deleted after ApprovedOnce"
    );
}

#[test]
fn cap_tool_output_for_unified_file_read_includes_start_line_hint() {
    use super::context::cap_tool_output_for_context_named;

    let mut file_lines = vec!["File: games/fish-pond/script.js (lines 1-200 of 200)".to_string()];
    for i in 1..=200 {
        file_lines.push(format!(
            "{i:4} | function fish_helper_{i:03}() {{ return {i} + 42; }}"
        ));
    }
    let big_file = file_lines.join("\n");

    let capped = cap_tool_output_for_context_named("file", true, &big_file, Some(4_096));
    assert!(
        capped.contains("call `file` (`action=\"read\"`) with `start_line="),
        "expected unified file continuation hint, got: {capped}"
    );
    assert!(capped.contains("of 200"));
}

#[test]
fn dedup_redundant_file_read_skips_duplicate_but_allows_post_edit_or_changed_reads() {
    use super::context::dedup_redundant_file_read_for_context;

    let make_chunk = |start: usize, end: usize, tag: &str| {
        let mut lines = vec![format!(
            "File: games/fish-pond/script.js (lines {start}-{end} of 200)"
        )];
        for i in start..=end {
            lines.push(format!(
                "{i:4} | const {tag}_{i:03} = \"padding_to_exceed_dedup_threshold\";"
            ));
        }
        lines.join("\n")
    };

    let full_read = make_chunk(1, 40, "line");
    let sub_read = make_chunk(10, 25, "line");
    let modified_read = make_chunk(10, 25, "changed");
    let read_args = json!({ "action": "read", "path": "games/fish-pond/script.js" });

    let mut messages = vec![
        AgentChatMessage::system("System"),
        AgentChatMessage::user("Inspect script.js"),
        AgentChatMessage::assistant_with_tool_calls(
            None,
            &[ToolCallRequest {
                id: "r1".into(),
                name: "file".into(),
                arguments: read_args.clone(),
                thought_signature: None,
            }],
        ),
        AgentChatMessage::tool_result("r1", full_read.clone()),
    ];

    // 1. Exact duplicate read is deduplicated to a 1-line pointer.
    let dup =
        dedup_redundant_file_read_for_context(&messages, "file", &read_args, true, &full_read)
            .expect("exact duplicate read should be deduplicated");
    assert!(dup.contains("lines 1-40 of 200"));
    assert!(dup.contains("unchanged since your earlier read still in context above"));

    // 2. Covered sub-range with identical numbered lines is also deduplicated.
    let sub = dedup_redundant_file_read_for_context(&messages, "file", &read_args, true, &sub_read)
        .expect("covered sub-range read should be deduplicated");
    assert!(sub.contains("lines 10-25 of 200"));

    // 3. Modified content on disk (e.g., changed by a shell command) is NEVER deduplicated.
    assert!(
        dedup_redundant_file_read_for_context(&messages, "file", &read_args, true, &modified_read)
            .is_none(),
        "changed content must not be deduplicated"
    );

    // 4. After an explicit file edit on the same path, even matching lines are not deduplicated.
    messages.push(AgentChatMessage::assistant_with_tool_calls(
        None,
        &[ToolCallRequest {
            id: "e1".into(),
            name: "file".into(),
            arguments: json!({
                "action": "edit",
                "path": "games/fish-pond/script.js",
                "target": "old",
                "replacement": "new"
            }),
            thought_signature: None,
        }],
    ));
    messages.push(AgentChatMessage::tool_result(
        "e1",
        "Applied 1 surgical edit(s).",
    ));
    assert!(
        dedup_redundant_file_read_for_context(&messages, "file", &read_args, true, &full_read)
            .is_none(),
        "post-edit read must not be deduplicated against pre-edit read"
    );
}

#[tokio::test]
async fn android_hosted_agent_mode_allows_file_tools_and_strips_shell_git_mcp_and_manage_goal() {
    use std::sync::{Arc, Mutex};
    use symphony_core::domain::PlatformTarget;
    use symphony_skills::{ToolCategory, ToolDefinition, ToolPermission};

    struct CaptureToolsLlm {
        captured_tools: Arc<Mutex<Vec<String>>>,
        captured_system: Arc<Mutex<String>>,
    }

    impl AgentLlmPort for CaptureToolsLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let names: Vec<String> = openai_tools
                .iter()
                .filter_map(|t| {
                    t.get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect();
            *self.captured_tools.lock().unwrap() = names;
            if let Some(sys) = messages
                .iter()
                .find(|m| m.role == "system")
                .and_then(|m| m.content.as_deref())
            {
                *self.captured_system.lock().unwrap() = sys.to_string();
            }
            Box::pin(async {
                Ok(ToolChatCompletionOutput {
                    content: "Done.".into(),
                    tool_calls: vec![],
                    tokens_generated: 4,
                    tok_per_sec: 10.0,
                    model_id: "mock-4b".into(),
                    ..Default::default()
                })
            })
        }
    }

    let store = SymphonyStore::open_in_memory().unwrap();
    let mut ws = store
        .register_workspace(
            "Phone Notes",
            "content://com.android.externalstorage.documents/tree/primary%3ANotes",
            "main",
        )
        .unwrap();
    ws.owner_node_id = Some(NodeId::new("node_android_phone").unwrap());
    ws.owner_display_name = Some("Pixel".into());
    ws.owner_platform = Some(PlatformTarget::Android);
    let goal = store
        .create_goal(Some(ws.id), "Update todo", "Update todo.md", None)
        .unwrap();

    let mut registry = ToolRegistry::with_builtins();
    registry.register(ToolDefinition {
        name: "mcp__demo__ping".into(),
        description: "Demo MCP tool".into(),
        category: ToolCategory::Mcp,
        parameters_schema: json!({"type": "object", "properties": {}}),
        permissions: vec![ToolPermission::Read],
        read_only: true,
        requires_code_exec: false,
        enabled: true,
        mcp_server: Some("demo".into()),
        custom_tool_path: None,
    });

    let captured_tools = Arc::new(Mutex::new(Vec::new()));
    let captured_system = Arc::new(Mutex::new(String::new()));
    let llm = CaptureToolsLlm {
        captured_tools: Arc::clone(&captured_tools),
        captured_system: Arc::clone(&captured_system),
    };
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let catalog = SkillCatalog::default();
    let config = AgentLoopConfig {
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: ws.root_path.clone(),
        thinking_level: None,
        read_only: false,
        max_turns: Some(2),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        context_length: Some(32_768),
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let result = run_agent_loop(
        &config,
        "Base system prompt",
        "Update todo.md",
        Vec::new(),
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(result.final_content, "Done.");

    let tools = captured_tools.lock().unwrap();
    assert!(tools.iter().any(|t| t == "file"));
    assert!(tools.iter().any(|t| t == "files"));
    assert!(!tools.iter().any(|t| t == "list_dir"));
    assert!(!tools.iter().any(|t| t == "find_files"));
    assert!(!tools.iter().any(|t| t == "grep_search"));
    assert!(!tools.iter().any(|t| t == "git"));
    assert!(!tools.iter().any(|t| t == "manage_goal"));
    assert!(!tools.iter().any(|t| t == "mcp__demo__ping"));
    assert!(!tools.iter().any(|t| t == "run_command"));

    let sys = captured_system.lock().unwrap();
    assert!(sys.contains("Mobile-Hosted Workspace Scope"));
}

#[tokio::test]
async fn transcript_preserves_byte_identical_prefix_across_consecutive_user_turns() {
    struct SequenceCaptureLlm {
        seen: Arc<std::sync::Mutex<Vec<Vec<AgentChatMessage>>>>,
        responses: Arc<std::sync::Mutex<std::collections::VecDeque<ToolChatCompletionOutput>>>,
    }

    impl AgentLlmPort for SequenceCaptureLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            self.seen.lock().unwrap().push(messages);
            let next = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("expected scripted response");
            Box::pin(async move { Ok(next) })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("README.md"), "hello kv cache\n").unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("KVTest", tmp.path().to_string_lossy().into_owned(), "main")
        .unwrap();
    store
        .upsert_workspace_memory(ws.id, "conventions", "Keep prefixes stable.", Vec::new())
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "KV Test", "Read README", None)
        .unwrap();

    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let responses = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(
        vec![
            // User Turn 1, Step 1: invoke a read-only tool
            ToolChatCompletionOutput {
                content: "<think>Let me inspect README.md.</think>".into(),
                tool_calls: vec![ToolCallRequest {
                    id: "call_1".into(),
                    name: "file".into(),
                    arguments: json!({ "action": "read", "path": "README.md" }),
                    thought_signature: None,
                }],
                tokens_generated: 12,
                tok_per_sec: 20.0,
                model_id: "mock-8b".into(),
                ..Default::default()
            },
            // User Turn 1, Step 2: final reply with a <think> block
            ToolChatCompletionOutput {
                content: "<think>All set.</think>README says hello kv cache.".into(),
                tool_calls: vec![],
                tokens_generated: 10,
                tok_per_sec: 20.0,
                model_id: "mock-8b".into(),
                ..Default::default()
            },
            // User Turn 2, Step 1: follow-up reply
            ToolChatCompletionOutput {
                content: "Confirmed.".into(),
                tool_calls: vec![],
                tokens_generated: 4,
                tok_per_sec: 20.0,
                model_id: "mock-8b".into(),
                ..Default::default()
            },
        ],
    )));

    let llm = SequenceCaptureLlm {
        seen: Arc::clone(&seen),
        responses: Arc::clone(&responses),
    };
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::default();
    let config = AgentLoopConfig {
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: ws.root_path.clone(),
        thinking_level: None,
        read_only: false,
        max_turns: Some(4),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        context_length: Some(32_768),
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let res1 = run_agent_loop(
        &config,
        "Base system prompt",
        "Read README.md",
        Vec::new(),
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    assert!(!res1.transcript.is_empty());

    let res2 = run_agent_loop(
        &config,
        "Base system prompt",
        "And confirm?",
        res1.transcript.clone(),
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(res2.final_content, "Confirmed.");

    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 3);
    // Turn 1 Step 2 sent [system, <turn_context>+user1, assistant(tool_call), tool(result)]
    let turn1_step2 = &calls[1];
    // Turn 2 Step 1 must start with the EXACT same prefix (byte-for-byte), followed by
    // the clean Turn-1 assistant reply and the new Turn-2 user message.
    let turn2_step1 = &calls[2];
    assert!(turn2_step1.len() == turn1_step2.len() + 2);
    assert_eq!(
        serde_json::to_value(&turn2_step1[..turn1_step2.len()]).unwrap(),
        serde_json::to_value(turn1_step2).unwrap(),
        "Turn 2 must preserve the exact Turn 1 KV-cache prefix (including <turn_context> and tool turns)"
    );
    assert_eq!(
        turn2_step1[turn1_step2.len()].content.as_deref(),
        Some("README says hello kv cache.")
    );
}

#[test]
fn memory_and_memories_tools_support_crud_edit_list_and_search() {
    use super::tool_dispatch::{execute_memories_tool, execute_memory_tool};
    use std::time::Instant;

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("mem-split-ws", "/tmp/mem-split-ws", "main")
        .unwrap();

    // 1. Initial write creates entry with tags
    let out = execute_memory_tool(
        &store,
        ws.id,
        &json!({
            "action": "write",
            "key": "easter-eggs",
            "content": "Secret #1: cat",
            "tags": ["easter-egg", "launcher"]
        }),
        Instant::now(),
    );
    assert!(out.success, "initial write should succeed: {}", out.output);

    // 2. Write on existing key overwrites cleanly
    let overwritten = execute_memory_tool(
        &store,
        ws.id,
        &json!({
            "action": "write",
            "key": "easter-eggs",
            "content": "Secret #1: cat\nSecret #2: dog",
            "tags": ["easter-egg", "launcher"]
        }),
        Instant::now(),
    );
    assert!(
        overwritten.success,
        "overwrite write should succeed: {}",
        overwritten.output
    );
    assert!(overwritten.output.contains("Updated workspace memory"));

    // 3. Create a second entry for discovery & batch edit tests
    let created = execute_memory_tool(
        &store,
        ws.id,
        &json!({
            "action": "write",
            "key": "bug-report",
            "content": "== OPEN ==\nBUG-1: foo\n\n== CLOSED ==\n(none)",
            "tags": ["bugs"]
        }),
        Instant::now(),
    );
    assert!(created.success, "write on new key should succeed");

    // 4. Read by exact key returns only that entry; missing key errors clearly
    let read = execute_memory_tool(
        &store,
        ws.id,
        &json!({
            "action": "read",
            "key": "easter-eggs"
        }),
        Instant::now(),
    );
    assert!(read.success);
    assert!(read.output.contains("Secret #1: cat"));
    assert!(read.output.contains("Secret #2: dog"));
    assert!(!read.output.contains("BUG-1"));

    let missing_key =
        execute_memory_tool(&store, ws.id, &json!({ "action": "read" }), Instant::now());
    assert!(!missing_key.success);
    assert!(missing_key.output.contains("memories"));

    // 5. `memories` list returns compact metadata (keys/tags/sizes) without full bodies
    let listed = execute_memories_tool(&store, ws.id, &json!({ "action": "list" }), Instant::now());
    assert!(listed.success);
    assert!(listed
        .output
        .contains("`easter-eggs` [easter-egg, launcher]"));
    assert!(listed.output.contains("`bug-report` [bugs]"));
    assert!(!listed.output.contains("Secret #1: cat"));

    let listed_by_tag = execute_memories_tool(
        &store,
        ws.id,
        &json!({ "action": "list", "tag": "bugs" }),
        Instant::now(),
    );
    assert!(listed_by_tag.success);
    assert!(listed_by_tag.output.contains("`bug-report`"));
    assert!(!listed_by_tag.output.contains("`easter-eggs`"));

    // 6. `memories` grep (and legacy `search` alias) matches content/tags and returns path:line hits
    let searched = execute_memories_tool(
        &store,
        ws.id,
        &json!({ "action": "search", "query": "dog" }),
        Instant::now(),
    );
    assert!(searched.success);
    assert!(searched.output.contains("easter-eggs:"));
    assert!(searched.output.contains("Secret #2: dog"));
    assert!(!searched.output.contains("bug-report:"));

    let empty_search = execute_memories_tool(
        &store,
        ws.id,
        &json!({ "action": "search" }),
        Instant::now(),
    );
    assert!(!empty_search.success);

    // 7. Edit supports atomic batch edits and preserves tags when omitted
    let edited = execute_memory_tool(
        &store,
        ws.id,
        &json!({
            "action": "edit",
            "key": "bug-report",
            "edits": [
                { "target": "BUG-1: foo", "replacement": "(none)" },
                { "target": "== CLOSED ==\n(none)", "replacement": "== CLOSED ==\nBUG-1: fixed" }
            ]
        }),
        Instant::now(),
    );
    assert!(
        edited.success,
        "batch edit should succeed: {}",
        edited.output
    );
    let bug_mem = store
        .get_workspace_memory_by_key(ws.id, "bug-report")
        .unwrap()
        .unwrap();
    assert_eq!(
        bug_mem.content,
        "== OPEN ==\n(none)\n\n== CLOSED ==\nBUG-1: fixed"
    );
    assert_eq!(bug_mem.tags, vec!["bugs"]);

    // 8. Failed batch edit is atomic (first edit does not persist when second fails)
    let bad_edit = execute_memory_tool(
        &store,
        ws.id,
        &json!({
            "action": "edit",
            "key": "bug-report",
            "edits": [
                { "target": "BUG-1: fixed", "replacement": "BUG-1: changed" },
                { "target": "DOES NOT EXIST", "replacement": "nope" }
            ]
        }),
        Instant::now(),
    );
    assert!(!bad_edit.success);
    assert!(bad_edit.output.contains("memory(action='read'"));
    assert_eq!(
        store
            .get_workspace_memory_by_key(ws.id, "bug-report")
            .unwrap()
            .unwrap()
            .content,
        "== OPEN ==\n(none)\n\n== CLOSED ==\nBUG-1: fixed"
    );

    // 9. Delete removes entry cleanly
    let deleted = execute_memory_tool(
        &store,
        ws.id,
        &json!({ "action": "delete", "key": "bug-report" }),
        Instant::now(),
    );
    assert!(deleted.success);
    assert!(store
        .get_workspace_memory_by_key(ws.id, "bug-report")
        .unwrap()
        .is_none());

    // 10. Virtual filesystem parity with `files`/`file`: list, find, grep, sliced read, move, copy
    assert!(execute_memory_tool(
        &store,
        ws.id,
        &json!({ "action": "write", "path": "/plans//auth.md", "content": "line 1\nstep 1: token refresh\nline 3", "tags": ["plan"] }),
        Instant::now(),
    )
    .success);
    assert!(execute_memory_tool(
        &store,
        ws.id,
        &json!({ "action": "write", "path": "designs/auth.html", "content": "<div>auth modal</div>", "tags": ["design"] }),
        Instant::now(),
    )
    .success);
    assert!(execute_memory_tool(
        &store,
        ws.id,
        &json!({ "action": "write", "path": "context/rules.md", "content": "keep fast", "tags": ["rules"] }),
        Instant::now(),
    )
    .success);

    // `memories` list with folder prefix
    let plans_only = execute_memories_tool(
        &store,
        ws.id,
        &json!({ "action": "list", "path": "plans/" }),
        Instant::now(),
    );
    assert!(plans_only.success);
    assert!(plans_only.output.contains("plans/auth.md"));
    assert!(!plans_only.output.contains("designs/auth.html"));
    assert!(!plans_only.output.contains("context/rules.md"));

    // `memories` find with glob pattern
    let html_found = execute_memories_tool(
        &store,
        ws.id,
        &json!({ "action": "find", "pattern": "*.html" }),
        Instant::now(),
    );
    assert!(html_found.success);
    assert!(html_found.output.contains("designs/auth.html"));
    assert!(!html_found.output.contains("plans/auth.md"));

    // `memories` grep returns `path:line:text` matches with optional context_lines
    let grepped = execute_memories_tool(
        &store,
        ws.id,
        &json!({ "action": "grep", "path": "plans", "query": "token\\s+refresh", "context_lines": 1 }),
        Instant::now(),
    );
    assert!(grepped.success);
    assert!(grepped
        .output
        .contains("plans/auth.md:2:step 1: token refresh"));
    assert!(grepped.output.contains("plans/auth.md-1-line 1"));
    assert!(grepped.output.contains("plans/auth.md-3-line 3"));

    // Legacy `search` alias still works
    let search_scoped = execute_memories_tool(
        &store,
        ws.id,
        &json!({ "action": "search", "path": "designs", "query": "auth" }),
        Instant::now(),
    );
    assert!(search_scoped.success);
    assert!(search_scoped
        .output
        .contains("designs/auth.html:1:<div>auth modal</div>"));
    assert!(!search_scoped.output.contains("plans/auth.md"));

    // `memory` read with start_line/end_line returns numbered slice (mirroring `file` read)
    let sliced = execute_memory_tool(
        &store,
        ws.id,
        &json!({ "action": "read", "path": "plans/auth.md", "start_line": 2, "end_line": 2 }),
        Instant::now(),
    );
    assert!(sliced.success);
    assert!(sliced.output.contains("(lines 2-2 of 3)"));
    assert!(sliced.output.contains("2 | step 1: token refresh"));
    assert!(!sliced.output.contains("line 1"));

    // Reject traversal path
    let bad_path = execute_memory_tool(
        &store,
        ws.id,
        &json!({ "action": "write", "path": "plans/../escape.md", "content": "nope" }),
        Instant::now(),
    );
    assert!(!bad_path.success);

    // Copy duplicates file while keeping source intact
    let copied = execute_memory_tool(
        &store,
        ws.id,
        &json!({ "action": "copy", "path": "plans/auth.md", "dest_path": "reports/auth-snapshot.md" }),
        Instant::now(),
    );
    assert!(copied.success, "copy failed: {}", copied.output);
    assert!(store
        .get_workspace_memory_by_key(ws.id, "plans/auth.md")
        .unwrap()
        .is_some());
    assert!(store
        .get_workspace_memory_by_key(ws.id, "reports/auth-snapshot.md")
        .unwrap()
        .is_some());

    // Move/rename preserves content & tags and normalizes legacy aliases to path/dest_path
    let (norm_name, norm_args) = symphony_skills::normalize_legacy_tool_call(
        "memory",
        &json!({ "action": "mv", "from": "plans/auth.md", "destination": "context/auth-adr.md" }),
    );
    assert_eq!(norm_name, "memory");
    assert_eq!(norm_args["action"], "move");
    assert_eq!(norm_args["path"], "plans/auth.md");
    assert_eq!(norm_args["dest_path"], "context/auth-adr.md");

    let moved = execute_memory_tool(&store, ws.id, &norm_args, Instant::now());
    assert!(moved.success, "move failed: {}", moved.output);
    assert!(store
        .get_workspace_memory_by_key(ws.id, "plans/auth.md")
        .unwrap()
        .is_none());
    let moved_row = store
        .get_workspace_memory_by_key(ws.id, "context/auth-adr.md")
        .unwrap()
        .expect("moved row present");
    assert_eq!(moved_row.content, "line 1\nstep 1: token refresh\nline 3");
    assert_eq!(moved_row.tags, vec!["plan".to_string()]);
}

#[test]
fn dedupe_turn_context_sections_skips_unchanged_and_reemits_changes() {
    use super::context::dedupe_turn_context_sections;

    let mem_v1 = "Workspace Memory Notes:\n- `arch`: Rust + React".to_string();
    let mem_v2 =
        "Workspace Memory Notes:\n- `arch`: Rust + React\n- `ui`: Quiet Studio".to_string();
    let skill_a = "### Active Skill: `rust-dev`\nParagraph 1.\n\nParagraph 2.".to_string();
    let skill_b = "### Active Skill: `tdd-and-testing`\nTest first.".to_string();

    // Turn 1: empty history keeps all sections.
    let t1 = dedupe_turn_context_sections(&[], vec![mem_v1.clone(), skill_a.clone()]);
    assert_eq!(t1, vec![mem_v1.clone(), skill_a.clone()]);

    // Turn 2: identical sections already in prior <turn_context> are all dropped.
    let history_t1 = vec![
        AgentChatMessage::user(format!(
            "<turn_context>\n{}\n</turn_context>\n\nFirst prompt",
            t1.join("\n\n")
        )),
        AgentChatMessage::assistant("First reply"),
    ];
    let t2 = dedupe_turn_context_sections(&history_t1, vec![mem_v1.clone(), skill_a.clone()]);
    assert!(
        t2.is_empty(),
        "unchanged turn_context sections should be omitted"
    );

    // Turn 3: changed memory + new skill are emitted; unchanged skill is skipped.
    let t3 = dedupe_turn_context_sections(
        &history_t1,
        vec![mem_v2.clone(), skill_a.clone(), skill_b.clone()],
    );
    assert_eq!(t3, vec![mem_v2.clone(), skill_b.clone()]);

    // Turn 4: memory reverts back to v1 -> must be re-emitted because latest state was mem_v2.
    let mut history_t3 = history_t1;
    history_t3.push(AgentChatMessage::user(format!(
        "<turn_context>\n{}\n</turn_context>\n\nThird prompt",
        t3.join("\n\n")
    )));
    history_t3.push(AgentChatMessage::assistant("Third reply"));
    let t4 = dedupe_turn_context_sections(
        &history_t3,
        vec![mem_v1.clone(), skill_a.clone(), skill_b.clone()],
    );
    assert_eq!(t4, vec![mem_v1]);
}

#[tokio::test]
async fn agent_loop_recovers_from_unparsed_raw_tool_call_markup_without_leaking() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace(
            "mobile-test",
            tmp.path().to_string_lossy().into_owned(),
            "main",
        )
        .unwrap();
    let goal = store
        .create_goal(
            Some(ws.id),
            "Test malformed tool call recovery",
            "Write a test script",
            None,
        )
        .unwrap();

    struct MalformedThenCleanLlm {
        turns: AtomicUsize,
    }

    impl AgentLlmPort for MalformedThenCleanLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let step = self.turns.fetch_add(1, Ordering::SeqCst);
            let saw_nudge = messages.iter().any(|m| {
                m.content
                    .as_deref()
                    .is_some_and(|c| c.contains("malformed or incomplete and was NOT executed"))
            });
            Box::pin(async move {
                match step {
                    0 => Ok(ToolChatCompletionOutput {
                        content: "I will create it now.\n<|tool_call>call:file{broken".into(),
                        tool_calls: vec![],
                        tokens_generated: 12,
                        tok_per_sec: 5.0,
                        model_id: "gemma-4-e2b-it-litert".into(),
                        ..Default::default()
                    }),
                    _ => {
                        assert!(
                            saw_nudge,
                            "expected self-correction nudge after unparsed tool-call markup"
                        );
                        Ok(ToolChatCompletionOutput {
                            content: "Done cleanly.".into(),
                            tool_calls: vec![],
                            tokens_generated: 4,
                            tok_per_sec: 5.0,
                            model_id: "gemma-4-e2b-it-litert".into(),
                            ..Default::default()
                        })
                    }
                }
            })
        }
    }

    let llm = MalformedThenCleanLlm {
        turns: AtomicUsize::new(0),
    };
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::default();
    let config = AgentLoopConfig {
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: ws.root_path.clone(),
        thinking_level: None,
        read_only: false,
        max_turns: Some(4),
        include_xml_tool_guide: true,
        allow_web_tools: false,
        allow_git_push: false,
        context_length: Some(8_192),
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let res = run_agent_loop(
        &config,
        "Base system prompt",
        "Write a test script",
        Vec::new(),
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(res.final_content, "Done cleanly.");
    assert!(!res.final_content.contains("<|tool_call>"));
    assert_eq!(llm.turns.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn cancelled_turn_preserves_reasoning_and_tool_history_for_interjection() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("snake.js"), "function stepTick() {}\n").unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace(
            "InterjectTest",
            tmp.path().to_string_lossy().into_owned(),
            "main",
        )
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Snake lag", "Fix snake controls", None)
        .unwrap();

    struct CancelMidStreamLlm {
        step: AtomicUsize,
        cancel_token: CancellationToken,
        seen: Arc<std::sync::Mutex<Vec<Vec<AgentChatMessage>>>>,
    }

    impl AgentLlmPort for CancelMidStreamLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let step = self.step.fetch_add(1, Ordering::SeqCst);
            self.seen.lock().unwrap().push(messages);
            let cancel = self.cancel_token.clone();
            Box::pin(async move {
                match step {
                    0 => Ok(ToolChatCompletionOutput {
                        content: "<think>WRONG_ASSUMPTION: add a turn buffer.</think>".into(),
                        tool_calls: vec![ToolCallRequest {
                            id: "read_snake_1".into(),
                            name: "file".into(),
                            arguments: json!({ "action": "read", "path": "snake.js" }),
                            thought_signature: None,
                        }],
                        tokens_generated: 20,
                        tok_per_sec: 40.0,
                        model_id: "qwen4-35b".into(),
                        ..Default::default()
                    }),
                    1 => {
                        // Simulate user interjecting mid-stream on step 2; supervisor unwinds
                        // and returns the partial reasoning emitted before cancellation.
                        cancel.cancel();
                        Ok(ToolChatCompletionOutput {
                            content: "<think>INTERRUPTED_PARTIAL_THOUGHT</think>".into(),
                            tool_calls: vec![],
                            tokens_generated: 10,
                            tok_per_sec: 40.0,
                            model_id: "qwen4-35b".into(),
                            ..Default::default()
                        })
                    }
                    _ => Ok(ToolChatCompletionOutput {
                        content: "Got it — snapping to the closest tile instead of buffering."
                            .into(),
                        tool_calls: vec![],
                        tokens_generated: 12,
                        tok_per_sec: 40.0,
                        model_id: "qwen4-35b".into(),
                        ..Default::default()
                    }),
                }
            })
        }
    }

    let cancel_turn1 = CancellationToken::new();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let llm = CancelMidStreamLlm {
        step: AtomicUsize::new(0),
        cancel_token: cancel_turn1.clone(),
        seen: Arc::clone(&seen),
    };
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::default();
    let config = AgentLoopConfig {
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: ws.root_path.clone(),
        thinking_level: None,
        read_only: false,
        max_turns: Some(6),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        context_length: Some(65_536),
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    // Turn 1 gets cancelled mid-stream after executing `file(read snake.js)`.
    let res1 = run_agent_loop(
        &config,
        "Base system prompt",
        "the snake controls feel laggy",
        Vec::new(),
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: Some(cancel_turn1),
        },
        |_| {},
    )
    .await
    .unwrap();

    // Partial transcript must keep: user1, assistant(reasoning+tool_call), tool(result),
    // and the partial interrupted assistant reasoning.
    assert_eq!(res1.transcript.len(), 4);
    assert_eq!(
        res1.transcript[1].reasoning_content.as_deref(),
        Some("WRONG_ASSUMPTION: add a turn buffer.")
    );
    assert!(res1.transcript[1].tool_calls.is_some());
    assert_eq!(res1.transcript[2].role, "tool");
    assert_eq!(
        res1.transcript[3].reasoning_content.as_deref(),
        Some("INTERRUPTED_PARTIAL_THOUGHT")
    );
    assert!(res1.transcript[3].content.is_none());

    // Turn 2 interjects using `res1.transcript`.
    let res2 = run_agent_loop(
        &config,
        "Base system prompt",
        "you misinterpreted the exact opposite way",
        res1.transcript.clone(),
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    assert!(res2.final_content.contains("closest tile"));

    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 3);
    let turn1_step2 = &calls[1];
    let turn2_step1 = &calls[2];

    // Exact byte-for-byte KV prefix preserved across interjection!
    assert_eq!(
        serde_json::to_value(&turn2_step1[..turn1_step2.len()]).unwrap(),
        serde_json::to_value(turn1_step2).unwrap(),
        "interjection must preserve exact prior KV prefix including reasoning_content and tool results"
    );
    // Interrupted reasoning is preserved as its own assistant turn (not dropped!), and the
    // interjected user correction is a separate user turn (not merged into user 1!).
    assert_eq!(turn2_step1[turn1_step2.len()].role, "assistant");
    assert_eq!(
        turn2_step1[turn1_step2.len()].reasoning_content.as_deref(),
        Some("INTERRUPTED_PARTIAL_THOUGHT")
    );
    let last_user = turn2_step1.last().unwrap();
    assert_eq!(last_user.role, "user");
    assert_eq!(
        last_user.content.as_deref(),
        Some("you misinterpreted the exact opposite way")
    );
}

#[tokio::test]
async fn workspace_memory_guidance_gated_on_memory_tool_availability() {
    struct CaptureSystemLlm {
        system: Arc<std::sync::Mutex<Option<String>>>,
    }
    impl AgentLlmPort for CaptureSystemLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let sys = messages.first().and_then(|m| m.content.clone());
            *self.system.lock().unwrap() = sys;
            Box::pin(async {
                Ok(ToolChatCompletionOutput {
                    content: "done".into(),
                    tool_calls: vec![],
                    tokens_generated: 4,
                    tok_per_sec: 10.0,
                    model_id: "test".into(),
                    ..Default::default()
                })
            })
        }
    }

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("mem-guide-ws", "/tmp/mem-guide-ws", "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Guide test", "Check prompt gating", None)
        .unwrap();
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let catalog = SkillCatalog::discover(None, None);
    let cfg = AgentLoopConfig {
        max_turns: Some(2),
        context_length: Some(32_768),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: "/tmp/mem-guide-ws".into(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    // Enabled: system prompt includes Workspace Memory guidance.
    let sys_enabled = Arc::new(std::sync::Mutex::new(None));
    let llm_enabled = CaptureSystemLlm {
        system: Arc::clone(&sys_enabled),
    };
    let reg_enabled = ToolRegistry::with_builtins();
    run_agent_loop(
        &cfg,
        "Base prompt.",
        "hello",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm_enabled,
            tool_registry: &reg_enabled,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    let enabled_prompt = sys_enabled.lock().unwrap().clone().unwrap();
    assert!(
        enabled_prompt.contains("Workspace Memory:"),
        "expected Workspace Memory guidance when memory tool is enabled"
    );

    // Disabled: system prompt and turn context omit Workspace Memory when both tools are disabled.
    store
        .upsert_workspace_memory(cfg.workspace.id, "secret-note", "do not inject", vec![])
        .unwrap();
    let sys_disabled = Arc::new(std::sync::Mutex::new(None));
    let user_disabled = Arc::new(std::sync::Mutex::new(None));
    struct CaptureSystemAndUserLlm {
        system: Arc<std::sync::Mutex<Option<String>>>,
        user: Arc<std::sync::Mutex<Option<String>>>,
    }
    impl AgentLlmPort for CaptureSystemAndUserLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            *self.system.lock().unwrap() = messages.first().and_then(|m| m.content.clone());
            *self.user.lock().unwrap() = messages
                .iter()
                .rev()
                .find(|m| m.role == "user")
                .and_then(|m| m.content.clone());
            Box::pin(async {
                Ok(ToolChatCompletionOutput {
                    content: "done".into(),
                    tool_calls: vec![],
                    tokens_generated: 4,
                    tok_per_sec: 10.0,
                    model_id: "test".into(),
                    ..Default::default()
                })
            })
        }
    }
    let llm_disabled = CaptureSystemAndUserLlm {
        system: Arc::clone(&sys_disabled),
        user: Arc::clone(&user_disabled),
    };
    let mut disabled = std::collections::BTreeSet::new();
    disabled.insert("memory".to_string());
    disabled.insert("memories".to_string());
    let reg_disabled = ToolRegistry::with_builtins_and_disabled(&disabled);
    run_agent_loop(
        &cfg,
        "Base prompt.",
        "hello",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm_disabled,
            tool_registry: &reg_disabled,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    let disabled_prompt = sys_disabled.lock().unwrap().clone().unwrap();
    assert!(
        !disabled_prompt.contains("Workspace Memory:"),
        "expected Workspace Memory guidance to be omitted when memory tools are disabled"
    );
    let disabled_user = user_disabled.lock().unwrap().clone().unwrap();
    assert!(
        !disabled_user.contains("Workspace Memories (") && !disabled_user.contains("secret-note"),
        "expected turn context memory list to be omitted when memory tools are disabled"
    );
}

#[tokio::test]
async fn session_context_emits_on_first_turn_skips_unchanged_turn_and_reemits_on_mode_change() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join(".symphony/skills/custom-audit")).unwrap();
    std::fs::write(
        repo.join(".symphony/skills/custom-audit/SKILL.md"),
        r#"---
name: custom-audit
description: Audit security invariants in this workspace.
auto_match: ["security-audit-trigger"]
---
Follow the workspace security audit checklist.
"#,
    )
    .unwrap();

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("demo", repo.display().to_string(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Session context test", "Run audit", None)
        .unwrap();

    struct NoopLlm;
    impl AgentLlmPort for NoopLlm {
        fn complete_turn<'a>(
            &'a self,
            _messages: Vec<AgentChatMessage>,
            _tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async {
                Ok(ToolChatCompletionOutput {
                    content: "ok".into(),
                    tool_calls: vec![],
                    tokens_generated: 2,
                    tok_per_sec: 20.0,
                    model_id: "test".into(),
                    ..Default::default()
                })
            })
        }
    }

    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let llm = NoopLlm;
    let registry = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, Some(&repo));

    // Turn 1: Plan mode with prompt triggering `custom-audit` auto-match
    let mut cfg = AgentLoopConfig {
        max_turns: Some(2),
        context_length: Some(16_384),
        thinking_level: None,
        read_only: true,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: repo.display().to_string(),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    let mut events_turn1 = Vec::new();
    run_agent_loop(
        &cfg,
        "You are Symphony.",
        "Please run security-audit-trigger now",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| events_turn1.push(ev),
    )
    .await
    .unwrap();

    let turn1_snapshots: Vec<_> = events_turn1
        .iter()
        .filter_map(|ev| match ev {
            AgentLoopEvent::SessionContextLoaded { snapshot } => Some(snapshot),
            _ => None,
        })
        .collect();
    assert_eq!(turn1_snapshots.len(), 1);
    let snap1 = turn1_snapshots[0];
    assert_eq!(snap1.mode, "plan");
    assert!(snap1.tools.iter().any(|t| t.name == "files"));
    let custom_skill = snap1
        .skills
        .iter()
        .find(|s| s.name == "custom-audit")
        .expect("custom-audit skill should be included in snapshot");
    assert!(!custom_skill.auto_loaded);
    assert_eq!(custom_skill.scope, "workspace");
    assert!(
        snap1.skills.len() > 1,
        "snapshot should include indexed skills too"
    );

    // Turn 2: Same Plan mode and unchanged capabilities -> must NOT re-emit
    let mut events_turn2 = Vec::new();
    run_agent_loop(
        &cfg,
        "You are Symphony.",
        "Follow-up question",
        vec![
            AgentChatMessage::user("Please run security-audit-trigger now"),
            AgentChatMessage::assistant("ok"),
        ],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| events_turn2.push(ev),
    )
    .await
    .unwrap();
    assert!(
        !events_turn2
            .iter()
            .any(|ev| matches!(ev, AgentLoopEvent::SessionContextLoaded { .. })),
        "unchanged follow-up turn must not re-emit SessionContextLoaded"
    );

    // Turn 3: Switch to Agent mode -> MUST emit a fresh snapshot with write/exec tools
    cfg.read_only = false;
    let mut events_turn3 = Vec::new();
    run_agent_loop(
        &cfg,
        "You are Symphony.",
        "Now apply the fix",
        vec![
            AgentChatMessage::user("Please run security-audit-trigger now"),
            AgentChatMessage::assistant("ok"),
            AgentChatMessage::user("Follow-up question"),
            AgentChatMessage::assistant("ok"),
        ],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm,
            tool_registry: &registry,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| events_turn3.push(ev),
    )
    .await
    .unwrap();

    let turn3_snapshots: Vec<_> = events_turn3
        .iter()
        .filter_map(|ev| match ev {
            AgentLoopEvent::SessionContextLoaded { snapshot } => Some(snapshot),
            _ => None,
        })
        .collect();
    assert_eq!(turn3_snapshots.len(), 1);
    assert_eq!(turn3_snapshots[0].mode, "agent");
    assert!(turn3_snapshots[0].tools.iter().any(|t| t.name == "file"));

    let persisted_snapshots: Vec<_> = store
        .list_tool_invocations_for_goal(goal.id)
        .unwrap()
        .into_iter()
        .filter(|r| r.tool_name == SESSION_CONTEXT_TOOL_NAME)
        .collect();
    assert_eq!(persisted_snapshots.len(), 2);
}

#[tokio::test]
async fn web_access_prompt_guidance_is_gated_on_web_tool_availability() {
    struct CaptureSystemLlm {
        system: Arc<std::sync::Mutex<Option<String>>>,
    }
    impl AgentLlmPort for CaptureSystemLlm {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            _tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let sys = messages
                .first()
                .and_then(|m| m.content.clone())
                .unwrap_or_default();
            *self.system.lock().unwrap() = Some(sys);
            Box::pin(async move {
                Ok(ToolChatCompletionOutput {
                    content: "ok".into(),
                    tool_calls: vec![],
                    tokens_generated: 4,
                    tok_per_sec: 40.0,
                    model_id: "test".into(),
                    ..Default::default()
                })
            })
        }
    }

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("web-guide-ws", "/tmp/web-guide-ws", "main")
        .unwrap();
    let goal = store
        .create_goal(
            Some(ws.id),
            "Web guide test",
            "Check web prompt gating",
            None,
        )
        .unwrap();
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);
    let catalog = SkillCatalog::discover(None, None);

    let mut cfg = AgentLoopConfig {
        max_turns: Some(2),
        context_length: Some(32_768),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws,
        worktree_path: "/tmp/web-guide-ws".into(),
        include_xml_tool_guide: false,
        allow_web_tools: true,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: None,
        approval_timeout_secs: None,
    };

    // 1. Enabled (`allow_web_tools: true` and `web` enabled in registry) -> includes guidance.
    let sys_enabled = Arc::new(std::sync::Mutex::new(None));
    let llm_enabled = CaptureSystemLlm {
        system: Arc::clone(&sys_enabled),
    };
    let reg_enabled = ToolRegistry::with_builtins();
    run_agent_loop(
        &cfg,
        "Base prompt.",
        "hello",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm_enabled,
            tool_registry: &reg_enabled,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    let enabled_prompt = sys_enabled.lock().unwrap().clone().unwrap();
    assert!(
        enabled_prompt.contains("Web Access:"),
        "expected Web Access guidance when web tool is available"
    );

    // 2. Disabled in tool registry -> omits guidance even when `allow_web_tools: true`.
    let sys_tool_disabled = Arc::new(std::sync::Mutex::new(None));
    let llm_tool_disabled = CaptureSystemLlm {
        system: Arc::clone(&sys_tool_disabled),
    };
    let disabled = std::collections::BTreeSet::from(["web".to_string()]);
    let reg_disabled = ToolRegistry::with_builtins_and_disabled(&disabled);
    run_agent_loop(
        &cfg,
        "Base prompt.",
        "hello",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm_tool_disabled,
            tool_registry: &reg_disabled,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    let tool_disabled_prompt = sys_tool_disabled.lock().unwrap().clone().unwrap();
    assert!(
        !tool_disabled_prompt.contains("Web Access:"),
        "expected Web Access guidance to be omitted when web tool is disabled in registry"
    );

    // 3. Filtered out via `allow_web_tools: false` -> omits guidance.
    cfg.allow_web_tools = false;
    let sys_filtered = Arc::new(std::sync::Mutex::new(None));
    let llm_filtered = CaptureSystemLlm {
        system: Arc::clone(&sys_filtered),
    };
    run_agent_loop(
        &cfg,
        "Base prompt.",
        "hello",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &llm_filtered,
            tool_registry: &reg_enabled,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    let filtered_prompt = sys_filtered.lock().unwrap().clone().unwrap();
    assert!(
        !filtered_prompt.contains("Web Access:"),
        "expected Web Access guidance to be omitted when allow_web_tools is false"
    );
}

#[tokio::test]
async fn web_tool_respects_trust_profile_permissions_without_blanket_session_allow() {
    struct MockWebExecPort {
        executed_actions: Arc<std::sync::Mutex<Vec<String>>>,
    }
    impl WorkspaceExecPort for MockWebExecPort {
        fn snapshot_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
        ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
            unimplemented!()
        }
        fn read_files(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _p: Vec<String>,
        ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
            unimplemented!()
        }
        fn apply_coder_output(
            &self,
            _ws: RegisteredWorkspace,
            _wt: String,
            _o: String,
        ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
            unimplemented!()
        }
        fn execute_tool(
            &self,
            _workspace: RegisteredWorkspace,
            _worktree_path: String,
            tool_name: String,
            arguments: Value,
        ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
            let action = arguments
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            if tool_name == "web" {
                self.executed_actions.lock().unwrap().push(action.clone());
            }
            Box::pin(async move {
                Ok(ToolExecutionOutput::ok(
                    &tool_name,
                    format!("mock web {action} ok"),
                    1,
                ))
            })
        }
    }

    struct WebCallOnceLlm {
        turn: AtomicUsize,
        args: Value,
    }
    impl AgentLlmPort for WebCallOnceLlm {
        fn complete_turn<'a>(
            &'a self,
            _messages: Vec<AgentChatMessage>,
            _tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let t = self.turn.fetch_add(1, Ordering::SeqCst);
            let args = self.args.clone();
            Box::pin(async move {
                if t == 0 {
                    Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: format!("web_call_{t}"),
                            name: "web".into(),
                            arguments: args,
                            thought_signature: None,
                        }],
                        tokens_generated: 8,
                        tok_per_sec: 40.0,
                        model_id: "test".into(),
                        ..Default::default()
                    })
                } else {
                    Ok(ToolChatCompletionOutput {
                        content: "done".into(),
                        tool_calls: vec![],
                        tokens_generated: 4,
                        tok_per_sec: 40.0,
                        model_id: "test".into(),
                        ..Default::default()
                    })
                }
            })
        }
    }

    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("web-perm-ws", "/tmp/web-perm-ws", "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Web perm test", "Check trust profiles", None)
        .unwrap();
    let reg = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::discover(None, None);

    // Case 1: Strict profile -> web search requires approval (non-interactive auto-denies).
    let strict_actions = Arc::new(std::sync::Mutex::new(Vec::new()));
    let strict_exec: Arc<dyn WorkspaceExecPort> = Arc::new(MockWebExecPort {
        executed_actions: Arc::clone(&strict_actions),
    });
    let strict_cfg = AgentLoopConfig {
        max_turns: Some(3),
        context_length: Some(32_768),
        thinking_level: None,
        read_only: false,
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: "/tmp/web-perm-ws".into(),
        include_xml_tool_guide: false,
        allow_web_tools: true,
        allow_git_push: false,
        model_tier: None,
        background_tool_grace_ms: None,
        trust_profile_override: Some(symphony_core::permissions::TrustProfile::Strict),
        approval_timeout_secs: Some(0),
    };
    let strict_llm = WebCallOnceLlm {
        turn: AtomicUsize::new(0),
        args: json!({ "action": "search", "query": "rust tokio" }),
    };
    run_agent_loop(
        &strict_cfg,
        "Base prompt.",
        "search tokio",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &strict_exec,
            llm_port: &strict_llm,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    assert!(
        strict_actions.lock().unwrap().is_empty(),
        "Strict profile must NOT auto-allow web search when allow_web_tools is true"
    );

    // Case 2: StandardDev profile -> web search is allowed, web fetch requires approval.
    let std_actions = Arc::new(std::sync::Mutex::new(Vec::new()));
    let std_exec: Arc<dyn WorkspaceExecPort> = Arc::new(MockWebExecPort {
        executed_actions: Arc::clone(&std_actions),
    });
    let std_cfg = AgentLoopConfig {
        trust_profile_override: Some(symphony_core::permissions::TrustProfile::StandardDev),
        ..strict_cfg
    };

    let search_llm = WebCallOnceLlm {
        turn: AtomicUsize::new(0),
        args: json!({ "action": "search", "query": "rust tokio" }),
    };
    run_agent_loop(
        &std_cfg,
        "Base prompt.",
        "search tokio",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &std_exec,
            llm_port: &search_llm,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    let fetch_llm = WebCallOnceLlm {
        turn: AtomicUsize::new(0),
        args: json!({ "action": "fetch", "url": "https://example.com" }),
    };
    run_agent_loop(
        &std_cfg,
        "Base prompt.",
        "fetch example",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &std_exec,
            llm_port: &fetch_llm,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(
        *std_actions.lock().unwrap(),
        vec!["search".to_string()],
        "StandardDev profile should auto-allow web search and block unapproved web fetch"
    );
}

#[cfg(all(unix, not(target_os = "android")))]
#[tokio::test]
async fn run_command_respects_trust_profiles_hard_safety_and_auto_detach() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use symphony_core::permissions::{PermissionApprovalStatus, PermissionMatcher, TrustProfile};

    struct RunCommandOnceLlm {
        turn: AtomicUsize,
        args: Value,
    }

    impl AgentLlmPort for RunCommandOnceLlm {
        fn complete_turn<'a>(
            &'a self,
            _messages: Vec<AgentChatMessage>,
            _openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            let idx = self.turn.fetch_add(1, Ordering::SeqCst);
            let args = self.args.clone();
            Box::pin(async move {
                if idx == 0 {
                    Ok(ToolChatCompletionOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCallRequest {
                            id: format!("cmd_{idx}"),
                            name: "run_command".into(),
                            arguments: args,
                            thought_signature: None,
                        }],
                        tokens_generated: 8,
                        tok_per_sec: 20.0,
                        model_id: "mock-8b".into(),
                        ..Default::default()
                    })
                } else {
                    Ok(ToolChatCompletionOutput {
                        content: "Done.".into(),
                        tool_calls: vec![],
                        tokens_generated: 4,
                        tok_per_sec: 20.0,
                        model_id: "mock-8b".into(),
                        ..Default::default()
                    })
                }
            })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let store = SymphonyStore::open_in_memory().unwrap();
    let ws = store
        .register_workspace("CmdWs", tmp.path().to_string_lossy().into_owned(), "main")
        .unwrap();
    let goal = store
        .create_goal(Some(ws.id), "Cmd test", "Run command", None)
        .unwrap();
    let reg = ToolRegistry::with_builtins();
    let catalog = SkillCatalog::default();
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalTestExecPort);

    // 1. Strict profile pauses for approval and records a structured Command suggestion.
    let strict_cfg = AgentLoopConfig {
        goal_id: goal.id,
        task_id: None,
        workspace: ws.clone(),
        worktree_path: ws.root_path.clone(),
        thinking_level: None,
        read_only: false,
        max_turns: Some(3),
        include_xml_tool_guide: false,
        allow_web_tools: false,
        allow_git_push: false,
        context_length: Some(32_768),
        model_tier: None,
        background_tool_grace_ms: Some(4_000),
        trust_profile_override: Some(TrustProfile::Strict),
        approval_timeout_secs: None,
    };
    let strict_llm = RunCommandOnceLlm {
        turn: AtomicUsize::new(0),
        args: json!({ "argv": ["printf", "hello-argv"] }),
    };
    run_agent_loop(
        &strict_cfg,
        "Base prompt.",
        "run printf",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &strict_llm,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |_| {},
    )
    .await
    .unwrap();
    let approvals = store.list_permission_approvals(goal.id).unwrap();
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0].status, PermissionApprovalStatus::Pending);
    assert_eq!(
        approvals[0].suggested_rule,
        Some(PermissionMatcher::Command {
            program: "printf".into(),
            args_prefix: vec!["hello-argv".into()],
        })
    );

    // 2. Trusted profile auto-allows and auto-detaches slow commands after grace window.
    let goal_trusted = store
        .create_goal(Some(ws.id), "Cmd trusted", "Run slow command", None)
        .unwrap();
    let trusted_cfg = AgentLoopConfig {
        goal_id: goal_trusted.id,
        trust_profile_override: Some(TrustProfile::Trusted),
        background_tool_grace_ms: Some(50),
        ..strict_cfg.clone()
    };
    let slow_llm = RunCommandOnceLlm {
        turn: AtomicUsize::new(0),
        args: json!({ "argv": ["sleep", "0.2"], "timeout_secs": 5 }),
    };
    let mut saw_backgrounded = false;
    let mut saw_bg_completed = false;
    run_agent_loop(
        &trusted_cfg,
        "Base prompt.",
        "run sleep",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &slow_llm,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| match ev {
            AgentLoopEvent::ToolBackgrounded { tool_name, .. } if tool_name == "run_command" => {
                saw_backgrounded = true;
            }
            AgentLoopEvent::BackgroundJobCompleted {
                tool_name, success, ..
            } if tool_name == "run_command" && success => {
                saw_bg_completed = true;
            }
            _ => {}
        },
    )
    .await
    .unwrap();
    assert!(saw_backgrounded, "expected slow run_command to auto-detach");
    assert!(
        saw_bg_completed,
        "expected detached run_command to complete cleanly"
    );

    // 3. Even under Trusted, shells like `bash -c` are hard-denied.
    let goal_denied = store
        .create_goal(Some(ws.id), "Cmd shell deny", "Try bash", None)
        .unwrap();
    let denied_cfg = AgentLoopConfig {
        goal_id: goal_denied.id,
        ..trusted_cfg
    };
    let bash_llm = RunCommandOnceLlm {
        turn: AtomicUsize::new(0),
        args: json!({ "argv": ["bash", "-c", "echo nope"] }),
    };
    let mut saw_denied = false;
    run_agent_loop(
        &denied_cfg,
        "Base prompt.",
        "try bash",
        vec![],
        AgentLoopContext {
            store: &store,
            exec_port: &exec_port,
            llm_port: &bash_llm,
            tool_registry: &reg,
            skill_catalog: &catalog,
            mcp_manager: None,
            delegation_port: None,
            approval_waiter: None,
            cancel_token: None,
        },
        |ev| {
            if let AgentLoopEvent::ToolEnd {
                tool_name,
                success,
                output_preview,
                ..
            } = ev
            {
                if tool_name == "run_command"
                    && !success
                    && output_preview.contains("Permission denied")
                {
                    saw_denied = true;
                }
            }
        },
    )
    .await
    .unwrap();
    assert!(
        saw_denied,
        "expected bash -c to be hard-denied even in Trusted"
    );
}
