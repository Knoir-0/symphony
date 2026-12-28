import { useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  Cpu,
  Eye,
  HardDriveDownload,
  Loader2,
  Mic,
  Play,
  Plus,
  Power,
  RefreshCw,
  TerminalSquare,
  Trash2,
  Wifi,
  XCircle,
} from "lucide-react";
import { formatBytes } from "../../api";
import type {
  FlashAttentionMode,
  InferenceEngineConfig,
  InstalledModel,
  KvCacheQuant,
  ModelInferenceOverride,
  ModelsInventorySnapshot,
  SpeculativeDecodingMode,
  SupervisorStatus,
} from "../../types";
import { Banner } from "../ui/Banner";
import { MetaTag, StatusDot, StatusPill } from "../ui/Badge";
import { CopyableField } from "../ui/CopyableField";
import { InlineConfirm } from "../ui/InlineConfirm";
import { SegmentedControl } from "../ui/SegmentedControl";
import { Switch } from "../ui/Switch";

export interface LocalRuntimePaneProps {
  inventory: ModelsInventorySnapshot;
  sup: SupervisorStatus;
  isModelBusy: string | null;
  copiedDeviceField: string | null;
  searchQuery?: string;
  onCopyDeviceField: (field: string, value: string) => void;
  onLoadModel: (modelId: string) => void;
  onUnloadModel: () => void;
  onUpdateInferenceSettings: (
    contextLengthOverride: number | null,
    kvCacheQuant: KvCacheQuant,
  ) => void;
  onSetModelContextOverride: (
    modelId: string,
    contextLength: number | null,
  ) => void;
  onUpdateEngineConfig: (engine: InferenceEngineConfig) => Promise<boolean>;
  onSetModelInferenceOverride: (
    modelId: string,
    overrideCfg: ModelInferenceOverride | null,
  ) => void;
  onOpenRuntimeSettings?: () => void;
  onDeleteModel: (modelId: string) => void;
  onCatalogDownload: (modelId: string) => void;
  onCancelDownload: (modelId: string) => void;
  onOpenChat: () => void;
  onOpenCatalog: () => void;
  onOpenCustomCatalog: () => void;
}

