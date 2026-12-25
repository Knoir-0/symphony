import { useEffect, useState, type Dispatch, type FormEvent, type SetStateAction } from "react";
import {
  addStaticMeshPeer,
  detectDisplayName,
  generatePairingPreview,
  isTauriRuntime,
  joinMeshPeer,
  removePairedPeer,
  removeStaticMeshPeer,
  requestAndroidBatteryExemption,
  setAndroidForegroundServiceEnabled,
  setAutostartEnabled,
  setDisplayName,
  setMeshPeerSyncScope,
  syncMeshPeers,
  triggerFastYield,
  updateIdlePolicy,
} from "../api";
import type {
  FleetOverviewSnapshot,
  FoundationStatus,
  IdlePolicyConfig,
  PairingPreview,
  PeerSyncScope,
} from "../types";
import type { PairingWizardTab } from "../components/MeshView";

export interface UseMeshNetworkControlParams {
  isNetworkSectionActive: boolean;
  status: FoundationStatus;
  setStatus: Dispatch<SetStateAction<FoundationStatus>>;
  fleet: FleetOverviewSnapshot;
  setFleet: Dispatch<SetStateAction<FleetOverviewSnapshot>>;
  defaultTargetNodeId: string;
  setDefaultTargetNodeId: (nodeId: string) => void;
  setTargetNodeByGoal: Dispatch<SetStateAction<Record<string, string>>>;
  setBannerError: (err: string | null) => void;
  setBannerSuccess: (msg: string | null) => void;
  refreshAll: () => Promise<void>;
  refreshProjects: () => Promise<void>;
  refreshSessions: () => Promise<void>;
}

