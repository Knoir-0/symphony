import { useEffect, useMemo, useState } from "react";
import {
  Check,
  Cloud,
  Loader2,
  Play,
  Search,
  X,
} from "lucide-react";
import {
  formatExternalModelId,
  formatPeerExternalModelId,
  isAnyExternalModelId,
  parsePeerExternalModelId,
} from "../../api";
import { formatCtx } from "../models/providerPresets";
import { MetaTag, StatusDot } from "../ui/Badge";
import { SegmentedControl } from "../ui/SegmentedControl";
import type {
  ElectedConductorView,
  ExternalProviderConfig,
  FoundationStatus,
  InstalledModel,
  ModelsInventorySnapshot,
  PairedPeerStatusView,
  SupervisorStatus,
  ThinkingLevel,
} from "../../types";

export interface ThinkingOption {
  id: ThinkingLevel;
  label: string;
}

export const THINKING_LEVEL_LABELS: Record<ThinkingLevel, string> = {
  auto: "Auto",
  off: "Off",
  on: "On",
  minimal: "Min",
  low: "Low",
  medium: "Med",
  high: "High",
  xhigh: "XHigh",
  max: "Max",
};

export const THINKING_SHORT_BADGE_LABELS: Record<ThinkingLevel, string | null> = {
  auto: null,
  off: "No think",
  on: "Think",
  minimal: "Min",
  low: "Low",
  medium: "Med",
  high: "High",
  xhigh: "XHigh",
  max: "Max",
};

export interface ResolvedThinkingCapabilities {
  options: ReadonlyArray<ThinkingOption>;
  unprobed: boolean;
}

export interface LocalExternalOption {
  kind: "local_external";
  fullId: string;
  providerId: string;
  providerName: string;
  modelId: string;
  modelLabel: string;
  contextLength?: number | null;
  latencyMs?: number | null;
  supportsVision: boolean;
  supportsReasoning: boolean;
  thinkingLevels?: ThinkingLevel[] | null;
}

export interface PeerProxiedExternalOption {
  kind: "peer_external";
  fullId: string;
  peerNodeId: string;
  peerDisplayName: string;
  providerId: string;
  providerName: string;
  modelId: string;
  modelLabel: string;
  contextLength?: number | null;
  latencyMs?: number | null;
  supportsVision: boolean;
  supportsReasoning: boolean;
  thinkingLevels?: ThinkingLevel[] | null;
}

export function buildLocalExternalOptions(
  externalProviders: ExternalProviderConfig[],
): LocalExternalOption[] {
  return externalProviders
    .filter((p) => p.enabled)
    .flatMap((p) =>
      p.models
        .filter((m) => m.enabled && m.available !== false)
        .map((m) => ({
          kind: "local_external" as const,
          fullId: formatExternalModelId(p.id, m.id),
          providerId: p.id,
          providerName: p.name,
          modelId: m.id,
          modelLabel: m.label || m.id,
          contextLength: m.context_length,
          latencyMs: p.latency_ms,
          supportsVision: Boolean(m.supports_vision),
          supportsReasoning: Boolean(m.supports_reasoning),
          thinkingLevels: m.thinking_levels,
        })),
    );
}

export function buildProxiedExternalOptions(
  pairedPeers: PairedPeerStatusView[],
): PeerProxiedExternalOption[] {
  return pairedPeers
    .filter((peer) => peer.online && (peer.shared_external_providers?.length ?? 0) > 0)
    .flatMap((peer) =>
      (peer.shared_external_providers ?? []).flatMap((p) =>
        p.models
          .filter((m) => m.enabled && m.available !== false)
          .map((m) => ({
            kind: "peer_external" as const,
            fullId: formatPeerExternalModelId(peer.node_id, p.id, m.id),
            peerNodeId: peer.node_id,
            peerDisplayName: peer.display_name,
            providerId: p.id,
            providerName: p.name,
            modelId: m.id,
            modelLabel: m.label || m.id,
            contextLength: m.context_length,
            latencyMs: p.latency_ms ?? peer.latency_ms,
            supportsVision: Boolean(m.supports_vision),
            supportsReasoning: Boolean(m.supports_reasoning),
            thinkingLevels: m.thinking_levels,
          })),
      ),
    );
}

