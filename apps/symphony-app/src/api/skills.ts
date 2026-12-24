import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AgentToolDefinition,
  CustomToolDocument,
  JsToolExecutionResult,
  McpServerStatus,
  McpServerView,
  McpTransport,
  SkillDocument,
  SkillSummary,
  ToolInvocationRecord,
  WorkspaceMemory,
} from "../types";
import {
  WORKSPACE_MEMORIES_UPDATED_EVENT,
  daemonFetch,
  isTauriRuntime,
} from "./core";

export async function listSkills(
  daemonPort: number,
  workspaceId?: string | null,
): Promise<SkillSummary[]> {
  if (isTauriRuntime()) {
    return invoke<SkillSummary[]>("list_skills", {
      workspaceId: workspaceId ?? null,
    });
  }
  const qs = workspaceId ? `?workspace_id=${encodeURIComponent(workspaceId)}` : "";
  return daemonFetch<SkillSummary[]>(daemonPort, `/v1/skills${qs}`);
}

export async function getSkill(
  daemonPort: number,
  name: string,
  workspaceId?: string | null,
): Promise<SkillDocument> {
  if (isTauriRuntime()) {
    return invoke<SkillDocument>("get_skill", {
      name,
      workspaceId: workspaceId ?? null,
    });
  }
  const qs = workspaceId ? `?workspace_id=${encodeURIComponent(workspaceId)}` : "";
  return daemonFetch<SkillDocument>(
    daemonPort,
    `/v1/skills/${encodeURIComponent(name)}${qs}`,
  );
}

export async function saveCustomSkill(
  daemonPort: number,
  name: string,
  content: string,
): Promise<SkillDocument> {
  if (isTauriRuntime()) {
    return invoke<SkillDocument>("save_custom_skill", { name, content });
  }
  return daemonFetch<SkillDocument>(daemonPort, `/v1/skills`, {
    method: "POST",
    body: JSON.stringify({ name, content }),
  });
}

export async function deleteCustomSkill(
  daemonPort: number,
  name: string,
): Promise<{ deleted: boolean }> {
  if (isTauriRuntime()) {
    const deleted = await invoke<boolean>("delete_custom_skill", { name });
    return { deleted };
  }
  return daemonFetch<{ deleted: boolean }>(
    daemonPort,
    `/v1/skills/${encodeURIComponent(name)}`,
    { method: "DELETE" },
  );
}

export async function setSkillEnabled(
  daemonPort: number,
  name: string,
  enabled: boolean,
): Promise<{ name: string; enabled: boolean }> {
  if (isTauriRuntime()) {
    const nextEnabled = await invoke<boolean>("set_skill_enabled", {
      name,
      enabled,
    });
    return { name, enabled: nextEnabled };
  }
  return daemonFetch<{ name: string; enabled: boolean }>(
    daemonPort,
    `/v1/skills/${encodeURIComponent(name)}`,
    {
      method: "PATCH",
      body: JSON.stringify({ enabled }),
    },
  );
}

export async function listAgentTools(
  daemonPort: number,
): Promise<AgentToolDefinition[]> {
  if (isTauriRuntime()) {
    return invoke<AgentToolDefinition[]>("list_agent_tools");
  }
  return daemonFetch<AgentToolDefinition[]>(daemonPort, `/v1/tools`);
}

export async function setToolEnabled(
  daemonPort: number,
  name: string,
  enabled: boolean,
): Promise<{ name: string; enabled: boolean }> {
  if (isTauriRuntime()) {
    const nextEnabled = await invoke<boolean>("set_tool_enabled", {
      name,
      enabled,
    });
    return { name, enabled: nextEnabled };
  }
  return daemonFetch<{ name: string; enabled: boolean }>(
    daemonPort,
    `/v1/tools/${encodeURIComponent(name)}`,
    {
      method: "PATCH",
      body: JSON.stringify({ enabled }),
    },
  );
}

export async function listCustomTools(
  daemonPort: number,
): Promise<CustomToolDocument[]> {
  if (isTauriRuntime()) {
    return invoke<CustomToolDocument[]>("list_custom_tools");
  }
  return daemonFetch<CustomToolDocument[]>(daemonPort, `/v1/custom-tools`);
}

export async function getCustomTool(
  daemonPort: number,
  name: string,
): Promise<CustomToolDocument> {
  if (isTauriRuntime()) {
    return invoke<CustomToolDocument>("get_custom_tool", { name });
  }
  return daemonFetch<CustomToolDocument>(
    daemonPort,
    `/v1/custom-tools/${encodeURIComponent(name)}`,
  );
}

export async function saveCustomTool(
  daemonPort: number,
  source: string,
): Promise<CustomToolDocument> {
  if (isTauriRuntime()) {
    return invoke<CustomToolDocument>("save_custom_tool", { source });
  }
  return daemonFetch<CustomToolDocument>(daemonPort, `/v1/custom-tools`, {
    method: "POST",
    body: JSON.stringify({ source }),
  });
}

export async function deleteCustomTool(
  daemonPort: number,
  name: string,
): Promise<{ deleted: boolean }> {
  if (isTauriRuntime()) {
    const deleted = await invoke<boolean>("delete_custom_tool", { name });
    return { deleted };
  }
  return daemonFetch<{ deleted: boolean }>(
    daemonPort,
    `/v1/custom-tools/${encodeURIComponent(name)}`,
    { method: "DELETE" },
  );
}

