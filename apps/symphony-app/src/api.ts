import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ActiveChatStreamSnapshot,
  AgentMessage,
  AgentToolDefinition,
  AndroidForegroundServiceState,
  Automation,
  AutomationEventPayload,
  AutomationRun,
  ChatAgentMode,
  ChatAttachmentInput,
  ThinkingLevel,
  ChatDeltaEventPayload,
  ChatSession,
  ChatStateEventPayload,
  ChatTitleUpdatedEventPayload,
  ChatToolEventPayload,
  ChatTurnResponse,
  CodingGoal,
  CustomModelDownloadRequest,
  DownloadProgress,
  FleetOverviewSnapshot,
  FoundationStatus,
  GoalDetailBundle,
  IdlePolicyConfig,
  IdleRuntimeStatus,
  IdleSharePreset,
  InstalledModel,
  JoinMeshRequest,
  McpServerStatus,
  McpServerView,
  McpTransport,
  ModelsInventorySnapshot,
  PairedPeerStatusView,
  PairingPreview,
  RegisteredWorkspace,
  SkillDocument,
  SkillSummary,
  SubmitCodingGoalRequest,
  SupervisorStatus,
  ToolInvocationRecord,
  TriggerYieldResponse,
  UpsertAutomationRequest,
  WorkspaceMemory,
} from "./types";

export const CHAT_DELTA_EVENT = "symphony://chat-delta";
export const CHAT_TITLE_UPDATED_EVENT = "symphony://chat-title-updated";
export const CHAT_TOOL_EVENT = "symphony://chat-tool";
export const CHAT_STATE_EVENT = "symphony://chat-state";
export const AUTOMATION_UPDATED_EVENT = "symphony://automation-updated";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export const FALLBACK_STATUS: FoundationStatus = {
  connection_mode: "integrated_daemon",
  daemon_pid: null,
  daemon_uptime_secs: null,
  daemon_port: 51741,
  autostart_enabled: false,
  node_id: "node_browser_preview",
  display_name: "Local Dev Preview",
  os: "macos",
  arch: "arm64",
  platform: "macos",
  lifecycle_state: "IDLE_ELIGIBLE",
  share_enabled: true,
  share_preset: "plugged_in_only",
  idle: {
    state: "IDLE_ELIGIBLE",
    snapshot: {
      user_idle_secs: 340,
      screen_interactive: false,
      active_game_detected: false,
      active_game_label: null,
      memory_pressure: false,
      free_mem_mb: 24576,
      power: { on_ac: true, battery_pct: 100, thermal: "nominal" },
    },
    policy: {
      share_enabled: true,
      idle_delay_secs: 300,
      require_ac_power: true,
      min_battery_pct_when_unplugged: 80,
      max_battery_temp_celsius: 45,
      max_silicon_temp_celsius: 95,
      game_guard: false,
      screen_guard: true,
      keep_model_warm: true,
    },
    idle_eligible_now: true,
    blocking_reason: null,
    active_lease_id: null,
    last_yield_event: null,
  },
  sqlite_journal_mode: "wal",
  db_path: ".symphony/symphony.db",
  mesh_fingerprint: "0123456789abcdef0123456789abcdef",
  mesh_port: 51740,
  secret_backend: "os_keychain",
  hardware: {
    os: "macos",
    arch: "arm64",
    platform: "macos",
    cpu_brand: "Apple Silicon Preview",
    cpu_cores: 12,
    gpu_name: "Apple Silicon Unified GPU (Metal)",
    total_ram_mb: 32768,
    usable_mem_mb: 24576,
    discrete_vram_mb: null,
    recommended_backend: "metal",
    recommended_tier: "large",
  },
  supervisor: {
    state: "stopped",
    loaded_model_id: null,
    loaded_model_name: null,
    endpoint: null,
    pid: null,
    backend: "metal",
    context_length: null,
    last_tok_per_sec: null,
    last_error: null,
  },
  llama_server: null,
  paired_peers_count: 0,
  online_peers_count: 0,
  elected_conductor: null,
  goals_count: 0,
  code_exec_enabled: true,
  workspaces_count: 0,
  ready_for_review_count: 0,
  active_delegations: [],
};

