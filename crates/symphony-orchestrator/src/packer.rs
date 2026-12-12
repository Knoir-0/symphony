use std::collections::BTreeSet;

use symphony_core::domain::{AgentRole, ModelTier, TaskPacket};
use symphony_exec::{WorkspaceFileContent, WorkspaceFileSummary, WorkspaceSnapshot};

/// Selects the most relevant repository files for a goal or subtask based on path mentions,
/// identifier overlap, and test-file pairing (`PLAN.md` §6.4).
pub fn select_relevant_files(
    snapshot: &WorkspaceSnapshot,
    query_text: &str,
    explicit_targets: &[String],
    limit: usize,
) -> Vec<String> {
    let mut chosen = Vec::new();
    let mut seen = BTreeSet::new();

    for target in explicit_targets {
        let clean = target.trim().trim_start_matches("./").to_string();
        if !clean.is_empty() && seen.insert(clean.clone()) {
            chosen.push(clean);
        }
    }
    if chosen.len() >= limit {
        chosen.truncate(limit);
        return chosen;
    }

    let keywords: Vec<String> = query_text
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.' && c != '/')
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| t.len() >= 3)
        .collect();

    let mut scored: Vec<(&WorkspaceFileSummary, i64)> = snapshot
        .files
        .iter()
        .filter(|f| !seen.contains(&f.path))
        .map(|f| {
            let path_lower = f.path.to_ascii_lowercase();
            let mut score = 0i64;
            if query_text.contains(&f.path) {
                score += 100;
            }
            for kw in &keywords {
                if path_lower.contains(kw) {
                    score += 25;
                }
                if f.interface_hints
                    .iter()
                    .any(|h| h.to_ascii_lowercase().contains(kw))
                {
                    score += 12;
                }
                if f.excerpt.to_ascii_lowercase().contains(kw) {
                    score += 4;
                }
            }
            // Slight boost for test & entrypoint files when building broad workspace context.
            if path_lower.contains("test")
                || path_lower.ends_with("lib.rs")
                || path_lower.ends_with("main.rs")
            {
                score += 3;
            }
            (f, score)
        })
        .collect();

    scored.sort_by(|(fa, sa), (fb, sb)| sb.cmp(sa).then_with(|| fa.path.cmp(&fb.path)));

    for (f, _) in scored {
        if chosen.len() >= limit {
            break;
        }
        if seen.insert(f.path.clone()) {
            chosen.push(f.path.clone());
        }
    }

    chosen
}

/// Computes the recommended `max_context_tokens` budget for a worker role / model tier (`PLAN.md` §6.4).
pub fn token_budget_for_role(role: AgentRole, tier_hint: Option<ModelTier>) -> u32 {
    match tier_hint {
        Some(ModelTier::Small) => 4_096,
        Some(ModelTier::Medium) => 12_288,
        Some(ModelTier::Large) => 32_768,
        None => match role {
            AgentRole::Researcher => 6_144,
            AgentRole::Coder => 12_288,
            AgentRole::Conductor => 32_768,
            AgentRole::Verifier => 8_192,
        },
    }
}

/// Builds a compact `interfaces_summary` string from a `WorkspaceSnapshot` without exceeding `max_chars`.
pub fn summarize_workspace_interfaces(snapshot: &WorkspaceSnapshot, max_chars: usize) -> String {
    let mut out = String::new();
    for file in &snapshot.files {
        let line = if file.interface_hints.is_empty() {
            format!("- `{}` ({} lines)\n", file.path, file.line_count)
        } else {
            format!(
                "- `{}` ({} lines): {}\n",
                file.path,
                file.line_count,
                file.interface_hints.join(" | ")
            )
        };
        if out.len() + line.len() > max_chars {
            break;
        }
        out.push_str(&line);
    }
    if out.is_empty() {
        "(empty repository or no tracked source files)".to_string()
    } else {
        out
    }
}

/// Constructs a tight, self-contained `TaskPacket` for an agent role (`PLAN.md` §6.4).
pub fn build_task_packet(
    role: AgentRole,
    instructions: impl Into<String>,
    target_files: Vec<String>,
    snapshot: &WorkspaceSnapshot,
    verification_cmd: Option<&str>,
    extra_constraints: Vec<String>,
) -> TaskPacket {
    let max_context_tokens = token_budget_for_role(role, None);
    let max_interface_chars = ((max_context_tokens as usize) * 2).clamp(1_200, 8_000);
    let interfaces_summary = summarize_workspace_interfaces(snapshot, max_interface_chars);

    let mut constraints = vec![
        "Modify only files inside the isolated goal worktree; never reference paths outside the repository.".to_string(),
        "Emit complete, compilable file contents wrapped in <file path=\"relative/path\">...</file> tags.".to_string(),
    ];
    constraints.extend(extra_constraints);

    let mut acceptance_checks = Vec::new();
    if let Some(cmd) = verification_cmd
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(snapshot.suggested_test_command.as_deref())
    {
        acceptance_checks.push(cmd.to_string());
    } else {
        acceptance_checks.push("git diff --check HEAD".to_string());
    }

    TaskPacket {
        instructions: instructions.into(),
        target_files,
        interfaces_summary,
        constraints,
        acceptance_checks,
        max_context_tokens,
    }
}