export async function testCustomTool(
  daemonPort: number,
  name: string,
  argumentsObj: Record<string, unknown>,
  workspaceId?: string | null,
  source?: string | null,
): Promise<JsToolExecutionResult> {
  if (isTauriRuntime()) {
    return invoke<JsToolExecutionResult>("test_custom_tool", {
      name,
      arguments: argumentsObj,
      workspaceId: workspaceId ?? null,
      source: source ?? null,
    });
  }
  return daemonFetch<JsToolExecutionResult>(
    daemonPort,
    `/v1/custom-tools/${encodeURIComponent(name)}/test`,
    {
      method: "POST",
      body: JSON.stringify({
        arguments: argumentsObj,
        workspace_id: workspaceId ?? null,
        source: source ?? null,
      }),
    },
  );
}

export async function listMcpServers(
  daemonPort: number,
): Promise<McpServerView[]> {
  if (isTauriRuntime()) {
    return invoke<McpServerView[]>("list_mcp_servers");
  }
  return daemonFetch<McpServerView[]>(daemonPort, `/v1/mcp/servers`);
}

export async function upsertMcpServer(
  daemonPort: number,
  name: string,
  transport: McpTransport,
  enabled = true,
): Promise<McpServerView> {
  if (isTauriRuntime()) {
    return invoke<McpServerView>("upsert_mcp_server", {
      name,
      transport,
      enabled,
    });
  }
  return daemonFetch<McpServerView>(daemonPort, `/v1/mcp/servers`, {
    method: "POST",
    body: JSON.stringify({ name, transport, enabled }),
  });
}

export async function deleteMcpServer(
  daemonPort: number,
  name: string,
): Promise<{ deleted: boolean }> {
  if (isTauriRuntime()) {
    const deleted = await invoke<boolean>("delete_mcp_server", { name });
    return { deleted };
  }
  return daemonFetch<{ deleted: boolean }>(
    daemonPort,
    `/v1/mcp/servers/${encodeURIComponent(name)}`,
    { method: "DELETE" },
  );
}

export async function refreshMcpServer(
  daemonPort: number,
  name: string,
): Promise<McpServerStatus> {
  if (isTauriRuntime()) {
    return invoke<McpServerStatus>("refresh_mcp_server", { name });
  }
  return daemonFetch<McpServerStatus>(
    daemonPort,
    `/v1/mcp/servers/${encodeURIComponent(name)}/refresh`,
    { method: "POST" },
  );
}

export async function listGoalToolInvocations(
  daemonPort: number,
  goalId: string,
): Promise<ToolInvocationRecord[]> {
  if (isTauriRuntime()) {
    return invoke<ToolInvocationRecord[]>("list_goal_tool_invocations", {
      goalId,
    });
  }
  return daemonFetch<ToolInvocationRecord[]>(
    daemonPort,
    `/v1/goals/${encodeURIComponent(goalId)}/tool-invocations`,
  );
}

export async function listWorkspaceMemories(
  daemonPort: number,
  workspaceId: string,
): Promise<WorkspaceMemory[]> {
  if (isTauriRuntime()) {
    return invoke<WorkspaceMemory[]>("list_workspace_memories", {
      workspaceId,
    });
  }
  return daemonFetch<WorkspaceMemory[]>(
    daemonPort,
    `/v1/workspaces/${encodeURIComponent(workspaceId)}/memories`,
  );
}

export async function upsertWorkspaceMemory(
  daemonPort: number,
  workspaceId: string,
  key: string,
  content: string,
  tags: string[] = [],
): Promise<WorkspaceMemory> {
  if (isTauriRuntime()) {
    return invoke<WorkspaceMemory>("upsert_workspace_memory", {
      workspaceId,
      key,
      content,
      tags,
    });
  }
  return daemonFetch<WorkspaceMemory>(
    daemonPort,
    `/v1/workspaces/${encodeURIComponent(workspaceId)}/memories`,
    {
      method: "POST",
      body: JSON.stringify({ key, content, tags }),
    },
  );
}

export async function deleteWorkspaceMemory(
  daemonPort: number,
  workspaceId: string,
  memoryId: string,
): Promise<{ deleted: boolean }> {
  if (isTauriRuntime()) {
    const deleted = await invoke<boolean>("delete_workspace_memory", {
      workspaceId,
      memoryId,
    });
    return { deleted };
  }
  return daemonFetch<{ deleted: boolean }>(
    daemonPort,
    `/v1/workspaces/${encodeURIComponent(workspaceId)}/memories/${encodeURIComponent(memoryId)}`,
    { method: "DELETE" },
  );
}

export async function clearWorkspaceMemories(
  daemonPort: number,
  workspaceId: string,
): Promise<{ cleared: number }> {
  if (isTauriRuntime()) {
    const cleared = await invoke<number>("clear_workspace_memories", {
      workspaceId,
    });
    return { cleared };
  }
  return daemonFetch<{ cleared: number }>(
    daemonPort,
    `/v1/workspaces/${encodeURIComponent(workspaceId)}/memories`,
    { method: "DELETE" },
  );
}

export interface WorkspaceMemoriesUpdatedPayload {
  workspace_id: string;
}

export async function subscribeWorkspaceMemoryEvents(
  handler: (payload: WorkspaceMemoriesUpdatedPayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<WorkspaceMemoriesUpdatedPayload>(
    WORKSPACE_MEMORIES_UPDATED_EVENT,
    (evt) => handler(evt.payload),
  );
}

// -----------------------------------------------------------------------------
// Automations API
// -----------------------------------------------------------------------------

