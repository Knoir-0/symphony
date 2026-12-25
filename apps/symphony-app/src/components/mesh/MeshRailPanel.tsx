import { useMemo } from "react";
import {
  ChevronRight,
  KeyRound,
  Laptop,
  QrCode,
  RefreshCw,
  Search,
  Server,
  Smartphone,
  Wifi,
  X,
} from "lucide-react";
import type {
  ElectedConductorView,
  FleetOverviewSnapshot,
} from "../../types";
import { MetaTag, StatusDot, type SemanticTone } from "../ui/Badge";
import { Switch } from "../ui/Switch";

export type MeshRailFilter = "all" | "online" | "sharing";
export type MeshSelection = "local" | "host" | "join" | "transport" | string;

type PairedPeerItem = FleetOverviewSnapshot["paired_peers"][number];

export function PeerPlatformIcon({
  platform,
  className = "h-4 w-4",
}: {
  platform: string;
  className?: string;
}) {
  if (platform === "android") {
    return <Smartphone className={className} aria-hidden="true" />;
  }
  if (platform === "macos") {
    return <Laptop className={className} aria-hidden="true" />;
  }
  return <Server className={className} aria-hidden="true" />;
}

export function friendlyLifecycle(state: string): string {
  switch (state) {
    case "COMPUTING":
      return "Computing";
    case "MODEL_WARM":
      return "Warm";
    case "IDLE_ELIGIBLE":
      return "Idle Ready";
    case "YIELDING":
      return "Stopping";
    default:
      return "Active User";
  }
}

export interface MeshRailPanelProps {
  variant: "desktop" | "mobile";
  fleet: FleetOverviewSnapshot;
  electedConductor: ElectedConductorView | null;
  selectedId: MeshSelection;
  railFilter: MeshRailFilter;
  searchQuery: string;
  localIsSharing: boolean;
  localModeShort: string;
  localStateTone: SemanticTone;
  isMeshBusy: boolean;
  onSetRailFilter: (filter: MeshRailFilter) => void;
  onSetSearchQuery: (query: string) => void;
  onSelectItem: (id: MeshSelection, openMobile: boolean) => void;
  onToggleLocalSharing: (nextEnabled: boolean) => void;
  onSyncFleet: () => void;
}

