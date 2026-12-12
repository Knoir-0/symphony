import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  Automation,
  AutomationEventPayload,
  AutomationRun,
  UpsertAutomationRequest,
} from "../types";
import { AUTOMATION_UPDATED_EVENT, daemonFetch, isTauriRuntime } from "./core";

export async function listAutomations(daemonPort: number): Promise<Automation[]> {
  if (isTauriRuntime()) {
    return invoke<Automation[]>("list_automations");
  }
  return daemonFetch<Automation[]>(daemonPort, "/v1/automations");
}

export async function createAutomation(
  daemonPort: number,
  req: UpsertAutomationRequest,
): Promise<Automation> {
  if (isTauriRuntime()) {
    return invoke<Automation>("create_automation", { req });
  }
  return daemonFetch<Automation>(daemonPort, "/v1/automations", {
    method: "POST",
    body: JSON.stringify(req),
  });
}

export async function updateAutomation(
  daemonPort: number,
  id: string,
  req: UpsertAutomationRequest,
): Promise<Automation> {
  if (isTauriRuntime()) {
    return invoke<Automation>("update_automation", { id, req });
  }
  return daemonFetch<Automation>(
    daemonPort,
    `/v1/automations/${encodeURIComponent(id)}`,
    {
      method: "PUT",
      body: JSON.stringify(req),
    },
  );
}

export async function toggleAutomation(
  daemonPort: number,
  id: string,
  enabled: boolean,
): Promise<Automation> {
  if (isTauriRuntime()) {
    return invoke<Automation>("toggle_automation", { id, enabled });
  }
  return daemonFetch<Automation>(
    daemonPort,
    `/v1/automations/${encodeURIComponent(id)}/toggle`,
    {
      method: "POST",
      body: JSON.stringify({ enabled }),
    },
  );
}

export async function deleteAutomation(
  daemonPort: number,
  id: string,
): Promise<{ deleted: boolean }> {
  if (isTauriRuntime()) {
    const deleted = await invoke<boolean>("delete_automation", { id });
    return { deleted };
  }
  return daemonFetch<{ deleted: boolean }>(
    daemonPort,
    `/v1/automations/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  );
}

export async function runAutomationNow(
  daemonPort: number,
  id: string,
): Promise<AutomationRun> {
  if (isTauriRuntime()) {
    return invoke<AutomationRun>("run_automation_now", { id });
  }
  return daemonFetch<AutomationRun>(
    daemonPort,
    `/v1/automations/${encodeURIComponent(id)}/run`,
    { method: "POST" },
  );
}

export async function cancelAutomationRun(
  daemonPort: number,
  id: string,
): Promise<{ cancelled: boolean }> {
  if (isTauriRuntime()) {
    const cancelled = await invoke<boolean>("cancel_automation_run", { id });
    return { cancelled };
  }
  return daemonFetch<{ cancelled: boolean }>(
    daemonPort,
    `/v1/automations/${encodeURIComponent(id)}/cancel`,
    { method: "POST" },
  );
}

export async function listAutomationRuns(
  daemonPort: number,
  automationId?: string | null,
  limit = 50,
): Promise<AutomationRun[]> {
  if (isTauriRuntime()) {
    return invoke<AutomationRun[]>("list_automation_runs", {
      automationId: automationId ?? null,
      limit,
    });
  }
  const path = automationId
    ? `/v1/automations/${encodeURIComponent(automationId)}/runs?limit=${limit}`
    : `/v1/automations/runs?limit=${limit}`;
  return daemonFetch<AutomationRun[]>(daemonPort, path);
}

export async function subscribeAutomationEvents(
  handler: (payload: AutomationEventPayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<AutomationEventPayload>(AUTOMATION_UPDATED_EVENT, (evt) =>
    handler(evt.payload),
  );
}
