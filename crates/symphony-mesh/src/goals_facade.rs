use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use symphony_core::domain::{
    Goal, GoalDetailBundle, GoalQuestion, GoalQuestionAnswerInput, NodeId, RegisteredWorkspace,
};
use symphony_core::permissions::{
    PermissionApproval, PermissionApprovalStatus, PermissionDecision, PermissionRule,
    PermissionRuleInput, PermissionScopeLevel, TrustProfile, TrustProfileState,
};
use symphony_core::{Result, SymphonyError};
use symphony_exec::inspect_git_repository;
use symphony_orchestrator::{
    ActiveDelegationView, OrchestratorEngine, RequestGoalRevision, SubmitCodingGoalRequest,
};
use uuid::Uuid;

use crate::transport::format_reqwest_error;
use crate::{build_mtls_http_client, MeshManager, QueuedGoalsRunResponse};

impl MeshManager {
    /// Returns the local node's `OrchestratorEngine` instance.
    pub fn orchestrator(&self) -> OrchestratorEngine {
        self.inner.ensure_orchestrator()
    }

    /// Toggles opt-in `code_exec` capability on this host (`MacBook` / `LinuxLaptop` only) and syncs peers (`PLAN.md` §4.3).
    pub async fn set_code_exec_enabled(&self, enabled: bool) -> Result<bool> {
        let updated = self.inner.runtime.set_code_exec_enabled(enabled)?;
        let _ = self.sync_peers_now().await;
        Ok(updated)
    }

    /// Validates a local folder (or Git repository on desktop, or a read-only SAF tree URI on
    /// Android), registers it as a project in SQLite, and broadcasts its metadata to all connected
    /// mesh peers.
    pub async fn register_workspace(
        &self,
        path: &str,
        name_override: Option<String>,
        test_command: Option<String>,
    ) -> Result<RegisteredWorkspace> {
        let cfg = self.inner.runtime.node_config()?;
        let trimmed_path = path.trim();
        if trimmed_path.is_empty() {
            return Err(SymphonyError::Validation(
                "project folder path cannot be empty".into(),
            ));
        }

        if cfg.platform == symphony_core::domain::PlatformTarget::Android {
            if !symphony_exec::is_saf_tree_uri(trimmed_path) {
                return Err(SymphonyError::Validation(
                    "Android workspaces must be selected via the system folder picker (scoped storage URI).".into(),
                ));
            }
            let final_name = name_override
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    symphony_exec::saf_workspace_provider()
                        .and_then(|p| p.folder_display_name(trimmed_path))
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| "Android Folder".to_string());

            let ws = self
                .inner
                .runtime
                .store()
                .register_workspace_with_platform(
                    final_name,
                    trimmed_path.to_string(),
                    "readonly".to_string(),
                    None,
                    Some(cfg.node_id),
                    Some(cfg.display_name),
                    Some(cfg.platform),
                )?;
            let _ = self.sync_peers_now().await;
            return Ok(ws);
        }

        if !cfg.platform.can_create_projects() {
            return Err(SymphonyError::Validation(
                "Only orchestrating devices (desktops and laptops) can create projects. Access projects created on your paired orchestrating devices instead.".into(),
            ));
        }

        let candidate = Path::new(trimmed_path);
        if !candidate.exists() {
            return Err(SymphonyError::NotFound(format!(
                "project folder '{}' does not exist",
                candidate.display()
            )));
        }
        if !candidate.is_dir() {
            return Err(SymphonyError::Validation(format!(
                "'{}' is not a directory",
                candidate.display()
            )));
        }

        let canon = candidate.canonicalize()?;
        let (root_path, repo_name, default_branch, suggested_test) =
            match inspect_git_repository(&canon) {
                // Only treat the folder as a Git repository workspace if the user
                // selected the repository root itself. Selecting a subdirectory
                // inside a parent Git repo must stay confined to that subdirectory
                // rather than silently climbing up to the parent repository root.
                Ok(meta) if Path::new(&meta.root_path) == canon.as_path() => (
                    meta.root_path,
                    meta.repo_name,
                    meta.default_branch,
                    meta.suggested_test_command,
                ),
                _ => {
                    let dir_name = canon
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("project")
                        .to_string();
                    let suggested = symphony_exec::detect_default_test_command(&canon);
                    (
                        canon.display().to_string(),
                        dir_name,
                        "main".to_string(),
                        suggested,
                    )
                }
            };

        let final_name = name_override
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(repo_name);
        let final_test_cmd = test_command
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or(suggested_test);

