import { invoke } from "@tauri-apps/api/core";
import type {
  ChangeCheckpoint,
  CheckpointDiffResponse,
  UndoCheckpointResult,
  UndoCheckpointScope,
} from "../types";
import { daemonFetch, isTauriRuntime } from "./core";

export async function listChangeCheckpoints(
  daemonPort: number,
  filter: { goalId?: string; runId?: string },
): Promise<ChangeCheckpoint[]> {
  if (isTauriRuntime()) {
    return invoke<ChangeCheckpoint[]>("list_change_checkpoints", {
      goalId: filter.goalId ?? null,
      runId: filter.runId ?? null,
    });
  }
  const params = new URLSearchParams();
  if (filter.runId) params.set("run_id", filter.runId);
  if (filter.goalId) params.set("goal_id", filter.goalId);
  return daemonFetch<ChangeCheckpoint[]>(
    daemonPort,
    `/v1/checkpoints?${params.toString()}`,
  );
}

export async function getCheckpointFileDiff(
  daemonPort: number,
  checkpointId: string,
  filePath: string,
): Promise<CheckpointDiffResponse> {
  if (isTauriRuntime()) {
    return invoke<CheckpointDiffResponse>("get_checkpoint_file_diff", {
      checkpointId,
      filePath,
    });
  }
  const params = new URLSearchParams({ file_path: filePath });
  return daemonFetch<CheckpointDiffResponse>(
    daemonPort,
    `/v1/checkpoints/${encodeURIComponent(checkpointId)}/diff?${params.toString()}`,
  );
}

export async function undoChangeCheckpoint(
  daemonPort: number,
  scope: UndoCheckpointScope,
): Promise<UndoCheckpointResult> {
  if (isTauriRuntime()) {
    return invoke<UndoCheckpointResult>("undo_change_checkpoint", { scope });
  }
  return daemonFetch<UndoCheckpointResult>(daemonPort, "/v1/checkpoints/undo", {
    method: "POST",
    body: JSON.stringify(scope),
  });
}