export const FALLBACK_FLEET: FleetOverviewSnapshot = {
  local_node: {
    manifest: {
      node_id: FALLBACK_STATUS.node_id,
      display_name: FALLBACK_STATUS.display_name,
      os: "macos",
      arch: "arm64",
      state: "IDLE_ELIGIBLE",
      power: { on_ac: true, battery_pct: 100, thermal: "nominal" },
      compute: {
        share_enabled: true,
        loaded_model: null,
        param_billions: 0,
        context_length: 0,
        bench_tok_per_sec: 0,
        free_mem_mb: 24576,
      },
      capabilities: ["inference", "lan_model_cache"],
    },
    platform: "macos",
    idle_policy: {
      share_enabled: true,
      idle_delay_secs: 300,
      require_ac_power: true,
      min_battery_pct_when_unplugged: 80,
      max_battery_temp_celsius: 45,
      max_silicon_temp_celsius: 95,
      game_guard: false,
      screen_guard: true,
      keep_model_warm: true,
      share_while_active: false,
      paused_until_epoch_secs: null,
      schedule_enabled: false,
      schedule_start_hour: 22,
      schedule_end_hour: 7,
      schedule_days: [0, 1, 2, 3, 4, 5, 6],
      max_tok_per_sec: null,
    },
    idle_status: FALLBACK_STATUS.idle,
    share_preset: "plugged_in_only",
    mesh_port: 51740,
    mesh_bind_addr: "0.0.0.0:51740",
    primary_lan_endpoint: "192.168.1.10:51740",
    mesh_fingerprint: FALLBACK_STATUS.mesh_fingerprint,
    secret_backend: "os_keychain",
    is_ca_issuer: true,
    static_peers: [],
    cached_models: [],
  },
  elected_conductor: null,
  paired_peers: [],
  discovered_unpaired: [],
  recent_yield_events: [],
};

export const FALLBACK_INVENTORY: ModelsInventorySnapshot = {
  hardware: FALLBACK_STATUS.hardware,
  catalog: [
    {
      entry: {
        model_id: "qwen3.5-2b-ud-q4_k_xl",
        display_name: "Qwen 3.5 2B",
        quantization: "UD-Q4_K_XL",
        param_billions: 2,
        size_bytes: 1_339_752_704,
        sha256:
          "0af96165ea615bea39a04118d63f0b6d35908aea850ee4a51aa6151d851b8b35",
        recommended_context: 32768,
        download_url:
          "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-UD-Q4_K_XL.gguf",
      },
      fit_badge: "fast",
      is_installed: false,
      lan_peers: ["macOS Host"],
    },
    {
      entry: {
        model_id: "qwen3.5-9b-ud-q4_k_xl",
        display_name: "Qwen 3.5 9B",
        quantization: "UD-Q4_K_XL",
        param_billions: 9,
        size_bytes: 5_966_095_584,
        sha256:
          "6f5d30666c2d8ae16a306e616d95341dcf3cc46810df84d7e6f5a7d1e4c1b293",
        recommended_context: 32768,
        download_url:
          "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/Qwen3.5-9B-UD-Q4_K_XL.gguf",
      },
      fit_badge: "fast",
      is_installed: false,
      lan_peers: [],
    },
    {
      entry: {
        model_id: "qwen4-35b-a3b-ud-q4_k_xl",
        display_name: "Qwen 4 35B-A3B (SSD Engram)",
        quantization: "UD-Q4_K_XL",
        param_billions: 35,
        size_bytes: 36_239_364_384,
        resident_size_bytes: 24_719_106_144,
        sha256:
          "df7f699db92f4950ec820c89925eb40d912ea6a4c3f0388610b37ffe8a9421e6",
        recommended_context: 65536,
        download_url:
          "https://huggingface.co/unsloth/Qwen4-35B-A3B-GGUF/resolve/main/UD-Q4_K_XL/Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf",
        primary_filename: "Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf",
        extra_shards: [
          {
            filename: "Qwen4-35B-A3B-UD-Q4_K_XL-00002-of-00002.gguf",
            size_bytes: 11_520_258_240,
            sha256:
              "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4",
            download_url:
              "https://huggingface.co/unsloth/Qwen4-35B-A3B-GGUF/resolve/main/UD-Q4_K_XL/Qwen4-35B-A3B-UD-Q4_K_XL-00002-of-00002.gguf",
          },
        ],
      },
      fit_badge: "balanced",
      is_installed: false,
      lan_peers: [],
    },
  ],
  installed: [],
  downloads: [],
  supervisor: FALLBACK_STATUS.supervisor,
  llama_server: null,
};

export async function fetchFoundationStatus(): Promise<FoundationStatus> {
  if (!isTauriRuntime()) return FALLBACK_STATUS;
  return invoke<FoundationStatus>("get_foundation_status");
}

export async function setShareIdleCompute(enabled: boolean): Promise<boolean> {
  if (!isTauriRuntime()) return enabled;
  return invoke<boolean>("set_share_idle_compute", { enabled });
}

export async function fetchFleetOverview(): Promise<FleetOverviewSnapshot> {
  if (!isTauriRuntime()) return FALLBACK_FLEET;
  return invoke<FleetOverviewSnapshot>("get_fleet_overview");
}

export async function syncMeshPeers(): Promise<FleetOverviewSnapshot> {
  if (!isTauriRuntime()) return FALLBACK_FLEET;
  return invoke<FleetOverviewSnapshot>("sync_mesh_peers");
}

