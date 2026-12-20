import { Check, CheckCircle2, Cloud, Loader2, Play } from "lucide-react";
import { formatExternalModelId } from "../../api";
import { StatusDot } from "../ui/Badge";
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

export const THINKING_OPTIONS: ReadonlyArray<ThinkingOption> = [
  { id: "auto", label: "Auto" },
  { id: "off", label: "Off" },
  { id: "on", label: "On" },
  { id: "minimal", label: "Min" },
  { id: "low", label: "Low" },
  { id: "medium", label: "Med" },
  { id: "high", label: "High" },
  { id: "xhigh", label: "XHigh" },
  { id: "max", label: "Max" },
];

export interface ResolvedThinkingCapabilities {
  options: ReadonlyArray<ThinkingOption>;
  unprobed: boolean;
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
}): ResolvedThinkingCapabilities {
  const { selectedModelId, selectedLocalModel, sup, externalProviders } = params;

  // 1. Check if an external API model is selected.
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

export interface RuntimePopoverProps {
  open: boolean;
  status: FoundationStatus;
  sup: SupervisorStatus;
  inventory: ModelsInventorySnapshot;
  electedConductor: ElectedConductorView | null;
  onlineInferencePeers: PairedPeerStatusView[];
  targetNodeId: string;
  selectedModelId: string;
  selectedLocalModel: InstalledModel | null;
  externalProviders: ExternalProviderConfig[];
  showLocalModelControl: boolean;
  isLocalModelWarm: boolean;
  isModelBusy: string | null;
  thinkingLevel: ThinkingLevel;
  onSetTargetNodeId: (nodeId: string) => void;
  onSetSelectedModelId: (modelId: string) => void;
  onSetThinkingLevel: (level: ThinkingLevel) => void;
  onSetRoutePopoverOpen: (open: boolean) => void;
  onLoadModel: (modelId: string) => void;
  onOpenModelsSection: () => void;
  onOpenProvidersSection: () => void;
}

export function RuntimePopover({
  open,
  status,
  sup,
  inventory,
  electedConductor,
  onlineInferencePeers,
  targetNodeId,
  selectedModelId,
  selectedLocalModel,
  externalProviders,
  showLocalModelControl,
  isLocalModelWarm,
  isModelBusy,
  thinkingLevel,
  onSetTargetNodeId,
  onSetSelectedModelId,
  onSetThinkingLevel,
  onSetRoutePopoverOpen,
  onLoadModel,
  onOpenModelsSection,
  onOpenProvidersSection,
}: RuntimePopoverProps) {
  if (!open) return null;

  const externalOptions = externalProviders
    .filter((p) => p.enabled)
    .flatMap((p) =>
      p.models
        .filter((m) => m.enabled && m.available !== false)
        .map((m) => ({
          fullId: formatExternalModelId(p.id, m.id),
          providerName: p.name,
          modelLabel: m.label || m.id,
          latencyMs: p.latency_ms,
        })),
    );

  const thinkingCaps = resolveModelThinkingCapabilities({
    selectedModelId,
    selectedLocalModel,
    sup,
    externalProviders,
  });

  return (
    <div className="absolute bottom-full left-0 mb-2 w-80 max-w-[calc(100vw-2rem)] rounded-2xl border border-zinc-700/90 bg-zinc-900 shadow-2xl p-3 z-30 space-y-3">
      {/* Route Execution */}
      <div className="space-y-1">
        <div className="px-1 text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
          Route Execution
        </div>
        <div className="space-y-0.5">
          <button
            type="button"
            onClick={() => onSetTargetNodeId("auto")}
            className={`w-full text-left px-2.5 py-1.5 rounded-xl text-xs flex items-center justify-between gap-2 transition ${
              targetNodeId === "auto"
                ? "bg-violet-500/15 border border-violet-500/35 text-violet-100"
                : "hover:bg-zinc-800/80 text-zinc-200 border border-transparent"
            }`}
          >
            <div className="min-w-0">
              <div className="font-medium flex items-center gap-1.5">
                <StatusDot tone="emerald" />
                <span>Auto (Best Node)</span>
              </div>
              <div className="text-[0.6875rem] text-zinc-400 truncate">
                {electedConductor
                  ? `Conductor: ${electedConductor.display_name}`
                  : "Local or fastest idle LAN peer"}
              </div>
            </div>
            {targetNodeId === "auto" && (
              <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
            )}
          </button>

          <button
            type="button"
            onClick={() => onSetTargetNodeId("local")}
            className={`w-full text-left px-2.5 py-1.5 rounded-xl text-xs flex items-center justify-between gap-2 transition ${
              targetNodeId === "local"
                ? "bg-violet-500/15 border border-violet-500/35 text-violet-100"
                : "hover:bg-zinc-800/80 text-zinc-200 border border-transparent"
            }`}
          >
            <div className="min-w-0">
              <div className="font-medium flex items-center gap-1.5">
                <StatusDot
                  tone={sup.state === "ready" ? "emerald" : "neutral"}
                  className={sup.state === "ready" ? "" : "text-zinc-500"}
                />
                <span className="truncate">{status.display_name} (Local)</span>
              </div>
              <div className="text-[0.6875rem] text-zinc-400 truncate">
                {sup.loaded_model_name ||
                  selectedLocalModel?.display_name ||
                  "No local model loaded"}
              </div>
            </div>
            {targetNodeId === "local" && (
              <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
            )}
          </button>

          {onlineInferencePeers.map((peer) => (
            <button
              key={peer.node_id}
              type="button"
              onClick={() => onSetTargetNodeId(peer.node_id)}
              className={`w-full text-left px-2.5 py-1.5 rounded-xl text-xs flex items-center justify-between gap-2 transition ${
                targetNodeId === peer.node_id
                  ? "bg-violet-500/15 border border-violet-500/35 text-violet-100"
                  : "hover:bg-zinc-800/80 text-zinc-200 border border-transparent"
              }`}
            >
              <div className="min-w-0">
                <div className="font-medium flex items-center gap-1.5">
                  <StatusDot tone="emerald" />
                  <span className="truncate">{peer.display_name}</span>
                </div>
                <div className="text-[0.6875rem] text-zinc-400 truncate font-mono">
                  {peer.manifest?.compute.loaded_model || "LAN Peer"}
                  {peer.manifest?.compute.bench_tok_per_sec
                    ? ` · ${peer.manifest.compute.bench_tok_per_sec.toFixed(0)} t/s`
                    : ""}
                </div>
              </div>
              {targetNodeId === peer.node_id && (
                <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
              )}
            </button>
          ))}
        </div>
      </div>

      {/* Local Model */}
      {showLocalModelControl && (
        <div className="space-y-1.5 pt-2.5 border-t border-zinc-800">
          <div className="flex items-center justify-between px-1">
            <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
              Local Model
            </span>
            <button
              type="button"
              onClick={() => {
                onSetRoutePopoverOpen(false);
                onOpenModelsSection();
              }}
              className="text-[0.6875rem] text-violet-300 hover:text-violet-200"
            >
              Manage →
            </button>
          </div>
          <div className="max-h-40 overflow-y-auto space-y-0.5">
            {inventory.installed.map((m) => {
              const isSelected = selectedModelId === m.model_id;
              const isWarm =
                sup.state === "ready" && sup.loaded_model_id === m.model_id;
              return (
                <button
                  key={m.model_id}
                  type="button"
                  onClick={() => onSetSelectedModelId(m.model_id)}
                  className={`w-full text-left px-2.5 py-1.5 rounded-xl text-xs flex items-center justify-between gap-2 transition ${
                    isSelected
                      ? "bg-violet-500/15 border border-violet-500/35 text-violet-100"
                      : "hover:bg-zinc-800/80 text-zinc-200 border border-transparent"
                  }`}
                >
                  <div className="min-w-0">
                    <div className="font-medium truncate">
                      {m.display_name}
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400 font-mono">
                      {m.quantization}
                      {isWarm ? ` · Warm (${sup.backend})` : " · Cold"}
                    </div>
                  </div>
                  {isWarm ? (
                    <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" aria-hidden="true" />
                  ) : isSelected ? (
                    <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
                  ) : null}
                </button>
              );
            })}
          </div>
          {selectedLocalModel && !isLocalModelWarm && (
            <button
              type="button"
              disabled={isModelBusy === selectedLocalModel.model_id}
              onClick={() => {
                onLoadModel(selectedLocalModel.model_id);
                onSetRoutePopoverOpen(false);
              }}
              className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
            >
              {isModelBusy === selectedLocalModel.model_id ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
              ) : (
                <Play className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              Load {selectedLocalModel.display_name} Locally
            </button>
          )}
        </div>
      )}

      {/* External Providers */}
      <div className="space-y-1.5 pt-2.5 border-t border-zinc-800">
        <div className="flex items-center justify-between px-1">
          <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
            External Providers
          </span>
          <button
            type="button"
            onClick={() => {
              onSetRoutePopoverOpen(false);
              onOpenProvidersSection();
            }}
            className="text-[0.6875rem] text-violet-300 hover:text-violet-200"
          >
            Manage →
          </button>
        </div>
        {externalOptions.length === 0 ? (
          <div className="px-2 py-1 text-[0.6875rem] text-zinc-500">
            No external models enabled.
          </div>
        ) : (
          <div className="max-h-40 overflow-y-auto space-y-0.5">
            {externalOptions.map((opt) => {
              const isSelected = selectedModelId === opt.fullId;
              return (
                <button
                  key={opt.fullId}
                  type="button"
                  onClick={() => {
                    onSetSelectedModelId(opt.fullId);
                    onSetRoutePopoverOpen(false);
                  }}
                  className={`w-full text-left px-2.5 py-1.5 rounded-xl text-xs flex items-center justify-between gap-2 transition ${
                    isSelected
                      ? "bg-violet-500/15 border border-violet-500/35 text-violet-100"
                      : "hover:bg-zinc-800/80 text-zinc-200 border border-transparent"
                  }`}
                >
                  <div className="min-w-0">
                    <div className="font-medium truncate flex items-center gap-1.5">
                      <Cloud className="h-3 w-3 text-violet-300 shrink-0" aria-hidden="true" />
                      <span className="truncate">{opt.modelLabel}</span>
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400 font-mono truncate">
                      {opt.providerName}
                      {opt.latencyMs != null ? ` · ${opt.latencyMs} ms` : ""}
                    </div>
                  </div>
                  <div className="flex items-center gap-1.5 shrink-0">
                    <span className="px-1.5 py-0.5 rounded-md text-[0.625rem] font-mono bg-violet-500/15 text-violet-300">
                      API
                    </span>
                    {isSelected && (
                      <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
                    )}
                  </div>
                </button>
              );
            })}
          </div>
        )}
      </div>

      {/* Thinking */}
      {thinkingCaps.options.length > 0 && (
        <div className="space-y-1.5 pt-2.5 border-t border-zinc-800">
          <div className="px-1 flex items-center justify-between gap-2">
            <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
              Thinking
            </span>
            {thinkingCaps.unprobed && (
              <span className="text-[0.625rem] text-zinc-500">Load to detect</span>
            )}
          </div>
          <div
            className={`grid gap-1 ${
              thinkingCaps.options.length <= 3
                ? "grid-cols-3"
                : thinkingCaps.options.length === 4
                  ? "grid-cols-4"
                  : thinkingCaps.options.length === 5
                    ? "grid-cols-5"
                    : "grid-cols-4"
            }`}
          >
            {thinkingCaps.options.map((lvl) => (
              <button
                key={lvl.id}
                type="button"
                onClick={() => onSetThinkingLevel(lvl.id)}
                className={`py-1.5 rounded-lg border text-xs font-medium transition ${
                  thinkingLevel === lvl.id
                    ? "bg-violet-500/20 border-violet-400/40 text-violet-200 font-semibold"
                    : "border-zinc-800 bg-zinc-950/60 text-zinc-400 hover:text-zinc-200"
                }`}
              >
                {lvl.label}
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
