import { useState, type FormEvent } from "react";
import {
  CheckCircle2,
  Download,
  FolderOpen,
  Loader2,
  Trash2,
  Wifi,
} from "lucide-react";
import { formatBytes } from "../../api";
import type { ModelsInventorySnapshot } from "../../types";
import { FitBadgePill, MetaTag, StatusPill } from "../ui/Badge";
import { SegmentedControl } from "../ui/SegmentedControl";

export type CustomCatalogFilter = "all" | "fits" | "lan" | "hidden";

export interface CustomCatalogPaneProps {
  inventory: ModelsInventorySnapshot;
  isAndroid: boolean;
  isModelBusy: string | null;
  searchQuery?: string;
  customUrl: string;
  customName: string;
  customSha256: string;
  localGgufPath: string;
  onSetCustomUrl: (value: string) => void;
  onSetCustomName: (value: string) => void;
  onSetCustomSha256: (value: string) => void;
  onSetLocalGgufPath: (value: string) => void;
  onCustomDownload: (e: FormEvent) => Promise<boolean>;
  onImportLocal: (e: FormEvent) => Promise<boolean>;
  onPickAndImportLocal: () => Promise<boolean>;
  onCustomCatalogDownload: (entryId: string) => void;
  onDeleteCustomCatalogEntry: (entryId: string) => void;
}