        let ws = self
            .inner
            .runtime
            .store()
            .register_workspace_with_platform(
                final_name,
                root_path,
                default_branch,
                final_test_cmd,
                Some(cfg.node_id),
                Some(cfg.display_name),
                Some(cfg.platform),
            )?;

        // Explicitly registering a local project folder on a desktop/laptop host
        // opts this node into `code_exec` so agent tools can operate inside it.
        if cfg.platform.supports_code_exec_host() && !self.inner.runtime.code_exec_enabled() {
            let _ = self.inner.runtime.set_code_exec_enabled(true);
        }

        let _ = self.sync_peers_now().await;
        Ok(ws)
    }

    /// Clones a Git repository onto this orchestrating device and registers it as a project.
    /// Rejected on mobile devices.
    pub async fn clone_repository_workspace(
        &self,
        repo_url: &str,
        destination_parent: Option<String>,
        name_override: Option<String>,
    ) -> Result<RegisteredWorkspace> {
        let cfg = self.inner.runtime.node_config()?;
        if !cfg.platform.can_create_projects() {
            return Err(SymphonyError::Validation(
                "Only orchestrating devices (desktops and laptops) can clone repositories to create projects.".into(),
            ));
        }

        let url = repo_url.trim();
        if url.is_empty() {
            return Err(SymphonyError::Validation(
                "repository URL cannot be empty".into(),
            ));
        }
        if url.starts_with('-') {
            return Err(SymphonyError::Validation("invalid repository URL".into()));
        }

        let derived_folder = name_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| derive_repo_folder_name(url));

        let safe_folder: String = derived_folder
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        let folder_name = if safe_folder.is_empty() || safe_folder == "." || safe_folder == ".." {
            "cloned-project".to_string()
        } else {
            safe_folder
        };

        let parent_dir = match destination_parent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(p) => std::path::PathBuf::from(p),
            None => directories::UserDirs::new()
                .map(|u| u.home_dir().join("SymphonyProjects"))
                .unwrap_or_else(|| self.inner.runtime.paths().data_dir.join("projects")),
        };

        tokio::fs::create_dir_all(&parent_dir).await?;
        let target_dir = parent_dir.join(&folder_name);
        if target_dir.exists() {
            return Err(SymphonyError::Validation(format!(
                "destination '{}' already exists; choose a different folder or select the existing folder directly",
                target_dir.display()
            )));
        }

        let output = tokio::process::Command::new("git")
            .env("GIT_TERMINAL_PROMPT", "0")
            .arg("clone")
            .arg("--")
            .arg(url)
            .arg(&target_dir)
            .output()
            .await
            .map_err(|e| SymphonyError::Exec(format!("failed running git clone: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(SymphonyError::Exec(format!("git clone failed: {detail}")));
        }

        self.register_workspace(&target_dir.display().to_string(), name_override, None)
            .await
    }

    pub async fn remove_workspace(&self, workspace_id: Uuid) -> Result<bool> {
        let removed = self.inner.runtime.store().remove_workspace(workspace_id)?;
        let _ = self.sync_peers_now().await;
        Ok(removed.is_some())
    }

    pub fn list_workspaces(&self) -> Result<Vec<RegisteredWorkspace>> {
        let cfg = self.inner.runtime.node_config()?;
        let mut list = self.inner.runtime.store().list_workspaces()?;
        for ws in &mut list {
            if ws.owner_node_id.is_none() {
                ws.owner_node_id = Some(cfg.node_id.clone());
                ws.owner_display_name = Some(cfg.display_name.clone());
            }
        }
        Ok(list)
    }

    async fn resolve_remote_conductor_peer(&self) -> Result<Option<(NodeId, SocketAddr)>> {
        let overview = self.fleet_overview().await?;
        let Some(elected) = overview.elected_conductor else {
            return Ok(None);
        };
        if elected.is_local {
            return Ok(None);
        }
        let remote_id = NodeId::new(&elected.node_id)?;
        let addr = self
            .inner
            .live_peers
            .read()
            .ok()
            .and_then(|g| g.get(&remote_id).filter(|p| p.online).map(|p| p.endpoint));
        Ok(addr.map(|ep| (remote_id, ep)))
    }

    async fn resolve_goal_conductor_peer(
        &self,
        goal_id: Uuid,
    ) -> Result<Option<(NodeId, SocketAddr)>> {
        let local_cfg = self.inner.runtime.node_config()?;
        if let Some(goal) = self.inner.runtime.store().get_goal(goal_id)? {
            if let Some(cid) = goal.conductor_node_id {
                if cid == local_cfg.node_id {
                    return Ok(None);
                }
                let addr = self
                    .inner
                    .live_peers
                    .read()
                    .ok()
                    .and_then(|g| g.get(&cid).filter(|p| p.online).map(|p| p.endpoint));
                if let Some(ep) = addr {
                    return Ok(Some((cid, ep)));
                }
            }
        }
        self.resolve_remote_conductor_peer().await
    }

    /// Submits an autonomous coding goal from *any* device: executes locally if this node is the elected Conductor,
    /// or forwards over mTLS 1.3 (`POST /mesh/v1/goals/submit`) to the remote Conductor (`PLAN.md` §6.2).
    pub async fn submit_coding_goal(
        &self,
        req: SubmitCodingGoalRequest,
    ) -> Result<GoalDetailBundle> {
        if let Ok(Some(ws)) = self.inner.runtime.store().get_workspace(req.workspace_id) {
            if ws.is_android_hosted() {
                return Err(SymphonyError::Validation(
                    "Autonomous coding goals are unavailable for Android-hosted workspaces (Chat & Plan only).".into(),
                ));
            }
        }
        if let Some((conductor_id, addr)) = self.resolve_remote_conductor_peer().await? {
            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(&ident, Some(&conductor_id), addr)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/goals/submit"))
                .json(&req)
                .send()
                .await
                .map_err(|e| {
                    SymphonyError::Network(format!(
                        "remote Conductor goal submit to {addr} failed: {}",
                        format_reqwest_error(&e)
                    ))
                })?;
            if !resp.status().is_success() {
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Orchestration(format!(
                    "Conductor rejected goal submission: {raw}"
                )));
            }
            let bundle: GoalDetailBundle = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            let _ = self.inner.runtime.store().sync_goal_bundle(&bundle);
            return Ok(bundle);
        }

        self.inner
            .ensure_orchestrator()
            .submit_coding_goal(req)
            .await
    }

    /// Lists autonomous coding goals across local SQLite + elected remote Conductor.
    pub async fn list_coding_goals(&self) -> Result<Vec<Goal>> {
        if let Some((conductor_id, addr)) = self.resolve_remote_conductor_peer().await? {
            if let Ok(ident) = self.inner.current_identity() {
                if let Ok((client, base_url)) =
                    build_mtls_http_client(&ident, Some(&conductor_id), addr)
                {
                    if let Ok(resp) = client
                        .get(format!("{base_url}/mesh/v1/goals"))
                        .timeout(Duration::from_secs(3))
                        .send()
                        .await
                    {
                        if let Ok(remote_goals) = resp.json::<Vec<Goal>>().await {
                            for g in &remote_goals {
                                if self.inner.runtime.store().get_goal(g.id)?.is_none()
                                    || self
                                        .inner
                                        .runtime
                                        .store()
                                        .get_goal(g.id)?
                                        .map(|loc| loc.updated_at < g.updated_at)
                                        .unwrap_or(false)
                                {
                                    // Pull fresh bundle for newly updated remote goal!
                                    if let Ok(b_resp) = client
                                        .get(format!("{base_url}/mesh/v1/goals/{}", g.id))
                                        .timeout(Duration::from_secs(3))
                                        .send()
                                        .await
                                    {
                                        if let Ok(bundle) = b_resp.json::<GoalDetailBundle>().await
                                        {
                                            let _ = self
                                                .inner
                                                .runtime
                                                .store()
                                                .sync_goal_bundle(&bundle);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        self.inner.runtime.store().list_coding_goals()
    }

    /// Fetches the full `GoalDetailBundle` (Task DAG, leases, runs, messages, TestReport, UnifiedDiff) for `goal_id`.
    pub async fn get_coding_goal_detail(&self, goal_id: Uuid) -> Result<GoalDetailBundle> {
        if let Some((conductor_id, addr)) = self.resolve_goal_conductor_peer(goal_id).await? {
            if let Ok(ident) = self.inner.current_identity() {
                if let Ok((client, base_url)) =
                    build_mtls_http_client(&ident, Some(&conductor_id), addr)
                {
                    if let Ok(resp) = client
                        .get(format!("{base_url}/mesh/v1/goals/{goal_id}"))
                        .timeout(Duration::from_secs(4))
                        .send()
                        .await
                    {
                        if resp.status().is_success() {
                            if let Ok(bundle) = resp.json::<GoalDetailBundle>().await {
                                let _ = self.inner.runtime.store().sync_goal_bundle(&bundle);
                                return Ok(bundle);
                            }
                        }
                    }
                }
            }
        }

        self.inner
            .runtime
            .store()
            .get_goal_bundle(goal_id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("coding goal {goal_id}")))
    }

    pub async fn approve_and_merge_goal(&self, goal_id: Uuid) -> Result<GoalDetailBundle> {
        if let Some((conductor_id, addr)) = self.resolve_goal_conductor_peer(goal_id).await? {
            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(&ident, Some(&conductor_id), addr)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/goals/{goal_id}/merge"))
                .json(&serde_json::json!({}))
                .send()
                .await
                .map_err(|e| {
                    SymphonyError::Network(format!(
                        "remote merge RPC to {addr} failed: {}",
                        format_reqwest_error(&e)
                    ))
                })?;
            if !resp.status().is_success() {
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Exec(raw));
            }
            let bundle: GoalDetailBundle = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            let _ = self.inner.runtime.store().sync_goal_bundle(&bundle);
            return Ok(bundle);
        }

        self.inner
            .ensure_orchestrator()
            .approve_and_merge(goal_id)
            .await
    }

    pub async fn request_goal_revision(
        &self,
        req: RequestGoalRevision,
    ) -> Result<GoalDetailBundle> {
        if let Some((conductor_id, addr)) = self.resolve_goal_conductor_peer(req.goal_id).await? {
            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(&ident, Some(&conductor_id), addr)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/goals/{}/revise", req.goal_id))
                .json(&req)
                .send()
                .await
                .map_err(|e| {
                    SymphonyError::Network(format!(
                        "remote revise RPC to {addr} failed: {}",
                        format_reqwest_error(&e)
                    ))
                })?;
            if !resp.status().is_success() {
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Orchestration(raw));
            }
            let bundle: GoalDetailBundle = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            let _ = self.inner.runtime.store().sync_goal_bundle(&bundle);
            return Ok(bundle);
        }

        self.inner.ensure_orchestrator().request_revision(req).await
    }

    pub async fn discard_coding_goal(&self, goal_id: Uuid) -> Result<GoalDetailBundle> {
        if let Some((conductor_id, addr)) = self.resolve_goal_conductor_peer(goal_id).await? {
            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(&ident, Some(&conductor_id), addr)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/goals/{goal_id}/discard"))
                .json(&serde_json::json!({}))
                .send()
                .await
                .map_err(|e| {
                    SymphonyError::Network(format!(
                        "remote discard RPC to {addr} failed: {}",
                        format_reqwest_error(&e)
                    ))
                })?;
            if !resp.status().is_success() {
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Exec(raw));
            }
            let bundle: GoalDetailBundle = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            let _ = self.inner.runtime.store().sync_goal_bundle(&bundle);
            return Ok(bundle);
        }

        self.inner
            .ensure_orchestrator()
            .discard_goal_worktree(goal_id)
            .await
    }

    pub async fn start_queued_coding_goals(&self) -> Result<usize> {
        if let Some((conductor_id, addr)) = self.resolve_remote_conductor_peer().await? {
            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(&ident, Some(&conductor_id), addr)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/goals/run-queued"))
                .json(&serde_json::json!({}))
                .send()
                .await
                .map_err(|e| {
                    SymphonyError::Network(format!(
                        "remote run-queued RPC to {addr} failed: {}",
                        format_reqwest_error(&e)
                    ))
                })?;
            if resp.status().is_success() {
                if let Ok(r) = resp.json::<QueuedGoalsRunResponse>().await {
                    return Ok(r.launched_count);
                }
            }
        }
        self.inner.ensure_orchestrator().start_queued_goals().await
    }

    /// Lists active worker delegations across local orchestrator or remote elected Conductor (`PLAN.md` §8.1).
    pub async fn list_active_delegations(&self) -> Vec<ActiveDelegationView> {
        let mut out = self.inner.ensure_orchestrator().list_active_delegations();
        if let Ok(Some((conductor_id, addr))) = self.resolve_remote_conductor_peer().await {
            if let Ok(ident) = self.inner.current_identity() {
                if let Ok((client, base_url)) =
                    build_mtls_http_client(&ident, Some(&conductor_id), addr)
                {
                    if let Ok(resp) = client
                        .get(format!("{base_url}/mesh/v1/orchestrator/delegations"))
                        .timeout(Duration::from_secs(2))
                        .send()
                        .await
                    {
                        if let Ok(remote) = resp.json::<Vec<ActiveDelegationView>>().await {
                            for item in remote {
                                if !out.iter().any(|x| x.task_id == item.task_id) {
                                    out.push(item);
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }

    pub fn list_goal_questions(&self, goal_id: Uuid) -> Result<Vec<GoalQuestion>> {
        self.inner.runtime.store().list_questions_for_goal(goal_id)
    }

    pub fn list_pending_question_goal_ids(&self) -> Result<Vec<Uuid>> {
        self.inner.runtime.store().list_pending_question_goal_ids()
    }

    pub fn answer_goal_questions(
        &self,
        goal_id: Uuid,
        answers: &[GoalQuestionAnswerInput],
    ) -> Result<Vec<GoalQuestion>> {
        let updated = self
            .inner
            .runtime
            .store()
            .answer_goal_questions(goal_id, answers)?;
        self.inner.publish_live_chat_event(
            crate::transport::MeshLiveChatEvent::BundleSynced { goal_id },
            false,
        );
        Ok(updated)
    }

    pub fn dismiss_goal_questions(&self, goal_id: Uuid) -> Result<usize> {
        let dismissed = self.inner.runtime.store().dismiss_goal_questions(goal_id)?;
        if dismissed > 0 {
            self.inner.publish_live_chat_event(
                crate::transport::MeshLiveChatEvent::BundleSynced { goal_id },
                false,
            );
        }
        Ok(dismissed)
    }

    pub fn list_permission_rules(&self, workspace_id: Option<Uuid>) -> Result<Vec<PermissionRule>> {
        self.inner
            .runtime
            .store()
            .list_permission_rules(workspace_id)
    }

    pub fn upsert_permission_rule(&self, input: &PermissionRuleInput) -> Result<PermissionRule> {
        self.inner.runtime.store().upsert_permission_rule(input)
    }

    pub fn delete_permission_rule(&self, rule_id: Uuid) -> Result<bool> {
        self.inner.runtime.store().delete_permission_rule(rule_id)
    }

    pub fn get_trust_profile(&self, workspace_id: Option<Uuid>) -> Result<TrustProfileState> {
        self.inner.runtime.store().get_trust_profile(workspace_id)
    }

    pub fn set_trust_profile(
        &self,
        workspace_id: Option<Uuid>,
        profile: Option<TrustProfile>,
    ) -> Result<TrustProfileState> {
        self.inner
            .runtime
            .store()
            .set_trust_profile(workspace_id, profile)
    }

    pub fn list_permission_approvals(&self, goal_id: Uuid) -> Result<Vec<PermissionApproval>> {
        self.inner
            .runtime
            .store()
            .list_permission_approvals(goal_id)
    }

    pub fn list_pending_approval_goal_ids(&self) -> Result<Vec<Uuid>> {
        self.inner.runtime.store().list_pending_approval_goal_ids()
    }

    pub fn resolve_permission_approval(
        &self,
        approval_id: Uuid,
        status: PermissionApprovalStatus,
    ) -> Result<PermissionApproval> {
        let store = self.inner.runtime.store();
        let resolved = store.resolve_permission_approval(approval_id, status)?;

        if status == PermissionApprovalStatus::ApprovedWorkspace {
            if let Some(ref matcher) = resolved.suggested_rule {
                if let Ok(Some(goal)) = store.get_goal(resolved.goal_id) {
                    if let Some(ws_id) = goal.workspace_id {
                        let _ = store.upsert_permission_rule(&PermissionRuleInput {
                            id: None,
                            scope: PermissionScopeLevel::Workspace,
                            workspace_id: Some(ws_id),
                            matcher: matcher.clone(),
                            decision: PermissionDecision::Allow,
                            description: Some(format!("Approved from `{}`", resolved.summary)),
                        });
                    }
                }
            }
        }

        if let Ok(mut waiters) = self.inner.pending_approval_waiters.lock() {
            if let Some(tx) = waiters.remove(&approval_id) {
                let _ = tx.send(status);
            }
        }

        self.inner.publish_live_chat_event(
            crate::transport::MeshLiveChatEvent::BundleSynced {
                goal_id: resolved.goal_id,
            },
            false,
        );
        Ok(resolved)
    }
}

fn derive_repo_folder_name(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let last_seg = trimmed
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("cloned-project");
    let stripped = last_seg.strip_suffix(".git").unwrap_or(last_seg);
    if stripped.is_empty() {
        "cloned-project".to_string()
    } else {
        stripped.to_string()
    }
}
