import {
  CheckCircle2,
  Download,
  Eye,
  Loader2,
  Mic,
  Wifi,
} from "lucide-react";
import { formatBytes } from "../../api";
import type { ModelsInventorySnapshot } from "../../types";
import { FitBadgePill, MetaTag, StatusPill } from "../ui/Badge";
import { SegmentedControl } from "../ui/SegmentedControl";

export type CatalogFilter = "all" | "fits" | "lan";

export interface LocalCatalogPaneProps {
  inventory: ModelsInventorySnapshot;
  catalogFilter: CatalogFilter;
  searchQuery?: string;
  onSetCatalogFilter: (filter: CatalogFilter) => void;
  onCatalogDownload: (modelId: string) => void;
}

export function LocalCatalogPane({
  inventory,
  catalogFilter,
  searchQuery = "",
  onSetCatalogFilter,
  onCatalogDownload,
}: LocalCatalogPaneProps) {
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

  const lanAvailableCount = inventory.catalog.filter(
    (c) => c.lan_peers && c.lan_peers.length > 0 && !c.is_installed,
  ).length;

  const effectiveFilter: CatalogFilter =
    catalogFilter === "lan" && lanAvailableCount === 0 ? "all" : catalogFilter;

  const q = searchQuery.trim().toLowerCase();
  const filteredCatalog = inventory.catalog.filter((item) => {
    if (
      q &&
      !item.entry.display_name.toLowerCase().includes(q) &&
      !item.entry.model_id.toLowerCase().includes(q) &&
      !item.entry.quantization.toLowerCase().includes(q)
    ) {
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
            size="sm"
            ariaLabel="Filter catalog models"
            value={effectiveFilter}
            onChange={onSetCatalogFilter}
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
          <div className="p-6 text-center text-xs text-zinc-400">
            No catalog models match this filter.
          </div>
        ) : (
          filteredCatalog.map(
            ({
              entry,
              fit_badge,
              is_installed,
              lan_peers,
              effective_context,
            }) => {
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
                          <Eye
                            className="h-3 w-3 inline mr-0.5"
                            aria-hidden="true"
                          />
                          Vision
                        </MetaTag>
                      )}
                      {entry.supports_audio && (
                        <MetaTag tone="emerald">
                          <Mic
                            className="h-3 w-3 inline mr-0.5"
                            aria-hidden="true"
                          />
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
                      {Math.round(
                        (effective_context ?? entry.recommended_context) / 1024,
                      )}
                      k ctx · SHA{" "}
                      {entry.sha256.slice(0, 10)}…
                    </div>
                  </div>

                  <div className="shrink-0">
                    {is_installed ? (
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
                        onClick={() => onCatalogDownload(entry.model_id)}
                        className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-medium transition"
                      >
                        <Wifi className="h-3.5 w-3.5" aria-hidden="true" />
                        Pull from LAN
                      </button>
                    ) : (
                      <button
                        type="button"
                        onClick={() => onCatalogDownload(entry.model_id)}
                        className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-zinc-800 hover:bg-violet-600 text-zinc-100 text-xs font-medium transition"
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
    </div>
  );
}