export function CustomCatalogPane({
  inventory,
  isAndroid,
  isModelBusy,
  searchQuery = "",
  customUrl,
  customName,
  customSha256,
  localGgufPath,
  onSetCustomUrl,
  onSetCustomName,
  onSetCustomSha256,
  onSetLocalGgufPath,
  onCustomDownload,
  onImportLocal,
  onPickAndImportLocal,
  onCustomCatalogDownload,
  onDeleteCustomCatalogEntry,
}: CustomCatalogPaneProps) {
  const [filter, setFilter] = useState<CustomCatalogFilter>("all");
  const [addTab, setAddTab] = useState<"url" | "file">("url");
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  const entries = inventory.custom_catalog ?? [];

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

  const compatibleEntries = entries.filter((c) => c.is_compatible);
  const hiddenCount = entries.length - compatibleEntries.length;
  const lanAvailableCount = compatibleEntries.filter(
    (c) => c.lan_peers && c.lan_peers.length > 0 && !c.is_installed,
  ).length;

  const effectiveFilter: CustomCatalogFilter =
    (filter === "lan" && lanAvailableCount === 0) ||
    (filter === "hidden" && hiddenCount === 0)
      ? "all"
      : filter;

  const q = searchQuery.trim().toLowerCase();
  const filteredEntries = entries.filter((item) => {
    if (
      q &&
      !item.entry.display_name.toLowerCase().includes(q) &&
      !item.entry.id.toLowerCase().includes(q) &&
      !item.entry.quantization.toLowerCase().includes(q) &&
      !(item.entry.source_url ?? "").toLowerCase().includes(q)
    ) {
      return false;
    }
    if (effectiveFilter === "hidden") {
      return !item.is_compatible;
    }
    if (!item.is_compatible) {
      return false;
    }
    if (effectiveFilter === "fits") {
      return item.fit_badge !== "too_large";
    }
    if (effectiveFilter === "lan") {
      return Boolean(item.lan_peers && item.lan_peers.length > 0);
    }
    return true;
  });

  return (
    <div className="max-w-3xl mx-auto space-y-4">
      {/* 1. Saved Custom Catalog List (matches Model Catalog styling) */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <span className="text-xs font-semibold text-zinc-200">
              Custom Catalog
            </span>
            <span className="text-[0.6875rem] font-mono text-zinc-400">
              {filteredEntries.length} models
              {lanAvailableCount > 0 ? ` · ${lanAvailableCount} on LAN` : ""}
            </span>
          </div>

          <SegmentedControl
            size="sm"
            ariaLabel="Filter custom catalog models"
            value={effectiveFilter}
            onChange={setFilter}
            options={[
              { value: "all", label: "All" },
              { value: "fits", label: "Fits Device" },
              ...(lanAvailableCount > 0
                ? [{ value: "lan" as const, label: "On LAN" }]
                : []),
              ...(hiddenCount > 0
                ? [{ value: "hidden" as const, label: `Hidden (${hiddenCount})` }]
                : []),
            ]}
          />
        </div>

        {filteredEntries.length === 0 ? (
          <div className="p-6 text-center text-xs text-zinc-400">
            {compatibleEntries.length === 0 && effectiveFilter !== "hidden"
              ? "No custom models yet. Add a URL or local file below to sync it across your paired mesh."
              : "No custom catalog models match this filter."}
          </div>
        ) : (
          filteredEntries.map(
            ({ entry, fit_badge, is_installed, is_compatible, lan_peers }) => {
              const hasLanPeer = lan_peers && lan_peers.length > 0;
              const isDownloading = activeDownloadIds.has(entry.id);
              const isRemoving = isModelBusy === `__delete_custom__:${entry.id}`;
              const lanOnlyOffline =
                !entry.source_url && !is_installed && !hasLanPeer;

              return (
                <div
                  key={entry.id}
                  className={`p-4 flex flex-wrap items-center justify-between gap-3 ${
                    !is_compatible
                      ? "opacity-70"
                      : hasLanPeer && !is_installed
                        ? "bg-emerald-500/[0.04]"
                        : ""
                  }`}
                >
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-xs font-semibold text-zinc-100">
                        {entry.display_name}
                      </span>
                      <span className="hidden sm:inline-flex">
                        <MetaTag mono>
                          {entry.format === "lite_rt" ? "LiteRT" : "GGUF"}
                        </MetaTag>
                      </span>
                      {entry.quantization &&
                        entry.quantization.toUpperCase() !== "CUSTOM" && (
                          <span className="hidden sm:inline-flex">
                            <MetaTag mono>{entry.quantization}</MetaTag>
                          </span>
                        )}
                      <MetaTag>
                        {entry.source_url ? "URL" : "LAN File"}
                      </MetaTag>
                      {is_compatible ? (
                        <FitBadgePill badge={fit_badge} />
                      ) : (
                        <MetaTag tone="amber">
                          {entry.format === "lite_rt"
                            ? "Android only"
                            : "Desktop only"}
                        </MetaTag>
                      )}
                      {is_compatible && hasLanPeer && !is_installed && (
                        <StatusPill tone="emerald" className="text-[0.625rem]">
                          <Wifi className="h-3 w-3" aria-hidden="true" />
                          LAN: {lan_peers.join(", ")}
                        </StatusPill>
                      )}
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400 font-mono truncate">
                      <span className="sm:hidden">
                        {entry.format === "lite_rt" ? "LiteRT" : "GGUF"} ·{" "}
                      </span>
                      {entry.param_billions > 0
                        ? `${entry.param_billions}B · `
                        : ""}
                      {entry.size_bytes > 0
                        ? `${formatBytes(entry.size_bytes)} · `
                        : ""}
                      {entry.added_by_node_name
                        ? `from ${entry.added_by_node_name} · `
                        : ""}
                      {entry.sha256
                        ? `SHA ${entry.sha256.slice(0, 10)}…`
                        : "SHA pending"}
                    </div>
                  </div>

                  <div className="flex items-center gap-1.5 shrink-0">
                    {!is_compatible ? null : is_installed ? (
                      <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-emerald-500/10 text-xs text-emerald-300 font-medium">
                        <CheckCircle2
                          className="h-3.5 w-3.5"
                          aria-hidden="true"
                        />
                        Installed
                      </span>
                    ) : isDownloading ? (
                      <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-violet-500/15 text-violet-200 text-xs font-medium">
                        <Loader2
                          className="h-3.5 w-3.5 animate-spin"
                          aria-hidden="true"
                        />
                        Downloading
                      </span>
                    ) : hasLanPeer ? (
                      <button
                        type="button"
                        onClick={() => onCustomCatalogDownload(entry.id)}
                        className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-medium transition"
                      >
                        <Wifi className="h-3.5 w-3.5" aria-hidden="true" />
                        Pull from LAN
                      </button>
                    ) : lanOnlyOffline ? (
                      <span className="px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-950/70 text-[0.6875rem] text-zinc-400">
                        Host offline
                      </span>
                    ) : (
                      <button
                        type="button"
                        onClick={() => onCustomCatalogDownload(entry.id)}
                        className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-zinc-800 hover:bg-violet-600 text-zinc-100 text-xs font-medium transition"
                      >
                        <Download className="h-3.5 w-3.5" aria-hidden="true" />
                        Download
                      </button>
                    )}

                    {confirmDeleteId === entry.id ? (
                      <div className="inline-flex items-center gap-1">
                        <button
                          type="button"
                          disabled={isRemoving}
                          onClick={() => {
                            setConfirmDeleteId(null);
                            onDeleteCustomCatalogEntry(entry.id);
                          }}
                          className="px-2 py-1 rounded-full bg-rose-600 hover:bg-rose-500 disabled:opacity-50 text-white text-[0.6875rem] font-medium transition"
                        >
                          Remove
                        </button>
                        <button
                          type="button"
                          onClick={() => setConfirmDeleteId(null)}
                          className="px-2 py-1 rounded-full border border-zinc-800 bg-zinc-950 hover:bg-zinc-800 text-zinc-300 text-[0.6875rem] font-medium transition"
                        >
                          Cancel
                        </button>
                      </div>
                    ) : (
                      <button
                        type="button"
                        disabled={isRemoving}
                        onClick={() => setConfirmDeleteId(entry.id)}
                        aria-label={`Remove ${entry.display_name} from custom catalog`}
                        title="Remove from custom catalog"
                        className="h-7 w-7 rounded-full border border-zinc-800 bg-zinc-950/70 hover:border-rose-500/40 hover:text-rose-300 disabled:opacity-50 text-zinc-400 flex items-center justify-center transition"
                      >
                        <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    )}
                  </div>
                </div>
              );
            },
          )
        )}
      </div>

      {/* 2. Add to Custom Catalog Card (replaces LocalImportDrawer) */}
      <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 sm:p-5 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="text-xs font-semibold text-zinc-100">
              {isAndroid
                ? "Add Custom LiteRT-LM Model"
                : "Add Custom GGUF Model"}
            </h3>
            <p className="text-[0.6875rem] text-zinc-400 mt-0.5">
              Verified by SHA-256 and synced across your paired LAN mesh.
            </p>
          </div>
          <SegmentedControl
            size="sm"
            ariaLabel="Add custom model method"
            value={addTab}
            onChange={setAddTab}
            options={[
              { value: "url", label: "Custom URL" },
              { value: "file", label: "Local File" },
            ]}
          />
        </div>

        {addTab === "url" ? (
          <form
            onSubmit={(e) => {
              void onCustomDownload(e);
            }}
            className="space-y-3"
          >
            <div className="space-y-1.5">
              <label
                htmlFor="custom-model-url"
                className="text-[0.6875rem] font-medium text-zinc-300"
              >
                Download URL
              </label>
              <input
                id="custom-model-url"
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
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div className="space-y-1.5">
                <label
                  htmlFor="custom-model-name"
                  className="text-[0.6875rem] font-medium text-zinc-300"
                >
                  Display Name (optional)
                </label>
                <input
                  id="custom-model-name"
                  type="text"
                  value={customName}
                  onChange={(e) => onSetCustomName(e.target.value)}
                  placeholder="e.g. Qwen3 14B Q4_K_M"
                  className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>

              <div className="space-y-1.5">
                <label
                  htmlFor="custom-model-sha"
                  className="text-[0.6875rem] font-medium text-zinc-300"
                >
                  Expected SHA-256 (auto if blank)
                </label>
                <input
                  id="custom-model-sha"
                  type="text"
                  value={customSha256}
                  onChange={(e) => onSetCustomSha256(e.target.value)}
                  placeholder="Optional hex digest"
                  className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>
            </div>

            <div className="flex justify-end">
              <button
                type="submit"
                disabled={isModelBusy === "__custom_dl__"}
                className="inline-flex items-center justify-center gap-1.5 px-4 py-2 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
              >
                {isModelBusy === "__custom_dl__" ? (
                  <Loader2
                    className="h-3.5 w-3.5 animate-spin"
                    aria-hidden="true"
                  />
                ) : (
                  <Download className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                {isAndroid
                  ? "Verify & Download Model"
                  : "Verify & Download GGUF"}
              </button>
            </div>
          </form>
        ) : isAndroid ? (
          <div className="space-y-3">
            <p className="text-xs text-zinc-400">
              Pick a <span className="font-mono">.litertlm</span> or{" "}
              <span className="font-mono">.task</span> file from device storage.
              Selected files are copied into app storage, verified by SHA-256,
              and added to your mesh Custom Catalog.
            </p>
            <button
              type="button"
              disabled={isModelBusy === "__import__"}
              onClick={() => {
                void onPickAndImportLocal();
              }}
              className="inline-flex items-center justify-center gap-1.5 px-4 py-2 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
            >
              {isModelBusy === "__import__" ? (
                <Loader2
                  className="h-3.5 w-3.5 animate-spin"
                  aria-hidden="true"
                />
              ) : (
                <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              {isModelBusy === "__import__"
                ? "Copying & Hashing…"
                : "Choose .litertlm / .task File"}
            </button>
          </div>
        ) : (
          <form
            onSubmit={(e) => {
              void onImportLocal(e);
            }}
            className="space-y-3"
          >
            <div className="space-y-1.5">
              <label
                htmlFor="local-gguf-path"
                className="text-[0.6875rem] font-medium text-zinc-300"
              >
                Local GGUF File Path
              </label>
              <input
                id="local-gguf-path"
                type="text"
                required
                value={localGgufPath}
                onChange={(e) => onSetLocalGgufPath(e.target.value)}
                placeholder="/Users/you/Models/qwen2.5-coder-7b-q4_k_m.gguf"
                className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
              />
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2">
              <p className="text-[0.6875rem] text-zinc-400">
                Registers an existing <span className="font-mono">.gguf</span>{" "}
                file and shares its SHA-256 with your paired LAN mesh.
              </p>
              <button
                type="submit"
                disabled={isModelBusy === "__import__"}
                className="inline-flex items-center justify-center gap-1.5 px-4 py-2 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition shrink-0"
              >
                {isModelBusy === "__import__" ? (
                  <Loader2
                    className="h-3.5 w-3.5 animate-spin"
                    aria-hidden="true"
                  />
                ) : (
                  <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                Import &amp; Hash GGUF
              </button>
            </div>
          </form>
        )}
      </section>
    </div>
  );
}
