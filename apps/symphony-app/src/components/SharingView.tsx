import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  Activity,
  ChevronDown,
  ChevronRight,
  Pencil,
  RefreshCw,
  Server,
  ShieldCheck,
  Smartphone,
  Square,
} from "lucide-react";
import type {
  ElectedConductorView,
  FleetOverviewSnapshot,
  FoundationStatus,
  IdlePolicyConfig,
  IdleRuntimeStatus,
  KeepModelWarmMode,
} from "../types";
import { MetaTag, StatusDot } from "./ui/Badge";
import { CopyableField } from "./ui/CopyableField";
import { SegmentedControl } from "./ui/SegmentedControl";
import { Switch } from "./ui/Switch";

export type SharingMode = "on" | "idle" | "off";

interface SharingViewProps {
  status: FoundationStatus;
  fleet: FleetOverviewSnapshot;
  electedConductor: ElectedConductorView | null;
  isAndroidHost: boolean;
  isServiceBusy: boolean;
  nodeDisplayLookup: Map<string, string>;
  copiedDeviceField: string | null;
  onCopyDeviceField: (field: string, value: string) => void;
  onPatchIdlePolicy: (patch: Partial<IdlePolicyConfig>) => Promise<void>;
  onTriggerFastYield: () => Promise<void>;
  onToggleAutostart: () => Promise<void>;
  onSaveDisplayName: (displayName: string) => Promise<string>;
  onDetectDisplayName: () => Promise<string>;
  onToggleAndroidFgs: () => Promise<void>;
  onRequestDozeExemption: () => Promise<void>;
}

const DELAY_OPTIONS = [
  { secs: 60, label: "1m" },
  { secs: 300, label: "5m" },
  { secs: 600, label: "10m" },
  { secs: 900, label: "15m" },
];

const BATTERY_FLOOR_OPTIONS = [20, 40, 50, 60, 80];

const SPEED_CAP_OPTIONS: Array<{ cap: number | null; label: string }> = [
  { cap: 12, label: "Quiet" },
  { cap: 25, label: "Balanced" },
  { cap: null, label: "Full" },
];

const DEFAULT_WORKDAY_SCHEDULE = [1, 2, 3, 4, 5];

const WEEKDAY_OPTIONS: Array<{ day: number; short: string; name: string }> = [
  { day: 0, short: "S", name: "Sunday" },
  { day: 1, short: "M", name: "Monday" },
  { day: 2, short: "T", name: "Tuesday" },
  { day: 3, short: "W", name: "Wednesday" },
  { day: 4, short: "T", name: "Thursday" },
  { day: 5, short: "F", name: "Friday" },
  { day: 6, short: "S", name: "Saturday" },
];

function formatHour(h: number): string {
  const norm = ((h % 24) + 24) % 24;
  if (norm === 0) return "12 AM";
  if (norm === 12) return "12 PM";
  return norm < 12 ? `${norm} AM` : `${norm - 12} PM`;
}

export function resolveSharingMode(policy: IdlePolicyConfig): SharingMode {
  if (!policy.share_enabled) return "off";
  return policy.share_while_active ? "on" : "idle";
}

export interface SharingGuardrailCheck {
  label: string;
  pass: boolean;
  detail: string;
}

export interface SharingGuardrailEvaluation {
  withinSchedule: boolean;
  checks: SharingGuardrailCheck[];
  holdingChecks: SharingGuardrailCheck[];
  powerText: string;
  thermalText: string;
  maxSiliconTempC: number;
  maxGpuTempC: number;
}

