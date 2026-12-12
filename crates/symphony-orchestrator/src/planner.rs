use serde::{Deserialize, Serialize};
use symphony_exec::WorkspaceSnapshot;

use crate::packer::select_relevant_files;

/// Planned `Coder` subtask produced by the Conductor's Task DAG decomposition (`PLAN.md` §6.2 & §6.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedCoderSubtask {
    pub title: String,
    #[serde(default)]
    pub target_files: Vec<String>,
    pub instructions: String,
    #[serde(default)]
    pub depends_on_indices: Vec<usize>,
}

#[derive(Debug, Deserialize)]
struct RawPlanEnvelope {
    subtasks: Vec<PlannedCoderSubtask>,
}

/// Parses the Conductor LLM's JSON plan or synthesizes a clean, multi-file parallel Task DAG
/// when running on smaller/mock models that emit unstructured prose.
pub fn parse_or_synthesize_plan(
    raw_plan_output: &str,
    goal_title: &str,
    goal_prompt: &str,
    snapshot: &WorkspaceSnapshot,
) -> Vec<PlannedCoderSubtask> {
    if let Some(parsed) = try_parse_json_plan(raw_plan_output) {
        if !parsed.is_empty() {
            return sanitize_plan(parsed);
        }
    }

    synthesize_fallback_plan(goal_title, goal_prompt, snapshot)
}

fn try_parse_json_plan(raw: &str) -> Option<Vec<PlannedCoderSubtask>> {
    let candidate = if let Some(idx) = raw.find("```json") {
        let rest = &raw[idx + 7..];
        let end = rest.find("```")?;
        rest[..end].trim()
    } else if let (Some(start), Some(end)) = (raw.find('{'), raw.rfind('}')) {
        if start < end {
            &raw[start..=end]
        } else {
            raw.trim()
        }
    } else {
        raw.trim()
    };

    if let Ok(env) = serde_json::from_str::<RawPlanEnvelope>(candidate) {
        return Some(env.subtasks);
    }
    if let Ok(list) = serde_json::from_str::<Vec<PlannedCoderSubtask>>(candidate) {
        return Some(list);
    }
    None
}

fn sanitize_plan(mut items: Vec<PlannedCoderSubtask>) -> Vec<PlannedCoderSubtask> {
    items.truncate(6);
    let len = items.len();
    for (idx, item) in items.iter_mut().enumerate() {
        if item.title.trim().is_empty() {
            item.title = format!("Implement subtask {}", idx + 1);
        }
        if item.instructions.trim().is_empty() {
            item.instructions = item.title.clone();
        }
        // Prevent cycles or forward/self dependencies in `depends_on_indices`.
        item.depends_on_indices
            .retain(|&dep| dep < idx && dep < len);
        item.depends_on_indices.sort_unstable();
        item.depends_on_indices.dedup();
    }
    items
}

fn synthesize_fallback_plan(
    goal_title: &str,
    goal_prompt: &str,
    snapshot: &WorkspaceSnapshot,
) -> Vec<PlannedCoderSubtask> {
    let relevant = select_relevant_files(snapshot, &format!("{goal_title}\n{goal_prompt}"), &[], 6);

    let mut impl_files = Vec::new();
    let mut test_files = Vec::new();
    for path in relevant {
        let lower = path.to_ascii_lowercase();
        if lower.contains("test") || lower.ends_with("_spec.ts") || lower.ends_with(".test.ts") {
            test_files.push(path);
        } else {
            impl_files.push(path);
        }
    }

    // Multi-file goal with distinct implementation + test files -> 2 parallel Coder subtasks!
    if !impl_files.is_empty() && !test_files.is_empty() {
        return vec![
            PlannedCoderSubtask {
                title: format!("Implement core changes for {goal_title}"),
                target_files: impl_files.clone(),
                instructions: format!(
                    "Implement the core logic requested in: {goal_prompt}\nFocus strictly on: {}",
                    impl_files.join(", ")
                ),
                depends_on_indices: vec![],
            },
            PlannedCoderSubtask {
                title: format!("Draft & update unit tests for {goal_title}"),
                target_files: test_files.clone(),
                instructions: format!(
                    "Write or update unit tests covering: {goal_prompt}\nFocus strictly on: {}",
                    test_files.join(", ")
                ),
                depends_on_indices: vec![],
            },
        ];
    }

    let combined = if !impl_files.is_empty() {
        impl_files
    } else {
        test_files
    };

    vec![PlannedCoderSubtask {
        title: format!("Implement {goal_title}"),
        target_files: combined,
        instructions: goal_prompt.to_string(),
        depends_on_indices: vec![],
    }]
}