export async function generatePairingPreview(): Promise<PairingPreview> {
  if (!isTauriRuntime()) {
    return {
      pin_code: "482910",
      qr_uri: `symphony://pair?fp=${FALLBACK_STATUS.mesh_fingerprint}&ep=192.168.1.10:51740&pin=482910&sec=preview&exp=${Math.floor(Date.now() / 1000) + 120}`,
      qr_svg: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120"><rect width="120" height="120" fill="#ffffff"/><rect x="14" y="14" width="32" height="32" fill="#0f172a"/><rect x="74" y="14" width="32" height="32" fill="#0f172a"/><rect x="14" y="74" width="32" height="32" fill="#0f172a"/><rect x="54" y="54" width="24" height="24" fill="#0f172a"/></svg>`,
      host_endpoint: "192.168.1.10:51740",
      mesh_fingerprint: FALLBACK_STATUS.mesh_fingerprint,
      expires_at: new Date(Date.now() + 120_000).toISOString(),
    };
  }
  return invoke<PairingPreview>("generate_pairing_preview");
}

export async function joinMeshPeer(
  req: JoinMeshRequest,
): Promise<PairedPeerStatusView> {
  return invoke<PairedPeerStatusView>("join_mesh_peer", { req });
}

export async function removePairedPeer(nodeId: string): Promise<boolean> {
  if (!isTauriRuntime()) return true;
  return invoke<boolean>("remove_paired_peer", { nodeId });
}

export async function setIdleSharePreset(
  preset: IdleSharePreset,
): Promise<IdlePolicyConfig> {
  return invoke<IdlePolicyConfig>("set_idle_share_preset", { preset });
}

export async function updateIdlePolicy(
  policy: IdlePolicyConfig,
): Promise<IdleRuntimeStatus> {
  if (!isTauriRuntime()) {
    return { ...FALLBACK_STATUS.idle, policy };
  }
  return invoke<IdleRuntimeStatus>("update_idle_policy", { policy });
}

export async function triggerFastYield(): Promise<TriggerYieldResponse> {
  if (!isTauriRuntime()) {
    return { yielded: null, idle: FALLBACK_STATUS.idle };
  }
  return invoke<TriggerYieldResponse>("trigger_fast_yield");
}

export async function addStaticMeshPeer(endpoint: string): Promise<string[]> {
  return invoke<string[]>("add_static_mesh_peer", { endpoint });
}

export async function removeStaticMeshPeer(
  endpoint: string,
): Promise<string[]> {
  return invoke<string[]>("remove_static_mesh_peer", { endpoint });
}

export async function setAutostartEnabled(enabled: boolean): Promise<boolean> {
  if (!isTauriRuntime()) return enabled;
  return invoke<boolean>("set_autostart_enabled", { enabled });
}

export async function fetchModelsInventory(): Promise<ModelsInventorySnapshot> {
  if (!isTauriRuntime()) return FALLBACK_INVENTORY;
  return invoke<ModelsInventorySnapshot>("get_models_inventory");
}

export async function startCatalogDownload(
  modelId: string,
): Promise<DownloadProgress> {
  return invoke<DownloadProgress>("start_catalog_model_download", {
    modelId,
  });
}

export async function startCustomDownload(
  req: CustomModelDownloadRequest,
): Promise<DownloadProgress> {
  return invoke<DownloadProgress>("start_custom_model_download", { req });
}

export async function cancelModelDownload(modelId: string): Promise<boolean> {
  return invoke<boolean>("cancel_model_download", { modelId });
}

export async function importLocalGguf(
  path: string,
  displayName?: string,
): Promise<InstalledModel> {
  return invoke<InstalledModel>("import_local_gguf", {
    path,
    displayName: displayName || null,
  });
}

export async function deleteInstalledModel(modelId: string): Promise<boolean> {
  return invoke<boolean>("delete_installed_model", { modelId });
}

export async function loadLocalModel(
  modelId: string,
  contextLength?: number,
): Promise<SupervisorStatus> {
  return invoke<SupervisorStatus>("load_local_model", {
    modelId,
    contextLength: contextLength ?? null,
  });
}

export async function unloadLocalModel(): Promise<SupervisorStatus> {
  return invoke<SupervisorStatus>("unload_local_model");
}

export async function listChatSessions(): Promise<ChatSession[]> {
  if (!isTauriRuntime()) return [];
  return invoke<ChatSession[]>("list_chat_sessions");
}