export function evaluateSharingGuardrails(
  idlePolicy: IdlePolicyConfig,
  idleStatus: IdleRuntimeStatus,
  status: FoundationStatus,
  isAndroidHost: boolean,
): SharingGuardrailEvaluation {
  const mode = resolveSharingMode(idlePolicy);
  const isOff = mode === "off";
  const shareWhileActive = mode === "on";
  const snap = idleStatus.snapshot;

  const scheduleEnabled = Boolean(idlePolicy.schedule_enabled);
  const scheduleStart = idlePolicy.schedule_start_hour ?? 9;
  const scheduleEnd = idlePolicy.schedule_end_hour ?? 17;
  const scheduleDays = idlePolicy.schedule_days ?? DEFAULT_WORKDAY_SCHEDULE;
  const scheduleDaySet = new Set(scheduleDays);
  const now = new Date();
  const currentDay = now.getDay();
  const currentHour = now.getHours();
  const withinSchedule = !scheduleEnabled
    ? true
    : scheduleStart === scheduleEnd
      ? scheduleDaySet.has(currentDay)
      : scheduleStart < scheduleEnd
        ? scheduleDaySet.has(currentDay) &&
          currentHour >= scheduleStart &&
          currentHour < scheduleEnd
        : currentHour >= scheduleStart
          ? scheduleDaySet.has(currentDay)
          : currentHour < scheduleEnd
            ? scheduleDaySet.has((currentDay + 6) % 7)
            : false;

  const batteryTempC =
    status.android_runtime?.battery_temp_c ?? snap.power.battery_temp_c ?? null;
  const siliconTempC = snap.power.silicon_temp_c ?? null;
  const gpuTempC = snap.power.gpu_temp_c ?? null;
  const peakSiliconTempC =
    siliconTempC != null && gpuTempC != null
      ? Math.max(siliconTempC, gpuTempC)
      : (siliconTempC ?? gpuTempC);
  const maxSiliconTempC =
    idlePolicy.max_silicon_temp_celsius ??
    (status.hardware.platform === "linux_arm64"
      ? 82
      : isAndroidHost
        ? 80
        : 95);
  const maxGpuTempC =
    idlePolicy.max_gpu_temp_celsius ??
    (status.hardware.platform === "linux_arm64"
      ? 82
      : isAndroidHost
        ? 80
        : 85);

  const powerText = snap.power.on_ac
    ? `AC Power (${snap.power.battery_pct}%)`
    : `Battery ${snap.power.battery_pct}%`;
  const siliconReadingText =
    siliconTempC != null && gpuTempC != null
      ? `CPU ${Math.round(siliconTempC)}°C · GPU ${Math.round(gpuTempC)}°C`
      : siliconTempC != null
        ? `${siliconTempC.toFixed(1)}°C`
        : gpuTempC != null
          ? `GPU ${gpuTempC.toFixed(1)}°C`
          : snap.power.thermal;
  const batteryThermalText =
    batteryTempC != null
      ? `${batteryTempC.toFixed(1)}°C (${snap.power.thermal})`
      : snap.power.thermal;
  const thermalText =
    peakSiliconTempC != null
      ? `${siliconReadingText} (${snap.power.thermal})`
      : batteryThermalText;

  const idlePass =
    !isOff &&
    (shareWhileActive || snap.user_idle_secs >= idlePolicy.idle_delay_secs);
  const powerPass = snap.power.on_ac
    ? true
    : !idlePolicy.require_ac_power &&
      snap.power.battery_pct >= idlePolicy.min_battery_pct_when_unplugged;
  const thermalPass =
    (idleStatus.thermal_cooldown_remaining_secs ?? 0) === 0 &&
    idleStatus.blocking_reason !== "thermal_spike" &&
    snap.power.thermal !== "serious" &&
    snap.power.thermal !== "critical" &&
    (batteryTempC == null ||
      batteryTempC <= idlePolicy.max_battery_temp_celsius);
  const screenGuardActive = isAndroidHost && !shareWhileActive;
  const activityPass = isAndroidHost
    ? !screenGuardActive || !snap.screen_interactive
    : !snap.active_game_detected;

  const thermalDetail =
    siliconTempC != null && gpuTempC != null
      ? `CPU ${Math.round(siliconTempC)}/${Math.round(maxSiliconTempC)}°C · GPU ${Math.round(gpuTempC)}/${Math.round(maxGpuTempC)}°C${idleStatus.thermal_throttled ? " · Pacing" : ""}`
      : siliconTempC != null
        ? `${siliconTempC.toFixed(1)}°C / ${Math.round(maxSiliconTempC)}°C${idleStatus.thermal_throttled ? " · Pacing" : ""}`
        : gpuTempC != null
          ? `GPU ${gpuTempC.toFixed(1)}°C / ${Math.round(maxGpuTempC)}°C${idleStatus.thermal_throttled ? " · Pacing" : ""}`
          : batteryTempC != null
            ? `${batteryTempC.toFixed(1)}°C / ${Math.round(idlePolicy.max_battery_temp_celsius)}°C${idleStatus.thermal_throttled ? " · Pacing" : ""}`
            : `${snap.power.thermal} (≤${Math.round(isAndroidHost ? idlePolicy.max_battery_temp_celsius : maxSiliconTempC)}°C)`;

  const checks: SharingGuardrailCheck[] = [
    {
      label: shareWhileActive ? "Mode" : "Idle",
      pass: idlePass,
      detail: isOff
        ? "Off"
        : shareWhileActive
          ? "Always On"
          : `${snap.user_idle_secs}s / ${idlePolicy.idle_delay_secs}s`,
    },
    {
      label: "Power",
      pass: powerPass,
      detail: powerText,
    },
    {
      label: "Thermal",
      pass: thermalPass,
      detail: thermalDetail,
    },
    {
      label: scheduleEnabled
        ? "Schedule"
        : isAndroidHost
          ? "Screen"
          : "Game Guard",
      pass: scheduleEnabled ? withinSchedule && activityPass : activityPass,
      detail: scheduleEnabled
        ? withinSchedule
          ? `${formatHour(scheduleStart)}–${formatHour(scheduleEnd)}`
          : scheduleDays.length === 0
            ? "No days"
            : `Next ${formatHour(scheduleStart)}`
        : isAndroidHost
          ? shareWhileActive
            ? "Always On"
            : snap.screen_interactive
              ? "Screen On"
              : "Screen Off"
          : snap.active_game_detected
            ? (snap.active_game_label ?? "Game Active")
            : "Active · Clear",
    },
  ];

  return {
    withinSchedule,
    checks,
    holdingChecks: checks.filter((c) => !c.pass),
    powerText,
    thermalText,
    maxSiliconTempC,
    maxGpuTempC,
  };
}

