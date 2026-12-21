import { useState, type FormEvent } from "react";
import {
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Cpu,
  Download,
  Eye,
  FolderOpen,
  HardDriveDownload,
  Loader2,
  Mic,
  Play,
  Power,
  TerminalSquare,
  Trash2,
  Wifi,
  XCircle,
} from "lucide-react";
import { formatBytes } from "../api";
import type { ModelsInventorySnapshot, SupervisorStatus } from "../types";
import { Banner } from "./ui/Banner";
import { FitBadgePill, MetaTag, StatusDot, StatusPill } from "./ui/Badge";
import { CopyableField } from "./ui/CopyableField";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";

export interface ModelsViewProps {
  inventory: ModelsInventorySnapshot;
  sup: SupervisorStatus;
  isModelBusy: string | null;
  customUrl: string;
  customName: string;
  customSha256: string;
  localGgufPath: string;
  copiedDeviceField: string | null;
  onSetCustomUrl: (value: string) => void;
  onSetCustomName: (value: string) => void;
  onSetCustomSha256: (value: string) => void;
  onSetLocalGgufPath: (value: string) => void;
  onCopyDeviceField: (field: string, value: string) => void;
  onLoadModel: (modelId: string) => void;
  onUnloadModel: () => void;
  onDeleteModel: (modelId: string) => void;
  onCatalogDownload: (modelId: string) => void;
  onCancelDownload: (modelId: string) => void;
  onCustomDownload: (e: FormEvent) => Promise<boolean>;
  onImportLocal: (e: FormEvent) => Promise<boolean>;
  onPickAndImportLocal: () => Promise<boolean>;
  onOpenChat: () => void;
}