function buildThinkingOptions(levels: ReadonlyArray<ThinkingLevel>): ThinkingOption[] {
  if (levels.length === 0) return [];
  const seen = new Set<ThinkingLevel>(["auto"]);
  const out: ThinkingOption[] = [{ id: "auto", label: THINKING_LEVEL_LABELS.auto }];
  for (const lvl of levels) {
    if (!seen.has(lvl)) {
      seen.add(lvl);
      out.push({ id: lvl, label: THINKING_LEVEL_LABELS[lvl] ?? lvl });
    }
  }
  return out;
}

export function resolveModelThinkingCapabilities(params: {
  selectedModelId: string;
  selectedLocalModel: InstalledModel | null;
  sup: SupervisorStatus;
  externalProviders: ExternalProviderConfig[];
  pairedPeers?: PairedPeerStatusView[];
}): ResolvedThinkingCapabilities {
  const {
    selectedModelId,
    selectedLocalModel,
    sup,
    externalProviders,
    pairedPeers = [],
  } = params;

  // 1a. Check if a LAN-proxied external API model is selected.
  const parsedPeerExt = parsePeerExternalModelId(selectedModelId);
  if (parsedPeerExt) {
    const peer = pairedPeers.find(
      (p) => p.online && p.node_id === parsedPeerExt.peerNodeId,
    );
    const prov = peer?.shared_external_providers?.find(
      (p) => p.id === parsedPeerExt.providerId,
    );
    const mod = prov?.models.find((m) => m.id === parsedPeerExt.modelId);
    if (mod) {
      if (mod.thinking_levels != null) {
        return {
          options: buildThinkingOptions(mod.thinking_levels),
          unprobed: false,
        };
      }
      if (mod.supports_reasoning === false) {
        return { options: [], unprobed: false };
      }
      return {
        options: buildThinkingOptions(["off", "low", "medium", "high"]),
        unprobed: false,
      };
    }
  }

  // 1b. Check if a local external API model is selected.
  for (const p of externalProviders) {
    if (!p.enabled) continue;
    for (const m of p.models) {
      if (formatExternalModelId(p.id, m.id) === selectedModelId) {
        if (m.thinking_levels != null) {
          return {
            options: buildThinkingOptions(m.thinking_levels),
            unprobed: false,
          };
        }
        if (m.supports_reasoning === false) {
          return { options: [], unprobed: false };
        }
        return {
          options: buildThinkingOptions(["off", "low", "medium", "high"]),
          unprobed: false,
        };
      }
    }
  }

  // 2. Local model: prefer live probed levels from running supervisor, then cached InstalledModel levels.
  const activeLocalId = selectedLocalModel?.model_id ?? selectedModelId;
  const liveLevels =
    sup.state === "ready" &&
    sup.loaded_model_id &&
    sup.loaded_model_id === activeLocalId
      ? sup.thinking_levels
      : undefined;

  const resolvedLevels =
    liveLevels !== undefined && liveLevels !== null
      ? liveLevels
      : selectedLocalModel?.thinking_levels;

  if (resolvedLevels != null) {
    return {
      options: buildThinkingOptions(resolvedLevels),
      unprobed: false,
    };
  }

  // 3. Unprobed custom local GGUF (not yet loaded once) or remote-only auto routing.
  if (selectedLocalModel != null) {
    return {
      options: buildThinkingOptions(["off", "on"]),
      unprobed: true,
    };
  }

  return {
    options: buildThinkingOptions(["off", "on", "low", "medium", "high"]),
    unprobed: false,
  };
}

export type RuntimeScopeTab = "local_mesh" | "external";

export interface RuntimeSelectorSharedProps {
  status: FoundationStatus;
  sup: SupervisorStatus;
  inventory: ModelsInventorySnapshot;
  electedConductor: ElectedConductorView | null;
  onlineInferencePeers: PairedPeerStatusView[];
  pairedPeers: PairedPeerStatusView[];
  targetNodeId: string;
  selectedModelId: string;
  selectedLocalModel: InstalledModel | null;
  externalProviders: ExternalProviderConfig[];
  isModelBusy: string | null;
  onSetTargetNodeId: (nodeId: string) => void;
  onSetSelectedModelId: (modelId: string) => void;
  onClose: () => void;
  onLoadModel: (modelId: string) => void;
  onOpenModelsSection: () => void;
  onOpenProvidersSection: () => void;
  onOpenMeshSection: () => void;
}

