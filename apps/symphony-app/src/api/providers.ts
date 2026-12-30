import { invoke } from "@tauri-apps/api/core";
import type {
  ExternalProviderConfig,
  ExternalProviderPolicy,
  ExternalProviderProtocol,
  ExternalProviderTestResult,
  TestExternalProviderResponse,
  UpsertExternalProviderRequest,
} from "../types";
import { isTauriRuntime } from "./core";

export const DEFAULT_EXTERNAL_PROVIDER_POLICY: ExternalProviderPolicy = {
  routing_mode: "explicit",
  confirm_workspace_files: true,
  share_with_lan: false,
};

export const EXTERNAL_MODEL_PREFIX = "provider:";
export const PEER_EXTERNAL_MODEL_PREFIX = "peer_provider:";

export function formatExternalModelId(
  providerId: string,
  modelId: string,
): string {
  return `${EXTERNAL_MODEL_PREFIX}${providerId}:${modelId}`;
}

export function parseExternalModelId(
  raw: string,
): { providerId: string; modelId: string } | null {
  if (!raw.startsWith(EXTERNAL_MODEL_PREFIX)) return null;
  const rest = raw.slice(EXTERNAL_MODEL_PREFIX.length);
  const idx = rest.indexOf(":");
  if (idx <= 0 || idx === rest.length - 1) return null;
  return {
    providerId: rest.slice(0, idx),
    modelId: rest.slice(idx + 1),
  };
}

export function formatPeerExternalModelId(
  peerNodeId: string,
  providerId: string,
  modelId: string,
): string {
  return `${PEER_EXTERNAL_MODEL_PREFIX}${peerNodeId}:${providerId}:${modelId}`;
}

export function parsePeerExternalModelId(
  raw: string,
): { peerNodeId: string; providerId: string; modelId: string } | null {
  if (!raw.startsWith(PEER_EXTERNAL_MODEL_PREFIX)) return null;
  const rest = raw.slice(PEER_EXTERNAL_MODEL_PREFIX.length);
  const firstIdx = rest.indexOf(":");
  if (firstIdx <= 0) return null;
  const peerNodeId = rest.slice(0, firstIdx);
  const afterPeer = rest.slice(firstIdx + 1);
  const secondIdx = afterPeer.indexOf(":");
  if (secondIdx <= 0 || secondIdx === afterPeer.length - 1) return null;
  return {
    peerNodeId,
    providerId: afterPeer.slice(0, secondIdx),
    modelId: afterPeer.slice(secondIdx + 1),
  };
}

export function isAnyExternalModelId(raw: string): boolean {
  return (
    parseExternalModelId(raw) !== null || parsePeerExternalModelId(raw) !== null
  );
}

let mockProviders: ExternalProviderConfig[] = [];
let mockPolicy: ExternalProviderPolicy = { ...DEFAULT_EXTERNAL_PROVIDER_POLICY };

export async function listExternalProviders(): Promise<
  ExternalProviderConfig[]
> {
  if (!isTauriRuntime()) return [...mockProviders];
  return invoke<ExternalProviderConfig[]>("list_external_providers");
}

export async function upsertExternalProvider(
  request: UpsertExternalProviderRequest,
): Promise<ExternalProviderConfig> {
  if (!isTauriRuntime()) {
    const now = new Date().toISOString();
    const id =
      request.id?.trim() ||
      request.name
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^-|-$/g, "") ||
      `provider-${Date.now()}`;
    const existing = mockProviders.find((p) => p.id === id);
    const hasKey = request.clear_api_key
      ? false
      : Boolean(request.api_key?.trim() || existing?.has_api_key);
    const mask = request.clear_api_key
      ? null
      : request.api_key?.trim()
        ? `${request.api_key.trim().slice(0, 5)}•••${request.api_key.trim().slice(-4)}`
        : (existing?.key_mask ?? null);
    const saved: ExternalProviderConfig = {
      id,
      name: request.name.trim(),
      preset: request.preset,
      protocol: request.protocol,
      base_url: request.base_url.trim().replace(/\/+$/, ""),
      key_mask: mask,
      has_api_key: hasKey,
      enabled: request.enabled,
      status: request.enabled ? "untested" : "disabled",
      last_error: null,
      latency_ms: existing?.latency_ms ?? null,
      models: request.models,
      created_at: existing?.created_at ?? now,
      updated_at: now,
    };
    mockProviders = [saved, ...mockProviders.filter((p) => p.id !== id)];
    return saved;
  }
  return invoke<ExternalProviderConfig>("upsert_external_provider", { request });
}

export async function deleteExternalProvider(
  providerId: string,
): Promise<boolean> {
  if (!isTauriRuntime()) {
    const before = mockProviders.length;
    mockProviders = mockProviders.filter((p) => p.id !== providerId);
    return mockProviders.length < before;
  }
  return invoke<boolean>("delete_external_provider", { providerId });
}

export async function toggleExternalProvider(
  providerId: string,
  enabled: boolean,
): Promise<ExternalProviderConfig | null> {
  if (!isTauriRuntime()) {
    let updated: ExternalProviderConfig | null = null;
    mockProviders = mockProviders.map((p) => {
      if (p.id !== providerId) return p;
      updated = {
        ...p,
        enabled,
        status: enabled ? "connected" : "disabled",
        updated_at: new Date().toISOString(),
      };
      return updated;
    });
    return updated;
  }
  return invoke<ExternalProviderConfig | null>("toggle_external_provider", {
    providerId,
    enabled,
  });
}

export async function testExternalProvider(
  providerId: string,
): Promise<TestExternalProviderResponse> {
  if (!isTauriRuntime()) {
    const existing = mockProviders.find((p) => p.id === providerId) ?? null;
    const result: ExternalProviderTestResult = {
      ok: true,
      latency_ms: 120,
      discovered_models: existing?.models ?? [],
      error: null,
    };
    if (existing) {
      existing.status = "connected";
      existing.latency_ms = 120;
      existing.last_error = null;
    }
    return { result, provider: existing };
  }
  return invoke<TestExternalProviderResponse>("test_external_provider", {
    providerId,
  });
}

export async function testExternalProviderDraft(args: {
  protocol: ExternalProviderProtocol;
  baseUrl: string;
  apiKey?: string | null;
  existingProviderId?: string | null;
}): Promise<ExternalProviderTestResult> {
  if (!isTauriRuntime()) {
    return {
      ok: true,
      latency_ms: 115,
      discovered_models: [],
      error: null,
    };
  }
  return invoke<ExternalProviderTestResult>("test_external_provider_draft", {
    protocol: args.protocol,
    baseUrl: args.baseUrl,
    apiKey: args.apiKey ?? null,
    existingProviderId: args.existingProviderId ?? null,
  });
}

export async function getExternalProviderPolicy(): Promise<ExternalProviderPolicy> {
  if (!isTauriRuntime()) return { ...mockPolicy };
  return invoke<ExternalProviderPolicy>("get_external_provider_policy");
}

export async function setExternalProviderPolicy(
  policy: ExternalProviderPolicy,
): Promise<ExternalProviderPolicy> {
  if (!isTauriRuntime()) {
    mockPolicy = { ...policy };
    return { ...mockPolicy };
  }
  return invoke<ExternalProviderPolicy>("set_external_provider_policy", {
    policy,
  });
}
