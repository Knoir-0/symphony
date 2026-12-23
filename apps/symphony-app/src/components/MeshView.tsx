import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  Activity,
  ArrowLeft,
  ChevronRight,
  Cpu,
  HardDrive,
  KeyRound,
  Laptop,
  Link2,
  Loader2,
  Menu,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  QrCode,
  RefreshCw,
  Server,
  ShieldCheck,
  Smartphone,
  TerminalSquare,
  Trash2,
  Wifi,
  X,
} from "lucide-react";
import type {
  ElectedConductorView,
  FleetOverviewSnapshot,
  FoundationStatus,
  IdlePolicyConfig,
  PairingPreview,
} from "../types";

type PairedPeerItem = FleetOverviewSnapshot["paired_peers"][number];
import { SharingView, resolveSharingMode, type SharingMode } from "./SharingView";
import { MetaTag, StatusDot, StatusPill } from "./ui/Badge";
import { CopyButton, CopyableField } from "./ui/CopyableField";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";

export type PairingWizardTab = "host" | "join";
type MeshRailFilter = "all" | "online" | "sharing";
type MeshSelection = "local" | "transport" | string;

const MESH_RAIL_WIDTH_KEY = "symphony.meshRailWidth";
const MESH_RAIL_OPEN_KEY = "symphony.meshRailOpen";
const RAIL_DEFAULT_WIDTH = 264;
const RAIL_MIN_WIDTH = 200;
const RAIL_MAX_WIDTH = 480;
const MAIN_COLUMN_MIN_WIDTH = 360;
const RAIL_KEYBOARD_STEP = 16;

function clampRailWidth(width: number, containerWidth?: number): number {
  const maxAllowed =
    containerWidth != null && containerWidth > 0
      ? Math.min(
          RAIL_MAX_WIDTH,
          Math.max(RAIL_MIN_WIDTH, containerWidth - MAIN_COLUMN_MIN_WIDTH),
        )
      : RAIL_MAX_WIDTH;
  return Math.round(Math.min(maxAllowed, Math.max(RAIL_MIN_WIDTH, width)));
}

function readStoredRailWidth(): number {
  try {
    const raw = window.localStorage.getItem(MESH_RAIL_WIDTH_KEY);
    if (raw != null) {
      const parsed = Number(raw);
      if (Number.isFinite(parsed) && parsed > 0) {
        return clampRailWidth(parsed);
      }
    }
  } catch {
    // ignore storage errors
  }
  return RAIL_DEFAULT_WIDTH;
}

function readStoredRailOpen(): boolean {
  try {
    const raw = window.localStorage.getItem(MESH_RAIL_OPEN_KEY);
    if (raw === "false") return false;
  } catch {
    // ignore storage errors
  }
  return true;
}

function formatCountdown(secs: number): string {
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return m > 0 ? `${m}m ${String(s).padStart(2, "0")}s` : `${s}s`;
}

function formatPinDisplay(pin: string): string {
  return pin.length === 6 ? `${pin.slice(0, 3)} ${pin.slice(3)}` : pin;
}

