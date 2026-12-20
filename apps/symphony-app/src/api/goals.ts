import { invoke } from "@tauri-apps/api/core";
import type {
  CodingGoal,
  GoalDetailBundle,
  GoalQuestion,
  GoalQuestionAnswerInput,
  RegisteredWorkspace,
  SubmitCodingGoalRequest,
} from "../types";
import { isTauriRuntime } from "./core";
import { FALLBACK_STATUS } from "./mocks";

export async function setCodeExecEnabled(enabled: boolean): Promise<boolean> {
  if (!isTauriRuntime()) return enabled;
  return invoke<boolean>("set_code_exec_enabled", { enabled });
}

export async function listWorkspaces(): Promise<RegisteredWorkspace[]> {
  if (!isTauriRuntime()) return [];
  return invoke<RegisteredWorkspace[]>("list_workspaces");
}

export async function registerWorkspace(
  path: string,
  name?: string,
  testCommand?: string,
): Promise<RegisteredWorkspace> {
  if (!isTauriRuntime()) {
    const clean = path.trim().replace(/\/+$/, "");
    const folderName = name?.trim() || clean.split("/").pop() || "project";
    return {
      id: crypto.randomUUID(),
      name: folderName,
      root_path: clean || "/Users/dev/project",
      default_branch: "main",
      test_command: testCommand?.trim() || null,
      owner_node_id: FALLBACK_STATUS.node_id,
      owner_display_name: FALLBACK_STATUS.display_name,
      created_at: new Date().toISOString(),
    };
  }
  return invoke<RegisteredWorkspace>("register_workspace", {
    path,
    name: name?.trim() ? name.trim() : null,
    testCommand: testCommand?.trim() ? testCommand.trim() : null,
  });
}

export async function pickProjectFolder(): Promise<string | null> {
  if (!isTauriRuntime()) {
    return null;
  }
  return invoke<string | null>("pick_project_folder");
}

export async function cloneProjectRepository(
  repoUrl: string,
  destinationParent?: string,
  name?: string,
): Promise<RegisteredWorkspace> {
  if (!isTauriRuntime()) {
    const cleanUrl = repoUrl.trim().replace(/\/+$/, "");
    const lastSeg = cleanUrl.split(/[/:]/).pop() || "cloned-project";
    const repoName = name?.trim() || lastSeg.replace(/\.git$/, "") || "cloned-project";
    return {
      id: crypto.randomUUID(),
      name: repoName,
      root_path: `${destinationParent?.trim() || "~/SymphonyProjects"}/${repoName}`,
      default_branch: "main",
      test_command: null,
      owner_node_id: FALLBACK_STATUS.node_id,
      owner_display_name: FALLBACK_STATUS.display_name,
      created_at: new Date().toISOString(),
    };
  }
  return invoke<RegisteredWorkspace>("clone_project_repository", {
    repoUrl: repoUrl.trim(),
    destinationParent: destinationParent?.trim() ? destinationParent.trim() : null,
    name: name?.trim() ? name.trim() : null,
  });
}

export async function removeWorkspace(workspaceId: string): Promise<boolean> {
  if (!isTauriRuntime()) return true;
  return invoke<boolean>("remove_workspace", { workspaceId });
}

export async function listCodingGoals(): Promise<CodingGoal[]> {
  if (!isTauriRuntime()) return [];
  return invoke<CodingGoal[]>("list_coding_goals");
}

export async function submitCodingGoal(
  req: SubmitCodingGoalRequest,
): Promise<GoalDetailBundle> {
  return invoke<GoalDetailBundle>("submit_coding_goal", { req });
}

export async function runQueuedCodingGoals(): Promise<number> {
  if (!isTauriRuntime()) return 0;
  return invoke<number>("run_queued_coding_goals");
}

export async function getCodingGoalDetail(
  goalId: string,
): Promise<GoalDetailBundle> {
  return invoke<GoalDetailBundle>("get_coding_goal_detail", { goalId });
}

export async function approveAndMergeGoal(
  goalId: string,
): Promise<GoalDetailBundle> {
  return invoke<GoalDetailBundle>("approve_and_merge_goal", { goalId });
}

export async function requestGoalRevision(
  goalId: string,
  revisionPrompt: string,
  testCommandOverride?: string,
): Promise<GoalDetailBundle> {
  return invoke<GoalDetailBundle>("request_goal_revision", {
    goalId,
    revisionPrompt,
    testCommandOverride: testCommandOverride?.trim()
      ? testCommandOverride.trim()
      : null,
  });
}

export async function discardCodingGoal(
  goalId: string,
): Promise<GoalDetailBundle> {
  return invoke<GoalDetailBundle>("discard_coding_goal", { goalId });
}

export async function deleteCodingGoal(goalId: string): Promise<boolean> {
  if (!isTauriRuntime()) return true;
  return invoke<boolean>("delete_coding_goal", { goalId });
}

export async function listGoalQuestions(
  goalId: string,
): Promise<GoalQuestion[]> {
  if (!isTauriRuntime()) return [];
  return invoke<GoalQuestion[]>("list_goal_questions", { goalId });
}

export async function listPendingQuestionGoalIds(): Promise<string[]> {
  if (!isTauriRuntime()) return [];
  return invoke<string[]>("list_pending_question_goal_ids");
}

export async function answerGoalQuestions(
  goalId: string,
  answers: GoalQuestionAnswerInput[],
): Promise<GoalQuestion[]> {
  if (!isTauriRuntime()) return [];
  return invoke<GoalQuestion[]>("answer_goal_questions", { goalId, answers });
}

export async function dismissGoalQuestions(goalId: string): Promise<number> {
  if (!isTauriRuntime()) return 0;
  return invoke<number>("dismiss_goal_questions", { goalId });
}

