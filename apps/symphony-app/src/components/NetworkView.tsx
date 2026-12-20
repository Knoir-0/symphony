import { useState, type FormEvent } from "react";
import {
  ChevronDown,
  ChevronRight,
  KeyRound,
  Laptop,
  Link2,
  Loader2,
  Plus,
  QrCode,
  RefreshCw,
  Server,
  ShieldCheck,
  Smartphone,
  TerminalSquare,
  Trash2,
  Wifi,
} from "lucide-react";
import type {
  ElectedConductorView,
  FleetOverviewSnapshot,
  PairingPreview,
} from "../types";
import { MetaTag, StatusPill } from "./ui/Badge";
import { CopyButton, CopyableField } from "./ui/CopyableField";
import { InlineConfirm } from "./ui/InlineConfirm";

export type PairingWizardTab = "host" | "join";

export interface NetworkViewProps {
  fleet: FleetOverviewSnapshot;
  electedConductor: ElectedConductorView | null;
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
  onOpenSharing: () => void;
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

export function NetworkView({
  fleet,
  electedConductor,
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
  onOpenSharing,
}: NetworkViewProps) {
  const [expandedPeerIds, setExpandedPeerIds] = useState<
    Record<string, boolean>
  >({});
  const [confirmRevokeNodeId, setConfirmRevokeNodeId] = useState<string | null>(
    null,
  );
  const [networkNearbyOpen, setNetworkNearbyOpen] = useState(false);
  const [networkStaticPeersOpen, setNetworkStaticPeersOpen] = useState(false);

  const localNode = fleet.local_node;
  const pairedPeers = fleet.paired_peers;
  const onlinePeers = pairedPeers.filter((p) => p.online);
  const sharingPeers = onlinePeers.filter(
    (p) => p.manifest?.compute.share_enabled,
  );
  const discoveredUnpaired = fleet.discovered_unpaired;
  const staticPeers = localNode.static_peers;

  const sortedPeers = [...pairedPeers].sort((a, b) => {
    if (a.online !== b.online) return a.online ? -1 : 1;
    const aShare = a.manifest?.compute.share_enabled ? 1 : 0;
    const bShare = b.manifest?.compute.share_enabled ? 1 : 0;
    if (aShare !== bShare) return bShare - aShare;
    const aCond = electedConductor?.node_id === a.node_id ? 1 : 0;
    const bCond = electedConductor?.node_id === b.node_id ? 1 : 0;
    if (aCond !== bCond) return bCond - aCond;
    return a.display_name.localeCompare(b.display_name);
  });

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

  const openPairingTab = (tab: PairingWizardTab) => {
    if (pairingPanelOpen && wizardTab === tab) {
      onSetPairingPanelOpen(false);
    } else {
      onSetWizardTab(tab);
      onSetPairingPanelOpen(true);
    }
  };

  const togglePeerExpanded = (nodeId: string) => {
    setExpandedPeerIds((prev) => ({
      ...prev,
      [nodeId]: !prev[nodeId],
    }));
    setConfirmRevokeNodeId((prev) => (prev === nodeId ? null : prev));
  };

  return (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      {/* 1. Calm Mesh Hero & Pairing Controls */}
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
            <h3 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100">
              {meshHeadline}
            </h3>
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

          <div className="flex flex-wrap items-center gap-2 shrink-0">
            <StatusPill
              tone={meshPillTone}
              mono
              dotColor={onlinePeers.length > 0 ? "bg-emerald-400" : undefined}
              pulse={onlinePeers.length > 0}
              className="py-1"
            >
              {meshPillLabel}
            </StatusPill>

            <button
              type="button"
              disabled={isMeshBusy}
              onClick={onSyncFleet}
              className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
              title="Probe peers over mTLS 1.3 and refresh LAN discovery"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${isMeshBusy ? "animate-spin" : ""}`}
              />
              Refresh
            </button>
          </div>
        </div>

        {/* 2 Calm Pairing Action Cards */}
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
          <button
            type="button"
            onClick={() => openPairingTab("host")}
            className={`rounded-xl border p-3 text-left transition ${
              pairingPanelOpen && wizardTab === "host"
                ? "border-violet-400/50 bg-violet-500/10 ring-1 ring-violet-400/20"
                : "border-zinc-800 bg-zinc-950/50 hover:bg-zinc-950/90 hover:border-zinc-700"
            }`}
          >
            <div className="flex items-center justify-between gap-2">
              <span
                className={`inline-flex items-center gap-1.5 text-xs font-semibold ${
                  pairingPanelOpen && wizardTab === "host"
                    ? "text-violet-200"
                    : "text-zinc-200"
                }`}
              >
                <QrCode className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
                Add Device (QR / PIN)
              </span>
              <span
                className={`h-2.5 w-2.5 rounded-full border ${
                  pairingPanelOpen && wizardTab === "host"
                    ? "border-violet-400 bg-violet-400"
                    : "border-zinc-600 bg-transparent"
                }`}
              />
            </div>
            <div className="text-[0.6875rem] text-zinc-400 mt-0.5">
              Show a 2-minute enrollment QR code &amp; 6-digit PIN
            </div>
          </button>

          <button
            type="button"
            onClick={() => openPairingTab("join")}
            className={`rounded-xl border p-3 text-left transition ${
              pairingPanelOpen && wizardTab === "join"
                ? "border-violet-400/50 bg-violet-500/10 ring-1 ring-violet-400/20"
                : "border-zinc-800 bg-zinc-950/50 hover:bg-zinc-950/90 hover:border-zinc-700"
            }`}
          >
            <div className="flex items-center justify-between gap-2">
              <span
                className={`inline-flex items-center gap-1.5 text-xs font-semibold ${
                  pairingPanelOpen && wizardTab === "join"
                    ? "text-violet-200"
                    : "text-zinc-200"
                }`}
              >
                <KeyRound className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
                Join Existing Mesh
              </span>
              <div className="flex items-center gap-1.5">
                {discoveredUnpaired.length > 0 && (
                  <MetaTag tone="violet" mono>
                    {discoveredUnpaired.length} nearby
                  </MetaTag>
                )}
                <span
                  className={`h-2.5 w-2.5 rounded-full border ${
                    pairingPanelOpen && wizardTab === "join"
                      ? "border-violet-400 bg-violet-400"
                      : "border-zinc-600 bg-transparent"
                  }`}
                />
              </div>
            </div>
            <div className="text-[0.6875rem] text-zinc-400 mt-0.5">
              Connect using a host PIN, pairing URI, or LAN discovery
            </div>
          </button>
        </div>

        {/* Collapsible Nearby Unpaired Discovery Bar */}
        {discoveredUnpaired.length > 0 && (
          <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/60 overflow-hidden">
            <button
              type="button"
              onClick={() => setNetworkNearbyOpen((prev) => !prev)}
              className="w-full px-3.5 py-2.5 flex items-center justify-between gap-2 text-xs hover:bg-zinc-900/50 transition"
            >
              <span className="inline-flex items-center gap-2 font-medium text-zinc-200 text-left">
                <span className="h-2 w-2 rounded-full bg-violet-400 animate-pulse shrink-0" />
                {discoveredUnpaired.length} unpaired Symphony device
                {discoveredUnpaired.length > 1 ? "s" : ""} discovered on LAN
              </span>
              <span className="inline-flex items-center gap-1 text-zinc-400 shrink-0">
                {networkNearbyOpen ? "Hide" : "Inspect"}
                {networkNearbyOpen ? (
                  <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                ) : (
                  <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                )}
              </span>
            </button>

            {networkNearbyOpen && (
              <div className="px-3.5 pb-3.5 pt-2.5 border-t border-zinc-800/80 grid grid-cols-1 sm:grid-cols-2 gap-2">
                {discoveredUnpaired.map((d) => {
                  const addr = d.addresses[0] ?? "";
                  return (
                    <div
                      key={d.txt.node_id}
                      className="rounded-lg border border-zinc-800/80 bg-zinc-900/70 px-3 py-2 flex items-center justify-between gap-2 text-xs"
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
                          onSetWizardTab("join");
                          onSetPairingPanelOpen(true);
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
        )}
      </div>

      {/* 2. Collapsible Zero-Trust Pairing Panel */}
      {pairingPanelOpen && (
        <div className="rounded-2xl border border-violet-500/30 bg-zinc-900/50 p-5 space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h4 className="text-sm font-semibold text-zinc-100 flex items-center gap-2">
                {wizardTab === "host" ? (
                  <QrCode className="h-4 w-4 text-violet-400" aria-hidden="true" />
                ) : (
                  <KeyRound className="h-4 w-4 text-violet-400" aria-hidden="true" />
                )}
                {wizardTab === "host"
                  ? "Add Device to This Mesh"
                  : "Join an Existing Mesh"}
              </h4>
              <p className="text-[0.6875rem] text-zinc-400 mt-0.5">
                Mutual TLS 1.3 + Ed25519 certificate exchange over local Wi-Fi
                or Ethernet.
              </p>
            </div>
            <button
              type="button"
              onClick={() => onSetPairingPanelOpen(false)}
              className="px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-xs text-zinc-300 transition"
            >
              Close
            </button>
          </div>

          {wizardTab === "host" ? (
            <div className="space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <button
                  type="button"
                  disabled={isMeshBusy}
                  onClick={onGeneratePairing}
                  className="inline-flex items-center gap-2 px-3.5 py-2 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                >
                  {isMeshBusy ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  ) : (
                    <QrCode className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                  {pairing
                    ? "Regenerate QR & 6-Digit PIN"
                    : "Generate 2-Min QR & 6-Digit PIN"}
                </button>
                <span className="text-[0.6875rem] text-zinc-400">
                  Single-use ticket bound to your Mesh Root CA
                </span>
              </div>

              {pairing && (
                <div className="rounded-xl border border-violet-500/25 bg-zinc-950/60 p-4 flex flex-col sm:flex-row items-center gap-5">
                  <div className="rounded-xl bg-white p-2 shrink-0 shadow-md">
                    <img
                      src={`data:image/svg+xml;utf8,${encodeURIComponent(pairing.qr_svg)}`}
                      alt="Symphony Pairing QR Code"
                      className="h-40 w-40"
                    />
                  </div>

                  <div className="space-y-3 min-w-0 flex-1 w-full">
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div>
                        <div className="text-[0.6875rem] uppercase tracking-wider text-violet-300 font-semibold">
                          6-Digit Pairing PIN
                        </div>
                        <div className="flex items-center gap-2 mt-0.5">
                          <span className="text-2xl font-mono font-bold tracking-widest text-zinc-50">
                            {formatPinDisplay(pairing.pin_code)}
                          </span>
                          <CopyButton
                            copied={copiedDeviceField === "pair_pin"}
                            onCopy={() =>
                              onCopyDeviceField("pair_pin", pairing.pin_code)
                            }
                            title="Copy 6-digit PIN"
                            className="p-1.5 rounded-lg border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 transition"
                          />
                        </div>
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
                  <div className="flex flex-wrap gap-2">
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

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <form
                  onSubmit={onJoinByPin}
                  className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-4 space-y-2.5"
                >
                  <div className="flex items-center gap-2 text-xs font-semibold text-zinc-200">
                    <KeyRound className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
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
                      <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                    ) : (
                      <ShieldCheck className="h-3.5 w-3.5" aria-hidden="true" />
                    )}
                    Verify PIN &amp; Pair
                  </button>
                </form>

                <form
                  onSubmit={onJoinByQrUri}
                  className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-4 space-y-2.5 flex flex-col justify-between"
                >
                  <div className="space-y-2.5">
                    <div className="flex items-center gap-2 text-xs font-semibold text-zinc-200">
                      <Link2 className="h-3.5 w-3.5 text-emerald-400" aria-hidden="true" />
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
                  </div>
                  <button
                    type="submit"
                    disabled={isMeshBusy}
                    className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-50 text-white text-xs font-medium transition"
                  >
                    {isMeshBusy ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                    ) : (
                      <QrCode className="h-3.5 w-3.5" aria-hidden="true" />
                    )}
                    Join via URI
                  </button>
                </form>
              </div>
            </div>
          )}
        </div>
      )}

      {/* 3. Paired Mesh Devices (Grouped Quiet Card) */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <span className="text-xs font-semibold text-zinc-200">
              Paired Devices
            </span>
            <span className="text-[0.6875rem] font-mono text-zinc-400">
              {onlinePeers.length}/{pairedPeers.length} online
              {onlinePeers.length > 0 &&
                sharingPeers.length < onlinePeers.length &&
                ` · ${sharingPeers.length} sharing`}
            </span>
          </div>
          {!pairingPanelOpen && (
            <button
              type="button"
              onClick={() => openPairingTab("host")}
              className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-xs text-zinc-300 transition"
            >
              <Plus className="h-3 w-3" aria-hidden="true" />
              Pair Device
            </button>
          )}
        </div>

        {sortedPeers.length === 0 ? (
          <div className="p-6 text-center space-y-3">
            <div className="mx-auto h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-950/70 flex items-center justify-center text-zinc-400">
              <Wifi className="h-4 w-4" aria-hidden="true" />
            </div>
            <div className="space-y-1">
              <div className="text-xs font-medium text-zinc-200">
                No paired peer devices yet
              </div>
              <p className="text-[0.6875rem] text-zinc-400 max-w-md mx-auto">
                Pair macOS, Linux (x86_64 / arm64), or Android devices over
                local Wi-Fi or Ethernet to share idle inference and cached GGUF
                models.
              </p>
            </div>
            {!pairingPanelOpen && (
              <div className="flex flex-wrap items-center justify-center gap-2 pt-1">
                <button
                  type="button"
                  onClick={() => openPairingTab("host")}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                >
                  <QrCode className="h-3.5 w-3.5" aria-hidden="true" />
                  Show QR / PIN
                </button>
                <button
                  type="button"
                  onClick={() => openPairingTab("join")}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                >
                  <KeyRound className="h-3.5 w-3.5" aria-hidden="true" />
                  Join Existing Mesh
                </button>
              </div>
            )}
          </div>
        ) : (
          sortedPeers.map((peer) => {
            const m = peer.manifest;
            const isExpanded = Boolean(expandedPeerIds[peer.node_id]);
            const isConductor = electedConductor?.node_id === peer.node_id;
            const isConfirmingRevoke = confirmRevokeNodeId === peer.node_id;
            const PeerIcon =
              peer.platform === "android"
                ? Smartphone
                : peer.platform === "macos"
                  ? Laptop
                  : Server;

            const isSharing = Boolean(peer.online && m?.compute.share_enabled);
            const isSharingOff = Boolean(
              peer.online && m && !m.compute.share_enabled,
            );
            const summaryLine =
              peer.online && m
                ? isSharingOff
                  ? `Sharing off · Mesh sync active${peer.latency_ms != null ? ` · ${peer.latency_ms}ms` : ""}`
                  : `${
                      m.compute.loaded_model
                        ? `${m.compute.loaded_model}${m.compute.bench_tok_per_sec > 0 ? ` (${m.compute.bench_tok_per_sec.toFixed(1)} tok/s)` : ""}`
                        : "No model loaded"
                    } · ${(m.compute.free_mem_mb / 1024).toFixed(1)} GB free · ${
                      m.power.on_ac ? "AC" : `${m.power.battery_pct}%`
                    } · ${friendlyLifecycle(m.state)}`
                : `Last seen ${new Date(peer.last_seen_at).toLocaleTimeString()} · ${peer.endpoint ?? "mDNS"}`;

            return (
              <div key={peer.node_id}>
                <div className="p-4 flex flex-wrap items-center justify-between gap-3">
                  <div className="flex items-start gap-3 min-w-0 flex-1">
                    <div
                      className={`h-8 w-8 rounded-xl border flex items-center justify-center shrink-0 mt-0.5 ${
                        isSharing
                          ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-300"
                          : isSharingOff
                            ? "border-amber-500/25 bg-amber-500/10 text-amber-300"
                            : "border-zinc-800 bg-zinc-950/70 text-zinc-500"
                      }`}
                    >
                      <PeerIcon className="h-4 w-4" aria-hidden="true" />
                    </div>

                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="text-xs font-semibold text-zinc-100 truncate">
                          {peer.display_name}
                        </span>
                        <MetaTag mono>{peer.platform}</MetaTag>
                        {isConductor && (
                          <MetaTag tone="violet">Conductor</MetaTag>
                        )}
                        {peer.is_ca_issuer && (
                          <MetaTag tone="emerald">Root CA</MetaTag>
                        )}
                      </div>
                      <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                        {summaryLine}
                      </div>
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
                      bordered={false}
                      mono
                      dotColor={
                        isSharing
                          ? "bg-emerald-400"
                          : isSharingOff
                            ? "bg-amber-400"
                            : "bg-zinc-500"
                      }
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
                        className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                      >
                        <TerminalSquare className="h-3.5 w-3.5" aria-hidden="true" />
                        Route Chat
                      </button>
                    )}

                    <button
                      type="button"
                      onClick={() => togglePeerExpanded(peer.node_id)}
                      className="inline-flex items-center gap-1 px-2 py-1 rounded-lg text-xs text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 transition"
                    >
                      {isExpanded ? "Hide" : "Details"}
                      {isExpanded ? (
                        <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                      ) : (
                        <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                    </button>
                  </div>
                </div>

                {isExpanded && (
                  <div className="px-4 pb-4 pt-3 border-t border-zinc-800/60 bg-zinc-950/35 space-y-3 text-xs">
                    {m && (
                      <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                        <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                          <div className="text-[0.6875rem] text-zinc-400">
                            Lifecycle
                          </div>
                          <div
                            className={`text-xs font-mono font-medium mt-0.5 truncate ${
                              m.compute.share_enabled
                                ? "text-emerald-300"
                                : "text-amber-300"
                            }`}
                          >
                            {m.state} ·{" "}
                            {m.compute.share_enabled
                              ? "Sharing"
                              : "Sharing Off"}
                          </div>
                        </div>
                        <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                          <div className="text-[0.6875rem] text-zinc-400">
                            Power &amp; Thermal
                          </div>
                          <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
                            {m.power.on_ac ? "AC" : `${m.power.battery_pct}%`} ·{" "}
                            {m.power.silicon_temp_c != null ||
                            m.power.gpu_temp_c != null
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
                                : m.power.thermal}
                          </div>
                        </div>
                        <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                          <div className="text-[0.6875rem] text-zinc-400">
                            Memory &amp; Arch
                          </div>
                          <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
                            {(m.compute.free_mem_mb / 1024).toFixed(1)} GB ·{" "}
                            {m.os}/{m.arch}
                          </div>
                        </div>
                        <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                          <div className="text-[0.6875rem] text-zinc-400">
                            LAN Model Cache
                          </div>
                          <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
                            {peer.cached_models.length} GGUF blob(s)
                          </div>
                        </div>
                      </div>
                    )}

                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                      <CopyableField
                        label="Node ID"
                        value={peer.node_id}
                        copied={copiedDeviceField === `peer_node_${peer.node_id}`}
                        onCopy={() =>
                          onCopyDeviceField(
                            `peer_node_${peer.node_id}`,
                            peer.node_id,
                          )
                        }
                        title="Copy Node ID"
                      />

                      {peer.endpoint ? (
                        <CopyableField
                          label="Endpoint"
                          value={peer.endpoint}
                          copied={
                            copiedDeviceField === `peer_ep_${peer.node_id}`
                          }
                          onCopy={() =>
                            onCopyDeviceField(
                              `peer_ep_${peer.node_id}`,
                              peer.endpoint!,
                            )
                          }
                          title="Copy Endpoint"
                        />
                      ) : (
                        <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-3 py-2">
                          <span className="text-zinc-400 shrink-0">
                            Endpoint
                          </span>
                          <span className="font-mono text-zinc-300">mDNS</span>
                        </div>
                      )}

                      <CopyableField
                        label="Cert SHA-256"
                        value={peer.cert_sha256}
                        copied={
                          copiedDeviceField === `peer_cert_${peer.node_id}`
                        }
                        onCopy={() =>
                          onCopyDeviceField(
                            `peer_cert_${peer.node_id}`,
                            peer.cert_sha256,
                          )
                        }
                        title="Copy Certificate SHA-256"
                        className="sm:col-span-2"
                      />
                    </div>

                    {peer.cached_models.length > 0 && (
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="text-[0.6875rem] text-zinc-400 mr-1">
                          Cached Models:
                        </span>
                        {peer.cached_models.map((blob) => (
                          <span
                            key={blob.sha256}
                            className="px-2 py-0.5 rounded-md bg-zinc-900 border border-zinc-800 text-[0.6875rem] font-mono text-zinc-300"
                          >
                            {blob.display_name} ({blob.quantization})
                          </span>
                        ))}
                      </div>
                    )}

                    <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-zinc-800/60">
                      <div className="flex flex-wrap items-center gap-1.5">
                        {m?.capabilities.map((cap) => (
                          <MetaTag key={cap} mono>
                            {cap}
                          </MetaTag>
                        ))}
                      </div>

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
                          className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs text-zinc-400 hover:text-rose-300 hover:bg-zinc-800 transition"
                        >
                          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                          Unpair &amp; Revoke
                        </button>
                      )}
                    </div>
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>

      {/* 4. Unified Discovery & Static Endpoints Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        {/* Local Mesh Transport Summary Row */}
        <div className="p-4 flex flex-wrap items-center justify-between gap-3">
          <div className="space-y-0.5 min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <Wifi className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
              <span className="text-xs font-medium text-zinc-100">
                Local Mesh Transport
              </span>
              <MetaTag tone="violet" mono>
                _symphony._tcp.local
              </MetaTag>
            </div>
            <div className="text-[0.6875rem] text-zinc-400 font-mono truncate">
              {localNode.primary_lan_endpoint} · CA{" "}
              {localNode.mesh_fingerprint.slice(0, 14)}…
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <CopyButton
              copied={copiedDeviceField === "net_lan"}
              onCopy={() =>
                onCopyDeviceField("net_lan", localNode.primary_lan_endpoint)
              }
              label="Copy Endpoint"
              title="Copy LAN Endpoint"
            />
            <button
              type="button"
              onClick={onOpenSharing}
              className="px-2.5 py-1.5 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 text-xs transition"
            >
              Sharing Settings
            </button>
          </div>
        </div>

        {/* Collapsible Static Peer Endpoints Fallback */}
        <div>
          <button
            type="button"
            onClick={() => setNetworkStaticPeersOpen((prev) => !prev)}
            className="w-full p-4 flex items-center justify-between gap-3 text-left hover:bg-zinc-800/40 transition"
          >
            <div className="min-w-0">
              <div className="text-xs font-medium text-zinc-100">
                Static Peer Endpoints
              </div>
              <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                {staticPeers.length > 0
                  ? `${staticPeers.length} configured · Probed over mTLS 1.3 alongside mDNS`
                  : "Optional VLAN / Tailscale / AP isolation fallback when mDNS is blocked"}
              </div>
            </div>
            <span className="inline-flex items-center gap-1 text-xs text-zinc-400 shrink-0">
              {networkStaticPeersOpen ? "Hide" : "Configure"}
              {networkStaticPeersOpen ? (
                <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </span>
          </button>

          {networkStaticPeersOpen && (
            <div className="px-4 pb-4 pt-3 border-t border-zinc-800/80 space-y-3">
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
                      >
                        ×
                      </button>
                    </span>
                  ))}
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </section>
  );
}