export interface RuntimeSelectorTabsHeaderProps {
  activeTab: RuntimeScopeTab;
  onChangeTab: (tab: RuntimeScopeTab) => void;
  isExternalSelected: boolean;
  localMeshCount: number;
  externalCount: number;
}

export function RuntimeSelectorTabsHeader({
  activeTab,
  onChangeTab,
  isExternalSelected,
  localMeshCount,
  externalCount,
}: RuntimeSelectorTabsHeaderProps) {
  return (
    <SegmentedControl<RuntimeScopeTab>
      fullWidth
      size="sm"
      ariaLabel="Model source scope"
      value={activeTab}
      onChange={onChangeTab}
      options={[
        {
          value: "local_mesh",
          label: "Local & Mesh",
          badge: localMeshCount,
          icon: !isExternalSelected ? <StatusDot tone="emerald" /> : undefined,
        },
        {
          value: "external",
          label: "External API",
          badge: externalCount,
          icon: isExternalSelected ? <StatusDot tone="violet" /> : undefined,
        },
      ]}
    />
  );
}

export interface RuntimeSelectorBodyProps extends RuntimeSelectorSharedProps {
  variant: "desktop" | "mobile";
  activeTab: RuntimeScopeTab;
  externalSearch: string;
  onSetExternalSearch: (q: string) => void;
}