export function LocalRuntimePane({
  inventory,
  sup,
  isModelBusy,
  copiedDeviceField,
  searchQuery = "",
  onCopyDeviceField,
  onLoadModel,
  onUnloadModel,
  onUpdateInferenceSettings,
  onSetModelContextOverride,
  onUpdateEngineConfig,
  onSetModelInferenceOverride,
  onOpenRuntimeSettings,
  onDeleteModel,
  onCatalogDownload,
  onCancelDownload,
  onOpenChat,
  onOpenCatalog,
  onOpenCustomCatalog,
}: LocalRuntimePaneProps) {
  const [runtimeOpen, setRuntimeOpen] = useState(false);
  const [expandedModelIds, setExpandedModelIds] = useState<
    Record<string, boolean>
  >({});
  const [confirmDeleteModelId, setConfirmDeleteModelId] = useState<
    string | null
  >(null);

  const hw = inventory.hardware;
  const isAndroid = hw.platform === "android";
  const runtimeName = isAndroid ? "LiteRT-LM" : "llama-server";
  const totalDiskBytes = inventory.installed.reduce(
    (acc, m) => acc + m.size_bytes,
    0,
  );

  const activeDownloadIds = new Set(
    inventory.downloads
      .filter(
        (d) =>
          d.state === "downloading" ||
          d.state === "resolving_metadata" ||
          d.state === "verifying_sha256",
      )
      .map((d) => d.model_id),
  );

  const activeInstalledModel: InstalledModel | null =
    sup.state === "ready" && sup.loaded_model_id
      ? (inventory.installed.find((m) => m.model_id === sup.loaded_model_id) ??
        null)
      : null;

  const q = searchQuery.trim().toLowerCase();
  const matchesQuery = (m: InstalledModel) =>
    !q ||
    m.display_name.toLowerCase().includes(q) ||
    m.model_id.toLowerCase().includes(q) ||
    m.quantization.toLowerCase().includes(q);

  const activeMatchesQuery =
    activeInstalledModel != null && matchesQuery(activeInstalledModel);

  const standbyInstalled = inventory.installed
    .filter(
      (m) =>
        (!activeInstalledModel ||
          m.model_id !== activeInstalledModel.model_id) &&
        matchesQuery(m),
    )
    .sort((a, b) => a.display_name.localeCompare(b.display_name));

  const loadedDisplayName =
    sup.loaded_model_id &&
    (activeInstalledModel?.display_name ?? sup.loaded_model_id);

  const supPillTone =
    sup.state === "ready"
      ? "emerald"
      : sup.state === "starting"
        ? "amber"
        : sup.state === "error"
          ? "rose"
          : "neutral";

  const activeTokPerSec =
    activeInstalledModel?.bench_tok_per_sec ?? sup.last_tok_per_sec;

  const supPillLabel =
    sup.state === "ready"
      ? activeTokPerSec != null
        ? `ACTIVE · ${activeTokPerSec.toFixed(1)} tok/s`
        : "ACTIVE"
      : sup.state === "starting"
        ? "STARTING…"
        : sup.state === "error"
          ? "ERROR"
          : "IDLE";

  const idleHeadline =
    sup.state === "starting"
      ? `Loading ${loadedDisplayName ?? "model"}…`
      : sup.state === "error"
        ? "Local runtime needs attention"
        : inventory.installed.length > 0
          ? "No model loaded"
          : "Ready for your first local model";

  const toggleModelExpanded = (modelId: string) => {
    setExpandedModelIds((prev) => ({ ...prev, [modelId]: !prev[modelId] }));
  };

  const canAddVision = (m: InstalledModel) =>
    !m.mmproj_path &&
    !activeDownloadIds.has(m.model_id) &&
    inventory.catalog.some(
      (c) => c.entry.model_id === m.model_id && Boolean(c.entry.mmproj),
    );

  const currentCtxOverride = inventory.context_length_override ?? null;
  const modelCtxOverrides = inventory.model_context_overrides ?? {};
  const modelEffectiveContexts = inventory.model_effective_contexts ?? {};
  const modelInferenceOverrides = inventory.model_inference_overrides ?? {};
  const currentKvQuant: KvCacheQuant = inventory.kv_cache_quant ?? "balanced";
  const currentEngine: InferenceEngineConfig = inventory.inference_engine ?? {
    gpu_offload: { mode: "auto" },
    cpu_threads: null,
    flash_attention: "auto",
    speculative_decoding: "auto",
    extra_args: [],
    android_accelerator: "auto",
  };
  const isUpdatingSettings =
    isModelBusy === "__settings__" || isModelBusy === "__engine__";
  const androidSupports32k =
    hw.total_ram_mb >= 12_000 && hw.usable_mem_mb >= 3_500;
  const androidSupports64k =
    hw.total_ram_mb >= 15_000 && hw.usable_mem_mb >= 6_000;
  const ctxOptions = isAndroid
    ? [
        { value: "auto", label: "Auto" },
        { value: "4096", label: "4K" },
        { value: "8192", label: "8K" },
        { value: "16384", label: "16K" },
        ...(androidSupports32k ? [{ value: "32768", label: "32K" }] : []),
        ...(androidSupports64k ? [{ value: "65536", label: "64K" }] : []),
      ]
    : [
        { value: "auto", label: "Auto" },
        { value: "32768", label: "32K" },
        { value: "65536", label: "64K" },
        { value: "131072", label: "128K" },
        { value: "262144", label: "256K" },
      ];
  const perModelCtxOptions = [
    { value: "default", label: "Default" },
    ...ctxOptions.filter((o) => o.value !== "auto"),
  ];
  const selectedCtxValue =
    currentCtxOverride != null ? String(currentCtxOverride) : "auto";
  const isMacDefaultMetalLimit =
    hw.platform === "macos" &&
    hw.total_ram_mb >= 24_576 &&
    hw.usable_mem_mb <= Math.round((hw.total_ram_mb * 76) / 100);

  const renderRuntimeDrawer = () => (
    <div className="px-4 sm:px-5 pb-4 pt-3 border-t border-zinc-800/80 bg-zinc-950/45 space-y-3 text-xs">
      <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
        <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
          <div className="text-[0.6875rem] text-zinc-400">Accelerator</div>
          <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
            {hw.gpu_name}
          </div>
        </div>
        <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
          <div className="text-[0.6875rem] text-zinc-400">Usable / Total</div>
          <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
            {(hw.usable_mem_mb / 1024).toFixed(1)} /{" "}
            {(hw.total_ram_mb / 1024).toFixed(0)} GB
          </div>
        </div>
        <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
          <div className="text-[0.6875rem] text-zinc-400">
            Backend &amp; Tier
          </div>
          <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
            {hw.recommended_backend} · {hw.recommended_tier}
          </div>
        </div>
        <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
          <div className="text-[0.6875rem] text-zinc-400">Supervisor</div>
          <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
            {sup.endpoint ?? sup.state}
          </div>
        </div>
      </div>

      {/* Context Window & KV-Cache Controls */}
      <div className="rounded-xl bg-zinc-900/70 border border-zinc-800/80 p-3 space-y-2.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="min-w-0">
            <div className="text-xs font-medium text-zinc-200 flex items-center gap-1.5">
              Default Context Window
              {isUpdatingSettings && (
                <Loader2
                  className="h-3 w-3 animate-spin text-violet-400"
                  aria-hidden="true"
                />
              )}
            </div>
            <div className="text-[0.6875rem] text-zinc-400">
              {currentCtxOverride == null
                ? "Auto scales with available memory headroom"
                : `Pinned to ${Math.round(currentCtxOverride / 1024)}K tokens`}
              {sup.state === "ready"
                ? " · Applies on idle reload (never interrupts active generation)"
                : ""}
            </div>
          </div>

          <SegmentedControl
            size="sm"
            mono
            ariaLabel="Context window size"
            options={ctxOptions}
            value={selectedCtxValue}
            onChange={(val) => {
              if (isUpdatingSettings) return;
              const nextCtx = val === "auto" ? null : Number(val);
              if (nextCtx === currentCtxOverride) return;
              onUpdateInferenceSettings(nextCtx, currentKvQuant);
            }}
          />
        </div>

        {!isAndroid && (
          <div className="flex items-center justify-between gap-3 pt-2.5 border-t border-zinc-800/70">
            <div className="min-w-0">
              <div className="text-xs font-medium text-zinc-200">
                Compact KV Cache (<span className="font-mono">q4_0</span>)
              </div>
              <div className="text-[0.6875rem] text-zinc-400">
                Uses ~35% less KV-cache memory for larger contexts with a small
                long-context recall tradeoff.
              </div>
            </div>
            <Switch
              size="sm"
              label="Compact KV Cache (q4_0)"
              checked={currentKvQuant === "compact"}
              disabled={isUpdatingSettings}
              onChange={(checked) => {
                onUpdateInferenceSettings(
                  currentCtxOverride,
                  checked ? "compact" : "balanced",
                );
              }}
            />
          </div>
        )}

        {!isAndroid && (
          <div className="flex flex-wrap items-center justify-between gap-2 pt-2.5 border-t border-zinc-800/70">
            <div className="min-w-0">
              <div className="text-xs font-medium text-zinc-200">
                Flash Attention (<span className="font-mono">--flash-attn</span>)
              </div>
              <div className="text-[0.6875rem] text-zinc-400">
                Auto enables Flash Attention on supported GPUs and quantizations.
              </div>
            </div>
            <SegmentedControl
              size="sm"
              ariaLabel="Flash Attention mode"
              options={[
                { value: "auto", label: "Auto" },
                { value: "on", label: "On" },
                { value: "off", label: "Off" },
              ]}
              value={currentEngine.flash_attention}
              onChange={(val) => {
                if (isUpdatingSettings) return;
                const next = val as FlashAttentionMode;
                if (next === currentEngine.flash_attention) return;
                void onUpdateEngineConfig({
                  ...currentEngine,
                  flash_attention: next,
                });
              }}
            />
          </div>
        )}

        {!isAndroid && (
          <div className="flex flex-wrap items-center justify-between gap-2 pt-2.5 border-t border-zinc-800/70">
            <div className="min-w-0">
              <div className="text-xs font-medium text-zinc-200">
                Speculative Decoding (
                <span className="font-mono">--spec-type</span>)
              </div>
              <div className="text-[0.6875rem] text-zinc-400">
                Auto uses <span className="font-mono">draft-mtp</span> or{" "}
                <span className="font-mono">ngram-mod</span> on GPU for faster
                code/tool output.
              </div>
            </div>
            <SegmentedControl
              size="sm"
              ariaLabel="Speculative decoding mode"
              options={[
                { value: "auto", label: "Auto" },
                { value: "off", label: "Off" },
              ]}
              value={currentEngine.speculative_decoding}
              onChange={(val) => {
                if (isUpdatingSettings) return;
                const next = val as SpeculativeDecodingMode;
                if (next === currentEngine.speculative_decoding) return;
                void onUpdateEngineConfig({
                  ...currentEngine,
                  speculative_decoding: next,
                });
              }}
            />
          </div>
        )}

        {isMacDefaultMetalLimit && (
          <div className="pt-2 border-t border-zinc-800/70 text-[0.6875rem] text-zinc-400">
            macOS caps Metal wired memory at ~75% by default. Raising{" "}
            <code className="font-mono text-zinc-300">
              sudo sysctl iogpu.wired_limit_mb=
              {Math.round((hw.total_ram_mb * 85) / 100)}
            </code>{" "}
            unlocks extra unified memory for 128K–256K contexts.
          </div>
        )}

        {onOpenRuntimeSettings && (
          <div className="pt-2 border-t border-zinc-800/70 flex flex-wrap items-center justify-between gap-2 text-[0.6875rem] text-zinc-400">
            <span>
              Looking for{" "}
              {isAndroid
                ? "NPU/GPU/CPU accelerator or CPU thread limits"
                : "GPU offload, binary path, or extra CLI flags"}
              ?
            </span>
            <button
              type="button"
              onClick={onOpenRuntimeSettings}
              className="text-violet-300 hover:text-violet-200 underline underline-offset-2 shrink-0 transition"
            >
              Settings → Runtime &amp; Hardware
            </button>
          </div>
        )}
      </div>

      {inventory.llama_server ? (
        <CopyableField
          label={`${runtimeName} (${isAndroid ? "In-process" : inventory.llama_server.is_managed ? "Managed" : "System"})`}
          value={inventory.llama_server.path}
          copied={copiedDeviceField === "llama_bin"}
          onCopy={() =>
            onCopyDeviceField("llama_bin", inventory.llama_server!.path)
          }
          title={isAndroid ? "Copy runtime identifier" : "Copy binary path"}
          className="bg-zinc-900/70"
        />
      ) : (
        <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-3 py-2">
          <span className="text-zinc-400 shrink-0">{runtimeName}</span>
          <span className="font-mono text-amber-300">
            {isAndroid ? "Unavailable" : "Not found (install llama.cpp)"}
          </span>
        </div>
      )}
    </div>
  );

  const renderModelDetails = (m: InstalledModel, isLoaded: boolean) => {
    const fromLan = m.source_url?.startsWith("symphony-lan://");
    const isConfirmingDelete = confirmDeleteModelId === m.model_id;
    const isDeleting = isModelBusy === `__delete__:${m.model_id}`;
    const isSavingCtx = isModelBusy === `__ctx__:${m.model_id}`;
    const isSavingOverride = isModelBusy === `__override__:${m.model_id}`;
    const isExpanded = Boolean(expandedModelIds[m.model_id]);
    const pinnedCtx = modelCtxOverrides[m.model_id] ?? null;
    const modelCtxValue = pinnedCtx != null ? String(pinnedCtx) : "default";
    const modelOverride = modelInferenceOverrides[m.model_id] ?? {};
    const hasMmproj = Boolean(m.mmproj_path);
    const keepMmprojInRam = Boolean(modelOverride.no_mmproj_offload);
    const modelSpecValue = modelOverride.speculative_decoding ?? "default";

    return (
      <>
        {isConfirmingDelete && (
          <InlineConfirm
            variant="bar"
            prompt={`Delete ${formatBytes(m.size_bytes)} from disk?${isLoaded ? " The model will be unloaded first." : ""}`}
            confirmLabel="Confirm Delete"
            busy={isDeleting}
            onConfirm={() => {
              setConfirmDeleteModelId(null);
              onDeleteModel(m.model_id);
            }}
            onCancel={() => setConfirmDeleteModelId(null)}
          />
        )}

        {isExpanded && (
          <div className="px-4 sm:px-5 pb-4 pt-3 border-t border-zinc-800/60 bg-zinc-950/35 space-y-3 text-xs">
            <div className="rounded-xl bg-zinc-900/70 border border-zinc-800/80 p-3 flex flex-wrap items-center justify-between gap-2">
              <div className="min-w-0">
                <div className="text-xs font-medium text-zinc-200 flex items-center gap-1.5">
                  Context Window
                  {isSavingCtx && (
                    <Loader2
                      className="h-3 w-3 animate-spin text-violet-400"
                      aria-hidden="true"
                    />
                  )}
                </div>
                <div className="text-[0.6875rem] text-zinc-400">
                  {pinnedCtx != null
                    ? `Pinned to ${Math.round(pinnedCtx / 1024)}K for this model`
                    : currentCtxOverride != null
                      ? `Inherits runtime default (${Math.round(currentCtxOverride / 1024)}K)`
                      : `Inherits runtime Auto (${Math.round((modelEffectiveContexts[m.model_id] ?? m.recommended_context) / 1024)}K on this device)`}
                  {!isLoaded
                    ? " · Saves without loading"
                    : " · Deferred if generating"}
                </div>
              </div>
              <SegmentedControl
                size="sm"
                mono
                ariaLabel={`Context window for ${m.display_name}`}
                options={perModelCtxOptions}
                value={modelCtxValue}
                onChange={(val) => {
                  if (isSavingCtx) return;
                  const nextCtx = val === "default" ? null : Number(val);
                  if (nextCtx === pinnedCtx) return;
                  onSetModelContextOverride(m.model_id, nextCtx);
                }}
              />
            </div>

            {!isAndroid && (
              <div className="rounded-xl bg-zinc-900/70 border border-zinc-800/80 p-3 space-y-2.5">
                {hasMmproj && (
                  <div className="flex items-center justify-between gap-3">
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-zinc-200 flex items-center gap-1.5">
                        Keep Vision Projector in Host RAM (
                        <span className="font-mono">--no-mmproj-offload</span>)
                        {isSavingOverride && (
                          <Loader2
                            className="h-3 w-3 animate-spin text-violet-400"
                            aria-hidden="true"
                          />
                        )}
                      </div>
                      <div className="text-[0.6875rem] text-zinc-400">
                        Prevents the multimodal projector from crowding LLM
                        layers out of VRAM.
                      </div>
                    </div>
                    <Switch
                      size="sm"
                      label={`Keep vision projector in host RAM for ${m.display_name}`}
                      checked={keepMmprojInRam}
                      disabled={isSavingOverride}
                      onChange={(checked) => {
                        const next: ModelInferenceOverride = {
                          ...modelOverride,
                          no_mmproj_offload: checked ? true : null,
                        };
                        const isEmpty =
                          next.no_mmproj_offload == null &&
                          next.speculative_decoding == null;
                        onSetModelInferenceOverride(
                          m.model_id,
                          isEmpty ? null : next,
                        );
                      }}
                    />
                  </div>
                )}

                <div
                  className={`flex flex-wrap items-center justify-between gap-2 ${hasMmproj ? "pt-2.5 border-t border-zinc-800/70" : ""}`}
                >
                  <div className="min-w-0">
                    <div className="text-xs font-medium text-zinc-200 flex items-center gap-1.5">
                      Speculative Decoding Override
                      {!hasMmproj && isSavingOverride && (
                        <Loader2
                          className="h-3 w-3 animate-spin text-violet-400"
                          aria-hidden="true"
                        />
                      )}
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400">
                      Disable only for this GGUF if it misbehaves with{" "}
                      <span className="font-mono">ngram-mod</span> /{" "}
                      <span className="font-mono">draft-mtp</span>.
                    </div>
                  </div>
                  <SegmentedControl
                    size="sm"
                    ariaLabel={`Speculative decoding override for ${m.display_name}`}
                    options={[
                      { value: "default", label: "Default" },
                      { value: "off", label: "Off" },
                    ]}
                    value={modelSpecValue}
                    onChange={(val) => {
                      if (isSavingOverride) return;
                      const nextSpec: SpeculativeDecodingMode | null =
                        val === "off" ? "off" : null;
                      if (nextSpec === (modelOverride.speculative_decoding ?? null)) {
                        return;
                      }
                      const next: ModelInferenceOverride = {
                        ...modelOverride,
                        speculative_decoding: nextSpec,
                      };
                      const isEmpty =
                        next.no_mmproj_offload == null &&
                        next.speculative_decoding == null;
                      onSetModelInferenceOverride(
                        m.model_id,
                        isEmpty ? null : next,
                      );
                    }}
                  />
                </div>
              </div>
            )}

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
              <CopyableField
                label="SHA-256"
                value={m.sha256}
                copied={copiedDeviceField === `model_sha_${m.model_id}`}
                onCopy={() =>
                  onCopyDeviceField(`model_sha_${m.model_id}`, m.sha256)
                }
                title="Copy SHA-256"
              />

              <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-3 py-2">
                <span className="text-zinc-400 shrink-0">Source</span>
                <span className="font-mono text-zinc-300 truncate">
                  {fromLan
                    ? "LAN mTLS Peer Cache"
                    : m.source_url
                      ? "Remote Download"
                      : "Local File Import"}
                </span>
              </div>

              <CopyableField
                label="File Path"
                value={m.file_path}
                copied={copiedDeviceField === `model_path_${m.model_id}`}
                onCopy={() =>
                  onCopyDeviceField(`model_path_${m.model_id}`, m.file_path)
                }
                title="Copy local model path"
                className="sm:col-span-2"
              />
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-zinc-800/60">
              <span className="text-[0.6875rem] text-zinc-500">
                Installed {new Date(m.installed_at).toLocaleDateString()}
              </span>
              <button
                type="button"
                disabled={isDeleting}
                onClick={() =>
                  setConfirmDeleteModelId(
                    isConfirmingDelete ? null : m.model_id,
                  )
                }
                className={`inline-flex items-center gap-1 px-2 py-1 rounded-full text-xs transition disabled:opacity-50 ${
                  isConfirmingDelete
                    ? "bg-rose-500/15 text-rose-300 border border-rose-500/35"
                    : "text-zinc-400 hover:text-rose-300 hover:bg-rose-500/10"
                }`}
                title="Remove installed model"
              >
                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                Remove from disk
              </button>
            </div>
          </div>
        )}
      </>
    );
  };

  const activeIsDeleting =
    activeInstalledModel != null &&
    isModelBusy === `__delete__:${activeInstalledModel.model_id}`;
  const activeFromLan =
    activeInstalledModel?.source_url?.startsWith("symphony-lan://") ?? false;
  const activeCtxK = Math.round(
    (sup.context_length ?? activeInstalledModel?.recommended_context ?? 0) /
      1024,
  );
  const activeConfiguredCtx =
    activeInstalledModel != null
      ? (modelCtxOverrides[activeInstalledModel.model_id] ?? currentCtxOverride)
      : currentCtxOverride;
  const activePendingCtxReload =
    activeInstalledModel != null &&
    sup.state === "ready" &&
    activeConfiguredCtx != null &&
    sup.context_length != null &&
    activeConfiguredCtx !== sup.context_length;
  const activeExpanded =
    activeInstalledModel != null &&
    Boolean(expandedModelIds[activeInstalledModel.model_id]);

  return (
    <div className="max-w-3xl mx-auto space-y-4">
      {/* 1. Unified Active Model & Runtime Stage */}
      {sup.state === "ready" ? (
        <div className="rounded-2xl border border-emerald-500/35 bg-zinc-900/50 overflow-hidden">
          <div className="p-5 space-y-4">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="min-w-0 flex-1 space-y-1.5">
                <div className="flex flex-wrap items-center gap-1.5">
                  <StatusPill
                    tone="emerald"
                    mono
                    dotColor="bg-emerald-400"
                    pulse
                    className="py-1"
                  >
                    {supPillLabel}
                  </StatusPill>
                  {activeInstalledModel && (
                    <MetaTag mono>{activeInstalledModel.quantization}</MetaTag>
                  )}
                  {activeFromLan && <MetaTag tone="violet">LAN Cached</MetaTag>}
                  {activeInstalledModel?.supports_vision && (
                    <MetaTag tone="violet">
                      <Eye
                        className="h-3 w-3 inline mr-0.5"
                        aria-hidden="true"
                      />
                      Vision
                    </MetaTag>
                  )}
                  {activeInstalledModel?.supports_audio && (
                    <MetaTag tone="emerald">
                      <Mic
                        className="h-3 w-3 inline mr-0.5"
                        aria-hidden="true"
                      />
                      Audio
                    </MetaTag>
                  )}
                  {!inventory.llama_server && (
                    <MetaTag tone="amber">
                      {isAndroid
                        ? "LiteRT-LM unavailable"
                        : "llama-server missing"}
                    </MetaTag>
                  )}
                </div>

                <h3 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100 break-words">
                  {loadedDisplayName ?? "Local model ready"}
                </h3>

                <p className="text-xs font-mono text-zinc-400">
                  {activeInstalledModel
                    ? `${activeInstalledModel.param_billions}B · ${formatBytes(activeInstalledModel.size_bytes)}`
                    : runtimeName}
                  {activeCtxK > 0 ? ` · ${activeCtxK}k ctx` : ""}
                  {sup.pid ? ` · PID ${sup.pid}` : ""}
                </p>
              </div>

              <div className="flex flex-wrap items-center gap-2 shrink-0">
                {activePendingCtxReload && activeInstalledModel && (
                  <button
                    type="button"
                    disabled={isModelBusy === activeInstalledModel.model_id}
                    onClick={() => onLoadModel(activeInstalledModel.model_id)}
                    title={`Reload to apply ${Math.round(activeConfiguredCtx! / 1024)}K context window`}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-full border border-amber-400/35 bg-amber-500/15 hover:bg-amber-500/25 disabled:opacity-50 text-amber-200 text-xs font-medium transition"
                  >
                    <RefreshCw
                      className={`h-3.5 w-3.5 ${isModelBusy === activeInstalledModel.model_id ? "animate-spin" : ""}`}
                      aria-hidden="true"
                    />
                    Reload ({Math.round(activeConfiguredCtx! / 1024)}K)
                  </button>
                )}

                {activeInstalledModel && canAddVision(activeInstalledModel) && (
                  <button
                    type="button"
                    onClick={() =>
                      onCatalogDownload(activeInstalledModel.model_id)
                    }
                    title="Download multimodal vision/audio projector (keeps existing weights)"
                    className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-full border border-violet-500/35 bg-violet-500/15 hover:bg-violet-500/25 text-violet-200 text-xs font-medium transition"
                  >
                    <Eye className="h-3.5 w-3.5" aria-hidden="true" />
                    Add Vision
                  </button>
                )}

                <button
                  type="button"
                  onClick={onOpenChat}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                >
                  <TerminalSquare className="h-3.5 w-3.5" aria-hidden="true" />
                  Open Chat
                </button>

                <button
                  type="button"
                  disabled={isModelBusy === "__unload__" || activeIsDeleting}
                  onClick={onUnloadModel}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-200 text-xs font-medium transition"
                  title={
                    isAndroid
                      ? "Stop LiteRT-LM and free RAM"
                      : "Stop llama-server and free RAM/VRAM"
                  }
                >
                  <Power
                    className="h-3.5 w-3.5 text-rose-400"
                    aria-hidden="true"
                  />
                  Unload
                </button>
              </div>
            </div>

            {sup.last_error && (
              <Banner variant="error" message={sup.last_error} />
            )}

            <div className="flex flex-wrap items-center justify-between gap-2 pt-3 border-t border-zinc-800/80 text-xs">
              {activeInstalledModel ? (
                <button
                  type="button"
                  onClick={() =>
                    toggleModelExpanded(activeInstalledModel.model_id)
                  }
                  className="inline-flex items-center gap-1 px-2 py-1 -ml-2 rounded-full text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 transition"
                >
                  {activeExpanded ? "Hide model spec" : "Model spec & SHA-256"}
                  {activeExpanded ? (
                    <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                  ) : (
                    <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                </button>
              ) : (
                <span className="text-[0.6875rem] font-mono text-zinc-500">
                  {runtimeName}
                </span>
              )}

              <button
                type="button"
                onClick={() => setRuntimeOpen((prev) => !prev)}
                className="inline-flex items-center gap-1.5 px-2 py-1 -mr-2 rounded-full text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 transition"
              >
                <StatusDot
                  tone={inventory.llama_server ? "emerald" : "amber"}
                />
                <span className="font-mono">
                  {hw.recommended_backend} ·{" "}
                  {(hw.usable_mem_mb / 1024).toFixed(1)}/
                  {(hw.total_ram_mb / 1024).toFixed(0)} GB
                </span>
                <span className="hidden sm:inline text-zinc-500">·</span>
                <span className="hidden sm:inline">
                  {runtimeOpen ? "Hide runtime" : "Inspect runtime"}
                </span>
                {runtimeOpen ? (
                  <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                ) : (
                  <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                )}
              </button>
            </div>
          </div>

          {activeInstalledModel &&
            renderModelDetails(activeInstalledModel, true)}
          {runtimeOpen && renderRuntimeDrawer()}
        </div>
      ) : (
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden">
          <div className="p-5 space-y-4">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="space-y-1.5 min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
                  <StatusPill tone={supPillTone} mono className="py-1">
                    {supPillLabel}
                  </StatusPill>
                  <span className="font-mono">
                    {hw.recommended_backend} ·{" "}
                    {hw.recommended_tier.toUpperCase()} tier
                  </span>
                  {!inventory.llama_server && (
                    <MetaTag tone="amber">
                      {isAndroid
                        ? "LiteRT-LM unavailable"
                        : "llama-server missing"}
                    </MetaTag>
                  )}
                </div>

                <h3 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100">
                  {idleHeadline}
                </h3>

                <p className="text-xs text-zinc-400">
                  {hw.gpu_name} · {(hw.usable_mem_mb / 1024).toFixed(1)} /{" "}
                  {(hw.total_ram_mb / 1024).toFixed(0)} GB usable ·{" "}
                  {formatBytes(totalDiskBytes)} on disk
                </p>
              </div>

              <button
                type="button"
                onClick={() => setRuntimeOpen((prev) => !prev)}
                className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 text-xs font-medium transition shrink-0"
              >
                <StatusDot
                  tone={inventory.llama_server ? "emerald" : "amber"}
                />
                {runtimeOpen ? "Hide Runtime" : "Inspect Runtime"}
                {runtimeOpen ? (
                  <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                ) : (
                  <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                )}
              </button>
            </div>

            {sup.last_error && (
              <Banner variant="error" message={sup.last_error} />
            )}
          </div>

          {runtimeOpen && renderRuntimeDrawer()}
        </div>
      )}

      {/* 2. Active / Recent Downloads Queue */}
      {inventory.downloads.length > 0 && (
        <div className="rounded-2xl border border-violet-500/30 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
          <div className="px-4 py-3 flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <span className="text-xs font-semibold text-violet-200">
                Download Queue &amp; SHA-256 Verification
              </span>
              <span className="text-[0.6875rem] font-mono text-zinc-400">
                {activeDownloadIds.size} active
              </span>
            </div>
          </div>

          {inventory.downloads.map((dl) => {
            const pct =
              dl.total_bytes && dl.total_bytes > 0
                ? Math.min(
                    100,
                    Math.round((dl.bytes_downloaded / dl.total_bytes) * 100),
                  )
                : null;
            const isRunning = activeDownloadIds.has(dl.model_id);
            return (
              <div key={dl.model_id} className="p-4 space-y-2">
                <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                  <div className="flex flex-wrap items-center gap-2 min-w-0">
                    <span className="font-medium text-zinc-100 truncate">
                      {dl.display_name}
                    </span>
                    <MetaTag mono>{dl.state.replace(/_/g, " ")}</MetaTag>
                    {dl.source_peer && (
                      <StatusPill tone="emerald" bordered={false}>
                        <Wifi className="h-3 w-3" aria-hidden="true" />
                        LAN Pull · {dl.source_peer}
                      </StatusPill>
                    )}
                  </div>

                  <div className="flex items-center gap-3 shrink-0">
                    <span className="font-mono text-[0.6875rem] text-zinc-300">
                      {formatBytes(dl.bytes_downloaded)}
                      {dl.total_bytes
                        ? ` / ${formatBytes(dl.total_bytes)}`
                        : ""}
                      {pct !== null ? ` (${pct}%)` : ""}
                      {dl.speed_bps > 0
                        ? ` · ${formatBytes(dl.speed_bps)}/s`
                        : ""}
                    </span>
                    {isRunning && (
                      <button
                        type="button"
                        onClick={() => onCancelDownload(dl.model_id)}
                        className="inline-flex items-center gap-1 text-rose-300 hover:text-rose-200 transition"
                      >
                        <XCircle className="h-3.5 w-3.5" aria-hidden="true" />
                        Cancel
                      </button>
                    )}
                  </div>
                </div>

                {pct !== null && (
                  <div className="w-full h-1.5 rounded-full bg-zinc-800 overflow-hidden">
                    <div
                      className={`h-full transition-all duration-300 ${
                        dl.source_peer ? "bg-emerald-500" : "bg-violet-500"
                      }`}
                      style={{ width: `${pct}%` }}
                    />
                  </div>
                )}

                {dl.error && (
                  <p className="text-xs text-rose-300">{dl.error}</p>
                )}
              </div>
            );
          })}
        </div>
      )}

      {/* 3. Standby / Installed Local Models */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <span className="text-xs font-semibold text-zinc-200 truncate">
              {activeInstalledModel ? "Standby Models" : "Installed Models"}
            </span>
            <span className="text-[0.6875rem] font-mono text-zinc-400 shrink-0">
              {activeInstalledModel
                ? `${standbyInstalled.length} standby · ${formatBytes(totalDiskBytes)} total`
                : `${inventory.installed.length} local · ${formatBytes(totalDiskBytes)}`}
            </span>
          </div>

          <button
            type="button"
            onClick={onOpenCatalog}
            className="inline-flex items-center gap-1 px-2 py-1 rounded-full text-xs text-violet-300 hover:text-violet-200 hover:bg-violet-500/10 transition shrink-0"
          >
            <Plus className="h-3.5 w-3.5" aria-hidden="true" />
            Catalog
          </button>
        </div>

        {inventory.installed.length === 0 ? (
          <div className="p-6 text-center space-y-3">
            <div className="mx-auto h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-950/70 flex items-center justify-center text-zinc-400">
              <HardDriveDownload className="h-4 w-4" aria-hidden="true" />
            </div>
            <div className="space-y-1">
              <div className="text-xs font-medium text-zinc-200">
                {isAndroid
                  ? "No LiteRT-LM models installed on this device"
                  : "No GGUF models installed on this device"}
              </div>
              <p className="text-[0.6875rem] text-zinc-400 max-w-md mx-auto">
                Pull from a paired LAN peer, download from the curated catalog,
                or import a local {isAndroid ? ".litertlm / .task" : ".gguf"}{" "}
                file.
              </p>
            </div>
            <div className="flex flex-wrap items-center justify-center gap-2">
              <button
                type="button"
                onClick={onOpenCatalog}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
              >
                Browse Catalog
              </button>
              <button
                type="button"
                onClick={onOpenCustomCatalog}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 text-xs font-medium transition"
              >
                Custom Catalog
              </button>
            </div>
          </div>
        ) : standbyInstalled.length === 0 ? (
          <div className="px-4 py-5 flex flex-wrap items-center justify-between gap-3 text-xs">
            <span className="text-zinc-400">
              {q
                ? activeMatchesQuery
                  ? `Active model above matches "${searchQuery}".`
                  : `No installed models match "${searchQuery}".`
                : "Your only installed model is currently active above."}
            </span>
            {!q && (
              <div className="flex items-center gap-2 shrink-0">
                <button
                  type="button"
                  onClick={onOpenCatalog}
                  className="px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 text-xs font-medium transition"
                >
                  Browse Catalog
                </button>
                <button
                  type="button"
                  onClick={onOpenCustomCatalog}
                  className="px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 text-xs font-medium transition"
                >
                  Custom Catalog
                </button>
              </div>
            )}
          </div>
        ) : (
          standbyInstalled.map((m) => {
            const fromLan = m.source_url?.startsWith("symphony-lan://");
            const isExpanded = Boolean(expandedModelIds[m.model_id]);
            const isDeleting = isModelBusy === `__delete__:${m.model_id}`;

            return (
              <div key={m.model_id}>
                <div className="p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
                  <div className="flex items-start gap-3 min-w-0 flex-1">
                    <div className="hidden sm:flex h-8 w-8 rounded-xl border border-zinc-800 bg-zinc-950/70 text-zinc-400 items-center justify-center shrink-0 mt-0.5">
                      <Cpu className="h-4 w-4" aria-hidden="true" />
                    </div>

                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="text-xs font-semibold leading-snug text-zinc-100 break-words">
                          {m.display_name}
                        </span>
                        <span className="hidden sm:inline-flex">
                          <MetaTag mono>{m.quantization}</MetaTag>
                        </span>
                        {fromLan && <MetaTag tone="violet">LAN Cached</MetaTag>}
                        {m.supports_vision && (
                          <MetaTag tone="violet">
                            <Eye
                              className="h-3 w-3 inline mr-0.5"
                              aria-hidden="true"
                            />
                            Vision
                          </MetaTag>
                        )}
                        {m.supports_audio && (
                          <MetaTag tone="emerald">
                            <Mic
                              className="h-3 w-3 inline mr-0.5"
                              aria-hidden="true"
                            />
                            Audio
                          </MetaTag>
                        )}
                      </div>
                      <div className="text-[0.6875rem] text-zinc-400 font-mono">
                        <span className="sm:hidden">{m.quantization} · </span>
                        {m.param_billions}B · {formatBytes(m.size_bytes)} ·{" "}
                        {modelCtxOverrides[m.model_id] != null
                          ? `${Math.round(modelCtxOverrides[m.model_id] / 1024)}k ctx (pinned)`
                          : `${Math.round((modelEffectiveContexts[m.model_id] ?? m.recommended_context) / 1024)}k ctx`}
                        {m.bench_tok_per_sec
                          ? ` · ${m.bench_tok_per_sec.toFixed(1)} tok/s`
                          : ""}
                      </div>
                    </div>
                  </div>

                  <div className="flex items-center gap-2 shrink-0">
                    {canAddVision(m) && (
                      <button
                        type="button"
                        onClick={() => onCatalogDownload(m.model_id)}
                        title="Download multimodal vision/audio projector (keeps existing weights)"
                        className="inline-flex items-center gap-1 px-2 py-1 rounded-full border border-violet-500/35 bg-violet-500/15 hover:bg-violet-500/25 text-violet-200 text-xs font-medium transition"
                      >
                        <Eye className="h-3.5 w-3.5" aria-hidden="true" />
                        <span>Add Vision</span>
                      </button>
                    )}

                    <button
                      type="button"
                      disabled={isModelBusy === m.model_id || isDeleting}
                      onClick={() => onLoadModel(m.model_id)}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                    >
                      {isModelBusy === m.model_id ? (
                        <Loader2
                          className="h-3.5 w-3.5 animate-spin"
                          aria-hidden="true"
                        />
                      ) : (
                        <Play className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                      {sup.state === "ready" ? "Switch" : "Load"}
                    </button>

                    <button
                      type="button"
                      onClick={() => toggleModelExpanded(m.model_id)}
                      className="inline-flex items-center gap-1 px-2 py-1.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-xs text-zinc-300 transition"
                      title={
                        isExpanded ? "Hide model details" : "Show model details"
                      }
                      aria-label={
                        isExpanded ? "Hide model details" : "Show model details"
                      }
                    >
                      <span>{isExpanded ? "Hide" : "Details"}</span>
                      {isExpanded ? (
                        <ChevronDown
                          className="h-3.5 w-3.5"
                          aria-hidden="true"
                        />
                      ) : (
                        <ChevronRight
                          className="h-3.5 w-3.5"
                          aria-hidden="true"
                        />
                      )}
                    </button>
                  </div>
                </div>

                {renderModelDetails(m, false)}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
