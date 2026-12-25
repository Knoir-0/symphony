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
  ChevronFirst,
  ChevronLast,
  HardDrive,
  KeyRound,
  Link2,
  Loader2,
  Plus,
  QrCode,
  ShieldCheck,
  TerminalSquare,
  Trash2,
  Wifi,
} from "lucide-react";
import type {
  ElectedConductorView,
  FleetOverviewSnapshot,
  FoundationStatus,
  IdlePolicyConfig,
  PairingPreview,
  PeerSyncScope,
} from "../types";
import { SharingView, resolveSharingMode } from "./SharingView";
import {
  MeshRailPanel,
  PeerPlatformIcon,
  friendlyLifecycle,
  type MeshRailFilter,
  type MeshSelection,
} from "./mesh/MeshRailPanel";
import { MetaTag, StatusDot, StatusPill } from "./ui/Badge";
import { CopyButton, CopyableField } from "./ui/CopyableField";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
  useMediaQuery,
} from "../hooks/useAndroidBackHandler";

type PairedPeerItem = FleetOverviewSnapshot["paired_peers"][number];

export type PairingWizardTab = "host" | "join";
type JoinMethod = "pin" | "uri";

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
  hostSyncScope: PeerSyncScope;
  joinSyncScope: PeerSyncScope;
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
  onSetHostSyncScope: (scope: PeerSyncScope) => void;
  onSetJoinSyncScope: (scope: PeerSyncScope) => void;
  onSetStaticPeerInput: (v: string) => void;
  onCopyDeviceField: (field: string, value: string) => void;
  onSyncFleet: () => void;
  onGeneratePairing: (scopeOverride?: PeerSyncScope) => void;
  onJoinByPin: (e: FormEvent) => void;
  onJoinByQrUri: (e: FormEvent) => void;
  onSetPeerSyncScope: (
    nodeId: string,
    displayName: string,
    syncScope: PeerSyncScope,
  ) => void;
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
  hostSyncScope,
  joinSyncScope,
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
  onSetHostSyncScope,
  onSetJoinSyncScope,
  onSetStaticPeerInput,
  onCopyDeviceField,
  onSyncFleet,
  onGeneratePairing,
  onJoinByPin,
  onJoinByQrUri,
  onSetPeerSyncScope,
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
  const isMobileStudioViewport = useMediaQuery("(max-width: 1023px)");

  useAndroidBackHandler(
    isMobileStudioViewport && mobileDetailOpen,
    () => {
      setMobileDetailOpen(false);
    },
    BACK_PRIORITY.MOBILE_DETAIL,
  );

  const [selectedId, setSelectedId] = useState<MeshSelection>("local");
  const [railFilter, setRailFilter] = useState<MeshRailFilter>("all");
  const [railSearch, setRailSearch] = useState("");
  const [joinMethod, setJoinMethod] = useState<JoinMethod>("pin");
  const [confirmRevokeNodeId, setConfirmRevokeNodeId] = useState<string | null>(
    null,
  );

  const localNode = fleet.local_node;
  const pairedPeers = fleet.paired_peers;
  const discoveredUnpaired = fleet.discovered_unpaired;
  const staticPeers = localNode.static_peers;

  const localSharingMode = resolveSharingMode(localNode.idle_policy);
  const localIsSharing = localSharingMode !== "off";

  const onlinePeers = useMemo(
    () => pairedPeers.filter((p) => p.online),
    [pairedPeers],
  );
  const sharingPeers = useMemo(
    () => onlinePeers.filter((p) => p.manifest?.compute.share_enabled),
    [onlinePeers],
  );

  const selectedPeer: PairedPeerItem | null = useMemo(() => {
    if (
      selectedId === "local" ||
      selectedId === "host" ||
      selectedId === "join" ||
      selectedId === "transport"
    ) {
      return null;
    }
    return pairedPeers.find((p) => p.node_id === selectedId) ?? null;
  }, [selectedId, pairedPeers]);

  // Keep selectedId valid if a paired peer is revoked or removed
  useEffect(() => {
    if (
      selectedId !== "local" &&
      selectedId !== "host" &&
      selectedId !== "join" &&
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

  // Sync external pairingPanelOpen transitions (e.g. after successful join)
  const prevPairingPanelOpenRef = useRef(pairingPanelOpen);
  useEffect(() => {
    const prev = prevPairingPanelOpenRef.current;
    prevPairingPanelOpenRef.current = pairingPanelOpen;
    if (!prev && pairingPanelOpen) {
      setSelectedId(wizardTab === "join" ? "join" : "host");
      setMobileDetailOpen(true);
    } else if (
      prev &&
      !pairingPanelOpen &&
      (selectedId === "host" || selectedId === "join")
    ) {
      setSelectedId("local");
      setMobileDetailOpen(false);
    }
  }, [pairingPanelOpen, wizardTab, selectedId]);

  const handleSelectItem = (id: MeshSelection, openMobile = false) => {
    setSelectedId(id);
    setConfirmRevokeNodeId(null);
    if (id === "host") {
      onSetWizardTab("host");
      onSetPairingPanelOpen(true);
    } else if (id === "join") {
      onSetWizardTab("join");
      onSetPairingPanelOpen(true);
    } else if (pairingPanelOpen) {
      onSetPairingPanelOpen(false);
    }
    if (openMobile) {
      setMobileDetailOpen(true);
    }
  };

  const handleToggleLocalSharing = (nextEnabled: boolean) => {
    if (nextEnabled) {
      void onPatchIdlePolicy({
        share_enabled: true,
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
      ? "Standalone mode — add a device or join a mesh"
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

  const localSharingTone: "emerald" | "violet" | "neutral" =
    localSharingMode === "on"
      ? "emerald"
      : localSharingMode === "idle"
        ? "violet"
        : "neutral";

  const localModeShort =
    localSharingMode === "on"
      ? "Always On"
      : localSharingMode === "idle"
        ? isAndroidHost
          ? "Screen Off"
          : "Idle"
        : "Off";

  const detailGroup =
    selectedId === "local"
      ? "This Device"
      : selectedId === "host" || selectedId === "join"
        ? "Pairing"
        : selectedId === "transport"
          ? "Network"
          : "Paired";

  const detailTitle =
    selectedId === "local"
      ? localNode.manifest.display_name
      : selectedId === "host"
        ? "Add Device"
        : selectedId === "join"
          ? "Join Mesh"
          : selectedId === "transport"
            ? "Transport & Static Peers"
            : (selectedPeer?.display_name ?? "Device");

  const renderHeaderStatusPill = () => {
    if (selectedId === "local") {
      const label = !localIsSharing
        ? "OFF"
        : localNode.idle_status.thermal_throttled
          ? "THERMAL PACING"
          : localNode.manifest.state === "YIELDING"
            ? "STOPPING"
            : localNode.manifest.state;
      return (
        <StatusPill
          tone={localStateTone}
          mono
          dotColor={
            localStateTone === "emerald"
              ? "bg-emerald-400"
              : localStateTone === "amber"
                ? "bg-amber-400"
                : localStateTone === "violet"
                  ? "bg-violet-400"
                  : "bg-zinc-500"
          }
          pulse={localNode.manifest.state === "COMPUTING" && localIsSharing}
        >
          {label}
        </StatusPill>
      );
    }

    if (selectedId === "host") {
      return (
        <StatusPill
          tone={pairing ? (pairingExpired ? "rose" : "emerald") : "violet"}
          mono
        >
          {pairing
            ? pairingExpired
              ? "Ticket Expired"
              : `Active · ${formatCountdown(pairingRemainingSecs)}`
            : "Host QR / PIN"}
        </StatusPill>
      );
    }

    if (selectedId === "join") {
      return (
        <StatusPill
          tone="violet"
          mono
          dotColor={discoveredUnpaired.length > 0 ? "bg-violet-400" : undefined}
          pulse={discoveredUnpaired.length > 0}
        >
          {discoveredUnpaired.length > 0
            ? `${discoveredUnpaired.length} Nearby`
            : "LAN Join"}
        </StatusPill>
      );
    }

    if (selectedId === "transport") {
      return (
        <StatusPill
          tone={meshPillTone}
          mono
          dotColor={onlinePeers.length > 0 ? "bg-emerald-400" : undefined}
          pulse={onlinePeers.length > 0}
        >
          {meshPillLabel}
        </StatusPill>
      );
    }

    if (selectedPeer) {
      const m = selectedPeer.manifest;
      const isSharing = Boolean(selectedPeer.online && m?.compute.share_enabled);
      const isSharingOff = Boolean(
        selectedPeer.online && m && !m.compute.share_enabled,
      );
      return (
        <StatusPill
          tone={isSharing ? "emerald" : isSharingOff ? "amber" : "neutral"}
          mono
          dotColor={
            isSharing
              ? "bg-emerald-400"
              : isSharingOff
                ? "bg-amber-400"
                : "bg-zinc-500"
          }
          pulse={isSharing && m?.state === "COMPUTING"}
        >
          {!selectedPeer.online
            ? "Offline"
            : isSharingOff
              ? "Sharing Off"
              : selectedPeer.latency_ms != null
                ? `Online · ${selectedPeer.latency_ms}ms`
                : "Online"}
        </StatusPill>
      );
    }

    return null;
  };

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
                  {(peer.sync_scope === "compute_only" ||
                    peer.remote_sync_scope === "compute_only") && (
                    <MetaTag tone="amber">Compute only</MetaTag>
                  )}
                </div>
                <h2 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100 truncate">
                  {peer.display_name}
                </h2>
                <p className="text-xs text-zinc-400">{subtitle}</p>
              </div>
            </div>

            {peer.online && m?.compute.share_enabled && (
              <button
                type="button"
                onClick={() => onRouteChatToPeer(peer.node_id)}
                className="inline-flex items-center gap-1.5 min-h-9 px-3.5 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition shrink-0"
              >
                <TerminalSquare className="h-3.5 w-3.5" aria-hidden="true" />
                Route Chat
              </button>
            )}
          </div>
        </div>

        {/* 1b. Sync & Access Card */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 md:p-5 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <div className="text-xs font-semibold text-zinc-200">
                Sync &amp; Access
              </div>
              <p className="text-[0.6875rem] text-zinc-400 mt-0.5">
                {peer.sync_scope === "compute_only"
                  ? "Strict compute + LAN model cache only. Workspaces, chats, automations, memories, and permissions are not shared."
                  : "Shares compute, LAN model cache, workspaces, chats, automations, memories, and permissions."}
              </p>
            </div>
            <SegmentedControl
              ariaLabel="Peer sync scope"
              size="sm"
              fullWidthMobile
              value={peer.sync_scope}
              onChange={(next) => {
                if (next !== peer.sync_scope && !isMeshBusy) {
                  onSetPeerSyncScope(
                    peer.node_id,
                    peer.display_name,
                    next as PeerSyncScope,
                  );
                }
              }}
              options={[
                { value: "compute_only", label: "Compute Only" },
                { value: "compute_and_workspaces", label: "Compute + Workspaces" },
              ]}
            />
          </div>

          {peer.remote_sync_scope === "compute_only" && (
            <div className="rounded-xl border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-[0.6875rem] text-amber-200">
              {peer.display_name} currently restricts this device to{" "}
              <span className="font-semibold">Compute Only</span>. Workspace and
              chat sync will resume only when both devices allow Compute +
              Workspaces.
            </div>
          )}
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
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full border border-rose-500/30 bg-rose-500/15 hover:bg-rose-500/25 text-rose-200 text-xs font-medium transition"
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

      {/* 2. Static Peer Endpoints Fallback */}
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
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-100 text-xs font-medium transition shrink-0"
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
                  className="text-zinc-500 hover:text-rose-400 transition"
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

  const renderHostView = () => (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 md:p-6 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-1 min-w-0 flex-1">
            <h2 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100 flex items-center gap-2">
              <QrCode
                className="h-4 w-4 text-violet-400 shrink-0"
                aria-hidden="true"
              />
              Add a Device to This Mesh
            </h2>
            <p className="text-xs text-zinc-400">
              Generate a single-use 2-minute enrollment ticket bound to your
              Mesh Root CA (mTLS 1.3 + Ed25519).
            </p>
          </div>

          <button
            type="button"
            disabled={isMeshBusy}
            onClick={() => onGeneratePairing(hostSyncScope)}
            className="w-full sm:w-auto inline-flex items-center justify-center gap-2 min-h-10 px-4 py-2 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition shrink-0"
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
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-zinc-800/80 bg-zinc-950/60 px-3.5 py-2.5">
          <div className="min-w-0">
            <div className="text-xs font-medium text-zinc-200">
              Sharing Mode for New Device
            </div>
            <div className="text-[0.6875rem] text-zinc-400 mt-0.5">
              {hostSyncScope === "compute_only"
                ? "Share compute + LAN model cache only (no workspaces, chats, or automations)."
                : "Share compute, workspaces, chats, automations, memories, and permissions."}
            </div>
          </div>
          <SegmentedControl
            ariaLabel="Sharing mode for new device"
            size="sm"
            fullWidthMobile
            value={hostSyncScope}
            onChange={(next) => onSetHostSyncScope(next as PeerSyncScope)}
            options={[
              { value: "compute_only", label: "Compute Only" },
              { value: "compute_and_workspaces", label: "Compute + Workspaces" },
            ]}
          />
        </div>

        {pairing ? (
          <div className="rounded-2xl border border-violet-500/25 bg-zinc-950/60 p-4 sm:p-5 grid grid-cols-1 sm:grid-cols-[auto_1fr] gap-5 items-center">
            <div className="flex flex-col items-center gap-3">
              <div className="rounded-xl bg-white p-2.5 shrink-0 shadow-md">
                <img
                  src={`data:image/svg+xml;utf8,${encodeURIComponent(pairing.qr_svg)}`}
                  alt="Symphony Pairing QR Code"
                  className="h-44 w-44"
                />
              </div>

              <StatusPill tone={pairingExpired ? "rose" : "emerald"} mono>
                {pairingExpired
                  ? "Expired"
                  : `Expires in ${formatCountdown(pairingRemainingSecs)}`}
              </StatusPill>
            </div>

            <div className="space-y-3 min-w-0">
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
                <span className="text-zinc-200">{pairing.host_endpoint}</span>
              </div>

              <div className="flex items-center gap-2">
                <input
                  type="text"
                  readOnly
                  value={pairing.qr_uri}
                  aria-label="Pairing URI"
                  className="flex-1 min-w-0 rounded-lg bg-zinc-900 border border-zinc-700 px-2.5 py-1.5 text-[0.6875rem] font-mono text-zinc-300 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
                <CopyButton
                  copied={copiedDeviceField === "pair_uri"}
                  onCopy={() => onCopyDeviceField("pair_uri", pairing.qr_uri)}
                  label="Copy URI"
                  title="Copy Pairing URI"
                />
              </div>
            </div>
          </div>
        ) : (
          <div className="rounded-xl border border-dashed border-zinc-800/90 bg-zinc-950/50 p-6 text-center space-y-1.5">
            <div className="text-xs font-medium text-zinc-300">
              No active enrollment ticket
            </div>
            <p className="text-[0.6875rem] text-zinc-500 max-w-md mx-auto">
              Generate a short-lived QR code and 6-digit PIN above, then enter
              it in <span className="text-zinc-300">Join Mesh</span> on your
              other Symphony device.
            </p>
          </div>
        )}
      </div>
    </section>
  );

  const renderJoinView = () => (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      {/* 1. Nearby LAN Nodes (lives exclusively in Join Mesh) */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Wifi className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
            <span className="text-xs font-semibold text-zinc-200">
              Nearby LAN Nodes
            </span>
            {discoveredUnpaired.length > 0 && (
              <MetaTag tone="violet" mono>
                {discoveredUnpaired.length} found
              </MetaTag>
            )}
          </div>
          <span className="text-[0.6875rem] text-zinc-500">
            {discoveredUnpaired.length > 0
              ? "Click a node to pre-fill"
              : "_symphony._tcp.local"}
          </span>
        </div>

        {discoveredUnpaired.length === 0 ? (
          <div className="p-4 text-xs text-zinc-400">
            Listening on{" "}
            <code className="font-mono text-zinc-300">
              _symphony._tcp.local
            </code>{" "}
            for unpaired Symphony devices on your LAN. You can also enter a host
            endpoint manually below.
          </div>
        ) : (
          <div className="p-4 grid grid-cols-1 sm:grid-cols-2 gap-2">
            {discoveredUnpaired.map((d) => {
              const addr = d.addresses[0] ?? "";
              const selected = joinEndpoint === addr && addr !== "";
              return (
                <button
                  key={d.txt.node_id}
                  type="button"
                  onClick={() => {
                    onSetJoinEndpoint(addr);
                    onSetJoinExpectedFp(d.txt.mesh_fingerprint);
                    setJoinMethod("pin");
                  }}
                  className={`rounded-xl border px-3 py-2.5 text-left flex items-center justify-between gap-2 text-xs transition ${
                    selected
                      ? "border-violet-400/50 bg-violet-500/15"
                      : "border-zinc-800/80 bg-zinc-950/60 hover:bg-zinc-900/80 hover:border-zinc-700"
                  }`}
                >
                  <div className="min-w-0">
                    <div className="font-mono text-zinc-200 truncate">
                      {d.txt.node_id}
                    </div>
                    <div className="font-mono text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                      {addr} · CA {d.txt.mesh_fingerprint.slice(0, 10)}…
                    </div>
                  </div>
                  <span
                    className={`text-[0.6875rem] font-medium shrink-0 ${
                      selected ? "text-violet-200" : "text-violet-400"
                    }`}
                  >
                    {selected ? "Selected" : "Select"}
                  </span>
                </button>
              );
            })}
          </div>
        )}
      </div>

      {/* 2. Join an Existing Mesh Card (Host + PIN or Pairing URI) */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 md:p-6 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-1 min-w-0">
            <h2 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100 flex items-center gap-2">
              {joinMethod === "pin" ? (
                <KeyRound
                  className="h-4 w-4 text-violet-400 shrink-0"
                  aria-hidden="true"
                />
              ) : (
                <Link2
                  className="h-4 w-4 text-violet-400 shrink-0"
                  aria-hidden="true"
                />
              )}
              Join an Existing Mesh
            </h2>
            <p className="text-xs text-zinc-400">
              Enter the host&apos;s IP:Port and 6-digit PIN, or paste a pairing
              URI.
            </p>
          </div>

          <SegmentedControl
            ariaLabel="Join method"
            fullWidthMobile
            value={joinMethod}
            onChange={(v) => setJoinMethod(v as JoinMethod)}
            options={[
              {
                value: "pin",
                label: "Host + PIN",
                icon: <KeyRound className="h-3.5 w-3.5" aria-hidden="true" />,
              },
              {
                value: "uri",
                label: "Pairing URI",
                icon: <Link2 className="h-3.5 w-3.5" aria-hidden="true" />,
              },
            ]}
          />
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-zinc-800/80 bg-zinc-950/60 px-3.5 py-2.5">
          <div className="min-w-0">
            <div className="text-xs font-medium text-zinc-200">
              Sharing Mode for This Host
            </div>
            <div className="text-[0.6875rem] text-zinc-400 mt-0.5">
              {joinSyncScope === "compute_only"
                ? "Share compute + LAN model cache only (no workspaces, chats, or automations)."
                : "Share compute, workspaces, chats, automations, memories, and permissions."}
            </div>
          </div>
          <SegmentedControl
            ariaLabel="Sharing mode for host"
            size="sm"
            fullWidthMobile
            value={joinSyncScope}
            onChange={(next) => onSetJoinSyncScope(next as PeerSyncScope)}
            options={[
              { value: "compute_only", label: "Compute Only" },
              { value: "compute_and_workspaces", label: "Compute + Workspaces" },
            ]}
          />
        </div>

        {joinMethod === "pin" ? (
          <form
            onSubmit={onJoinByPin}
            className="space-y-3 pt-3 border-t border-zinc-800/70"
          >
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
              <div className="space-y-1">
                <label
                  htmlFor="mesh-join-endpoint"
                  className="text-[0.6875rem] font-medium text-zinc-400"
                >
                  Host Endpoint
                </label>
                <input
                  id="mesh-join-endpoint"
                  type="text"
                  required
                  value={joinEndpoint}
                  onChange={(e) => onSetJoinEndpoint(e.target.value)}
                  placeholder="192.168.1.10:51740"
                  className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>
              <div className="space-y-1">
                <label
                  htmlFor="mesh-join-pin"
                  className="text-[0.6875rem] font-medium text-zinc-400"
                >
                  6-Digit Pairing PIN
                </label>
                <input
                  id="mesh-join-pin"
                  type="text"
                  required
                  maxLength={6}
                  value={joinPin}
                  onChange={(e) => onSetJoinPin(e.target.value)}
                  placeholder="e.g. 482910"
                  className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono tracking-widest text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>
            </div>

            {joinExpectedFp && (
              <div className="flex items-center justify-between gap-2 text-[0.6875rem] font-mono text-violet-300 bg-violet-500/10 border border-violet-400/25 rounded-lg px-2.5 py-1.5">
                <span className="truncate">
                  Pinned CA {joinExpectedFp.slice(0, 12)}…
                </span>
                <button
                  type="button"
                  onClick={() => onSetJoinExpectedFp("")}
                  className="text-zinc-400 hover:text-zinc-200 transition"
                  title="Clear pinned fingerprint"
                  aria-label="Clear pinned fingerprint"
                >
                  ×
                </button>
              </div>
            )}

            <button
              type="submit"
              disabled={isMeshBusy}
              className="w-full sm:w-auto inline-flex items-center justify-center gap-1.5 min-h-10 px-4 py-2 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
            >
              {isMeshBusy ? (
                <Loader2
                  className="h-3.5 w-3.5 animate-spin"
                  aria-hidden="true"
                />
              ) : (
                <ShieldCheck className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              Verify PIN &amp; Join Mesh
            </button>
          </form>
        ) : (
          <form
            onSubmit={onJoinByQrUri}
            className="space-y-3 pt-3 border-t border-zinc-800/70"
          >
            <div className="space-y-1">
              <label
                htmlFor="mesh-join-uri"
                className="text-[0.6875rem] font-medium text-zinc-400"
              >
                Pairing URI
              </label>
              <textarea
                id="mesh-join-uri"
                rows={3}
                required
                value={joinQrUri}
                onChange={(e) => onSetJoinQrUri(e.target.value)}
                placeholder="Paste symphony://pair?fp=...&ep=...&pin=..."
                className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
              />
            </div>

            <button
              type="submit"
              disabled={isMeshBusy}
              className="w-full sm:w-auto inline-flex items-center justify-center gap-1.5 min-h-10 px-4 py-2 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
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
            <MeshRailPanel
              variant="desktop"
              fleet={fleet}
              electedConductor={electedConductor}
              selectedId={selectedId}
              railFilter={railFilter}
              searchQuery={railSearch}
              localIsSharing={localIsSharing}
              localModeShort={localModeShort}
              localStateTone={localSharingTone}
              isMeshBusy={isMeshBusy}
              onSetRailFilter={setRailFilter}
              onSetSearchQuery={setRailSearch}
              onSelectItem={handleSelectItem}
              onToggleLocalSharing={handleToggleLocalSharing}
              onSyncFleet={onSyncFleet}
            />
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
                aria-label="Back to menu"
                className="md:hidden relative h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
              >
                <ArrowLeft className="h-5 w-5" aria-hidden="true" />
                {hasMobileNavActivity && (
                  <span className="absolute top-2 right-2 h-2 w-2 rounded-full bg-violet-400 animate-pulse" />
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
            </div>
          </header>

          <MeshRailPanel
            variant="mobile"
            fleet={fleet}
            electedConductor={electedConductor}
            selectedId={selectedId}
            railFilter={railFilter}
            searchQuery={railSearch}
            localIsSharing={localIsSharing}
            localModeShort={localModeShort}
            localStateTone={localSharingTone}
            isMeshBusy={isMeshBusy}
            onSetRailFilter={setRailFilter}
            onSetSearchQuery={setRailSearch}
            onSelectItem={handleSelectItem}
            onToggleLocalSharing={handleToggleLocalSharing}
            onSyncFleet={onSyncFleet}
          />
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
        {/* Mobile / Tablet Page 2: Navigation-Only Sticky Detail Header */}
        <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
          <div className="flex items-center gap-2 min-w-0">
            <button
              type="button"
              onClick={() => setMobileDetailOpen(false)}
              aria-label="Back to mesh devices"
              className="h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
            >
              <ArrowLeft className="h-5 w-5" aria-hidden="true" />
            </button>

            <div className="min-w-0">
              <div className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                {detailTitle}
              </div>
              <div className="text-[0.6875rem] text-zinc-400 truncate">
                Mesh / {detailGroup}
              </div>
            </div>
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            {renderComputePill()}
            {renderHeaderStatusPill()}
          </div>
        </header>

        {/* Desktop Navigation-Only Single-Line Studio Top Bar */}
        <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
          <div className="flex items-center gap-2 min-w-0 text-xs">
            <button
              type="button"
              onClick={() => setRailOpen((prev) => !prev)}
              title={railOpen ? "Hide devices rail" : "Show devices rail"}
              aria-label={railOpen ? "Hide devices rail" : "Show devices rail"}
              className="h-7 w-7 rounded-full border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
            >
              {railOpen ? (
                <ChevronFirst className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <ChevronLast className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>

            <span className="text-zinc-500 shrink-0">Mesh</span>
            <span className="text-zinc-700 shrink-0">/</span>
            <span className="text-zinc-400 shrink-0">{detailGroup}</span>
            <span className="text-zinc-700 shrink-0">/</span>
            <h1 className="font-semibold text-zinc-100 truncate">
              {detailTitle}
            </h1>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {!railOpen && selectedId !== "host" && (
              <button
                type="button"
                onClick={() => handleSelectItem("host", false)}
                className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 text-xs font-medium text-zinc-200 transition"
              >
                <QrCode className="h-3.5 w-3.5" aria-hidden="true" />
                Add Device
              </button>
            )}
            {!railOpen && selectedId !== "join" && (
              <button
                type="button"
                onClick={() => handleSelectItem("join", false)}
                className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 text-xs font-medium text-zinc-200 transition"
              >
                <KeyRound className="h-3.5 w-3.5" aria-hidden="true" />
                Join Mesh
              </button>
            )}
            {renderComputePill()}
            {renderHeaderStatusPill()}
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
          ) : selectedId === "host" ? (
            renderHostView()
          ) : selectedId === "join" ? (
            renderJoinView()
          ) : selectedId === "transport" ? (
            renderTransportView()
          ) : selectedPeer ? (
            renderPeerInspector(selectedPeer)
          ) : null}
        </div>
      </div>
    </div>
  );
}