function friendlyLifecycle(state: string): string {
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

function PeerPlatformIcon({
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

export interface MeshViewProps {
  status: FoundationStatus;
  fleet: FleetOverviewSnapshot;
  electedConductor: ElectedConductorView | null;
  isAndroidHost: boolean;
  isServiceBusy: boolean;
  nodeDisplayLookup: Map<string, string>;
  wizardTab: PairingWizardTab;
  pairingPanelOpen: boolean;
  pairing: PairingPreview | null;
  pairingNowMs: number;
  isMeshBusy: boolean;
  joinEndpoint: string;
  joinPin: string;
  joinExpectedFp: string;
  joinQrUri: string;
  staticPeerInput: string;
  copiedDeviceField: string | null;
  isDeviceComputing?: boolean;
  isServingRemoteCompute?: boolean;
  hasMobileNavActivity?: boolean;
  onOpenMobileNav?: () => void;
  onSetSection?: (section: "orchestrate" | "mesh") => void;
  onSetWizardTab: (tab: PairingWizardTab) => void;
  onSetPairingPanelOpen: (open: boolean) => void;
  onSetJoinEndpoint: (v: string) => void;
  onSetJoinPin: (v: string) => void;
  onSetJoinExpectedFp: (v: string) => void;
  onSetJoinQrUri: (v: string) => void;
  onSetStaticPeerInput: (v: string) => void;
  onCopyDeviceField: (field: string, value: string) => void;
  onSyncFleet: () => void;
  onGeneratePairing: () => void;
  onJoinByPin: (e: FormEvent) => void;
  onJoinByQrUri: (e: FormEvent) => void;
  onRemovePeer: (nodeId: string, displayName: string) => void;
  onAddStaticPeer: (e: FormEvent) => void;
  onRemoveStaticPeer: (ep: string) => void;
  onRouteChatToPeer: (nodeId: string) => void;
  onPatchIdlePolicy: (patch: Partial<IdlePolicyConfig>) => Promise<void>;
  onTriggerFastYield: () => Promise<void>;
  onToggleAutostart: () => Promise<void>;
  onSaveDisplayName: (displayName: string) => Promise<string>;
  onDetectDisplayName: () => Promise<string>;
  onToggleAndroidFgs: () => Promise<void>;
  onRequestDozeExemption: () => Promise<void>;
}

export function MeshView({
  status,
  fleet,
  electedConductor,
  isAndroidHost,
  isServiceBusy,
  nodeDisplayLookup,
  wizardTab,
  pairingPanelOpen,
  pairing,
  pairingNowMs,
  isMeshBusy,
  joinEndpoint,
  joinPin,
  joinExpectedFp,
  joinQrUri,
  staticPeerInput,
  copiedDeviceField,
  isDeviceComputing = false,
  isServingRemoteCompute = false,
  hasMobileNavActivity = false,
  onOpenMobileNav,
  onSetSection,
  onSetWizardTab,
  onSetPairingPanelOpen,
  onSetJoinEndpoint,
  onSetJoinPin,
  onSetJoinExpectedFp,
  onSetJoinQrUri,
  onSetStaticPeerInput,
  onCopyDeviceField,
  onSyncFleet,
  onGeneratePairing,
  onJoinByPin,
  onJoinByQrUri,
  onRemovePeer,
  onAddStaticPeer,
  onRemoveStaticPeer,
  onRouteChatToPeer,
  onPatchIdlePolicy,
  onTriggerFastYield,
  onToggleAutostart,
  onSaveDisplayName,
  onDetectDisplayName,
  onToggleAndroidFgs,
  onRequestDozeExemption,
}: MeshViewProps) {
  // Split-studio rail state (mirrors PermissionsView / AutomateView)
  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const [railOpen, setRailOpen] = useState<boolean>(() => readStoredRailOpen());
  const [railWidth, setRailWidth] = useState<number>(() =>
    readStoredRailWidth(),
  );
  const [isResizingRail, setIsResizingRail] = useState(false);
  const railDragRef = useRef<{
    pointerId: number;
    startX: number;
    startWidth: number;
  } | null>(null);
  const [mobileDetailOpen, setMobileDetailOpen] = useState(false);

  // Default to "local" (This Device) on open
  const [selectedId, setSelectedId] = useState<MeshSelection>("local");
  const [railFilter, setRailFilter] = useState<MeshRailFilter>("all");
  const [confirmRevokeNodeId, setConfirmRevokeNodeId] = useState<string | null>(
    null,
  );

  const localNode = fleet.local_node;
  const pairedPeers = fleet.paired_peers;
  const discoveredUnpaired = fleet.discovered_unpaired;
  const staticPeers = localNode.static_peers;

  const localSharingMode = resolveSharingMode(localNode.idle_policy);
  const localIsSharing = localSharingMode !== "off";
  const localIsConductor = electedConductor?.is_local === true;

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
    if (railFilter === "online") {
      return sortedPeers.filter((p) => p.online);
    }
    if (railFilter === "sharing") {
      return sortedPeers.filter(
        (p) => p.online && Boolean(p.manifest?.compute.share_enabled),
      );
    }
    return sortedPeers;
  }, [sortedPeers, railFilter]);

  const selectedPeer: PairedPeerItem | null = useMemo(() => {
    if (selectedId === "local" || selectedId === "transport") return null;
    return pairedPeers.find((p) => p.node_id === selectedId) ?? null;
  }, [selectedId, pairedPeers]);

  // Keep selectedId valid if a paired peer is revoked or removed
  useEffect(() => {
    if (
      selectedId !== "local" &&
      selectedId !== "transport" &&
      !pairedPeers.some((p) => p.node_id === selectedId)
    ) {
      setSelectedId("local");
      setConfirmRevokeNodeId(null);
    }
  }, [selectedId, pairedPeers]);

  // Persist rail open/width
  useEffect(() => {
    try {
      window.localStorage.setItem(MESH_RAIL_OPEN_KEY, String(railOpen));
    } catch {
      // ignore storage errors
    }
  }, [railOpen]);

  const persistRailWidth = useCallback((w: number) => {
    try {
      window.localStorage.setItem(MESH_RAIL_WIDTH_KEY, String(w));
    } catch {
      // ignore storage errors
    }
  }, []);

  const handleRailResizePointerDown = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0) return;
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      railDragRef.current = {
        pointerId: e.pointerId,
        startX: e.clientX,
        startWidth: railWidth,
      };
      setIsResizingRail(true);
    },
    [railWidth],
  );

  const handleRailResizePointerMove = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = railDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      const containerW = splitContainerRef.current?.clientWidth;
      const next = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
        containerW,
      );
      setRailWidth(next);
    },
    [],
  );

  const finishRailResize = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = railDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      const containerW = splitContainerRef.current?.clientWidth;
      const finalW = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
        containerW,
      );
      setRailWidth(finalW);
      persistRailWidth(finalW);
      railDragRef.current = null;
      setIsResizingRail(false);
    },
    [persistRailWidth],
  );

  const handleRailResizeDoubleClick = useCallback(() => {
    const containerW = splitContainerRef.current?.clientWidth;
    const resetW = clampRailWidth(RAIL_DEFAULT_WIDTH, containerW);
    setRailWidth(resetW);
    persistRailWidth(resetW);
  }, [persistRailWidth]);

  const handleRailResizeKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      const containerW = splitContainerRef.current?.clientWidth;
      if (e.key === "ArrowLeft") {
        e.preventDefault();
        const next = clampRailWidth(railWidth - RAIL_KEYBOARD_STEP, containerW);
        setRailWidth(next);
        persistRailWidth(next);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        const next = clampRailWidth(railWidth + RAIL_KEYBOARD_STEP, containerW);
        setRailWidth(next);
        persistRailWidth(next);
      } else if (e.key === "Home" || e.key === "0") {
        e.preventDefault();
        const next = clampRailWidth(RAIL_DEFAULT_WIDTH, containerW);
        setRailWidth(next);
        persistRailWidth(next);
      }
    },
    [persistRailWidth, railWidth],
  );

  // Close pairing drawer on Escape
  useEffect(() => {
    if (!pairingPanelOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        onSetPairingPanelOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [pairingPanelOpen, onSetPairingPanelOpen]);

  const openPairingDrawer = (tab: PairingWizardTab = "host") => {
    onSetWizardTab(tab);
    onSetPairingPanelOpen(true);
  };

  const handleSelectItem = (id: MeshSelection, openMobile = false) => {
    setSelectedId(id);
    setConfirmRevokeNodeId(null);
    if (openMobile) {
      setMobileDetailOpen(true);
    }
  };

  const handleQuickSharingMode = (next: SharingMode) => {
    if (next === "on") {
      void onPatchIdlePolicy({
        share_enabled: true,
        share_while_active: true,
        screen_guard: false,
        paused_until_epoch_secs: null,
      });
    } else if (next === "idle") {
      void onPatchIdlePolicy({
        share_enabled: true,
        share_while_active: false,
        screen_guard: true,
        paused_until_epoch_secs: null,
      });
    } else {
      void onPatchIdlePolicy({
        share_enabled: false,
        paused_until_epoch_secs: null,
      });
    }
  };

  // Mesh aggregates for Transport & header summaries
  const totalMeshDevices = pairedPeers.length + 1;
  const totalOnlineDevices = onlinePeers.length + 1;
  const totalSharingDevices = sharingPeers.length + (localIsSharing ? 1 : 0);

  const onlineFreeMemMb =
    (localNode.manifest.compute.share_enabled
      ? localNode.manifest.compute.free_mem_mb
      : 0) +
    sharingPeers.reduce(
      (acc, p) => acc + (p.manifest?.compute.free_mem_mb ?? 0),
      0,
    );
  const totalCachedBlobs =
    localNode.cached_models.length +
    pairedPeers.reduce((acc, p) => acc + p.cached_models.length, 0);

  const meshHeadline =
    pairedPeers.length === 0
      ? "Standalone mode — pair a device to form a mesh"
      : onlinePeers.length === pairedPeers.length
        ? `All ${pairedPeers.length} mesh device${pairedPeers.length === 1 ? "" : "s"} online`
        : onlinePeers.length > 0
          ? `${onlinePeers.length} of ${pairedPeers.length} mesh devices online`
          : `${pairedPeers.length} paired device${pairedPeers.length === 1 ? "" : "s"} · currently offline`;

  const meshPillTone =
    onlinePeers.length > 0
      ? "emerald"
      : pairedPeers.length > 0
        ? "amber"
        : "violet";

  const meshPillLabel =
    onlinePeers.length > 0
      ? "MESH ACTIVE"
      : pairedPeers.length > 0
        ? "PEERS OFFLINE"
        : "LISTENING";

  const pairingRemainingSecs = pairing
    ? Math.max(
        0,
        Math.ceil(
          (new Date(pairing.expires_at).getTime() - pairingNowMs) / 1000,
        ),
      )
    : 0;
  const pairingExpired = pairing != null && pairingRemainingSecs <= 0;

  const localStateTone: "emerald" | "amber" | "violet" | "neutral" =
    localSharingMode === "off"
      ? "neutral"
      : localNode.manifest.state === "COMPUTING" ||
          localNode.manifest.state === "IDLE_ELIGIBLE"
        ? "emerald"
        : localNode.idle_status.thermal_throttled
          ? "amber"
          : "violet";

  const localModeShort =
    localSharingMode === "on"
      ? "Always On"
      : localSharingMode === "idle"
        ? isAndroidHost
          ? "Screen Off"
          : "Idle"
        : "Off";

  const detailTitle =
    selectedId === "local"
      ? `This Device (${localNode.manifest.display_name})`
      : selectedId === "transport"
        ? "Mesh Transport & Static Peers"
        : (selectedPeer?.display_name ?? "Device");

  const detailSubtitle =
    selectedId === "local"
      ? `${localModeShort} · ${(localNode.manifest.compute.free_mem_mb / 1024).toFixed(1)} GB free`
      : selectedId === "transport"
        ? `mTLS 1.3 · :${localNode.mesh_port} · ${staticPeers.length} static`
        : selectedPeer
          ? selectedPeer.online
            ? selectedPeer.manifest?.compute.share_enabled
              ? `${selectedPeer.latency_ms != null ? `${selectedPeer.latency_ms}ms · ` : ""}${selectedPeer.manifest.compute.loaded_model ?? "No model"}`
              : "Online · Sharing Off"
            : "Offline"
          : "";

  const renderComputePill = () => {
    if (!isDeviceComputing) return null;
    return (
      <button
        type="button"
        onClick={() =>
          isServingRemoteCompute
            ? handleSelectItem("local", true)
            : onSetSection?.("orchestrate")
        }
        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-[0.6875rem] font-medium shrink-0 transition ${
          isServingRemoteCompute
            ? "border-violet-400/40 bg-violet-500/20 text-violet-200"
            : "border-emerald-400/40 bg-emerald-500/20 text-emerald-200"
        }`}
      >
        <StatusDot
          tone={isServingRemoteCompute ? "violet" : "emerald"}
          pulse
        />
        {isServingRemoteCompute ? "Serving" : "Computing"}
      </button>
    );
  };

  const renderDeviceRail = (variant: "desktop" | "mobile") => {
    const isMobile = variant === "mobile";

    const filterChips: Array<{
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

    return (
      <div className="flex flex-col flex-1 min-h-0">
        {/* Mobile 1-Tap Local Sharing Quick-Toggle Bar */}
        {isMobile && (
          <div className="px-3 pt-3 pb-2.5 border-b border-zinc-800/70 shrink-0">
            <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 px-3 py-2.5 flex items-center justify-between gap-2.5">
              <button
                type="button"
                onClick={() => handleSelectItem("local", true)}
                className="min-w-0 text-left flex-1"
              >
                <div className="flex items-center gap-1.5">
                  <StatusDot
                    tone={localStateTone}
                    pulse={
                      localNode.manifest.state === "COMPUTING" && localIsSharing
                    }
                  />
                  <span className="text-xs font-semibold text-zinc-100 truncate">
                    {localNode.manifest.display_name}
                  </span>
                </div>
                <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                  This Device · {localModeShort} · Tap for rules
                </div>
              </button>

              <SegmentedControl
                size="sm"
                ariaLabel="Quick sharing mode"
                value={localSharingMode}
                onChange={(val) => handleQuickSharingMode(val as SharingMode)}
                options={[
                  { value: "on", label: "On" },
                  { value: "idle", label: "Idle" },
                  { value: "off", label: "Off" },
                ]}
              />
            </div>
          </div>
        )}

        {/* Filter Chips */}
        <div
          className={`${
            isMobile ? "px-3 py-2" : "px-2.5 pt-2.5 pb-2"
          } shrink-0 border-b border-zinc-800/70`}
        >
          <div className="flex items-center gap-1 overflow-x-auto no-scrollbar">
            {filterChips.map((chip) => {
              const active = railFilter === chip.id;
              return (
                <button
                  key={chip.id}
                  type="button"
                  onClick={() => setRailFilter(chip.id)}
                  className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-full text-[0.6875rem] font-medium border transition shrink-0 ${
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

        {/* Scrollable Device List */}
        <div
          className={`flex-1 overflow-y-auto ${
            isMobile ? "px-3 py-3 space-y-4" : "px-2.5 py-2.5 space-y-3"
          }`}
        >
          {/* THIS DEVICE (Desktop always; Mobile has quick-toggle above, plus row if not hidden by sharing filter) */}
          {(!isMobile || railFilter !== "sharing" || localIsSharing) && (
            <div className="space-y-1">
              <div className="px-2 text-[0.625rem] font-semibold uppercase tracking-wider text-zinc-500">
                This Device
              </div>
              <button
                type="button"
                onClick={() => handleSelectItem("local", isMobile)}
                className={`w-full rounded-xl border px-2.5 py-2 text-left transition flex items-start justify-between gap-2 ${
                  localSelected
                    ? "border-violet-400/40 bg-violet-500/15 text-zinc-100"
                    : "border-transparent hover:border-zinc-800 hover:bg-zinc-900/60 text-zinc-200"
                }`}
              >
                <div className="flex items-start gap-2 min-w-0 flex-1">
                  <PeerPlatformIcon
                    platform={localNode.manifest.os}
                    className={`h-3.5 w-3.5 mt-0.5 shrink-0 ${
                      localSelected ? "text-violet-300" : "text-zinc-400"
                    }`}
                  />
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1.5 min-w-0">
                      <span className="text-xs font-semibold truncate">
                        {localNode.manifest.display_name}
                      </span>
                      {localIsConductor && (
                        <MetaTag tone="violet">Conductor</MetaTag>
                      )}
                      {localNode.is_ca_issuer && (
                        <MetaTag tone="emerald">Root CA</MetaTag>
                      )}
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5 font-mono">
                      {localModeShort} ·{" "}
                      {(localNode.manifest.compute.free_mem_mb / 1024).toFixed(
                        1,
                      )}{" "}
                      GB free
                    </div>
                  </div>
                </div>
                <div className="flex items-center gap-1.5 shrink-0 mt-0.5">
                  <StatusDot
                    tone={localStateTone}
                    pulse={
                      localNode.manifest.state === "COMPUTING" &&
                      localIsSharing
                    }
                  />
                  {isMobile && (
                    <ChevronRight
                      className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                      aria-hidden="true"
                    />
                  )}
                </div>
              </button>
            </div>
          )}

          {/* PAIRED DEVICES */}
          <div className="space-y-1">
            <div className="px-2 flex items-center justify-between gap-2">
              <span className="text-[0.625rem] font-semibold uppercase tracking-wider text-zinc-500">
                Paired Devices ({pairedPeers.length})
              </span>
              {pairedPeers.length > 0 && (
                <span className="text-[0.625rem] font-mono text-zinc-500">
                  {onlinePeers.length}/{pairedPeers.length} online
                </span>
              )}
            </div>

            {filteredPeers.length === 0 ? (
              <div className="rounded-xl border border-dashed border-zinc-800/90 bg-zinc-950/40 p-4 text-center space-y-2.5">
                <div className="text-xs font-medium text-zinc-300">
                  {pairedPeers.length === 0
                    ? "No paired devices yet"
                    : `No ${railFilter} peers`}
                </div>
                <p className="text-[0.6875rem] text-zinc-500">
                  {pairedPeers.length === 0
                    ? "Pair macOS, Linux, or Android nodes over LAN mTLS 1.3."
                    : "Switch filter to All to see offline or non-sharing peers."}
                </p>
                {pairedPeers.length === 0 && (
                  <button
                    type="button"
                    onClick={() => openPairingDrawer("host")}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                  >
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                    Pair Device
                  </button>
                )}
              </div>
            ) : (
              <div className="space-y-1">
                {filteredPeers.map((peer) => {
                  const m = peer.manifest;
                  const isSelected = !isMobile && selectedId === peer.node_id;
                  const isConductor =
                    electedConductor?.node_id === peer.node_id;
                  const isSharing = Boolean(
                    peer.online && m?.compute.share_enabled,
                  );
                  const isSharingOff = Boolean(
                    peer.online && m && !m.compute.share_enabled,
                  );
                  const dotTone: "emerald" | "amber" | "neutral" = isSharing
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
                            m.compute.loaded_model &&
                            m.compute.bench_tok_per_sec > 0
                              ? ` · ${m.compute.bench_tok_per_sec.toFixed(1)} tok/s`
                              : ""
                          }`
                      : `Offline · ${new Date(peer.last_seen_at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;

                  return (
                    <button
                      key={peer.node_id}
                      type="button"
                      onClick={() => handleSelectItem(peer.node_id, isMobile)}
                      className={`w-full rounded-xl border px-2.5 py-2 text-left transition flex items-start justify-between gap-2 ${
                        isSelected
                          ? "border-violet-400/40 bg-violet-500/15 text-zinc-100"
                          : "border-transparent hover:border-zinc-800 hover:bg-zinc-900/60 text-zinc-200"
                      }`}
                    >
                      <div className="flex items-start gap-2 min-w-0 flex-1">
                        <PeerPlatformIcon
                          platform={peer.platform}
                          className={`h-3.5 w-3.5 mt-0.5 shrink-0 ${
                            isSelected
                              ? "text-violet-300"
                              : peer.online
                                ? "text-zinc-400"
                                : "text-zinc-500"
                          }`}
                        />
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5 min-w-0">
                            <span className="text-xs font-semibold truncate">
                              {peer.display_name}
                            </span>
                            {isConductor && (
                              <MetaTag tone="violet">Conductor</MetaTag>
                            )}
                          </div>
                          <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5 font-mono">
                            {subLine}
                          </div>
                        </div>
                      </div>
                      <div className="flex items-center gap-1.5 shrink-0 mt-0.5">
                        <StatusDot
                          tone={dotTone}
                          pulse={
                            isSharing && m?.state === "COMPUTING"
                          }
                        />
                        {isMobile && (
                          <ChevronRight
                            className="h-3.5 w-3.5 text-zinc-500 shrink-0"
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
        </div>

        {/* Bottom Pinned Mesh Transport & Static Peers Row */}
        <div
          className={`${
            isMobile ? "px-3 py-2.5 safe-bottom" : "p-2.5"
          } border-t border-zinc-800/70 shrink-0`}
        >
          <button
            type="button"
            onClick={() => handleSelectItem("transport", isMobile)}
            className={`w-full rounded-xl border px-2.5 py-2 text-left transition flex items-start justify-between gap-2 ${
              transportSelected
                ? "border-violet-400/40 bg-violet-500/15 text-zinc-100"
                : "border-zinc-800/80 bg-zinc-950/50 hover:bg-zinc-900/70 hover:border-zinc-700 text-zinc-200"
            }`}
          >
            <div className="flex items-start gap-2 min-w-0 flex-1">
              <Wifi
                className={`h-3.5 w-3.5 mt-0.5 shrink-0 ${
                  transportSelected ? "text-violet-300" : "text-zinc-400"
                }`}
                aria-hidden="true"
              />
              <div className="min-w-0 flex-1">
                <div className="text-xs font-medium text-zinc-100 truncate">
                  Mesh Transport &amp; Static Peers
                </div>
                <div className="flex items-center gap-2 mt-0.5 text-[0.6875rem] font-mono text-zinc-400">
                  <span className="truncate">_symphony._tcp.local</span>
                  {discoveredUnpaired.length > 0 && (
                    <span className="inline-flex items-center gap-1 text-violet-300 shrink-0">
                      <StatusDot tone="violet" pulse />
                      {discoveredUnpaired.length} nearby
                    </span>
                  )}
                </div>
              </div>
            </div>
            {isMobile && (
              <ChevronRight
                className="h-3.5 w-3.5 text-zinc-500 mt-0.5 shrink-0"
                aria-hidden="true"
              />
            )}
          </button>
        </div>
      </div>
    );
  };

  const renderPeerInspector = (peer: PairedPeerItem) => {
    const m = peer.manifest;
    const isConductor = electedConductor?.node_id === peer.node_id;
    const isSharing = Boolean(peer.online && m?.compute.share_enabled);
    const isSharingOff = Boolean(
      peer.online && m && !m.compute.share_enabled,
    );
    const isConfirmingRevoke = confirmRevokeNodeId === peer.node_id;

    const subtitle =
      peer.online && m
        ? isSharingOff
          ? `Sharing off · Mesh sync active${peer.latency_ms != null ? ` · ${peer.latency_ms}ms` : ""}`
          : `${
              m.compute.loaded_model
                ? `${m.compute.loaded_model}${m.compute.bench_tok_per_sec > 0 ? ` (${m.compute.bench_tok_per_sec.toFixed(1)} tok/s)` : ""}`
                : "No model loaded"
            } · ${(m.compute.free_mem_mb / 1024).toFixed(1)} GB free · ${
              m.power.on_ac ? "AC Power" : `Battery ${m.power.battery_pct}%`
            } · ${friendlyLifecycle(m.state)}`
        : `Last seen ${new Date(peer.last_seen_at).toLocaleString()} · ${peer.endpoint ?? "mDNS"}`;

    const thermalValue = m
      ? m.power.silicon_temp_c != null || m.power.gpu_temp_c != null
        ? [
            m.power.silicon_temp_c != null
              ? `CPU ${Math.round(m.power.silicon_temp_c)}°C`
              : null,
            m.power.gpu_temp_c != null
              ? `GPU ${Math.round(m.power.gpu_temp_c)}°C`
              : null,
          ]
            .filter(Boolean)
            .join(" / ")
        : m.power.battery_temp_c != null
          ? `${m.power.battery_temp_c.toFixed(1)}°C`
          : m.power.thermal
      : "—";

    return (
      <section className="mx-auto w-full max-w-3xl space-y-4">
        {/* 1. Peer Hero Card */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 md:p-6 space-y-3">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="flex items-start gap-3 min-w-0 flex-1">
              <div
                className={`h-9 w-9 rounded-xl border flex items-center justify-center shrink-0 mt-0.5 ${
                  isSharing
                    ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-300"
                    : isSharingOff
                      ? "border-amber-500/25 bg-amber-500/10 text-amber-300"
                      : "border-zinc-800 bg-zinc-950/70 text-zinc-500"
                }`}
              >
                <PeerPlatformIcon platform={peer.platform} className="h-4 w-4" />
              </div>

              <div className="space-y-1 min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
                  <span className="font-mono">
                    {m ? `${m.os}/${m.arch}` : peer.platform}
                  </span>
                  {isConductor && <MetaTag tone="violet">Conductor</MetaTag>}
                  {peer.is_ca_issuer && (
                    <MetaTag tone="emerald">Root CA</MetaTag>
                  )}
                </div>
                <h2 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100 truncate">
                  {peer.display_name}
                </h2>
                <p className="text-xs text-zinc-400">{subtitle}</p>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2 shrink-0">
              <StatusPill
                tone={
                  isSharing
                    ? "emerald"
                    : isSharingOff
                      ? "amber"
                      : "neutral"
                }
                mono
                dotColor={
                  isSharing
                    ? "bg-emerald-400"
                    : isSharingOff
                      ? "bg-amber-400"
                      : "bg-zinc-500"
                }
                pulse={isSharing && m?.state === "COMPUTING"}
                className="py-1"
              >
                {!peer.online
                  ? "Offline"
                  : isSharingOff
                    ? "Sharing Off"
                    : peer.latency_ms != null
                      ? `${peer.latency_ms}ms`
                      : "Online"}
              </StatusPill>

              {peer.online && m?.compute.share_enabled && (
                <button
                  type="button"
                  onClick={() => onRouteChatToPeer(peer.node_id)}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                >
                  <TerminalSquare className="h-3.5 w-3.5" aria-hidden="true" />
                  Route Chat
                </button>
              )}
            </div>
          </div>
        </div>

        {/* 2. Live Telemetry Card */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 md:p-5 space-y-3">
          <div className="flex items-center gap-2 text-xs font-semibold text-zinc-200">
            <Activity className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
            Live Telemetry
          </div>

          {m ? (
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
              <div className="rounded-xl bg-zinc-950/70 border border-zinc-800/80 px-3 py-2.5">
                <div className="text-[0.6875rem] text-zinc-400">Lifecycle</div>
                <div
                  className={`text-xs font-mono font-medium mt-1 truncate ${
                    m.compute.share_enabled
                      ? "text-emerald-300"
                      : "text-amber-300"
                  }`}
                >
                  {m.state} ·{" "}
                  {m.compute.share_enabled ? "Sharing" : "Sharing Off"}
                </div>
              </div>

              <div className="rounded-xl bg-zinc-950/70 border border-zinc-800/80 px-3 py-2.5">
                <div className="text-[0.6875rem] text-zinc-400">
                  Power &amp; Thermal
                </div>
                <div className="text-xs font-mono font-medium text-zinc-200 mt-1 truncate">
                  {m.power.on_ac ? "AC" : `${m.power.battery_pct}%`} ·{" "}
                  {thermalValue}
                </div>
              </div>

              <div className="rounded-xl bg-zinc-950/70 border border-zinc-800/80 px-3 py-2.5">
                <div className="text-[0.6875rem] text-zinc-400">
                  Memory &amp; Arch
                </div>
                <div className="text-xs font-mono font-medium text-zinc-200 mt-1 truncate">
                  {(m.compute.free_mem_mb / 1024).toFixed(1)} GB · {m.os}/
                  {m.arch}
                </div>
              </div>

              <div className="rounded-xl bg-zinc-950/70 border border-zinc-800/80 px-3 py-2.5">
                <div className="text-[0.6875rem] text-zinc-400">
                  LAN Model Cache
                </div>
                <div className="text-xs font-mono font-medium text-zinc-200 mt-1 truncate">
                  {peer.cached_models.length} GGUF blob
                  {peer.cached_models.length === 1 ? "" : "s"}
                </div>
              </div>
            </div>
          ) : (
            <div className="rounded-xl bg-zinc-950/60 border border-zinc-800/80 px-3.5 py-3 text-xs text-zinc-400">
              Peer is currently offline — live telemetry will resume once it
              reconnects over mTLS 1.3.
            </div>
          )}
        </div>

        {/* 3. Cached Models & Capabilities */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 md:p-5 space-y-3">
          <div className="flex items-center gap-2 text-xs font-semibold text-zinc-200">
            <HardDrive className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
            Cached Models &amp; Capabilities
          </div>

          {peer.cached_models.length > 0 ? (
            <div className="flex flex-wrap gap-1.5">
              {peer.cached_models.map((blob) => (
                <span
                  key={blob.sha256}
                  className="px-2.5 py-1 rounded-lg bg-zinc-950/80 border border-zinc-800 text-[0.6875rem] font-mono text-zinc-200"
                >
                  {blob.display_name} ({blob.quantization})
                </span>
              ))}
            </div>
          ) : (
            <p className="text-xs text-zinc-500">
              No cached GGUF models reported by this peer.
            </p>
          )}

          {m && m.capabilities.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5 pt-2 border-t border-zinc-800/70">
              {m.capabilities.map((cap) => (
                <MetaTag key={cap} tone="violet" mono>
                  {cap}
                </MetaTag>
              ))}
            </div>
          )}
        </div>

        {/* 4. Identity & Trust */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 md:p-5 space-y-3 text-xs">
          <div className="flex items-center gap-2 text-xs font-semibold text-zinc-200">
            <ShieldCheck
              className="h-3.5 w-3.5 text-violet-400"
              aria-hidden="true"
            />
            Identity &amp; Trust
          </div>

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
            <CopyableField
              label="Node ID"
              value={peer.node_id}
              copied={copiedDeviceField === `peer_node_${peer.node_id}`}
              onCopy={() =>
                onCopyDeviceField(`peer_node_${peer.node_id}`, peer.node_id)
              }
              title="Copy Node ID"
            />

            {peer.endpoint ? (
              <CopyableField
                label="Endpoint"
                value={peer.endpoint}
                copied={copiedDeviceField === `peer_ep_${peer.node_id}`}
                onCopy={() =>
                  onCopyDeviceField(`peer_ep_${peer.node_id}`, peer.endpoint!)
                }
                title="Copy Endpoint"
              />
            ) : (
              <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-3 py-2">
                <span className="text-zinc-400 shrink-0">Endpoint</span>
                <span className="font-mono text-zinc-300">mDNS</span>
              </div>
            )}

            <CopyableField
              label="Cert SHA-256"
              value={peer.cert_sha256}
              copied={copiedDeviceField === `peer_cert_${peer.node_id}`}
              onCopy={() =>
                onCopyDeviceField(`peer_cert_${peer.node_id}`, peer.cert_sha256)
              }
              title="Copy Certificate SHA-256"
              className="sm:col-span-2"
            />
          </div>

          <div className="flex justify-end pt-2 border-t border-zinc-800/70">
            {isConfirmingRevoke ? (
              <InlineConfirm
                prompt="Revoke mTLS cert?"
                confirmLabel="Confirm Revoke"
                onConfirm={() => {
                  setConfirmRevokeNodeId(null);
                  onRemovePeer(peer.node_id, peer.display_name);
                }}
                onCancel={() => setConfirmRevokeNodeId(null)}
              />
            ) : (
              <button
                type="button"
                onClick={() => setConfirmRevokeNodeId(peer.node_id)}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-rose-500/30 bg-rose-500/15 hover:bg-rose-500/25 text-rose-200 text-xs font-medium transition"
              >
                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                Unpair &amp; Revoke
              </button>
            )}
          </div>
        </div>
      </section>
    );
  };

  const renderTransportView = () => (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      {/* 1. Mesh Overview & Local Transport Hero */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 md:p-6 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-1 min-w-0">
            <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
              <span className="font-medium text-zinc-300">
                Local Compute Mesh
              </span>
              <span>·</span>
              <span className="font-mono">
                mTLS 1.3 · :{localNode.mesh_port}
              </span>
              {localNode.is_ca_issuer && (
                <MetaTag tone="emerald">Root CA</MetaTag>
              )}
            </div>
            <h2 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100">
              {meshHeadline}
            </h2>
            <p className="text-xs text-zinc-400">
              Conductor:{" "}
              <span className="font-mono text-zinc-200">
                {electedConductor
                  ? `${electedConductor.display_name}${electedConductor.loaded_model ? ` · ${electedConductor.loaded_model}` : ""}`
                  : "Awaiting Model"}
              </span>{" "}
              · {(onlineFreeMemMb / 1024).toFixed(1)} GB mesh free ·{" "}
              {totalCachedBlobs} cached GGUF(s)
            </p>
          </div>

          <StatusPill
            tone={meshPillTone}
            mono
            dotColor={onlinePeers.length > 0 ? "bg-emerald-400" : undefined}
            pulse={onlinePeers.length > 0}
            className="py-1"
          >
            {meshPillLabel}
          </StatusPill>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 text-xs">
          <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-3 py-2">
            <span className="text-zinc-400 shrink-0">mDNS Service</span>
            <MetaTag tone="violet" mono>
              _symphony._tcp.local
            </MetaTag>
          </div>

          <CopyableField
            label="LAN Endpoint"
            value={localNode.primary_lan_endpoint}
            copied={copiedDeviceField === "net_lan"}
            onCopy={() =>
              onCopyDeviceField("net_lan", localNode.primary_lan_endpoint)
            }
            title="Copy LAN Endpoint"
          />

          <CopyableField
            label="Mesh Root CA"
            value={localNode.mesh_fingerprint}
            copied={copiedDeviceField === "net_ca"}
            onCopy={() =>
              onCopyDeviceField("net_ca", localNode.mesh_fingerprint)
            }
            title="Copy Mesh Root CA Fingerprint"
            className="sm:col-span-2"
          />
        </div>
      </div>

      {/* 2. Nearby Unpaired LAN Nodes */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Wifi className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
            <span className="text-xs font-semibold text-zinc-200">
              Nearby LAN Discovery
            </span>
            {discoveredUnpaired.length > 0 && (
              <MetaTag tone="violet" mono>
                {discoveredUnpaired.length} unpaired
              </MetaTag>
            )}
          </div>
          <button
            type="button"
            onClick={() => openPairingDrawer("join")}
            className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-xs text-zinc-300 transition"
          >
            <KeyRound className="h-3 w-3" aria-hidden="true" />
            Join Mesh
          </button>
        </div>

        {discoveredUnpaired.length === 0 ? (
          <div className="p-4 text-xs text-zinc-400">
            Listening on <code className="font-mono text-zinc-300">_symphony._tcp.local</code>{" "}
            for unpaired Symphony devices on your LAN.
          </div>
        ) : (
          <div className="p-4 grid grid-cols-1 sm:grid-cols-2 gap-2">
            {discoveredUnpaired.map((d) => {
              const addr = d.addresses[0] ?? "";
              return (
                <div
                  key={d.txt.node_id}
                  className="rounded-xl border border-zinc-800/80 bg-zinc-950/60 px-3 py-2.5 flex items-center justify-between gap-2 text-xs"
                >
                  <div className="min-w-0">
                    <div className="font-mono text-zinc-200 truncate">
                      {d.txt.node_id}
                    </div>
                    <div className="font-mono text-[0.6875rem] text-zinc-400 truncate">
                      {addr} · CA {d.txt.mesh_fingerprint.slice(0, 10)}…
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => {
                      onSetJoinEndpoint(addr);
                      onSetJoinExpectedFp(d.txt.mesh_fingerprint);
                      openPairingDrawer("join");
                    }}
                    className="px-2.5 py-1 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-[0.6875rem] font-medium shrink-0 transition"
                  >
                    Pair
                  </button>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* 3. Static Peer Endpoints Fallback */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 md:p-5 space-y-3">
        <div>
          <div className="text-xs font-semibold text-zinc-100">
            Static Peer Endpoints
          </div>
          <p className="text-[0.6875rem] text-zinc-400 mt-0.5">
            Optional VLAN, Tailscale, or AP-isolation fallback probed over mTLS
            1.3 alongside mDNS.
          </p>
        </div>

        <form
          onSubmit={onAddStaticPeer}
          className="flex flex-wrap sm:flex-nowrap gap-2"
        >
          <input
            type="text"
            value={staticPeerInput}
            onChange={(e) => onSetStaticPeerInput(e.target.value)}
            placeholder="e.g. 192.168.1.42:51740 or 100.64.0.8:51740"
            className="flex-1 min-w-0 rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
          />
          <button
            type="submit"
            disabled={isMeshBusy || !staticPeerInput.trim()}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-100 text-xs font-medium transition shrink-0"
          >
            <Plus className="h-3.5 w-3.5" aria-hidden="true" />
            Add Endpoint
          </button>
        </form>

        {staticPeers.length > 0 && (
          <div className="flex flex-wrap gap-2">
            {staticPeers.map((ep) => (
              <span
                key={ep}
                className="inline-flex items-center gap-2 px-2.5 py-1 rounded-lg bg-zinc-950 border border-zinc-800 text-xs font-mono text-zinc-300"
              >
                {ep}
                <button
                  type="button"
                  onClick={() => onRemoveStaticPeer(ep)}
                  className="text-zinc-500 hover:text-rose-400"
                  title="Remove static endpoint"
                  aria-label={`Remove ${ep}`}
                >
                  ×
                </button>
              </span>
            ))}
          </div>
        )}
      </div>
    </section>
  );

  return (
    <div
      ref={splitContainerRef}
      className={`flex-1 flex min-w-0 min-h-0 overflow-hidden bg-zinc-950 ${
        isResizingRail ? "select-none cursor-col-resize" : ""
      }`}
    >
      {/* Desktop Collapsible & Resizable Left Rail */}
      {railOpen && (
        <>
          <aside
            style={{ width: `${railWidth}px` }}
            aria-label="Mesh devices"
            className="hidden lg:flex flex-col shrink-0 bg-zinc-900/35 min-h-0 overflow-hidden"
          >
            {renderDeviceRail("desktop")}
          </aside>
          <div
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize mesh devices panel"
            aria-valuemin={RAIL_MIN_WIDTH}
            aria-valuemax={RAIL_MAX_WIDTH}
            aria-valuenow={railWidth}
            tabIndex={0}
            title="Drag to resize · Double-click to reset"
            onPointerDown={handleRailResizePointerDown}
            onPointerMove={handleRailResizePointerMove}
            onPointerUp={finishRailResize}
            onPointerCancel={finishRailResize}
            onDoubleClick={handleRailResizeDoubleClick}
            onKeyDown={handleRailResizeKeyDown}
            className="hidden lg:flex relative w-px shrink-0 bg-zinc-800/80 cursor-col-resize group focus:outline-none z-10"
          >
            <span
              aria-hidden="true"
              className="absolute inset-y-0 -left-1 -right-1"
            />
            <span
              aria-hidden="true"
              className={`pointer-events-none absolute inset-y-0 left-1/2 -translate-x-1/2 transition-all duration-150 ${
                isResizingRail
                  ? "w-0.5 bg-violet-500"
                  : "w-px bg-transparent group-hover:w-0.5 group-hover:bg-violet-500/70 group-focus-visible:w-0.5 group-focus-visible:bg-violet-500"
              }`}
            />
          </div>
        </>
      )}

      {/* Mobile / Tablet Page 1: Full-Screen Device List */}
      {!mobileDetailOpen && (
        <div className="lg:hidden flex-1 flex flex-col min-w-0 min-h-0 bg-zinc-950">
          <header className="safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
            <div className="flex items-center gap-2.5 min-w-0 flex-1">
              <button
                type="button"
                onClick={() => onOpenMobileNav?.()}
                aria-label="Open navigation menu"
                className="md:hidden relative h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-900/80 text-zinc-200 hover:text-zinc-50 flex items-center justify-center shrink-0 transition"
              >
                <Menu className="h-4 w-4" aria-hidden="true" />
                {hasMobileNavActivity && (
                  <span className="absolute -top-0.5 -right-0.5 h-2 w-2 rounded-full bg-violet-400 animate-pulse" />
                )}
              </button>
              <div className="min-w-0 flex-1">
                <div className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                  Mesh
                </div>
                <div className="text-[0.6875rem] font-mono tabular-nums text-zinc-400 truncate leading-tight mt-0.5">
                  {totalOnlineDevices}/{totalMeshDevices} online ·{" "}
                  {localModeShort}
                </div>
              </div>
            </div>

            <div className="flex items-center gap-1.5 shrink-0">
              {renderComputePill()}
              <button
                type="button"
                disabled={isMeshBusy}
                onClick={onSyncFleet}
                aria-label="Refresh mesh peers"
                className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 flex items-center justify-center transition"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 ${isMeshBusy ? "animate-spin" : ""}`}
                  aria-hidden="true"
                />
              </button>
              <button
                type="button"
                onClick={() => openPairingDrawer("host")}
                className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
              >
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                Pair
              </button>
            </div>
          </header>

          {renderDeviceRail("mobile")}
        </div>
      )}

      {/* Main Detail Column (Desktop always; Mobile Page 2 when mobileDetailOpen) */}
      <div
        className={`${
          mobileDetailOpen ? "flex" : "hidden lg:flex"
        } flex-1 flex-col min-w-0 min-h-0 bg-zinc-950 ${
          isResizingRail ? "pointer-events-none" : ""
        }`}
      >
        {/* Mobile / Tablet Page 2: Sticky Detail Header */}
        <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
          <button
            type="button"
            onClick={() => setMobileDetailOpen(false)}
            aria-label="Back to mesh devices"
            className="h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-900/80 text-zinc-200 hover:text-zinc-50 flex items-center justify-center shrink-0 transition"
          >
            <ArrowLeft className="h-4 w-4" aria-hidden="true" />
          </button>

          <div className="flex-1 min-w-0 px-0.5">
            <div className="text-sm font-semibold text-zinc-100 truncate leading-tight">
              {detailTitle}
            </div>
            <div className="text-[0.6875rem] font-mono text-zinc-400 truncate leading-tight mt-0.5">
              {detailSubtitle}
            </div>
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            {renderComputePill()}
            <button
              type="button"
              onClick={() => openPairingDrawer("host")}
              className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
            >
              <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              Pair
            </button>
          </div>
        </header>

        {/* Desktop Quiet Single-Line Studio Top Bar */}
        <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
          <div className="flex items-center gap-2.5 min-w-0 flex-1">
            <button
              type="button"
              onClick={() => setRailOpen((prev) => !prev)}
              title={railOpen ? "Hide devices rail" : "Show devices rail"}
              aria-label={railOpen ? "Hide devices rail" : "Show devices rail"}
              className="h-7 w-7 rounded-lg border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
            >
              {railOpen ? (
                <PanelLeftClose className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <PanelLeftOpen className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>

            <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400 shrink-0">
              <Cpu className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
              <span>Mesh</span>
            </span>
            <span className="text-zinc-600 text-xs shrink-0">/</span>

            <h1 className="text-sm font-semibold text-zinc-100 truncate">
              {detailTitle}
            </h1>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {renderComputePill()}
            <button
              type="button"
              disabled={isMeshBusy}
              onClick={onSyncFleet}
              title="Probe peers over mTLS 1.3 and refresh LAN discovery"
              className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${isMeshBusy ? "animate-spin" : ""}`}
                aria-hidden="true"
              />
              Refresh
            </button>
            <button
              type="button"
              onClick={() => openPairingDrawer("host")}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
            >
              <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              Pair Device
            </button>
          </div>
        </header>

        {/* Scrollable Detail Pane */}
        <div className="flex-1 min-h-0 overflow-y-auto px-4 sm:px-6 py-5 safe-bottom">
          {selectedId === "local" ? (
            <SharingView
              status={status}
              fleet={fleet}
              electedConductor={electedConductor}
              isAndroidHost={isAndroidHost}
              isServiceBusy={isServiceBusy}
              nodeDisplayLookup={nodeDisplayLookup}
              copiedDeviceField={copiedDeviceField}
              onCopyDeviceField={onCopyDeviceField}
              onPatchIdlePolicy={onPatchIdlePolicy}
              onTriggerFastYield={onTriggerFastYield}
              onToggleAutostart={onToggleAutostart}
              onSaveDisplayName={onSaveDisplayName}
              onDetectDisplayName={onDetectDisplayName}
              onToggleAndroidFgs={onToggleAndroidFgs}
              onRequestDozeExemption={onRequestDozeExemption}
            />
          ) : selectedId === "transport" ? (
            renderTransportView()
          ) : selectedPeer ? (
            renderPeerInspector(selectedPeer)
          ) : null}
        </div>
      </div>

      {/* Right Slide-Over Drawer / Mobile Bottom Sheet: Pair Device */}
      {pairingPanelOpen && (
        <div
          className="fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex justify-end items-end md:items-stretch"
          onClick={(e) => {
            if (e.target === e.currentTarget) onSetPairingPanelOpen(false);
          }}
        >
          <div
            role="dialog"
            aria-modal="true"
            aria-label="Pair Mesh Device"
            className="w-full md:max-w-lg bg-zinc-900 border-t md:border-t-0 md:border-l border-zinc-800 rounded-t-3xl md:rounded-none shadow-2xl flex flex-col max-h-[88dvh] md:max-h-none safe-bottom"
          >
            <div className="md:hidden pt-2.5 pb-1 flex justify-center shrink-0">
              <span className="w-10 h-1 rounded-full bg-zinc-700" />
            </div>

            <div className="px-4 py-3 border-b border-zinc-800 flex items-center justify-between gap-2 shrink-0">
              <div className="min-w-0">
                <h3 className="text-sm font-semibold text-zinc-100 flex items-center gap-2">
                  {wizardTab === "host" ? (
                    <QrCode
                      className="h-4 w-4 text-violet-400"
                      aria-hidden="true"
                    />
                  ) : (
                    <KeyRound
                      className="h-4 w-4 text-violet-400"
                      aria-hidden="true"
                    />
                  )}
                  Pair Mesh Device
                </h3>
                <p className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                  Mutual TLS 1.3 + Ed25519 certificate exchange over local LAN
                </p>
              </div>
              <button
                type="button"
                onClick={() => onSetPairingPanelOpen(false)}
                aria-label="Close pairing drawer"
                className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-400 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
              >
                <X className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>

            <div className="flex-1 overflow-y-auto p-4 space-y-4">
              <SegmentedControl
                ariaLabel="Pairing mode"
                fullWidthMobile
                className="w-full"
                value={wizardTab}
                onChange={(v) => onSetWizardTab(v as PairingWizardTab)}
                options={[
                  {
                    value: "host",
                    label: "Add Device (QR / PIN)",
                    icon: <QrCode className="h-3.5 w-3.5" aria-hidden="true" />,
                  },
                  {
                    value: "join",
                    label: "Join Existing Mesh",
                    icon: (
                      <KeyRound className="h-3.5 w-3.5" aria-hidden="true" />
                    ),
                    badge:
                      discoveredUnpaired.length > 0
                        ? discoveredUnpaired.length
                        : undefined,
                  },
                ]}
              />

              {wizardTab === "host" ? (
                <div className="space-y-4">
                  <div className="space-y-2">
                    <button
                      type="button"
                      disabled={isMeshBusy}
                      onClick={onGeneratePairing}
                      className="w-full inline-flex items-center justify-center gap-2 px-3.5 py-2.5 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                    >
                      {isMeshBusy ? (
                        <Loader2
                          className="h-3.5 w-3.5 animate-spin"
                          aria-hidden="true"
                        />
                      ) : (
                        <QrCode className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                      {pairing
                        ? "Regenerate QR & 6-Digit PIN"
                        : "Generate 2-Min QR & 6-Digit PIN"}
                    </button>
                    <p className="text-[0.6875rem] text-zinc-400 text-center">
                      Single-use enrollment ticket bound to your Mesh Root CA
                    </p>
                  </div>

                  {pairing && (
                    <div className="rounded-2xl border border-violet-500/25 bg-zinc-950/60 p-4 space-y-4">
                      <div className="flex flex-col items-center gap-3">
                        <div className="rounded-xl bg-white p-2.5 shrink-0 shadow-md">
                          <img
                            src={`data:image/svg+xml;utf8,${encodeURIComponent(pairing.qr_svg)}`}
                            alt="Symphony Pairing QR Code"
                            className="h-44 w-44"
                          />
                        </div>

                        <StatusPill
                          tone={pairingExpired ? "rose" : "emerald"}
                          mono
                        >
                          {pairingExpired
                            ? "Expired"
                            : `Expires in ${formatCountdown(pairingRemainingSecs)}`}
                        </StatusPill>
                      </div>

                      <div className="space-y-3 pt-2 border-t border-zinc-800/70">
                        <div className="flex items-center justify-between gap-2">
                          <div>
                            <div className="text-[0.6875rem] uppercase tracking-wider text-violet-300 font-semibold">
                              6-Digit Pairing PIN
                            </div>
                            <div className="text-2xl font-mono font-bold tracking-widest text-zinc-50 mt-0.5">
                              {formatPinDisplay(pairing.pin_code)}
                            </div>
                          </div>
                          <CopyButton
                            copied={copiedDeviceField === "pair_pin"}
                            onCopy={() =>
                              onCopyDeviceField("pair_pin", pairing.pin_code)
                            }
                            label="Copy PIN"
                            title="Copy 6-digit PIN"
                          />
                        </div>

                        <div className="text-xs text-zinc-400 font-mono truncate">
                          Host:{" "}
                          <span className="text-zinc-200">
                            {pairing.host_endpoint}
                          </span>
                        </div>

                        <div className="flex items-center gap-2">
                          <input
                            type="text"
                            readOnly
                            value={pairing.qr_uri}
                            className="flex-1 min-w-0 rounded-lg bg-zinc-900 border border-zinc-700 px-2.5 py-1.5 text-[0.6875rem] font-mono text-zinc-300 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                          />
                          <CopyButton
                            copied={copiedDeviceField === "pair_uri"}
                            onCopy={() =>
                              onCopyDeviceField("pair_uri", pairing.qr_uri)
                            }
                            label="Copy URI"
                            title="Copy Pairing URI"
                          />
                        </div>
                      </div>
                    </div>
                  )}
                </div>
              ) : (
                <div className="space-y-4">
                  {discoveredUnpaired.length > 0 && (
                    <div className="space-y-1.5">
                      <div className="text-[0.6875rem] font-medium text-zinc-400">
                        Nearby LAN Nodes (click to pre-fill)
                      </div>
                      <div className="flex flex-wrap gap-1.5">
                        {discoveredUnpaired.map((d) => {
                          const addr = d.addresses[0] ?? "";
                          const selected =
                            joinEndpoint === addr && addr !== "";
                          return (
                            <button
                              key={d.txt.node_id}
                              type="button"
                              onClick={() => {
                                onSetJoinEndpoint(addr);
                                onSetJoinExpectedFp(d.txt.mesh_fingerprint);
                              }}
                              className={`px-2.5 py-1.5 rounded-lg border text-xs font-mono transition ${
                                selected
                                  ? "border-violet-400/50 bg-violet-500/15 text-violet-200"
                                  : "border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300"
                              }`}
                            >
                              {d.txt.node_id} · {addr}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}

                  <form
                    onSubmit={onJoinByPin}
                    className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-4 space-y-2.5"
                  >
                    <div className="flex items-center gap-2 text-xs font-semibold text-zinc-200">
                      <KeyRound
                        className="h-3.5 w-3.5 text-violet-400"
                        aria-hidden="true"
                      />
                      Host IP:Port + 6-Digit PIN
                    </div>
                    <input
                      type="text"
                      required
                      value={joinEndpoint}
                      onChange={(e) => onSetJoinEndpoint(e.target.value)}
                      placeholder="192.168.1.10:51740"
                      className="w-full rounded-lg bg-zinc-900 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                    />
                    <input
                      type="text"
                      required
                      maxLength={6}
                      value={joinPin}
                      onChange={(e) => onSetJoinPin(e.target.value)}
                      placeholder="6-Digit PIN (e.g. 482910)"
                      className="w-full rounded-lg bg-zinc-900 border border-zinc-700 px-3 py-2 text-xs font-mono tracking-widest text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                    />
                    {joinExpectedFp && (
                      <div className="flex items-center justify-between gap-2 text-[0.6875rem] font-mono text-violet-300 bg-violet-500/10 border border-violet-400/25 rounded-lg px-2.5 py-1">
                        <span className="truncate">
                          Pinned CA {joinExpectedFp.slice(0, 12)}…
                        </span>
                        <button
                          type="button"
                          onClick={() => onSetJoinExpectedFp("")}
                          className="text-zinc-400 hover:text-zinc-200"
                          title="Clear pinned fingerprint"
                        >
                          ×
                        </button>
                      </div>
                    )}
                    <button
                      type="submit"
                      disabled={isMeshBusy}
                      className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                    >
                      {isMeshBusy ? (
                        <Loader2
                          className="h-3.5 w-3.5 animate-spin"
                          aria-hidden="true"
                        />
                      ) : (
                        <ShieldCheck
                          className="h-3.5 w-3.5"
                          aria-hidden="true"
                        />
                      )}
                      Verify PIN &amp; Pair
                    </button>
                  </form>

                  <form
                    onSubmit={onJoinByQrUri}
                    className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-4 space-y-2.5"
                  >
                    <div className="flex items-center gap-2 text-xs font-semibold text-zinc-200">
                      <Link2
                        className="h-3.5 w-3.5 text-emerald-400"
                        aria-hidden="true"
                      />
                      Pairing URI
                    </div>
                    <textarea
                      rows={3}
                      required
                      value={joinQrUri}
                      onChange={(e) => onSetJoinQrUri(e.target.value)}
                      placeholder="Paste symphony://pair?fp=...&ep=...&pin=..."
                      className="w-full rounded-lg bg-zinc-900 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                    />
                    <button
                      type="submit"
                      disabled={isMeshBusy}
                      className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-50 text-white text-xs font-medium transition"
                    >
                      {isMeshBusy ? (
                        <Loader2
                          className="h-3.5 w-3.5 animate-spin"
                          aria-hidden="true"
                        />
                      ) : (
                        <QrCode className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                      Join via URI
                    </button>
                  </form>
                </div>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