export function RuntimeSelectorBody({
  variant,
  activeTab,
  externalSearch,
  onSetExternalSearch,
  status,
  sup,
  inventory,
  electedConductor,
  onlineInferencePeers,
  pairedPeers,
  targetNodeId,
  selectedModelId,
  selectedLocalModel,
  externalProviders,
  isModelBusy,
  onSetTargetNodeId,
  onSetSelectedModelId,
  onClose,
  onLoadModel,
  onOpenModelsSection,
  onOpenProvidersSection,
  onOpenMeshSection,
}: RuntimeSelectorBodyProps) {
  const isMobile = variant === "mobile";
  const isExternalSelected = isAnyExternalModelId(selectedModelId);

  const localExternalOptions = useMemo(
    () => buildLocalExternalOptions(externalProviders),
    [externalProviders],
  );
  const proxiedExternalOptions = useMemo(
    () => buildProxiedExternalOptions(pairedPeers),
    [pairedPeers],
  );
  const totalExternalCount =
    localExternalOptions.length + proxiedExternalOptions.length;

  const q = externalSearch.trim().toLowerCase();
  const filteredLocalExternal = useMemo(() => {
    if (!q) return localExternalOptions;
    return localExternalOptions.filter(
      (item) =>
        item.modelLabel.toLowerCase().includes(q) ||
        item.modelId.toLowerCase().includes(q) ||
        item.providerName.toLowerCase().includes(q),
    );
  }, [localExternalOptions, q]);

  const proxiedByPeer = useMemo(() => {
    const filtered = !q
      ? proxiedExternalOptions
      : proxiedExternalOptions.filter(
          (item) =>
            item.modelLabel.toLowerCase().includes(q) ||
            item.modelId.toLowerCase().includes(q) ||
            item.providerName.toLowerCase().includes(q) ||
            item.peerDisplayName.toLowerCase().includes(q),
        );
    const grouped = new Map<
      string,
      { peerNodeId: string; peerDisplayName: string; items: PeerProxiedExternalOption[] }
    >();
    for (const item of filtered) {
      const existing = grouped.get(item.peerNodeId);
      if (existing) {
        existing.items.push(item);
      } else {
        grouped.set(item.peerNodeId, {
          peerNodeId: item.peerNodeId,
          peerDisplayName: item.peerDisplayName,
          items: [item],
        });
      }
    }
    return Array.from(grouped.values());
  }, [proxiedExternalOptions, q]);

  const handleSelectExecutionTarget = (nodeId: string) => {
    onSetTargetNodeId(nodeId);
    if (isExternalSelected) {
      const fallbackLocalId =
        sup.state === "ready" && sup.loaded_model_id
          ? sup.loaded_model_id
          : (inventory.installed[0]?.model_id ?? "");
      onSetSelectedModelId(fallbackLocalId);
    }
    if (!isMobile && nodeId !== "local") {
      onClose();
    }
  };

  const handleSelectLocalModel = (modelId: string) => {
    onSetSelectedModelId(modelId);
    if (targetNodeId !== "auto" && targetNodeId !== "local") {
      onSetTargetNodeId("local");
    }
    if (!isMobile) {
      onClose();
    }
  };

  const showLocalModelsSection =
    targetNodeId === "local" || targetNodeId === "auto" || isExternalSelected;

  const rowClasses = (selected: boolean) =>
    selected
      ? "bg-violet-500/15 border-violet-400/35 text-violet-100"
      : isMobile
        ? "border-zinc-800/80 bg-zinc-950/60 hover:bg-zinc-800/70 text-zinc-200"
        : "border-transparent hover:bg-zinc-800/75 text-zinc-200";

  if (activeTab === "local_mesh") {
    return (
      <div className="space-y-3.5">
        {/* Execution Target */}
        <div className="space-y-1.5">
          <div className="flex items-center justify-between px-0.5">
            <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
              Execution Target
            </span>
            <button
              type="button"
              onClick={() => {
                onClose();
                onOpenMeshSection();
              }}
              className="text-[0.6875rem] font-medium text-violet-300 hover:text-violet-200 transition"
            >
              Mesh →
            </button>
          </div>

          <div
            className={`grid gap-1.5 ${
              isMobile ? "grid-cols-1" : "grid-cols-2"
            }`}
          >
            <button
              type="button"
              onClick={() => handleSelectExecutionTarget("auto")}
              className={`text-left px-2.5 ${
                isMobile ? "min-h-11 py-2.5" : "py-2"
              } rounded-xl border text-xs flex items-center justify-between gap-2 transition ${
                !isExternalSelected && targetNodeId === "auto"
                  ? "bg-violet-500/15 border-violet-400/35 text-violet-100"
                  : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 text-zinc-200"
              }`}
            >
              <div className="min-w-0">
                <div className="font-medium flex items-center gap-1.5 truncate">
                  <StatusDot
                    tone={
                      sup.state === "ready" || onlineInferencePeers.length > 0
                        ? "emerald"
                        : "amber"
                    }
                  />
                  <span className="truncate">Auto</span>
                </div>
                <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                  {electedConductor
                    ? electedConductor.display_name
                    : "Best idle node"}
                </div>
              </div>
              {!isExternalSelected && targetNodeId === "auto" && (
                <Check
                  className="h-3.5 w-3.5 text-violet-300 shrink-0"
                  aria-hidden="true"
                />
              )}
            </button>

            <button
              type="button"
              onClick={() => handleSelectExecutionTarget("local")}
              className={`text-left px-2.5 ${
                isMobile ? "min-h-11 py-2.5" : "py-2"
              } rounded-xl border text-xs flex items-center justify-between gap-2 transition ${
                !isExternalSelected && targetNodeId === "local"
                  ? "bg-violet-500/15 border-violet-400/35 text-violet-100"
                  : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 text-zinc-200"
              }`}
            >
              <div className="min-w-0">
                <div className="font-medium flex items-center gap-1.5 truncate">
                  <StatusDot
                    tone={sup.state === "ready" ? "emerald" : "neutral"}
                  />
                  <span className="truncate">
                    {status.display_name} (Local)
                  </span>
                </div>
                <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                  {sup.loaded_model_name ||
                    selectedLocalModel?.display_name ||
                    "No local model"}
                </div>
              </div>
              {!isExternalSelected && targetNodeId === "local" && (
                <Check
                  className="h-3.5 w-3.5 text-violet-300 shrink-0"
                  aria-hidden="true"
                />
              )}
            </button>

            {onlineInferencePeers.map((peer) => {
              const selected = !isExternalSelected && targetNodeId === peer.node_id;
              return (
                <button
                  key={peer.node_id}
                  type="button"
                  onClick={() => handleSelectExecutionTarget(peer.node_id)}
                  className={`text-left px-2.5 ${
                    isMobile ? "min-h-11 py-2.5" : "py-2"
                  } rounded-xl border text-xs flex items-center justify-between gap-2 transition ${
                    selected
                      ? "bg-violet-500/15 border-violet-400/35 text-violet-100"
                      : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 text-zinc-200"
                  }`}
                >
                  <div className="min-w-0">
                    <div className="font-medium flex items-center gap-1.5 truncate">
                      <StatusDot tone="emerald" />
                      <span className="truncate">{peer.display_name}</span>
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400 truncate font-mono mt-0.5">
                      {peer.manifest?.compute.loaded_model || "LAN Peer"}
                      {peer.manifest?.compute.bench_tok_per_sec
                        ? ` · ${peer.manifest.compute.bench_tok_per_sec.toFixed(0)} t/s`
                        : ""}
                    </div>
                  </div>
                  {selected && (
                    <Check
                      className="h-3.5 w-3.5 text-violet-300 shrink-0"
                      aria-hidden="true"
                    />
                  )}
                </button>
              );
            })}
          </div>
        </div>

        {/* Local Models */}
        {showLocalModelsSection && (
          <div className="space-y-1.5 pt-3 border-t border-zinc-800/80">
            <div className="flex items-center justify-between px-0.5">
              <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
                Local Models
              </span>
              <button
                type="button"
                onClick={() => {
                  onClose();
                  onOpenModelsSection();
                }}
                className="text-[0.6875rem] font-medium text-violet-300 hover:text-violet-200 transition"
              >
                Manage →
              </button>
            </div>

            {inventory.installed.length === 0 ? (
              <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 px-3 py-3 text-center space-y-2">
                <p className="text-xs text-zinc-400">
                  No local models installed on {status.display_name}.
                </p>
                <button
                  type="button"
                  onClick={() => {
                    onClose();
                    onOpenModelsSection();
                  }}
                  className="inline-flex items-center justify-center min-h-9 px-3.5 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                >
                  Browse Model Catalog
                </button>
              </div>
            ) : (
              <div className="space-y-1">
                {inventory.installed.map((m) => {
                  const isSelected =
                    !isExternalSelected &&
                    (selectedModelId === m.model_id ||
                      (!selectedModelId &&
                        selectedLocalModel?.model_id === m.model_id));
                  const isWarm =
                    sup.state === "ready" && sup.loaded_model_id === m.model_id;
                  const isLoadingThis = isModelBusy === m.model_id;
                  return (
                    <div
                      key={m.model_id}
                      className={`px-2.5 ${
                        isMobile ? "min-h-11 py-2" : "py-1.5"
                      } rounded-xl border text-xs flex items-center justify-between gap-2 transition ${rowClasses(
                        isSelected,
                      )}`}
                    >
                      <button
                        type="button"
                        onClick={() => handleSelectLocalModel(m.model_id)}
                        className="flex-1 min-w-0 text-left"
                      >
                        <div className="font-medium truncate flex items-center gap-1.5">
                          <span className="truncate">{m.display_name}</span>
                          {m.supports_vision && m.mmproj_path && (
                            <MetaTag tone="violet">Vision</MetaTag>
                          )}
                        </div>
                        <div className="text-[0.6875rem] text-zinc-400 font-mono truncate mt-0.5">
                          {m.quantization}
                          {isWarm ? ` · Warm (${sup.backend})` : " · Cold"}
                        </div>
                      </button>

                      <div className="flex items-center gap-1.5 shrink-0">
                        {isWarm ? (
                          <MetaTag tone="emerald" mono>
                            Warm
                          </MetaTag>
                        ) : (
                          <button
                            type="button"
                            disabled={isLoadingThis}
                            onClick={() => {
                              onSetSelectedModelId(m.model_id);
                              onLoadModel(m.model_id);
                              onClose();
                            }}
                            className="inline-flex items-center gap-1 min-h-8 px-2.5 py-1 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-[0.6875rem] font-medium transition"
                          >
                            {isLoadingThis ? (
                              <Loader2
                                className="h-3 w-3 animate-spin"
                                aria-hidden="true"
                              />
                            ) : (
                              <Play className="h-3 w-3" aria-hidden="true" />
                            )}
                            Load
                          </button>
                        )}
                        {isSelected && (
                          <Check
                            className="h-3.5 w-3.5 text-violet-300 shrink-0"
                            aria-hidden="true"
                          />
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </div>
    );
  }

  // Tab 2: External API (On This Device + Via LAN Proxy)
  return (
    <div className="space-y-3.5">
      {totalExternalCount > 3 && (
        <div className="relative flex items-center">
          <Search
            className="h-3.5 w-3.5 text-zinc-500 absolute left-3 pointer-events-none"
            aria-hidden="true"
          />
          <input
            type="text"
            value={externalSearch}
            onChange={(e) => onSetExternalSearch(e.target.value)}
            placeholder="Filter cloud or LAN-proxied models…"
            aria-label="Filter cloud or LAN-proxied models"
            className={`w-full min-w-0 rounded-full bg-zinc-950/80 border border-zinc-800 pl-8 pr-8 ${
              isMobile ? "h-10" : "h-8"
            } text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30 transition`}
          />
          {externalSearch && (
            <button
              type="button"
              onClick={() => onSetExternalSearch("")}
              aria-label="Clear model filter"
              className="absolute right-2.5 p-0.5 rounded-full text-zinc-500 hover:text-zinc-200 transition"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          )}
        </div>
      )}

      {/* On This Device */}
      <div className="space-y-1.5">
        <div className="flex items-center justify-between px-0.5">
          <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
            On This Device
          </span>
          <button
            type="button"
            onClick={() => {
              onClose();
              onOpenProvidersSection();
            }}
            className="text-[0.6875rem] font-medium text-violet-300 hover:text-violet-200 transition"
          >
            Manage →
          </button>
        </div>

        {filteredLocalExternal.length === 0 ? (
          <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 px-3 py-2.5 flex items-center justify-between gap-2">
            <span className="text-xs text-zinc-400">
              {q
                ? "No on-device matches."
                : "No on-device external providers enabled."}
            </span>
            {!q && (
              <button
                type="button"
                onClick={() => {
                  onClose();
                  onOpenProvidersSection();
                }}
                className="text-xs font-medium text-violet-300 hover:text-violet-200 shrink-0 transition"
              >
                Add →
              </button>
            )}
          </div>
        ) : (
          <div className="space-y-1">
            {filteredLocalExternal.map((opt) => {
              const isSelected = selectedModelId === opt.fullId;
              const ctx = formatCtx(opt.contextLength);
              return (
                <button
                  key={opt.fullId}
                  type="button"
                  onClick={() => {
                    onSetSelectedModelId(opt.fullId);
                    onClose();
                  }}
                  className={`w-full text-left px-2.5 ${
                    isMobile ? "min-h-11 py-2.5" : "py-2"
                  } rounded-xl border text-xs flex items-center justify-between gap-2 transition ${rowClasses(
                    isSelected,
                  )}`}
                >
                  <div className="min-w-0">
                    <div className="font-medium truncate flex items-center gap-1.5">
                      <Cloud
                        className="h-3.5 w-3.5 text-violet-300 shrink-0"
                        aria-hidden="true"
                      />
                      <span className="truncate">{opt.modelLabel}</span>
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400 font-mono truncate mt-0.5">
                      {opt.providerName}
                      {ctx ? ` · ${ctx}` : ""}
                      {opt.latencyMs != null ? ` · ${opt.latencyMs} ms` : ""}
                    </div>
                  </div>
                  <div className="flex items-center gap-1.5 shrink-0">
                    {opt.supportsVision && <MetaTag>Vision</MetaTag>}
                    <MetaTag tone="violet" mono>
                      Direct
                    </MetaTag>
                    {isSelected && (
                      <Check
                        className="h-3.5 w-3.5 text-violet-300 shrink-0"
                        aria-hidden="true"
                      />
                    )}
                  </div>
                </button>
              );
            })}
          </div>
        )}
      </div>

      {/* Via LAN Proxy */}
      <div className="space-y-1.5 pt-3 border-t border-zinc-800/80">
        <div className="flex items-center justify-between gap-2 px-0.5">
          <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
            Via LAN Proxy
          </span>
          <span className="text-[0.625rem] font-mono text-zinc-500">
            mTLS · keys stay on host
          </span>
        </div>

        {proxiedByPeer.length === 0 ? (
          <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 px-3 py-2.5 text-xs text-zinc-400">
            {q
              ? "No LAN-proxied matches."
              : "No paired peers are currently sharing external providers. Enable LAN proxying in Models → External Providers → Routing & Privacy on a desktop peer."}
          </div>
        ) : (
          <div className="space-y-2.5">
            {proxiedByPeer.map((group) => (
              <div key={group.peerNodeId} className="space-y-1">
                <div className="px-1 flex items-center gap-1.5 text-[0.6875rem] text-zinc-300">
                  <StatusDot tone="emerald" />
                  <span className="font-medium truncate">
                    {group.peerDisplayName}
                  </span>
                </div>
                {group.items.map((opt) => {
                  const isSelected = selectedModelId === opt.fullId;
                  const ctx = formatCtx(opt.contextLength);
                  return (
                    <button
                      key={opt.fullId}
                      type="button"
                      onClick={() => {
                        onSetSelectedModelId(opt.fullId);
                        onClose();
                      }}
                      className={`w-full text-left px-2.5 ${
                        isMobile ? "min-h-11 py-2.5" : "py-2"
                      } rounded-xl border text-xs flex items-center justify-between gap-2 transition ${rowClasses(
                        isSelected,
                      )}`}
                    >
                      <div className="min-w-0">
                        <div className="font-medium truncate flex items-center gap-1.5">
                          <Cloud
                            className="h-3.5 w-3.5 text-violet-300 shrink-0"
                            aria-hidden="true"
                          />
                          <span className="truncate">{opt.modelLabel}</span>
                        </div>
                        <div className="text-[0.6875rem] text-zinc-400 font-mono truncate mt-0.5">
                          {opt.providerName}
                          {ctx ? ` · ${ctx}` : ""}
                          {opt.latencyMs != null
                            ? ` · ${opt.latencyMs} ms`
                            : ""}
                        </div>
                      </div>
                      <div className="flex items-center gap-1.5 shrink-0">
                        {opt.supportsVision && <MetaTag>Vision</MetaTag>}
                        <MetaTag tone="emerald" mono>
                          Proxy
                        </MetaTag>
                        {isSelected && (
                          <Check
                            className="h-3.5 w-3.5 text-violet-300 shrink-0"
                            aria-hidden="true"
                          />
                        )}
                      </div>
                    </button>
                  );
                })}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

export interface RuntimePopoverProps extends Omit<RuntimeSelectorSharedProps, "onClose"> {
  open: boolean;
  onSetRoutePopoverOpen: (open: boolean) => void;
}

export function RuntimePopover({
  open,
  onSetRoutePopoverOpen,
  ...shared
}: RuntimePopoverProps) {
  const isExternalSelected = isAnyExternalModelId(shared.selectedModelId);
  const localExternalCount = useMemo(
    () => buildLocalExternalOptions(shared.externalProviders).length,
    [shared.externalProviders],
  );
  const proxiedExternalCount = useMemo(
    () => buildProxiedExternalOptions(shared.pairedPeers).length,
    [shared.pairedPeers],
  );
  const externalCount = localExternalCount + proxiedExternalCount;
  const localMeshCount =
    shared.inventory.installed.length + shared.onlineInferencePeers.length;

  const preferredTab: RuntimeScopeTab =
    isExternalSelected || (localMeshCount === 0 && externalCount > 0)
      ? "external"
      : "local_mesh";

  const [activeTab, setActiveTab] = useState<RuntimeScopeTab>(preferredTab);
  const [externalSearch, setExternalSearch] = useState("");

  useEffect(() => {
    if (open) {
      setActiveTab(preferredTab);
      setExternalSearch("");
    }
  }, [open, preferredTab]);

  if (!open) return null;

  return (
    <div className="absolute bottom-full left-0 mb-2 w-[410px] max-w-[calc(100vw-2rem)] max-h-[min(460px,calc(100dvh-9rem))] rounded-2xl border border-zinc-700/90 bg-zinc-900 shadow-2xl overflow-hidden flex flex-col z-30">
      <div className="p-3 pb-2.5 border-b border-zinc-800/80 shrink-0">
        <RuntimeSelectorTabsHeader
          activeTab={activeTab}
          onChangeTab={setActiveTab}
          isExternalSelected={isExternalSelected}
          localMeshCount={localMeshCount}
          externalCount={externalCount}
        />
      </div>
      <div className="p-3 overflow-y-auto flex-1 min-h-0">
        <RuntimeSelectorBody
          {...shared}
          variant="desktop"
          activeTab={activeTab}
          externalSearch={externalSearch}
          onSetExternalSearch={setExternalSearch}
          onClose={() => onSetRoutePopoverOpen(false)}
        />
      </div>
    </div>
  );
}