export function ModelsView({
  inventory,
  sup,
  isModelBusy,
  customUrl,
  customName,
  customSha256,
  localGgufPath,
  copiedDeviceField,
  onSetCustomUrl,
  onSetCustomName,
  onSetCustomSha256,
  onSetLocalGgufPath,
  onCopyDeviceField,
  onLoadModel,
  onUnloadModel,
  onDeleteModel,
  onCatalogDownload,
  onCancelDownload,
  onCustomDownload,
  onImportLocal,
  onPickAndImportLocal,
  onOpenChat,
}: ModelsViewProps) {
  const [modelsRuntimeOpen, setModelsRuntimeOpen] = useState(false);
  const [expandedModelIds, setExpandedModelIds] = useState<
    Record<string, boolean>
  >({});
  const [confirmDeleteModelId, setConfirmDeleteModelId] = useState<
    string | null
  >(null);
  const [catalogFilter, setCatalogFilter] = useState<"all" | "fits" | "lan">(
    "all",
  );
  const [customUrlOpen, setCustomUrlOpen] = useState(false);
  const [importLocalOpen, setImportLocalOpen] = useState(false);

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
  const sortedInstalled = [...inventory.installed].sort((a, b) => {
    const aLoaded =
      sup.state === "ready" && sup.loaded_model_id === a.model_id ? 1 : 0;
    const bLoaded =
      sup.state === "ready" && sup.loaded_model_id === b.model_id ? 1 : 0;
    if (aLoaded !== bLoaded) return bLoaded - aLoaded;
    return a.display_name.localeCompare(b.display_name);
  });

  const hasLoadedInstalledRow =
    sup.state === "ready" &&
    sortedInstalled.some((m) => m.model_id === sup.loaded_model_id);

  const lanAvailableCount = inventory.catalog.filter(
    (c) => !c.is_installed && c.lan_peers && c.lan_peers.length > 0,
  ).length;

  const effectiveFilter =
    catalogFilter === "lan" && lanAvailableCount === 0 ? "all" : catalogFilter;

  const filteredCatalog = inventory.catalog.filter((item) => {
    if (effectiveFilter === "fits") {
      return item.fit_badge !== "too_large";
    }
    if (effectiveFilter === "lan") {
      return (
        !item.is_installed && item.lan_peers && item.lan_peers.length > 0
      );
    }
    return true;
  });

  const heroHeadline =
    sup.state === "ready"
      ? `${sup.loaded_model_name || sup.loaded_model_id || "Local model"} is loaded and ready`
      : sup.state === "starting"
        ? `Starting ${sup.loaded_model_name || sup.loaded_model_id || "local model"}…`
        : sup.state === "error"
          ? "Local inference runtime encountered an error"
          : inventory.installed.length > 0
            ? `No model loaded — ${inventory.installed.length} installed locally`
            : "No models installed yet — choose one below";

  const supPillTone =
    sup.state === "ready"
      ? "emerald"
      : sup.state === "starting"
        ? "amber"
        : sup.state === "error"
          ? "rose"
          : "neutral";

  const supPillLabel =
    sup.state === "ready"
      ? "READY"
      : sup.state === "starting"
        ? "LOADING"
        : sup.state === "error"
          ? "ERROR"
          : "STANDBY";

  const toggleModelExpanded = (modelId: string) => {
    setExpandedModelIds((prev) => ({
      ...prev,
      [modelId]: !prev[modelId],
    }));
  };

  return (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      {/* 1. Calm Inference Runtime Hero Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 md:p-6 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-1 min-w-0">
            <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
              <span className="font-medium text-zinc-300">Local Inference</span>
              <span>·</span>
              <span className="font-mono">
                {hw.recommended_backend} · {hw.recommended_tier.toUpperCase()}{" "}
                tier
              </span>
              {!inventory.llama_server && (
                <MetaTag tone="amber">
                  {isAndroid ? "LiteRT-LM unavailable" : "llama-server missing"}
                </MetaTag>
              )}
            </div>
            <h3 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100">
              {heroHeadline}
            </h3>
            <p className="text-xs text-zinc-400">
              {hw.gpu_name} · {(hw.usable_mem_mb / 1024).toFixed(1)} /{" "}
              {(hw.total_ram_mb / 1024).toFixed(0)} GB usable ·{" "}
              {formatBytes(totalDiskBytes)} on disk
              {sup.state === "ready" && sup.last_tok_per_sec != null
                ? ` · ${sup.last_tok_per_sec.toFixed(1)} tok/s`
                : ""}
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2 shrink-0">
            <StatusPill
              tone={supPillTone}
              mono
              dotColor={sup.state === "ready" ? "bg-emerald-400" : undefined}
              pulse={sup.state === "ready"}
              className="py-1"
            >
              {supPillLabel}
            </StatusPill>

            {sup.state === "ready" && !hasLoadedInstalledRow && (
              <button
                type="button"
                disabled={isModelBusy === "__unload__"}
                onClick={onUnloadModel}
                className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
                title={isAndroid ? "Stop LiteRT-LM and free RAM" : "Stop llama-server and free RAM/VRAM"}
              >
                <Power className="h-3.5 w-3.5 text-rose-400" aria-hidden="true" />
                Unload
              </button>
            )}
          </div>
        </div>

        {sup.last_error && <Banner variant="error" message={sup.last_error} />}

        {/* Collapsible Hardware & Runtime Summary */}
        <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/60 overflow-hidden">
          <button
            type="button"
            onClick={() => setModelsRuntimeOpen((prev) => !prev)}
            className="w-full px-3.5 py-2.5 flex items-center justify-between gap-2 text-xs hover:bg-zinc-900/50 transition"
          >
            <span className="inline-flex items-center gap-2 font-medium text-zinc-200 text-left">
              <StatusDot
                tone={inventory.llama_server ? "emerald" : "amber"}
              />
              {inventory.llama_server
                ? `${runtimeName} ready (${isAndroid ? "In-process" : inventory.llama_server.is_managed ? "Managed" : "System"}) · ${sup.context_length ? `${Math.round(sup.context_length / 1024)}k ctx` : `${hw.recommended_tier} tier`}${sup.pid ? ` · PID ${sup.pid}` : ""}`
                : isAndroid
                  ? "LiteRT-LM runtime unavailable on this device"
                  : "llama-server binary not found — install llama.cpp to run local models"}
            </span>
            <span className="inline-flex items-center gap-1 text-zinc-400 shrink-0">
              {modelsRuntimeOpen ? "Hide" : "Inspect"}
              {modelsRuntimeOpen ? (
                <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </span>
          </button>

          {modelsRuntimeOpen && (
            <div className="px-3.5 pb-3.5 pt-2.5 border-t border-zinc-800/80 space-y-2.5 text-xs">
              <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                  <div className="text-[0.6875rem] text-zinc-400">Accelerator</div>
                  <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
                    {hw.gpu_name}
                  </div>
                </div>
                <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                  <div className="text-[0.6875rem] text-zinc-400">
                    Usable / Total
                  </div>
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

              {inventory.llama_server ? (
                <CopyableField
                  label={runtimeName}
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
          )}
        </div>
      </div>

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

      {/* 3. Installed Local Models (Grouped Quiet Card) */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <span className="text-xs font-semibold text-zinc-200 truncate">
              Installed Models
            </span>
            <span className="text-[0.6875rem] font-mono text-zinc-400 shrink-0">
              {inventory.installed.length} local · {formatBytes(totalDiskBytes)}
            </span>
          </div>
          {sup.state === "ready" && (
            <button
              type="button"
              onClick={onOpenChat}
              className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-xs text-zinc-300 transition shrink-0"
            >
              <TerminalSquare className="h-3 w-3 text-violet-400" aria-hidden="true" />
              Open Chat
            </button>
          )}
        </div>

        {sortedInstalled.length === 0 ? (
          <div className="p-6 text-center space-y-2">
            <div className="mx-auto h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-950/70 flex items-center justify-center text-zinc-400">
              <HardDriveDownload className="h-4 w-4" aria-hidden="true" />
            </div>
            <div className="text-xs font-medium text-zinc-200">
              {isAndroid
                ? "No LiteRT-LM models installed on this device"
                : "No GGUF models installed on this device"}
            </div>
            <p className="text-[0.6875rem] text-zinc-400 max-w-md mx-auto">
              Pull from a paired LAN peer or download from the curated catalog
              below, or import an existing local{" "}
              <span className="font-mono">
                {isAndroid ? ".litertlm / .task" : ".gguf"}
              </span>{" "}
              file.
            </p>
          </div>
        ) : (
          sortedInstalled.map((m) => {
            const isLoaded =
              sup.state === "ready" && sup.loaded_model_id === m.model_id;
            const fromLan = m.source_url?.startsWith("symphony-lan://");
            const isExpanded = Boolean(expandedModelIds[m.model_id]);
            const isConfirmingDelete = confirmDeleteModelId === m.model_id;
            const isDeleting = isModelBusy === `__delete__:${m.model_id}`;
            const activeTokPerSec =
              m.bench_tok_per_sec ?? sup.last_tok_per_sec;

            return (
              <div key={m.model_id}>
                {isLoaded ? (
                  <div className="p-4 bg-emerald-500/[0.04] space-y-3">
                    <div className="flex items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-1.5 text-[0.6875rem] font-mono font-medium text-emerald-300">
                        <StatusDot tone="emerald" pulse />
                        LOADED
                        {activeTokPerSec != null
                          ? ` · ${activeTokPerSec.toFixed(1)} tok/s`
                          : ""}
                      </span>

                      <button
                        type="button"
                        disabled={isModelBusy === "__unload__" || isDeleting}
                        onClick={onUnloadModel}
                        className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-200 text-xs font-medium transition shrink-0"
                        title={isAndroid ? "Stop LiteRT-LM and free RAM" : "Stop llama-server and free RAM/VRAM"}
                      >
                        <Power className="h-3.5 w-3.5 text-rose-400" aria-hidden="true" />
                        Unload
                      </button>
                    </div>

                    <div className="flex items-start gap-3 min-w-0">
                      <div className="hidden sm:flex h-8 w-8 rounded-xl border border-emerald-500/35 bg-emerald-500/10 text-emerald-300 items-center justify-center shrink-0 mt-0.5">
                        <Cpu className="h-4 w-4" aria-hidden="true" />
                      </div>

                      <div className="min-w-0 flex-1 space-y-1.5">
                        <div className="text-sm font-semibold leading-snug text-zinc-100 break-words">
                          {m.display_name}
                        </div>
                        <div className="flex flex-wrap items-center gap-1.5 text-[0.6875rem] font-mono text-zinc-400">
                          <MetaTag mono>{m.quantization}</MetaTag>
                          <span>
                            {m.param_billions}B · {formatBytes(m.size_bytes)} ·{" "}
                            {Math.round(m.recommended_context / 1024)}k ctx
                          </span>
                          {fromLan && (
                            <MetaTag tone="violet">LAN Cached</MetaTag>
                          )}
                        </div>
                      </div>
                    </div>

                    <div className="flex items-center justify-between gap-2 pt-2 border-t border-zinc-800/70">
                      <button
                        type="button"
                        disabled={isDeleting}
                        onClick={() =>
                          setConfirmDeleteModelId(
                            isConfirmingDelete ? null : m.model_id,
                          )
                        }
                        className={`inline-flex items-center gap-1 px-2 py-1 -ml-2 rounded-lg text-xs transition disabled:opacity-50 ${
                          isConfirmingDelete
                            ? "bg-rose-500/15 text-rose-300 border border-rose-500/35"
                            : "text-zinc-400 hover:text-rose-300 hover:bg-rose-500/10"
                        }`}
                        title="Remove installed model"
                      >
                        <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                        Remove
                      </button>

                      <button
                        type="button"
                        onClick={() => toggleModelExpanded(m.model_id)}
                        className="inline-flex items-center gap-1 px-2 py-1 -mr-2 rounded-lg text-xs text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 transition"
                      >
                        {isExpanded ? "Hide details" : "Model details"}
                        {isExpanded ? (
                          <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                        ) : (
                          <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                        )}
                      </button>
                    </div>
                  </div>
                ) : (
                  <div className="p-4 flex items-center justify-between gap-3">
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
                          {fromLan && (
                            <MetaTag tone="violet">LAN Cached</MetaTag>
                          )}
                          {m.supports_vision && (
                            <MetaTag tone="violet">
                              <Eye className="h-3 w-3 inline mr-0.5" aria-hidden="true" />
                              Vision
                            </MetaTag>
                          )}
                          {m.supports_audio && (
                            <MetaTag tone="emerald">
                              <Mic className="h-3 w-3 inline mr-0.5" aria-hidden="true" />
                              Audio
                            </MetaTag>
                          )}
                        </div>
                        <div className="text-[0.6875rem] text-zinc-400 font-mono">
                          <span className="sm:hidden">{m.quantization} · </span>
                          {m.param_billions}B · {formatBytes(m.size_bytes)} ·{" "}
                          {Math.round(m.recommended_context / 1024)}k ctx
                          {m.bench_tok_per_sec
                            ? ` · ${m.bench_tok_per_sec.toFixed(1)} tok/s`
                            : ""}
                        </div>
                      </div>
                    </div>

                    <div className="flex items-center gap-1.5 sm:gap-2 shrink-0">
                      {!m.mmproj_path &&
                        !activeDownloadIds.has(m.model_id) &&
                        inventory.catalog.some(
                          (c) =>
                            c.entry.model_id === m.model_id &&
                            Boolean(c.entry.mmproj),
                        ) && (
                          <button
                            type="button"
                            onClick={() => onCatalogDownload(m.model_id)}
                            title="Download multimodal vision/audio projector (keeps existing weights)"
                            className="inline-flex items-center gap-1 px-2 py-1 rounded-lg border border-sky-500/35 bg-sky-500/10 hover:bg-sky-500/20 text-sky-200 text-xs font-medium transition"
                          >
                            <Eye className="h-3.5 w-3.5" aria-hidden="true" />
                            <span className="hidden sm:inline">Add Vision</span>
                          </button>
                        )}
                      <button
                        type="button"
                        disabled={isModelBusy === m.model_id || isDeleting}
                        onClick={() => onLoadModel(m.model_id)}
                        className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                      >
                        {isModelBusy === m.model_id ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                        ) : (
                          <Play className="h-3.5 w-3.5" aria-hidden="true" />
                        )}
                        Load
                      </button>

                      <button
                        type="button"
                        disabled={isDeleting}
                        onClick={() =>
                          setConfirmDeleteModelId(
                            isConfirmingDelete ? null : m.model_id,
                          )
                        }
                        className={`inline-flex items-center gap-1 p-1.5 sm:px-2 sm:py-1 rounded-lg text-xs transition disabled:opacity-50 ${
                          isConfirmingDelete
                            ? "bg-rose-500/15 text-rose-300 border border-rose-500/35"
                            : "text-zinc-400 hover:text-rose-300 hover:bg-rose-500/10"
                        }`}
                        title="Remove installed model"
                        aria-label="Remove installed model"
                      >
                        <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                        <span className="hidden sm:inline">Remove</span>
                      </button>

                      <button
                        type="button"
                        onClick={() => toggleModelExpanded(m.model_id)}
                        className="inline-flex items-center gap-1 p-1.5 sm:px-2 sm:py-1 rounded-lg text-xs text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 transition"
                        title={
                          isExpanded
                            ? "Hide model details"
                            : "Show model details"
                        }
                        aria-label={
                          isExpanded
                            ? "Hide model details"
                            : "Show model details"
                        }
                      >
                        <span className="hidden sm:inline">
                          {isExpanded ? "Hide" : "Details"}
                        </span>
                        {isExpanded ? (
                          <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                        ) : (
                          <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                        )}
                      </button>
                    </div>
                  </div>
                )}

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
                  <div className="px-4 pb-4 pt-3 border-t border-zinc-800/60 bg-zinc-950/35 space-y-3 text-xs">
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
                        copied={
                          copiedDeviceField === `model_path_${m.model_id}`
                        }
                        onCopy={() =>
                          onCopyDeviceField(
                            `model_path_${m.model_id}`,
                            m.file_path,
                          )
                        }
                        title="Copy local model path"
                        className="sm:col-span-2"
                      />
                    </div>

                    <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-zinc-800/60">
                      <span className="text-[0.6875rem] text-zinc-500">
                        Installed{" "}
                        {new Date(m.installed_at).toLocaleDateString()}
                      </span>
                    </div>
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>

      {/* 4. Curated GGUF Catalog (Grouped Quiet Card with Filter Chips) */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <span className="text-xs font-semibold text-zinc-200">
              Curated Catalog
            </span>
            <span className="text-[0.6875rem] font-mono text-zinc-400">
              {filteredCatalog.length} models
              {lanAvailableCount > 0 ? ` · ${lanAvailableCount} on LAN` : ""}
            </span>
          </div>

          <SegmentedControl
            ariaLabel="Filter catalog models"
            value={effectiveFilter}
            onChange={setCatalogFilter}
            options={[
              { value: "all", label: "All" },
              { value: "fits", label: "Fits Device" },
              ...(lanAvailableCount > 0
                ? [{ value: "lan" as const, label: "On LAN" }]
                : []),
            ]}
          />
        </div>

        {filteredCatalog.length === 0 ? (
          <div className="p-5 text-center text-xs text-zinc-400">
            No catalog models match this filter.
          </div>
        ) : (
          filteredCatalog.map(
            ({ entry, fit_badge, is_installed, lan_peers }) => {
              const hasLanPeer = lan_peers && lan_peers.length > 0;
              const isDownloading = activeDownloadIds.has(entry.model_id);

              return (
                <div
                  key={entry.model_id}
                  className={`p-4 flex flex-wrap items-center justify-between gap-3 ${
                    hasLanPeer && !is_installed ? "bg-emerald-500/[0.04]" : ""
                  }`}
                >
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-xs font-semibold text-zinc-100">
                        {entry.display_name}
                      </span>
                      <span className="hidden sm:inline-flex">
                        <MetaTag mono>{entry.quantization}</MetaTag>
                      </span>
                      <FitBadgePill badge={fit_badge} />
                      {entry.supports_vision && (
                        <MetaTag tone="violet">
                          <Eye className="h-3 w-3 inline mr-0.5" aria-hidden="true" />
                          Vision
                        </MetaTag>
                      )}
                      {entry.supports_audio && (
                        <MetaTag tone="emerald">
                          <Mic className="h-3 w-3 inline mr-0.5" aria-hidden="true" />
                          Audio
                        </MetaTag>
                      )}
                      {hasLanPeer && !is_installed && (
                        <StatusPill tone="emerald" className="text-[0.625rem]">
                          <Wifi className="h-3 w-3" aria-hidden="true" />
                          LAN: {lan_peers.join(", ")}
                        </StatusPill>
                      )}
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400 font-mono truncate">
                      <span className="sm:hidden">{entry.quantization} · </span>
                      {entry.param_billions}B · {formatBytes(entry.size_bytes)} ·{" "}
                      {Math.round(entry.recommended_context / 1024)}k ctx · SHA{" "}
                      {entry.sha256.slice(0, 10)}…
                    </div>
                  </div>

                  <div className="shrink-0">
                    {is_installed ? (
                      <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-emerald-500/10 text-xs text-emerald-300 font-medium">
                        <CheckCircle2 className="h-3.5 w-3.5" aria-hidden="true" />
                        Installed
                      </span>
                    ) : isDownloading ? (
                      <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-violet-500/15 text-violet-200 text-xs font-medium">
                        <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                        Downloading
                      </span>
                    ) : hasLanPeer ? (
                      <button
                        type="button"
                        onClick={() => onCatalogDownload(entry.model_id)}
                        className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-medium transition"
                      >
                        <Wifi className="h-3.5 w-3.5" aria-hidden="true" />
                        Pull from LAN
                      </button>
                    ) : (
                      <button
                        type="button"
                        onClick={() => onCatalogDownload(entry.model_id)}
                        className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-violet-600 text-zinc-100 text-xs font-medium transition"
                      >
                        <Download className="h-3.5 w-3.5" aria-hidden="true" />
                        Download
                      </button>
                    )}
                  </div>
                </div>
              );
            },
          )
        )}
      </div>

      {/* 5. Unified Custom URL & Local File Import Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        {/* Collapsible Custom Hugging Face URL */}
        <div>
          <button
            type="button"
            onClick={() => setCustomUrlOpen((prev) => !prev)}
            className="w-full p-4 flex items-center justify-between gap-3 text-left hover:bg-zinc-800/40 transition"
          >
            <div className="min-w-0">
              <div className="text-xs font-medium text-zinc-100">
                {isAndroid
                  ? "Download Custom Hugging Face LiteRT-LM"
                  : "Download Custom Hugging Face GGUF"}
              </div>
              <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                {isAndroid
                  ? "Paste any .litertlm or .task link · Automatically checks paired LAN peers by SHA-256 first"
                  : "Paste any .gguf link · Automatically checks paired LAN peers by SHA-256 first"}
              </div>
            </div>
            <span className="inline-flex items-center gap-1 text-xs text-zinc-400 shrink-0">
              {customUrlOpen ? "Hide" : "Add URL"}
              {customUrlOpen ? (
                <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </span>
          </button>

          {customUrlOpen && (
            <form
              onSubmit={(e) => {
                void onCustomDownload(e).then((ok) => {
                  if (ok) setCustomUrlOpen(false);
                });
              }}
              className="px-4 pb-4 pt-3 border-t border-zinc-800/80 space-y-2.5"
            >
              <input
                type="url"
                required
                value={customUrl}
                onChange={(e) => onSetCustomUrl(e.target.value)}
                placeholder={
                  isAndroid
                    ? "https://huggingface.co/litert-community/.../resolve/main/model.litertlm"
                    : "https://huggingface.co/.../resolve/main/model.gguf"
                }
                className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
              />
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                <input
                  type="text"
                  value={customName}
                  onChange={(e) => onSetCustomName(e.target.value)}
                  placeholder="Display Name (optional)"
                  className="rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
                <input
                  type="text"
                  value={customSha256}
                  onChange={(e) => onSetCustomSha256(e.target.value)}
                  placeholder="Expected SHA-256 (auto if blank)"
                  className="rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>
              <button
                type="submit"
                disabled={isModelBusy === "__custom_dl__"}
                className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
              >
                {isModelBusy === "__custom_dl__" ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                ) : (
                  <Download className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                {isAndroid
                  ? "Verify & Download Custom Model"
                  : "Verify & Download Custom GGUF"}
              </button>
            </form>
          )}
        </div>

        {/* Collapsible Import Local Model File */}
        <div>
          <button
            type="button"
            onClick={() => setImportLocalOpen((prev) => !prev)}
            className="w-full p-4 flex items-center justify-between gap-3 text-left hover:bg-zinc-800/40 transition"
          >
            <div className="min-w-0">
              <div className="text-xs font-medium text-zinc-100">
                {isAndroid
                  ? "Import Local LiteRT-LM File"
                  : "Import Local GGUF File"}
              </div>
              <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                {isAndroid
                  ? "Pick a .litertlm or .task file from device storage"
                  : "Register an existing .gguf file on disk and share its SHA-256 with your LAN mesh"}
              </div>
            </div>
            <span className="inline-flex items-center gap-1 text-xs text-zinc-400 shrink-0">
              {importLocalOpen ? "Hide" : "Import"}
              {importLocalOpen ? (
                <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </span>
          </button>

          {importLocalOpen &&
            (isAndroid ? (
              <div className="px-4 pb-4 pt-3 border-t border-zinc-800/80 space-y-2">
                <button
                  type="button"
                  disabled={isModelBusy === "__import__"}
                  onClick={() => {
                    void onPickAndImportLocal().then((ok) => {
                      if (ok) setImportLocalOpen(false);
                    });
                  }}
                  className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-100 text-xs font-medium transition"
                >
                  {isModelBusy === "__import__" ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  ) : (
                    <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                  {isModelBusy === "__import__"
                    ? "Copying & Hashing…"
                    : "Choose .litertlm / .task File"}
                </button>
                <p className="text-[0.6875rem] text-zinc-400">
                  Selected files are copied into app storage and verified by
                  SHA-256.
                </p>
              </div>
            ) : (
              <form
                onSubmit={(e) => {
                  void onImportLocal(e).then((ok) => {
                    if (ok) setImportLocalOpen(false);
                  });
                }}
                className="px-4 pb-4 pt-3 border-t border-zinc-800/80 flex flex-wrap sm:flex-nowrap gap-2"
              >
                <input
                  type="text"
                  required
                  value={localGgufPath}
                  onChange={(e) => onSetLocalGgufPath(e.target.value)}
                  placeholder="/Users/you/Models/qwen2.5-coder-7b-q4_k_m.gguf"
                  className="flex-1 min-w-0 rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
                <button
                  type="submit"
                  disabled={isModelBusy === "__import__"}
                  className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-100 text-xs font-medium transition shrink-0"
                >
                  {isModelBusy === "__import__" ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  ) : (
                    <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                  Hash &amp; Register
                </button>
              </form>
            ))}
        </div>
      </div>
    </section>
  );
}