export function useMeshNetworkControl({
  isNetworkSectionActive,
  status,
  setStatus,
  fleet,
  setFleet,
  defaultTargetNodeId,
  setDefaultTargetNodeId,
  setTargetNodeByGoal,
  setBannerError,
  setBannerSuccess,
  refreshAll,
  refreshProjects,
  refreshSessions,
}: UseMeshNetworkControlParams) {
  const [wizardTab, setWizardTab] = useState<PairingWizardTab>("host");
  const [pairingPanelOpen, setPairingPanelOpen] = useState(false);
  const [pairing, setPairing] = useState<PairingPreview | null>(null);
  const [pairingNowMs, setPairingNowMs] = useState(() => Date.now());
  const [isMeshBusy, setIsMeshBusy] = useState(false);
  const [isServiceBusy, setIsServiceBusy] = useState(false);
  const [joinEndpoint, setJoinEndpoint] = useState("");
  const [joinPin, setJoinPin] = useState("");
  const [joinExpectedFp, setJoinExpectedFp] = useState("");
  const [joinQrUri, setJoinQrUri] = useState("");
  const [hostSyncScope, setHostSyncScope] = useState<PeerSyncScope>(
    "compute_and_workspaces",
  );
  const [joinSyncScope, setJoinSyncScope] = useState<PeerSyncScope>(
    "compute_and_workspaces",
  );
  const [staticPeerInput, setStaticPeerInput] = useState("");
  const [copiedDeviceField, setCopiedDeviceField] = useState<string | null>(
    null,
  );

  useEffect(() => {
    if (!pairing || !isNetworkSectionActive) return;
    setPairingNowMs(Date.now());
    const timer = window.setInterval(() => {
      setPairingNowMs(Date.now());
    }, 1000);
    return () => window.clearInterval(timer);
  }, [pairing, isNetworkSectionActive]);

  function handleCopyDeviceField(field: string, value: string) {
    if (navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(value);
    }
    setCopiedDeviceField(field);
    window.setTimeout(() => {
      setCopiedDeviceField((prev) => (prev === field ? null : prev));
    }, 1800);
  }

  async function handlePatchIdlePolicy(patch: Partial<IdlePolicyConfig>) {
    setBannerError(null);
    try {
      const current = fleet.local_node.idle_policy;
      const nextPolicy: IdlePolicyConfig = { ...current, ...patch };
      const updated = await updateIdlePolicy(nextPolicy);
      setStatus((prev) => ({
        ...prev,
        idle: updated,
        lifecycle_state: updated.state,
        share_enabled: updated.policy.share_enabled,
      }));
      setFleet((prev) => ({
        ...prev,
        local_node: {
          ...prev.local_node,
          idle_policy: updated.policy,
          idle_status: updated,
        },
      }));
      if (isTauriRuntime()) {
        await refreshAll();
      }
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleTriggerFastYield() {
    setBannerError(null);
    try {
      const res = await triggerFastYield();
      if (res.yielded) {
        setBannerSuccess(
          `Stopped active task in ${res.yielded.abort_latency_ms}ms.`,
        );
      } else {
        setBannerSuccess("No active task to stop — status refreshed.");
      }
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleGeneratePairing(scopeOverride?: PeerSyncScope) {
    setBannerError(null);
    setIsMeshBusy(true);
    try {
      const effectiveScope = scopeOverride ?? hostSyncScope;
      const ticket = await generatePairingPreview(effectiveScope);
      setPairing(ticket);
      setPairingNowMs(Date.now());
      setWizardTab("host");
      setPairingPanelOpen(true);
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsMeshBusy(false);
    }
  }

  async function handleJoinByPin(e: FormEvent) {
    e.preventDefault();
    if (!joinEndpoint.trim() || !joinPin.trim()) return;
    setBannerError(null);
    setBannerSuccess(null);
    setIsMeshBusy(true);
    try {
      const peer = await joinMeshPeer({
        method: "endpoint_pin",
        endpoint: joinEndpoint.trim(),
        pin_code: joinPin.trim(),
        expected_mesh_fingerprint: joinExpectedFp.trim() || null,
        sync_scope: joinSyncScope,
      });
      setJoinPin("");
      setJoinExpectedFp("");
      setPairingPanelOpen(false);
      setBannerSuccess(
        `Paired with ${peer.display_name} (${peer.node_id}) over mutual TLS 1.3!`,
      );
      await Promise.all([refreshAll(), refreshProjects(), refreshSessions()]);
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsMeshBusy(false);
    }
  }

  async function handleJoinByQrUri(e: FormEvent) {
    e.preventDefault();
    if (!joinQrUri.trim()) return;
    setBannerError(null);
    setBannerSuccess(null);
    setIsMeshBusy(true);
    try {
      const peer = await joinMeshPeer({
        method: "qr_uri",
        qr_uri: joinQrUri.trim(),
        sync_scope: joinSyncScope,
      });
      setJoinQrUri("");
      setPairingPanelOpen(false);
      setBannerSuccess(
        `Paired with ${peer.display_name} (${peer.node_id}) via QR enrollment!`,
      );
      await Promise.all([refreshAll(), refreshProjects(), refreshSessions()]);
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsMeshBusy(false);
    }
  }

  async function handleSetPeerSyncScope(
    nodeId: string,
    displayName: string,
    syncScope: PeerSyncScope,
  ) {
    setBannerError(null);
    setIsMeshBusy(true);
    try {
      const updated = await setMeshPeerSyncScope(nodeId, syncScope);
      setFleet((prev) => ({
        ...prev,
        paired_peers: prev.paired_peers.map((p) =>
          p.node_id === nodeId ? updated : p,
        ),
      }));
      setBannerSuccess(
        syncScope === "compute_only"
          ? `Restricted ${displayName} to compute-only sharing.`
          : `Enabled compute + workspace sync with ${displayName}.`,
      );
      await Promise.all([refreshAll(), refreshProjects(), refreshSessions()]);
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsMeshBusy(false);
    }
  }

  async function handleSyncFleet() {
    setBannerError(null);
    setIsMeshBusy(true);
    try {
      const updated = await syncMeshPeers();
      setFleet(updated);
      await Promise.all([refreshAll(), refreshProjects(), refreshSessions()]);
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsMeshBusy(false);
    }
  }

  async function handleRemovePeer(nodeId: string, name: string) {
    setBannerError(null);
    try {
      await removePairedPeer(nodeId);
      if (defaultTargetNodeId === nodeId) {
        setDefaultTargetNodeId("auto");
      }
      setTargetNodeByGoal((prev) => {
        let changed = false;
        const next = { ...prev };
        for (const [gid, nid] of Object.entries(next)) {
          if (nid === nodeId) {
            delete next[gid];
            changed = true;
          }
        }
        return changed ? next : prev;
      });
      setBannerSuccess(`Unpaired ${name} and revoked its mTLS certificate.`);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleAddStaticPeer(e: FormEvent) {
    e.preventDefault();
    if (!staticPeerInput.trim()) return;
    setBannerError(null);
    setIsMeshBusy(true);
    try {
      await addStaticMeshPeer(staticPeerInput.trim());
      setStaticPeerInput("");
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsMeshBusy(false);
    }
  }

  async function handleRemoveStaticPeer(ep: string) {
    setBannerError(null);
    try {
      await removeStaticMeshPeer(ep);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleSaveDisplayName(nextName: string): Promise<string> {
    setBannerError(null);
    setIsServiceBusy(true);
    try {
      const saved = await setDisplayName(nextName);
      setStatus((prev) => ({ ...prev, display_name: saved }));
      setFleet((prev) => ({
        ...prev,
        local_node: {
          ...prev.local_node,
          manifest: {
            ...prev.local_node.manifest,
            display_name: saved,
          },
        },
      }));
      setBannerSuccess(`Device name updated to "${saved}".`);
      await refreshAll();
      return saved;
    } catch (err) {
      setBannerError(String(err));
      throw err;
    } finally {
      setIsServiceBusy(false);
    }
  }

  async function handleDetectDisplayName(): Promise<string> {
    setBannerError(null);
    setIsServiceBusy(true);
    try {
      const detected = await detectDisplayName();
      const saved = await setDisplayName(detected);
      setStatus((prev) => ({ ...prev, display_name: saved }));
      setFleet((prev) => ({
        ...prev,
        local_node: {
          ...prev.local_node,
          manifest: {
            ...prev.local_node.manifest,
            display_name: saved,
          },
        },
      }));
      setBannerSuccess(`Auto-detected device name: "${saved}".`);
      await refreshAll();
      return saved;
    } catch (err) {
      setBannerError(String(err));
      throw err;
    } finally {
      setIsServiceBusy(false);
    }
  }

  async function handleToggleAutostart() {
    setBannerError(null);
    setIsServiceBusy(true);
    try {
      const next = !status.autostart_enabled;
      const actual = await setAutostartEnabled(next);
      setStatus((prev) => ({ ...prev, autostart_enabled: actual }));
      setBannerSuccess(
        actual
          ? "Symphony will launch automatically at login."
          : "Launch at login disabled.",
      );
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsServiceBusy(false);
    }
  }

  async function handleToggleAndroidFgs() {
    setBannerError(null);
    setIsServiceBusy(true);
    try {
      const next = !(status.android_runtime?.service_running ?? false);
      await setAndroidForegroundServiceEnabled(next);
      setBannerSuccess(
        next
          ? "Started Symphony Android Foreground Service (persistent notification active)."
          : "Stopped Symphony Android Foreground Service and released idle locks.",
      );
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsServiceBusy(false);
    }
  }

  async function handleRequestDozeExemption() {
    setBannerError(null);
    try {
      const launched = await requestAndroidBatteryExemption();
      if (launched) {
        setBannerSuccess(
          "Opened Android battery optimization opt-in for uninterrupted overnight idle compute.",
        );
      }
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  return {
    wizardTab,
    setWizardTab,
    pairingPanelOpen,
    setPairingPanelOpen,
    pairing,
    pairingNowMs,
    isMeshBusy,
    isServiceBusy,
    joinEndpoint,
    setJoinEndpoint,
    joinPin,
    setJoinPin,
    joinExpectedFp,
    setJoinExpectedFp,
    joinQrUri,
    setJoinQrUri,
    hostSyncScope,
    setHostSyncScope,
    joinSyncScope,
    setJoinSyncScope,
    staticPeerInput,
    setStaticPeerInput,
    copiedDeviceField,
    handleCopyDeviceField,
    handlePatchIdlePolicy,
    handleTriggerFastYield,
    handleGeneratePairing,
    handleJoinByPin,
    handleJoinByQrUri,
    handleSetPeerSyncScope,
    handleSyncFleet,
    handleRemovePeer,
    handleAddStaticPeer,
    handleRemoveStaticPeer,
    handleToggleAutostart,
    handleSaveDisplayName,
    handleDetectDisplayName,
    handleToggleAndroidFgs,
    handleRequestDozeExemption,
  };
}
