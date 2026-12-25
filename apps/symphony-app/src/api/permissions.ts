import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  PermissionApproval,
  PermissionApprovalStatus,
  PermissionRule,
  PermissionRuleInput,
  TrustProfile,
  TrustProfileState,
} from "../types";
import { isTauriRuntime, PERMISSIONS_UPDATED_EVENT } from "./core";

export interface PermissionsUpdatedEvent {
  workspace_id?: string | null;
}

export async function onPermissionsUpdated(
  handler: (evt: PermissionsUpdatedEvent) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen<PermissionsUpdatedEvent>(PERMISSIONS_UPDATED_EVENT, (event) => {
    handler(event.payload ?? {});
  });
}

export async function listPermissionRules(
  workspaceId?: string | null,
): Promise<PermissionRule[]> {
  if (!isTauriRuntime()) return [];
  return invoke<PermissionRule[]>("list_permission_rules", {
    workspaceId: workspaceId ?? null,
  });
}

export async function upsertPermissionRule(
  input: PermissionRuleInput,
): Promise<PermissionRule> {
  if (!isTauriRuntime()) {
    const now = new Date().toISOString();
    return {
      id: input.id ?? crypto.randomUUID(),
      scope: input.scope,
      workspace_id: input.workspace_id ?? null,
      matcher: input.matcher,
      decision: input.decision,
      description: input.description ?? null,
      created_at: now,
      updated_at: now,
    };
  }
  return invoke<PermissionRule>("upsert_permission_rule", { input });
}

export async function deletePermissionRule(ruleId: string): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  return invoke<boolean>("delete_permission_rule", { ruleId });
}

export async function listPermissionApprovals(
  goalId: string,
): Promise<PermissionApproval[]> {
  if (!isTauriRuntime()) return [];
  return invoke<PermissionApproval[]>("list_permission_approvals", { goalId });
}

export async function listPendingApprovalGoalIds(): Promise<string[]> {
  if (!isTauriRuntime()) return [];
  return invoke<string[]>("list_pending_approval_goal_ids");
}

export async function resolvePermissionApproval(
  approvalId: string,
  status: PermissionApprovalStatus,
): Promise<PermissionApproval> {
  if (!isTauriRuntime()) {
    throw new Error("Permission approval resolution requires the Tauri runtime.");
  }
  return invoke<PermissionApproval>("resolve_permission_approval", {
    approvalId,
    status,
  });
}

export async function getTrustProfile(
  workspaceId?: string | null,
): Promise<TrustProfileState> {
  if (!isTauriRuntime()) {
    return {
      global_profile: "strict",
      workspace_profile: null,
      effective_profile: "strict",
    };
  }
  return invoke<TrustProfileState>("get_trust_profile", {
    workspaceId: workspaceId ?? null,
  });
}

export async function setTrustProfile(
  workspaceId: string | null,
  profile: TrustProfile | null,
): Promise<TrustProfileState> {
  if (!isTauriRuntime()) {
    const eff = profile ?? "strict";
    return {
      global_profile: workspaceId ? "strict" : eff,
      workspace_profile: workspaceId ? profile : null,
      effective_profile: eff,
    };
  }
  return invoke<TrustProfileState>("set_trust_profile", {
    workspaceId,
    profile,
  });
}
