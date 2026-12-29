import { invoke } from "@tauri-apps/api/core";
import type {
  AndroidForegroundServiceState,
  FleetOverviewSnapshot,
  FoundationStatus,
  IdlePolicyConfig,
  IdleRuntimeStatus,
  IdleSharePreset,
  JoinMeshRequest,
  PairedPeerStatusView,
  PairingPreview,
  PeerSyncScope,
  StorageBreakdown,
  TriggerYieldResponse,
  WebSearchConfigStatus,
  WebSearchConfigUpdate,
} from "../types";
import { isTauriRuntime } from "./core";
import { FALLBACK_FLEET, FALLBACK_STATUS } from "./mocks";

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

export async function generatePairingPreview(
  syncScope?: PeerSyncScope,
): Promise<PairingPreview> {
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
  return invoke<PairingPreview>("generate_pairing_preview", {
    syncScope: syncScope ?? "compute_and_workspaces",
  });
}

export async function joinMeshPeer(
  req: JoinMeshRequest,
): Promise<PairedPeerStatusView> {
  return invoke<PairedPeerStatusView>("join_mesh_peer", { req });
}

export async function setMeshPeerSyncScope(
  nodeId: string,
  syncScope: PeerSyncScope,
): Promise<PairedPeerStatusView> {
  return invoke<PairedPeerStatusView>("set_mesh_peer_sync_scope", {
    nodeId,
    syncScope,
  });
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

export async function setDisplayName(displayName: string): Promise<string> {
  const trimmed = displayName.trim();
  if (!isTauriRuntime()) return trimmed || FALLBACK_STATUS.display_name;
  return invoke<string>("set_display_name", { displayName: trimmed });
}

export async function detectDisplayName(): Promise<string> {
  if (!isTauriRuntime()) return FALLBACK_STATUS.display_name;
  return invoke<string>("detect_display_name");
}

export async function fetchStorageBreakdown(): Promise<StorageBreakdown> {
  if (!isTauriRuntime()) {
    return {
      total_bytes: 0,
      data_dir: ".symphony",
      config_dir: ".symphony",
      db_path: FALLBACK_STATUS.db_path,
      sqlite_journal_mode: FALLBACK_STATUS.sqlite_journal_mode,
      categories: [
        {
          id: "models",
          label: "Models",
          path: ".symphony/models",
          bytes: 0,
          file_count: 0,
        },
        {
          id: "bin",
          label: "Managed Binaries",
          path: ".symphony/bin",
          bytes: 0,
          file_count: 0,
        },
        {
          id: "attachments",
          label: "Attachments",
          path: ".symphony/attachments",
          bytes: 0,
          file_count: 0,
        },
        {
          id: "database",
          label: "SQLite Database",
          path: FALLBACK_STATUS.db_path,
          bytes: 0,
          file_count: 0,
        },
        {
          id: "logs",
          label: "Logs",
          path: ".symphony/logs",
          bytes: 0,
          file_count: 0,
        },
      ],
    };
  }
  return invoke<StorageBreakdown>("get_storage_breakdown");
}

export async function fetchWebSearchConfig(): Promise<WebSearchConfigStatus> {
  if (!isTauriRuntime()) {
    return {
      searxng_url: null,
      searxng_from_env: false,
      brave_api_key_set: false,
      brave_api_key_hint: null,
      brave_from_env: false,
      github_token_set: false,
      github_token_hint: null,
      github_from_env: false,
      stackexchange_key_set: false,
      stackexchange_key_hint: null,
      stackexchange_from_env: false,
    };
  }
  return invoke<WebSearchConfigStatus>("get_web_search_config");
}

export async function updateWebSearchConfig(
  update: WebSearchConfigUpdate,
): Promise<WebSearchConfigStatus> {
  if (!isTauriRuntime()) {
    return {
      searxng_url: update.searxng_url || null,
      searxng_from_env: false,
      brave_api_key_set: Boolean(update.brave_api_key),
      brave_api_key_hint: update.brave_api_key ? "••••" : null,
      brave_from_env: false,
      github_token_set: Boolean(update.github_token),
      github_token_hint: update.github_token ? "••••" : null,
      github_from_env: false,
      stackexchange_key_set: Boolean(update.stackexchange_key),
      stackexchange_key_hint: update.stackexchange_key ? "••••" : null,
      stackexchange_from_env: false,
    };
  }
  return invoke<WebSearchConfigStatus>("update_web_search_config", { update });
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