export function MeshRailPanel({
  variant,
  fleet,
  electedConductor,
  selectedId,
  railFilter,
  searchQuery,
  localIsSharing,
  localModeShort,
  localStateTone,
  isMeshBusy,
  onSetRailFilter,
  onSetSearchQuery,
  onSelectItem,
  onToggleLocalSharing,
  onSyncFleet,
}: MeshRailPanelProps) {
  const isMobile = variant === "mobile";
  const localNode = fleet.local_node;
  const pairedPeers = fleet.paired_peers;
  const discoveredUnpaired = fleet.discovered_unpaired;
  const staticPeers = localNode.static_peers;
  const localIsConductor = electedConductor?.is_local === true;

  const normalizedQuery = searchQuery.trim().toLowerCase();

  const onlinePeers = useMemo(
    () => pairedPeers.filter((p) => p.online),
    [pairedPeers],
  );
  const sharingPeers = useMemo(
    () => onlinePeers.filter((p) => p.manifest?.compute.share_enabled),
    [onlinePeers],
  );

  const sortedPeers = useMemo(() => {
    return [...pairedPeers].sort((a, b) => {
      if (a.online !== b.online) return a.online ? -1 : 1;
      const aShare = a.manifest?.compute.share_enabled ? 1 : 0;
      const bShare = b.manifest?.compute.share_enabled ? 1 : 0;
      if (aShare !== bShare) return bShare - aShare;
      const aCond = electedConductor?.node_id === a.node_id ? 1 : 0;
      const bCond = electedConductor?.node_id === b.node_id ? 1 : 0;
      if (aCond !== bCond) return bCond - aCond;
      return a.display_name.localeCompare(b.display_name);
    });
  }, [pairedPeers, electedConductor?.node_id]);

  const filteredPeers = useMemo(() => {
    return sortedPeers.filter((p) => {
      if (railFilter === "online" && !p.online) return false;
      if (
        railFilter === "sharing" &&
        !(p.online && Boolean(p.manifest?.compute.share_enabled))
      ) {
        return false;
      }
      if (!normalizedQuery) return true;
      return (
        p.display_name.toLowerCase().includes(normalizedQuery) ||
        p.platform.toLowerCase().includes(normalizedQuery) ||
        (p.manifest?.compute.loaded_model
          ?.toLowerCase()
          .includes(normalizedQuery) ??
          false) ||
        (p.endpoint?.toLowerCase().includes(normalizedQuery) ?? false)
      );
    });
  }, [sortedPeers, railFilter, normalizedQuery]);

  const localVisible = useMemo(() => {
    if (railFilter === "sharing" && !localIsSharing) return false;
    if (!normalizedQuery) return true;
    return (
      localNode.manifest.display_name.toLowerCase().includes(normalizedQuery) ||
      localNode.manifest.os.toLowerCase().includes(normalizedQuery) ||
      "this device".includes(normalizedQuery) ||
      (localNode.manifest.compute.loaded_model
        ?.toLowerCase()
        .includes(normalizedQuery) ??
        false)
    );
  }, [railFilter, localIsSharing, normalizedQuery, localNode]);

  const totalMeshDevices = pairedPeers.length + 1;
  const totalOnlineDevices = onlinePeers.length + 1;
  const totalSharingDevices = sharingPeers.length + (localIsSharing ? 1 : 0);

  const filterChips: ReadonlyArray<{
    id: MeshRailFilter;
    label: string;
    count: number;
  }> = [
    { id: "all", label: "All", count: totalMeshDevices },
    { id: "online", label: "Online", count: totalOnlineDevices },
    { id: "sharing", label: "Sharing", count: totalSharingDevices },
  ];

  const localSelected = !isMobile && selectedId === "local";
  const transportSelected = !isMobile && selectedId === "transport";
  const hostSelected = !isMobile && selectedId === "host";
  const joinSelected = !isMobile && selectedId === "join";

  const renderPeerRow = (peer: PairedPeerItem) => {
    const m = peer.manifest;
    const isSelected = !isMobile && selectedId === peer.node_id;
    const isConductor = electedConductor?.node_id === peer.node_id;
    const isSharing = Boolean(peer.online && m?.compute.share_enabled);
    const isSharingOff = Boolean(peer.online && m && !m.compute.share_enabled);
    const dotTone: SemanticTone = isSharing
      ? "emerald"
      : isSharingOff
        ? "amber"
        : "neutral";

    const subLine =
      peer.online && m
        ? isSharingOff
          ? `Sharing Off${peer.latency_ms != null ? ` · ${peer.latency_ms}ms` : ""}`
          : `${peer.latency_ms != null ? `${peer.latency_ms}ms · ` : ""}${
              m.compute.loaded_model ?? friendlyLifecycle(m.state)
            }${
              m.compute.loaded_model && m.compute.bench_tok_per_sec > 0
                ? ` · ${m.compute.bench_tok_per_sec.toFixed(1)} tok/s`
                : ""
            }`
        : `Offline · ${new Date(peer.last_seen_at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;

    return (
      <button
        key={peer.node_id}
        type="button"
        onClick={() => onSelectItem(peer.node_id, isMobile)}
        className={`w-full rounded-xl border text-left transition flex items-center justify-between gap-2 ${
          isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
        } ${
          isSelected
            ? "bg-violet-500/15 border-violet-400/35 text-violet-100"
            : "border-transparent hover:bg-zinc-900/80 text-zinc-200"
        } ${!peer.online ? "opacity-75" : ""}`}
      >
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <PeerPlatformIcon
            platform={peer.platform}
            className={`h-3.5 w-3.5 shrink-0 ${
              isSelected
                ? "text-violet-300"
                : peer.online
                  ? "text-zinc-400"
                  : "text-zinc-500"
            }`}
          />
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-1.5 min-w-0">
              <span
                className={`text-xs truncate ${
                  isSelected
                    ? "font-semibold text-violet-100"
                    : "font-medium text-zinc-200"
                }`}
              >
                {peer.display_name}
              </span>
              {isConductor && <MetaTag tone="violet">Conductor</MetaTag>}
              {(peer.sync_scope === "compute_only" ||
                peer.remote_sync_scope === "compute_only") && (
                <MetaTag tone="amber">Compute only</MetaTag>
              )}
            </div>
            <div className="text-[0.6875rem] text-zinc-500 truncate mt-0.5 font-mono">
              {subLine}
            </div>
          </div>
        </div>
        <div className="flex items-center gap-1.5 shrink-0">
          <StatusDot
            tone={dotTone}
            pulse={isSharing && m?.state === "COMPUTING"}
          />
          {isMobile && (
            <ChevronRight
              className="h-3.5 w-3.5 text-zinc-600 shrink-0"
              aria-hidden="true"
            />
          )}
        </div>
      </button>
    );
  };

  return (
    <div className="flex flex-col flex-1 min-h-0">
      {/* Top: Search + Filter Chips (matches AutomationTreePanel & IntelligenceRailPanel) */}
      <div
        className={`${
          isMobile ? "px-3 pt-3 pb-2" : "px-2.5 pt-2.5 pb-2"
        } space-y-2 shrink-0 border-b border-zinc-800/70`}
      >
        <div className="relative flex items-center">
          <label htmlFor={`mesh-filter-${variant}`} className="sr-only">
            Filter devices
          </label>
          <Search
            className="h-3.5 w-3.5 text-zinc-500 absolute left-3 pointer-events-none"
            aria-hidden="true"
          />
          <input
            id={`mesh-filter-${variant}`}
            type="text"
            value={searchQuery}
            onChange={(e) => onSetSearchQuery(e.target.value)}
            placeholder="Filter devices…"
            className={`w-full min-w-0 rounded-full border border-zinc-800 bg-zinc-950/80 pl-8 pr-7 ${
              isMobile ? "h-9" : "h-8"
            } text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30 transition`}
          />
          {searchQuery && (
            <button
              type="button"
              onClick={() => onSetSearchQuery("")}
              aria-label="Clear filter"
              className="absolute right-2.5 p-0.5 rounded-full text-zinc-500 hover:text-zinc-200 transition"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          )}
        </div>

        <div className="flex items-center gap-1 overflow-x-auto no-scrollbar">
          {filterChips.map((chip) => {
            const active = railFilter === chip.id;
            return (
              <button
                key={chip.id}
                type="button"
                onClick={() => onSetRailFilter(chip.id)}
                className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium border transition shrink-0 ${
                  active
                    ? "bg-violet-500/20 border-violet-400/35 text-violet-200"
                    : "bg-zinc-900/60 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                }`}
              >
                <span>{chip.label}</span>
                <span className="font-mono text-[0.625rem] opacity-80">
                  {chip.count}
                </span>
              </button>
            );
          })}
        </div>
      </div>

      {/* Scrollable Groups */}
      <div
        className={`flex-1 overflow-y-auto min-h-0 ${
          isMobile ? "px-3 py-3 space-y-4" : "p-2.5 space-y-4"
        }`}
      >
        {/* GROUP 1: THIS DEVICE */}
        {localVisible && (
          <div className="space-y-1">
            <div className="px-2 pb-0.5 flex items-center justify-between gap-2">
              <span className="text-[0.625rem] font-semibold uppercase tracking-wider text-zinc-400">
                This Device
              </span>
              {localNode.is_ca_issuer && (
                <span className="text-[0.625rem] font-mono text-emerald-400">
                  Root CA
                </span>
              )}
            </div>

            <div
              onClick={() => onSelectItem("local", isMobile)}
              className={`w-full rounded-xl border transition flex items-center justify-between gap-2 cursor-pointer ${
                isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
              } ${
                localSelected
                  ? "bg-violet-500/15 border-violet-400/35 text-violet-100"
                  : "border-transparent hover:bg-zinc-900/80 text-zinc-200"
              }`}
            >
              <div className="flex items-center gap-2 min-w-0 flex-1">
                <PeerPlatformIcon
                  platform={localNode.manifest.os}
                  className={`h-3.5 w-3.5 shrink-0 ${
                    localSelected ? "text-violet-300" : "text-zinc-400"
                  }`}
                />
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-1.5 min-w-0">
                    <span
                      className={`text-xs truncate ${
                        localSelected
                          ? "font-semibold text-violet-100"
                          : "font-medium text-zinc-200"
                      }`}
                    >
                      {localNode.manifest.display_name}
                    </span>
                    {localIsConductor && (
                      <MetaTag tone="violet">Conductor</MetaTag>
                    )}
                  </div>
                  <div className="text-[0.6875rem] text-zinc-500 truncate mt-0.5 font-mono">
                    {localModeShort} ·{" "}
                    {(localNode.manifest.compute.free_mem_mb / 1024).toFixed(1)}{" "}
                    GB free
                  </div>
                </div>
              </div>

              <div
                className="flex items-center gap-1.5 shrink-0"
                onClick={(e) => e.stopPropagation()}
              >
                <StatusDot
                  tone={localStateTone}
                  pulse={
                    localNode.manifest.state === "COMPUTING" && localIsSharing
                  }
                />
                <Switch
                  size="sm"
                  checked={localIsSharing}
                  label={
                    localIsSharing
                      ? "Pause compute sharing on this device"
                      : "Enable compute sharing on this device"
                  }
                  onChange={(next) => onToggleLocalSharing(next)}
                />
                {isMobile && (
                  <ChevronRight
                    className="h-3.5 w-3.5 text-zinc-600 shrink-0"
                    aria-hidden="true"
                  />
                )}
              </div>
            </div>
          </div>
        )}

        {/* GROUP 2: PAIRED DEVICES */}
        <div className="space-y-1">
          <div className="px-2 pb-0.5 flex items-center justify-between gap-2">
            <span className="text-[0.625rem] font-semibold uppercase tracking-wider text-zinc-400">
              Paired Devices ({pairedPeers.length})
            </span>
            {pairedPeers.length > 0 && (
              <span className="text-[0.625rem] font-mono text-zinc-500">
                {onlinePeers.length}/{pairedPeers.length} online
              </span>
            )}
          </div>

          {filteredPeers.length === 0 ? (
            <div className="rounded-xl border border-dashed border-zinc-800/90 bg-zinc-950/40 p-4 text-center space-y-2">
              <div className="text-xs font-medium text-zinc-300">
                {pairedPeers.length === 0
                  ? "No paired devices yet"
                  : normalizedQuery
                    ? `No devices match "${searchQuery}"`
                    : `No ${railFilter} peers`}
              </div>
              <p className="text-[0.6875rem] text-zinc-500">
                {pairedPeers.length === 0
                  ? "Use Add Device or Join Mesh below to connect over LAN mTLS 1.3."
                  : "Adjust your search or switch filter to All."}
              </p>
              {(normalizedQuery || railFilter !== "all") && (
                <button
                  type="button"
                  onClick={() => {
                    onSetSearchQuery("");
                    onSetRailFilter("all");
                  }}
                  className="text-xs font-medium text-violet-300 hover:text-violet-200 transition"
                >
                  Reset filters
                </button>
              )}
            </div>
          ) : (
            <div className="space-y-0.5">
              {filteredPeers.map((peer) => renderPeerRow(peer))}
            </div>
          )}
        </div>

        <div className="border-t border-zinc-800/80" />

        {/* GROUP 3: NETWORK (Clean rail row, matching Models -> Routing & Privacy) */}
        <div className="space-y-1">
          <div className="px-2 pb-0.5">
            <span className="text-[0.625rem] font-semibold uppercase tracking-wider text-zinc-400">
              Network
            </span>
          </div>

          <button
            type="button"
            onClick={() => onSelectItem("transport", isMobile)}
            className={`w-full rounded-xl border text-left transition flex items-center justify-between gap-2 ${
              isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
            } ${
              transportSelected
                ? "bg-violet-500/15 border-violet-400/35 text-violet-100"
                : "border-transparent hover:bg-zinc-900/80 text-zinc-200"
            }`}
          >
            <div className="flex items-center gap-2 min-w-0 flex-1">
              <Wifi
                className={`h-3.5 w-3.5 shrink-0 ${
                  transportSelected ? "text-violet-300" : "text-zinc-400"
                }`}
                aria-hidden="true"
              />
              <div className="min-w-0 flex-1">
                <div
                  className={`text-xs truncate ${
                    transportSelected
                      ? "font-semibold text-violet-100"
                      : "font-medium text-zinc-200"
                  }`}
                >
                  Transport &amp; Static Peers
                </div>
                <div className="text-[0.6875rem] text-zinc-500 truncate mt-0.5 font-mono">
                  mTLS 1.3 · :{localNode.mesh_port}
                  {staticPeers.length > 0
                    ? ` · ${staticPeers.length} static`
                    : ""}
                </div>
              </div>
            </div>
            {isMobile && (
              <ChevronRight
                className="h-3.5 w-3.5 text-zinc-600 shrink-0"
                aria-hidden="true"
              />
            )}
          </button>
        </div>
      </div>

      {/* Pinned Bottom Footer: Distinct Add Device & Join Mesh + Telemetry Pulse */}
      <div
        className={`${
          isMobile ? "px-3 pt-2.5 pb-3 safe-bottom" : "px-2.5 pt-2.5 pb-2.5"
        } border-t border-zinc-800/80 bg-zinc-950/60 space-y-2 shrink-0`}
      >
        <div className="grid grid-cols-2 gap-1.5">
          <button
            type="button"
            onClick={() => onSelectItem("host", isMobile)}
            className={`inline-flex items-center justify-center gap-1.5 ${
              isMobile ? "px-2.5 py-2 rounded-full" : "px-2 py-1.5 rounded-full"
            } border text-xs transition min-w-0 ${
              hostSelected
                ? "bg-violet-600 border-violet-500 text-white font-medium"
                : "border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-zinc-300"
            }`}
            title="Host a QR code & 6-digit PIN to add a device to this mesh"
          >
            <QrCode
              className={`h-3.5 w-3.5 shrink-0 ${
                hostSelected ? "text-white" : "text-zinc-400"
              }`}
              aria-hidden="true"
            />
            <span className="truncate">Add Device</span>
          </button>

          <button
            type="button"
            onClick={() => onSelectItem("join", isMobile)}
            className={`inline-flex items-center justify-center gap-1.5 ${
              isMobile ? "px-2.5 py-2 rounded-full" : "px-2 py-1.5 rounded-full"
            } border text-xs transition min-w-0 ${
              joinSelected
                ? "bg-violet-600 border-violet-500 text-white font-medium"
                : "border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-zinc-300"
            }`}
            title="Discover nearby LAN hosts or enter a PIN / URI to join an existing mesh"
          >
            <KeyRound
              className={`h-3.5 w-3.5 shrink-0 ${
                joinSelected ? "text-white" : "text-zinc-400"
              }`}
              aria-hidden="true"
            />
            <span className="truncate">Join Mesh</span>
            {discoveredUnpaired.length > 0 && (
              <span
                className={`inline-flex items-center justify-center h-4 min-w-[16px] px-1 rounded-full text-[0.625rem] font-mono shrink-0 ${
                  joinSelected
                    ? "bg-white/20 text-white"
                    : "bg-violet-500/20 text-violet-300"
                }`}
              >
                {discoveredUnpaired.length}
              </span>
            )}
          </button>
        </div>

        <div className="flex items-center justify-between gap-2 px-1 text-[0.6875rem] font-mono tabular-nums text-zinc-500">
          <div className="min-w-0 truncate">
            <span className="text-zinc-300">
              {totalOnlineDevices}/{totalMeshDevices}
            </span>{" "}
            online ·{" "}
            <span className="text-zinc-300">{totalSharingDevices}</span> sharing
          </div>
          <button
            type="button"
            disabled={isMeshBusy}
            onClick={onSyncFleet}
            className="inline-flex items-center justify-center h-6 w-6 rounded-full text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800/70 transition shrink-0 disabled:opacity-50"
            title="Probe peers over mTLS 1.3 and refresh LAN discovery"
            aria-label="Refresh mesh peers"
          >
            <RefreshCw
              className={`h-3 w-3 ${isMeshBusy ? "animate-spin" : ""}`}
              aria-hidden="true"
            />
          </button>
        </div>
      </div>
    </div>
  );
}