export function SharingView({
  status,
  fleet,
  electedConductor,
  isAndroidHost,
  isServiceBusy,
  nodeDisplayLookup,
  copiedDeviceField,
  onCopyDeviceField,
  onPatchIdlePolicy,
  onTriggerFastYield,
  onToggleAutostart,
  onSaveDisplayName,
  onDetectDisplayName,
  onToggleAndroidFgs,
  onRequestDozeExemption,
}: SharingViewProps) {
  const [advancedOpen, setAdvancedOpen] = useState(false);

  const localNode = fleet.local_node;
  const [isRenamingDevice, setIsRenamingDevice] = useState(false);
  const [displayNameDraft, setDisplayNameDraft] = useState(
    localNode.manifest.display_name,
  );
  const [savingDisplayName, setSavingDisplayName] = useState(false);
  const renameInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    setDisplayNameDraft(localNode.manifest.display_name);
  }, [localNode.manifest.display_name]);

  useEffect(() => {
    if (isRenamingDevice) {
      renameInputRef.current?.focus();
      renameInputRef.current?.select();
    }
  }, [isRenamingDevice]);

  const trimmedDraft = displayNameDraft.trim();
  const displayNameDirty =
    trimmedDraft.length > 0 && trimmedDraft !== localNode.manifest.display_name;

  function handleStartRename() {
    setDisplayNameDraft(localNode.manifest.display_name);
    setIsRenamingDevice(true);
  }

  function handleCancelRename() {
    setDisplayNameDraft(localNode.manifest.display_name);
    setIsRenamingDevice(false);
  }

  async function handleSubmitDisplayName(e: FormEvent) {
    e.preventDefault();
    if (savingDisplayName) return;
    if (!displayNameDirty) {
      setIsRenamingDevice(false);
      return;
    }
    setSavingDisplayName(true);
    try {
      const saved = await onSaveDisplayName(trimmedDraft);
      setDisplayNameDraft(saved);
      setIsRenamingDevice(false);
    } finally {
      setSavingDisplayName(false);
    }
  }

  async function handleAutoDetectDisplayName() {
    if (savingDisplayName) return;
    setSavingDisplayName(true);
    try {
      const saved = await onDetectDisplayName();
      setDisplayNameDraft(saved);
      setIsRenamingDevice(false);
    } finally {
      setSavingDisplayName(false);
    }
  }
  const idleStatus = localNode.idle_status;
  const idlePolicy = localNode.idle_policy;
  const snap = idleStatus.snapshot;
  const nodeState = localNode.manifest.state;

  const mode = resolveSharingMode(idlePolicy);
  const isOff = mode === "off";
  const shareWhileActive = mode === "on";

  const modeOptions: Array<{
    id: SharingMode;
    label: string;
    sub: string;
  }> = [
    { id: "on", label: "On", sub: "Always share" },
    {
      id: "idle",
      label: "Idle",
      sub: isAndroidHost ? "Screen off" : "When away",
    },
    { id: "off", label: "Off", sub: "Paused" },
  ];

  const scheduleEnabled = Boolean(idlePolicy.schedule_enabled);
  const scheduleStart = idlePolicy.schedule_start_hour ?? 9;
  const scheduleEnd = idlePolicy.schedule_end_hour ?? 17;
  const scheduleDays = idlePolicy.schedule_days ?? DEFAULT_WORKDAY_SCHEDULE;
  const scheduleDaySet = new Set(scheduleDays);

  const {
    withinSchedule,
    checks: guardrailChecks,
    holdingChecks,
    powerText,
    thermalText,
    maxSiliconTempC,
    maxGpuTempC,
  } = evaluateSharingGuardrails(idlePolicy, idleStatus, status, isAndroidHost);

  const keepModelWarmMode: KeepModelWarmMode =
    idlePolicy.keep_model_warm === "on" ||
    idlePolicy.keep_model_warm === "powered" ||
    idlePolicy.keep_model_warm === "off"
      ? idlePolicy.keep_model_warm
      : isAndroidHost
        ? "off"
        : "powered";
  const keepModelWarmSummary =
    keepModelWarmMode === "on"
      ? "Follows sharing rules on power or battery"
      : keepModelWarmMode === "powered"
        ? "Keep model loaded in memory while plugged in"
        : "Unload model weights unless actively running";

  const speedCap = idlePolicy.max_tok_per_sec ?? null;
  const speedCapValue =
    speedCap == null
      ? "full"
      : Math.abs(speedCap - 12) < 0.5
        ? "quiet"
        : "balanced";
  const speedCapLabel =
    speedCapValue === "full"
      ? "Full speed"
      : speedCapValue === "quiet"
        ? "Quiet cap"
        : "Balanced cap";

  const delayLabel =
    idlePolicy.idle_delay_secs === 0
      ? "0s"
      : `${Math.round(idlePolicy.idle_delay_secs / 60)} min`;

  const delayOptions =
    idlePolicy.idle_delay_secs === 0
      ? [{ secs: 0, label: "0s" }, ...DELAY_OPTIONS]
      : DELAY_OPTIONS;

  const batteryFloorOptions = BATTERY_FLOOR_OPTIONS.includes(
    idlePolicy.min_battery_pct_when_unplugged,
  )
    ? BATTERY_FLOOR_OPTIONS
    : [...BATTERY_FLOOR_OPTIONS, idlePolicy.min_battery_pct_when_unplugged].sort(
        (a, b) => a - b,
      );

  const heroHeadline = isOff
    ? "Compute sharing is off"
    : !withinSchedule
      ? scheduleDays.length === 0
        ? "Sharing schedule has no active days"
        : `Outside sharing window (${formatHour(scheduleStart)}–${formatHour(scheduleEnd)})`
      : idleStatus.thermal_throttled
        ? `Paced to ${idleStatus.throttle_target_tok_per_sec?.toFixed(1) ?? "8.0"} tok/s due to temperature`
        : (idleStatus.thermal_cooldown_remaining_secs ?? 0) > 0
          ? `Thermal cooldown active (${idleStatus.thermal_cooldown_remaining_secs}s left)`
          : nodeState === "COMPUTING"
            ? "Actively sharing compute with the mesh"
            : nodeState === "MODEL_WARM"
              ? "Model warm and ready for mesh tasks"
              : nodeState === "IDLE_ELIGIBLE"
                ? shareWhileActive
                  ? "Sharing on — ready for mesh tasks"
                  : "Idle and ready to share compute"
                : nodeState === "YIELDING"
                  ? "Stopping task and handing control back (<500ms)"
                  : shareWhileActive
                    ? "Sharing on — ready for mesh tasks"
                    : isAndroidHost && snap.screen_interactive
                      ? "Waiting for screen off to share"
                      : `Waiting for ${delayLabel} idle to share`;

  const statePillClass = isOff
    ? "bg-zinc-800 border-zinc-700 text-zinc-300"
    : !withinSchedule ||
        idleStatus.thermal_throttled ||
        (idleStatus.thermal_cooldown_remaining_secs ?? 0) > 0
      ? "bg-amber-500/15 border-amber-400/35 text-amber-200"
      : nodeState === "COMPUTING" || nodeState === "IDLE_ELIGIBLE"
        ? "bg-emerald-500/15 border-emerald-400/35 text-emerald-200"
        : nodeState === "YIELDING"
          ? "bg-rose-500/15 border-rose-400/35 text-rose-200"
          : "bg-violet-500/15 border-violet-400/35 text-violet-200";

  const statePillLabel = isOff
    ? "OFF"
    : !withinSchedule
      ? "SCHEDULED"
      : idleStatus.thermal_throttled
        ? "THERMAL PACING"
        : nodeState === "YIELDING"
          ? "STOPPING"
          : nodeState;

  const keystoreLabel =
    localNode.secret_backend === "android_keystore"
      ? "Android Keystore"
      : localNode.secret_backend === "os_keychain"
        ? "OS Keychain"
        : "0600 Local Vault";

  const usablePct =
    status.hardware.total_ram_mb > 0
      ? Math.min(
          100,
          Math.round(
            (status.hardware.usable_mem_mb / status.hardware.total_ram_mb) *
              100,
          ),
        )
      : 0;

  function handleSelectMode(next: SharingMode) {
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
  }

  function handleToggleScheduleDay(day: number) {
    const next = scheduleDaySet.has(day)
      ? scheduleDays.filter((d) => d !== day)
      : [...scheduleDays, day].sort((a, b) => a - b);
    void onPatchIdlePolicy({ schedule_days: next });
  }

  const scheduleWindowText = `${formatHour(scheduleStart)}–${formatHour(scheduleEnd)}`;
  const isWeekdaysOnly =
    scheduleDays.length === 5 &&
    [1, 2, 3, 4, 5].every((d) => scheduleDaySet.has(d));
  const isWeekendsOnly =
    scheduleDays.length === 2 &&
    scheduleDaySet.has(0) &&
    scheduleDaySet.has(6);
  const scheduleSummary = !scheduleEnabled
    ? "Anytime"
    : scheduleDays.length === 0
      ? "No days selected"
      : scheduleDays.length === 7
        ? `Daily · ${scheduleWindowText}`
        : isWeekdaysOnly
          ? `Weekdays · ${scheduleWindowText}`
          : isWeekendsOnly
            ? `Weekends · ${scheduleWindowText}`
            : `${scheduleDays.length}d · ${scheduleWindowText}`;

  const thermalAutoSummary = isAndroidHost
    ? `Auto thermals (≤${Math.round(idlePolicy.max_battery_temp_celsius)}°C)`
    : status.hardware.platform === "linux_arm64"
      ? `Auto thermals (≤${Math.round(maxSiliconTempC)}°C)`
      : `Auto thermals (≤${Math.round(maxSiliconTempC)}°C CPU / ≤${Math.round(maxGpuTempC)}°C GPU)`;

  return (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      {/* 1. Hero & On / Idle / Off Selector Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 md:p-6 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-1.5 min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
              <span className="font-mono">
                {status.hardware.os}/{status.hardware.arch} ·{" "}
                {status.hardware.recommended_backend}
              </span>
              {localNode.is_ca_issuer && (
                <MetaTag tone="emerald">Root CA</MetaTag>
              )}
            </div>

            {isRenamingDevice ? (
              <form
                onSubmit={(e) => void handleSubmitDisplayName(e)}
                className="flex flex-wrap items-center gap-2 pt-0.5"
              >
                <label htmlFor="sharing-device-display-name" className="sr-only">
                  Device display name
                </label>
                <input
                  ref={renameInputRef}
                  id="sharing-device-display-name"
                  type="text"
                  maxLength={64}
                  value={displayNameDraft}
                  onChange={(e) => setDisplayNameDraft(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Escape") {
                      e.preventDefault();
                      handleCancelRename();
                    }
                  }}
                  disabled={isServiceBusy || savingDisplayName}
                  placeholder="Enter device name"
                  className="flex-1 min-w-[180px] rounded-lg border border-violet-500/70 bg-zinc-950 px-3 py-1.5 text-sm font-semibold text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30 disabled:opacity-50"
                />
                <button
                  type="button"
                  onClick={() => void handleAutoDetectDisplayName()}
                  disabled={isServiceBusy || savingDisplayName}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition shrink-0"
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 ${savingDisplayName ? "animate-spin" : ""}`}
                    aria-hidden="true"
                  />
                  Auto-detect
                </button>
                <button
                  type="button"
                  onClick={handleCancelRename}
                  disabled={savingDisplayName}
                  className="px-2.5 py-1.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-400 hover:text-zinc-200 text-xs font-medium transition shrink-0"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={
                    !trimmedDraft || isServiceBusy || savingDisplayName
                  }
                  className="inline-flex items-center gap-1.5 min-h-9 px-3.5 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition shrink-0"
                >
                  Save
                </button>
              </form>
            ) : (
              <div className="flex flex-wrap items-center gap-2 min-w-0">
                <h2 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100 truncate">
                  {localNode.manifest.display_name}
                </h2>
                <button
                  type="button"
                  onClick={handleStartRename}
                  disabled={isServiceBusy}
                  title="Rename this device across Mesh, Orchestrate, and Automate"
                  className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-transparent hover:border-zinc-800 hover:bg-zinc-800/70 text-[0.6875rem] font-medium text-zinc-400 hover:text-zinc-100 transition shrink-0 disabled:opacity-50"
                >
                  <Pencil className="h-3 w-3" aria-hidden="true" />
                  Rename
                </button>
              </div>
            )}

            <p className="text-xs text-zinc-400">
              {heroHeadline} · Model:{" "}
              <span className="font-mono text-zinc-200">
                {localNode.manifest.compute.loaded_model ?? "None"}
              </span>{" "}
              · {powerText} · {thermalText}
              {!isOff && speedCap != null
                ? ` · ${speedCap.toFixed(0)} tok/s cap`
                : ""}
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2 shrink-0">
            <span
              className={`lg:hidden inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-[0.6875rem] font-mono font-medium ${statePillClass}`}
            >
              {nodeState === "COMPUTING" && !isOff && (
                <StatusDot tone="emerald" pulse />
              )}
              {statePillLabel}
            </span>

            {(nodeState === "COMPUTING" || nodeState === "MODEL_WARM") &&
              !isOff && (
                <button
                  type="button"
                  onClick={() => void onTriggerFastYield()}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full bg-rose-500/15 hover:bg-rose-500/25 border border-rose-400/35 text-rose-200 text-xs font-medium transition"
                >
                  <Square className="h-3 w-3" aria-hidden="true" />
                  Stop Task
                </button>
              )}
          </div>
        </div>

        {/* Inline On / Idle / Off Mode Cards */}
        <div
          role="radiogroup"
          aria-label="Sharing mode"
          className="grid grid-cols-3 gap-2"
        >
          {modeOptions.map((opt) => {
            const selected = mode === opt.id;
            const dotClass = selected
              ? opt.id === "on"
                ? "border-emerald-400 bg-emerald-400"
                : opt.id === "idle"
                  ? "border-violet-400 bg-violet-400"
                  : "border-zinc-400 bg-zinc-400"
              : "border-zinc-600 bg-transparent";
            return (
              <button
                key={opt.id}
                type="button"
                role="radio"
                aria-checked={selected}
                onClick={() => handleSelectMode(opt.id)}
                className={`rounded-xl border p-3 text-left transition ${
                  selected
                    ? "border-violet-400/50 bg-violet-500/10 ring-1 ring-violet-400/20"
                    : "border-zinc-800 bg-zinc-950/50 hover:bg-zinc-950/90 hover:border-zinc-700"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <span
                    className={`text-sm font-semibold ${
                      selected ? "text-violet-100" : "text-zinc-200"
                    }`}
                  >
                    {opt.label}
                  </span>
                  <span
                    className={`h-2.5 w-2.5 rounded-full border ${dotClass}`}
                  />
                </div>
                <div className="text-[0.6875rem] text-zinc-400 mt-0.5 truncate">
                  {opt.sub}
                </div>
              </button>
            );
          })}
        </div>

        {!isOff && holdingChecks.length > 0 && (
          <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5 text-xs text-amber-200/90">
            <span className="inline-flex items-center gap-2">
              <StatusDot tone="amber" />
              Holding on {holdingChecks.map((c) => c.label).join(", ")}
            </span>
            <button
              type="button"
              onClick={() => setAdvancedOpen(true)}
              className="text-zinc-400 hover:text-zinc-200 underline underline-offset-2 transition"
            >
              Inspect
            </button>
          </div>
        )}
      </div>

      {/* 2. Clean Sharing Rules Card (hidden when Off) */}
      {!isOff && (
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80">
          {mode === "idle" && (
            <div className="p-4 flex flex-wrap items-center justify-between gap-3">
              <div>
                <div className="text-xs font-medium text-zinc-100">
                  Wait Until Idle
                </div>
                <div className="text-[0.6875rem] text-zinc-400">
                  {isAndroidHost
                    ? "Time with screen off before accepting peer tasks"
                    : "Start sharing after this much inactivity"}
                </div>
              </div>
              <SegmentedControl
                ariaLabel="Idle delay"
                mono
                value={String(idlePolicy.idle_delay_secs)}
                onChange={(val) =>
                  void onPatchIdlePolicy({ idle_delay_secs: Number(val) })
                }
                options={delayOptions.map((opt) => ({
                  value: String(opt.secs),
                  label: opt.label,
                }))}
              />
            </div>
          )}

          {/* Power / Battery Rule */}
          <div className="p-4 space-y-3">
            <div className="flex items-center justify-between gap-3">
              <div>
                <div className="text-xs font-medium text-zinc-100">
                  Only While Plugged In
                </div>
                <div className="text-[0.6875rem] text-zinc-400">
                  Pause sharing automatically whenever running on battery
                </div>
              </div>
              <Switch
                checked={idlePolicy.require_ac_power}
                onChange={(next) =>
                  void onPatchIdlePolicy({ require_ac_power: next })
                }
                label="Only While Plugged In"
              />
            </div>

            {!idlePolicy.require_ac_power && (
              <div className="flex flex-wrap items-center justify-between gap-2.5 pt-2.5 border-t border-zinc-800/70">
                <div className="text-[0.6875rem] text-zinc-400">
                  Stop below battery level
                </div>
                <SegmentedControl
                  ariaLabel="Unplugged battery floor"
                  mono
                  value={String(idlePolicy.min_battery_pct_when_unplugged)}
                  onChange={(val) =>
                    void onPatchIdlePolicy({
                      min_battery_pct_when_unplugged: Number(val),
                    })
                  }
                  options={batteryFloorOptions.map((pct) => ({
                    value: String(pct),
                    label: `${pct}%`,
                  }))}
                />
              </div>
            )}
          </div>

          {/* Keep Model Warm Mode */}
          <div className="p-4 flex flex-wrap items-center justify-between gap-3">
            <div>
              <div className="text-xs font-medium text-zinc-100">
                Keep Model Warm
              </div>
              <div className="text-[0.6875rem] text-zinc-400">
                {keepModelWarmSummary}
              </div>
            </div>
            <SegmentedControl
              ariaLabel="Keep model warm"
              value={keepModelWarmMode}
              onChange={(val) =>
                void onPatchIdlePolicy({
                  keep_model_warm: val as KeepModelWarmMode,
                })
              }
              options={[
                { value: "on", label: "On" },
                { value: "powered", label: "Powered" },
                { value: "off", label: "Off" },
              ]}
            />
          </div>

          {/* Schedule Rule */}
          <div className="p-4">
            <div className="flex items-center justify-between gap-3">
              <div>
                <div className="text-xs font-medium text-zinc-100">
                  Schedule
                </div>
                <div className="text-[0.6875rem] text-zinc-400">
                  {scheduleSummary}
                </div>
              </div>
              <Switch
                checked={scheduleEnabled}
                onChange={(next) =>
                  void onPatchIdlePolicy({
                    schedule_enabled: next,
                    schedule_start_hour: scheduleStart,
                    schedule_end_hour: scheduleEnd,
                    schedule_days: scheduleDays,
                  })
                }
                label="Schedule"
              />
            </div>

            {scheduleEnabled && (
              <div className="mt-3 space-y-2.5 rounded-xl border border-zinc-800/90 bg-zinc-950/60 px-3 py-2.5 text-xs">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-zinc-400">Allow from</span>
                  <select
                    value={scheduleStart}
                    onChange={(e) =>
                      void onPatchIdlePolicy({
                        schedule_start_hour: Number(e.target.value),
                      })
                    }
                    className="rounded-lg bg-zinc-900 border border-zinc-700 px-2 py-1 text-xs font-mono text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                  >
                    {Array.from({ length: 24 }, (_, h) => (
                      <option key={h} value={h}>
                        {formatHour(h)}
                      </option>
                    ))}
                  </select>
                  <span className="text-zinc-400">to</span>
                  <select
                    value={scheduleEnd}
                    onChange={(e) =>
                      void onPatchIdlePolicy({
                        schedule_end_hour: Number(e.target.value),
                      })
                    }
                    className="rounded-lg bg-zinc-900 border border-zinc-700 px-2 py-1 text-xs font-mono text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                  >
                    {Array.from({ length: 24 }, (_, h) => (
                      <option key={h} value={h}>
                        {formatHour(h)}
                      </option>
                    ))}
                  </select>
                </div>

                <div
                  role="group"
                  aria-label="Scheduled sharing days"
                  className="flex items-center justify-between gap-1.5 pt-2 border-t border-zinc-800/70"
                >
                  {WEEKDAY_OPTIONS.map((opt) => {
                    const active = scheduleDaySet.has(opt.day);
                    return (
                      <button
                        key={opt.day}
                        type="button"
                        aria-label={opt.name}
                        aria-pressed={active}
                        title={opt.name}
                        onClick={() => handleToggleScheduleDay(opt.day)}
                        className={`h-10 w-10 rounded-full border text-xs font-semibold transition flex items-center justify-center ${
                          active
                            ? "border-violet-400/60 bg-violet-500/20 text-violet-100 ring-1 ring-violet-400/25"
                            : "border-zinc-800 bg-zinc-900/70 text-zinc-500 hover:border-zinc-700 hover:text-zinc-300"
                        }`}
                      >
                        {opt.short}
                      </button>
                    );
                  })}
                </div>
              </div>
            )}
          </div>
        </div>
      )}

      {/* 3. System Runtime & Collapsed Advanced / Diagnostics Drawer */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        {isAndroidHost ? (
          <div className="p-4 space-y-3">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="space-y-0.5">
                <div className="flex items-center gap-2">
                  <Smartphone className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
                  <span className="text-xs font-medium text-zinc-100">
                    Background Service
                  </span>
                  <span
                    className={`px-2 py-0.5 rounded-full text-[0.6875rem] font-medium ${
                      status.android_runtime?.service_running
                        ? "bg-emerald-500/15 text-emerald-300"
                        : "bg-zinc-800 text-zinc-400"
                    }`}
                  >
                    {status.android_runtime?.service_running
                      ? "Active"
                      : "Standby"}
                  </span>
                </div>
                <div className="text-[0.6875rem] text-zinc-400">
                  Locks:{" "}
                  <span className="font-mono text-zinc-300">
                    {status.android_runtime?.wake_lock_held
                      ? shareWhileActive
                        ? "HELD (Always On)"
                        : "HELD (Screen Off)"
                      : "RELEASED (Zero Drain)"}
                  </span>{" "}
                  · Doze:{" "}
                  <span className="font-mono text-zinc-300">
                    {status.android_runtime?.ignoring_battery_optimizations
                      ? "Exempted"
                      : "Standard"}
                  </span>
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  disabled={isServiceBusy}
                  onClick={() => void onToggleAndroidFgs()}
                  className="inline-flex items-center gap-1.5 min-h-9 px-3.5 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                >
                  <Activity className="h-3.5 w-3.5" aria-hidden="true" />
                  {status.android_runtime?.service_running
                    ? "Stop Service"
                    : "Start Service"}
                </button>

                {!status.android_runtime?.ignoring_battery_optimizations && (
                  <button
                    type="button"
                    onClick={() => void onRequestDozeExemption()}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full border border-amber-400/35 bg-amber-500/15 hover:bg-amber-500/25 text-amber-200 text-xs font-medium transition"
                  >
                    <ShieldCheck className="h-3.5 w-3.5" aria-hidden="true" />
                    Exempt Doze
                  </button>
                )}
              </div>
            </div>
          </div>
        ) : (
          <div className="p-4 flex flex-wrap items-center justify-between gap-3">
            <div className="space-y-0.5 min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <Server className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
                <span className="text-xs font-medium text-zinc-100">
                  Launch at Login
                </span>
                <span className="px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-emerald-500/15 text-emerald-300">
                  In-Process · :{status.daemon_port}
                </span>
              </div>
              <div className="text-[0.6875rem] text-zinc-400">
                Closing the window keeps Symphony running in the system tray.
              </div>
            </div>

            <Switch
              checked={status.autostart_enabled}
              disabled={isServiceBusy}
              onChange={() => void onToggleAutostart()}
              label="Launch at Login"
            />
          </div>
        )}

        {/* Collapsible Advanced & Diagnostics Drawer */}
        <div>
          <button
            type="button"
            onClick={() => setAdvancedOpen((prev) => !prev)}
            className="w-full p-4 flex items-center justify-between gap-3 text-left hover:bg-zinc-800/40 transition"
          >
            <div className="min-w-0">
              <div className="text-xs font-medium text-zinc-100">
                Advanced &amp; Diagnostics
              </div>
              <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                {thermalAutoSummary} · {speedCapLabel} ·{" "}
                {(status.hardware.usable_mem_mb / 1024).toFixed(1)}/
                {(status.hardware.total_ram_mb / 1024).toFixed(1)} GB · Mesh ID
              </div>
            </div>
            <span className="inline-flex items-center gap-1 text-xs text-zinc-400 shrink-0">
              {advancedOpen ? "Hide" : "Show"}
              {advancedOpen ? (
                <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </span>
          </button>

          {advancedOpen && (
            <div className="px-4 pb-4 pt-3 border-t border-zinc-800/80 space-y-4 text-xs">
              {/* Fan & Speed Cap */}
              <div className="flex flex-wrap items-center justify-between gap-2.5">
                <div>
                  <div className="text-xs font-medium text-zinc-100">
                    Fan &amp; Speed Cap
                  </div>
                  <div className="text-[0.6875rem] text-zinc-400">
                    Optional tok/s cap to keep fans quiet
                  </div>
                </div>
                <SegmentedControl
                  ariaLabel="Fan and speed cap"
                  value={speedCapValue}
                  onChange={(val) => {
                    const match = SPEED_CAP_OPTIONS.find(
                      (o) => o.label.toLowerCase() === val,
                    );
                    if (match) {
                      void onPatchIdlePolicy({ max_tok_per_sec: match.cap });
                    }
                  }}
                  options={SPEED_CAP_OPTIONS.map((opt) => ({
                    value: opt.label.toLowerCase(),
                    label: opt.label,
                  }))}
                />
              </div>

              {/* Live Guardrails */}
              <div className="space-y-2.5 pt-3 border-t border-zinc-800/70">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-[0.6875rem] font-medium text-zinc-400">
                    Live Safety &amp; Guardrails
                  </span>
                  <span className="text-[0.6875rem] text-zinc-500">
                    {isAndroidHost
                      ? "Screen guard follows Idle mode"
                      : "Game guard & thermal limits active automatically"}
                  </span>
                </div>
                <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                  {guardrailChecks.map((check) => (
                    <div
                      key={check.label}
                      className="rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-2.5 py-2"
                    >
                      <div className="text-[0.6875rem] text-zinc-400">
                        {check.label}
                      </div>
                      <div
                        className={`text-xs font-mono font-medium mt-0.5 truncate ${
                          check.pass ? "text-emerald-300" : "text-amber-300"
                        }`}
                        title={check.detail}
                      >
                        {check.detail}
                      </div>
                    </div>
                  ))}
                </div>

                {(fleet.recent_yield_events?.length ?? 0) > 0 && (
                  <div className="space-y-1.5 pt-1">
                    <div className="text-[0.6875rem] font-medium text-zinc-400">
                      Recent Task Handoffs (&lt;500ms)
                    </div>
                    {fleet.recent_yield_events!.slice(0, 3).map((ev) => (
                      <div
                        key={`${ev.lease_id}-${ev.occurred_at}`}
                        className="flex flex-wrap items-center justify-between gap-2 text-[0.6875rem] font-mono text-zinc-300 bg-zinc-950/70 rounded-lg px-2.5 py-1.5"
                      >
                        <span>
                          {nodeDisplayLookup.get(ev.worker_node_id) ??
                            ev.worker_node_id}{" "}
                          · {ev.reason} · {ev.generated_tokens} tok
                        </span>
                        <span className="text-emerald-300">
                          stopped in {ev.abort_latency_ms}ms
                        </span>
                      </div>
                    ))}
                  </div>
                )}
              </div>

              {/* Usable Memory */}
              <div className="space-y-2 pt-3 border-t border-zinc-800/70">
                <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                  <span className="text-zinc-300 font-medium">
                    Usable Memory
                  </span>
                  <span className="font-mono text-zinc-200">
                    {(status.hardware.usable_mem_mb / 1024).toFixed(1)} /{" "}
                    {(status.hardware.total_ram_mb / 1024).toFixed(1)} GB
                  </span>
                </div>
                <div className="h-1.5 w-full rounded-full bg-zinc-800 overflow-hidden">
                  <div
                    className="h-full rounded-full bg-violet-500"
                    style={{ width: `${usablePct}%` }}
                  />
                </div>
                <div className="flex flex-wrap items-center justify-between gap-2 text-[0.6875rem] text-zinc-400">
                  <span>{localNode.cached_models.length} LAN cached GGUF(s)</span>
                  <span>
                    Conductor:{" "}
                    <span className="font-mono text-zinc-300">
                      {electedConductor
                        ? `${electedConductor.display_name} (${electedConductor.total_score.toFixed(1)})`
                        : "Awaiting Model"}
                    </span>
                  </span>
                </div>
              </div>

              {/* Mesh Identity, Hardware & Certificates */}
              <div className="space-y-3 pt-3 border-t border-zinc-800/70">
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                  <CopyableField
                    label="Node ID"
                    value={localNode.manifest.node_id}
                    copied={copiedDeviceField === "node_id"}
                    onCopy={() =>
                      onCopyDeviceField("node_id", localNode.manifest.node_id)
                    }
                    title="Copy Node ID"
                  />

                  <CopyableField
                    label="LAN Endpoint"
                    value={localNode.primary_lan_endpoint}
                    copied={copiedDeviceField === "lan"}
                    onCopy={() =>
                      onCopyDeviceField("lan", localNode.primary_lan_endpoint)
                    }
                    title="Copy LAN Endpoint"
                  />

                  <CopyableField
                    label="Mesh Root CA Fingerprint"
                    value={localNode.mesh_fingerprint}
                    copied={copiedDeviceField === "ca"}
                    onCopy={() =>
                      onCopyDeviceField("ca", localNode.mesh_fingerprint)
                    }
                    title="Copy Mesh Root CA Fingerprint"
                    className="sm:col-span-2"
                  />
                </div>

                <div className="grid grid-cols-2 sm:grid-cols-4 gap-3 pt-1">
                  <MiniStat
                    label="CPU"
                    value={`${status.hardware.cpu_brand} (${status.hardware.cpu_cores} cores)`}
                  />
                  <MiniStat label="GPU" value={status.hardware.gpu_name} />
                  <MiniStat
                    label="Capabilities"
                    value={localNode.manifest.capabilities.join(", ")}
                  />
                  <MiniStat
                    label="Keystore"
                    value={
                      isAndroidHost
                        ? (status.android_runtime?.jni_llama_backend ??
                          keystoreLabel)
                        : keystoreLabel
                    }
                  />
                </div>
              </div>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}

function MiniStat({ label, value }: { label: string; value: string }) {
  return (
    <div className="space-y-1 min-w-0">
      <div className="text-[0.6875rem] text-zinc-400">{label}</div>
      <div className="text-xs font-semibold text-zinc-100 truncate font-mono">
        {value}
      </div>
    </div>
  );
}