export async function createChatSession(
  title?: string,
  workspaceId?: string | null,
): Promise<ChatSession> {
  if (!isTauriRuntime()) {
    const now = new Date().toISOString();
    return {
      id: crypto.randomUUID(),
      workspace_id: workspaceId ?? null,
      title: title || "New Chat",
      prompt: title || "New Chat",
      status: "running",
      created_at: now,
      updated_at: now,
    };
  }
  return invoke<ChatSession>("create_chat_session", {
    title: title ?? null,
    workspaceId: workspaceId ?? null,
  });
}

export async function deleteChatSession(goalId: string): Promise<boolean> {
  if (!isTauriRuntime()) return true;
  return invoke<boolean>("delete_chat_session", { goalId });
}

export async function listChatMessages(
  goalId: string,
): Promise<AgentMessage[]> {
  if (!isTauriRuntime()) return [];
  return invoke<AgentMessage[]>("list_chat_messages", { goalId });
}

export async function listActiveChatStreams(): Promise<ActiveChatStreamSnapshot[]> {
  if (!isTauriRuntime()) return [];
  return invoke<ActiveChatStreamSnapshot[]>("list_active_chat_streams");
}

export async function sendChatMessage(
  goalId: string,
  content: string,
  modelId?: string | null,
  targetNodeId?: string | null,
  agentMode?: ChatAgentMode | null,
  thinkingLevel?: ThinkingLevel | null,
  attachments?: ChatAttachmentInput[] | null,
): Promise<ChatTurnResponse> {
  return invoke<ChatTurnResponse>("send_chat_message", {
    goalId,
    content,
    attachments: attachments && attachments.length > 0 ? attachments : null,
    modelId: modelId || null,
    targetNodeId:
      targetNodeId && targetNodeId !== "auto" ? targetNodeId : null,
    agentMode: agentMode || null,
    thinkingLevel: thinkingLevel || null,
  });
}

export async function getAttachmentBlob(
  sha256: string,
): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  return invoke<string | null>("get_attachment_blob", { sha256 });
}

export async function abortChatGeneration(
  goalId?: string | null,
): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  return invoke<boolean>("abort_chat_generation", { goalId: goalId ?? null });
}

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

export async function fetchAndroidServiceState(): Promise<AndroidForegroundServiceState> {
  return invoke<AndroidForegroundServiceState>("get_android_service_state");
}

export async function setAndroidForegroundServiceEnabled(
  enabled: boolean,
): Promise<AndroidForegroundServiceState> {
  return invoke<AndroidForegroundServiceState>(
    "set_android_foreground_service_enabled",
    { enabled },
  );
}

export async function requestAndroidBatteryExemption(): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  return invoke<boolean>("request_android_battery_exemption");
}

export async function subscribeChatDeltas(
  handler: (payload: ChatDeltaEventPayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<ChatDeltaEventPayload>(CHAT_DELTA_EVENT, (evt) => {
    handler(evt.payload);
  });
}

export async function subscribeChatTitleUpdates(
  handler: (payload: ChatTitleUpdatedEventPayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<ChatTitleUpdatedEventPayload>(
    CHAT_TITLE_UPDATED_EVENT,
    (evt) => {
      handler(evt.payload);
    },
  );
}

export async function subscribeChatToolEvents(
  handler: (payload: ChatToolEventPayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<ChatToolEventPayload>(CHAT_TOOL_EVENT, (evt) => {
    handler(evt.payload);
  });
}

export async function subscribeChatStateEvents(
  handler: (payload: ChatStateEventPayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<ChatStateEventPayload>(CHAT_STATE_EVENT, (evt) => {
    handler(evt.payload);
  });
}

export function formatBytes(bytes: number): string {
  if (bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const idx = Math.min(
    Math.floor(Math.log(bytes) / Math.log(1024)),
    units.length - 1,
  );
  const val = bytes / 1024 ** idx;
  return `${val >= 10 ? val.toFixed(1) : val.toFixed(2)} ${units[idx]}`;
}

async function daemonFetch<T>(
  daemonPort: number,
  path: string,
  init?: RequestInit,
): Promise<T> {
  const resp = await fetch(`http://127.0.0.1:${daemonPort}${path}`, {
    ...init,
    headers: {
      "Content-Type": "application/json",
      ...(init?.headers ?? {}),
    },
  });
  if (!resp.ok) {
    let msg = `HTTP ${resp.status}`;
    try {
      const body = (await resp.json()) as { error?: string };
      if (body.error) msg = body.error;
    } catch {
      // ignore parse errors
    }
    throw new Error(msg);
  }
  return (await resp.json()) as T;
}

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

export async function listAgentTools(
  daemonPort: number,
): Promise<AgentToolDefinition[]> {
  if (isTauriRuntime()) {
    return invoke<AgentToolDefinition[]>("list_agent_tools");
  }
  return daemonFetch<AgentToolDefinition[]>(daemonPort, `/v1/tools`);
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

// -----------------------------------------------------------------------------
// Automations API
// -----------------------------------------------------------------------------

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