/// Formats prompts for the **Researcher** (`Small` / `Medium` tier) subtask.
pub fn format_researcher_prompts(
    goal_title: &str,
    goal_prompt: &str,
    packet: &TaskPacket,
    sample_files: &[WorkspaceFileContent],
) -> (String, String) {
    let sys = "You are Symphony Researcher, a fast local repository analyst. Summarize key files, interfaces, and edge cases concisely in <= 220 words so the Conductor and Coder agents can implement the goal cleanly.".to_string();

    let mut file_section = String::new();
    for f in sample_files {
        let snippet: String = f.content.chars().take(2_400).collect();
        file_section.push_str(&format!("\n--- {} ---\n{}\n", f.path, snippet));
    }

    let user = format!(
        "Goal: {goal_title}\nPrompt: {goal_prompt}\n\nWorkspace Interfaces:\n{}\n\nRelevant File Excerpts:{}\n\nProvide a concise technical brief covering: (1) files to update or create, (2) existing signatures/contracts to preserve, and (3) unit tests required.",
        packet.interfaces_summary, file_section
    );
    (sys, user)
}

/// Formats prompts for the **Conductor** Task DAG planner (`Large` tier).
pub fn format_planner_prompts(
    goal_title: &str,
    goal_prompt: &str,
    research_brief: &str,
    snapshot: &WorkspaceSnapshot,
) -> (String, String) {
    let sys = "You are Symphony Conductor, an expert software architect orchestrating idle LAN worker nodes. Return ONLY valid JSON matching: {\"subtasks\": [{\"title\": \"...\", \"target_files\": [\"...\"], \"instructions\": \"...\", \"depends_on_indices\": []}]} with 1 to 4 focused Coder subtasks. Independent file/test tasks should use empty depends_on_indices so idle workers execute them in parallel.".to_string();

    let interfaces = summarize_workspace_interfaces(snapshot, 6_000);
    let user = format!(
        "Goal Title: {goal_title}\nUser Request: {goal_prompt}\n\nResearcher Brief:\n{research_brief}\n\nRepository Files & Interfaces:\n{interfaces}\n\nDecompose this goal into 1 to 4 non-overlapping Coder subtasks (each owning distinct target_files) as strict JSON."
    );
    (sys, user)
}

/// Formats self-contained prompts for a **Coder** worker (`Medium` / `Large` tier) from its `TaskPacket`.
pub fn format_coder_prompts(
    goal_title: &str,
    goal_prompt: &str,
    research_brief: &str,
    packet: &TaskPacket,
    file_contents: &[WorkspaceFileContent],
) -> (String, String) {
    let sys = "You are Symphony Coder, an autonomous software engineer running on a local compute mesh. Output ONLY complete updated or new file(s) using exact XML file blocks:\n<file path=\"relative/path.ext\">\n...full file content...\n</file>\nDo NOT omit unchanged functions with '// ... rest of file' placeholders.".to_string();

    let mut files_blob = String::new();
    if file_contents.is_empty() {
        files_blob.push_str("(Target file(s) do not exist yet; create them cleanly.)\n");
    } else {
        for fc in file_contents {
            files_blob.push_str(&format!(
                "\n<existing_file path=\"{}\">\n{}\n</existing_file>\n",
                fc.path, fc.content
            ));
        }
    }

    let user = format!(
        "Overall Goal: {goal_title}\nGoal Details: {goal_prompt}\n\nSubtask Instructions:\n{}\n\nTarget Files: {}\n\nArchitecture Brief:\n{}\n\nRepository Interfaces:\n{}\n\nConstraints:\n- {}\n\nVerification Command(s): {}\n\nCurrent File Contents:\n{}\n\nEmit the complete updated <file path=\"...\">...</file> block(s) now.",
        packet.instructions,
        if packet.target_files.is_empty() {
            "(choose appropriate workspace file paths)".to_string()
        } else {
            packet.target_files.join(", ")
        },
        research_brief,
        packet.interfaces_summary,
        packet.constraints.join("\n- "),
        packet.acceptance_checks.join(" && "),
        files_blob,
    );
    (sys, user)
}

/// Formats self-repair prompts when `symphony-exec` test verification fails.
pub fn format_repair_prompts(
    goal_title: &str,
    goal_prompt: &str,
    failed_command: &str,
    diagnostics: &str,
    current_files: &[WorkspaceFileContent],
) -> (String, String) {
    let sys = "You are Symphony Coder performing automated verification repair. Fix the compiler or test failure and emit complete corrected file(s) wrapped in <file path=\"relative/path.ext\">...</file> tags.".to_string();

    let mut files_blob = String::new();
    for fc in current_files {
        files_blob.push_str(&format!(
            "\n<existing_file path=\"{}\">\n{}\n</existing_file>\n",
            fc.path, fc.content
        ));
    }

    let diag_trimmed: String = diagnostics.chars().take(4_000).collect();
    let user = format!(
        "Goal: {goal_title}\nRequest: {goal_prompt}\n\nVerification command `{failed_command}` FAILED with output:\n```\n{diag_trimmed}\n```\n\nCurrent Worktree Files:{files_blob}\n\nOutput the fixed <file path=\"...\">...</file> block(s) so `{failed_command}` passes."
    );
    (sys, user)
}
