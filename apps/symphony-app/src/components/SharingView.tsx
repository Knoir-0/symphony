import { useState } from "react";
import {
  Activity,
  BatteryCharging,
  CalendarClock,
  ChevronDown,
  ChevronRight,
  Flame,
  Server,
  Shield,
  ShieldCheck,
  Smartphone,
  Square,
} from "lucide-react";
import type {
  ElectedConductorView,
  FleetOverviewSnapshot,
  FoundationStatus,
  IdlePolicyConfig,
} from "../types";
import { MetaTag } from "./ui/Badge";
import { CopyableField } from "./ui/CopyableField";
import { SegmentedControl } from "./ui/SegmentedControl";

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
  onToggleAndroidFgs: () => Promise<void>;
  onRequestDozeExemption: () => Promise<void>;
}

const MODE_OPTIONS: Array<{
  id: SharingMode;
  label: string;
  sub: string;
}> = [
  { id: "on", label: "On", sub: "Always share" },
  { id: "idle", label: "Idle", sub: "When away" },
  { id: "off", label: "Off", sub: "Paused" },
];

const DELAY_OPTIONS = [
  { secs: 0, label: "0s" },
  { secs: 60, label: "1m" },
  { secs: 300, label: "5m" },
  { secs: 600, label: "10m" },
  { secs: 900, label: "15m" },
];

const SPEED_CAP_OPTIONS: Array<{ cap: number | null; label: string }> = [
  { cap: 12, label: "Quiet" },
  { cap: 25, label: "Balanced" },
  { cap: null, label: "Full" },
];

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
  onToggleAndroidFgs,
  onRequestDozeExemption,
}: SharingViewProps) {
  const [sensorsOpen, setSensorsOpen] = useState(false);
  const [identityOpen, setIdentityOpen] = useState(false);

  const localNode = fleet.local_node;
  const idleStatus = localNode.idle_status;
  const idlePolicy = localNode.idle_policy;
  const snap = idleStatus.snapshot;
  const nodeState = localNode.manifest.state;

  const mode = resolveSharingMode(idlePolicy);
  const isOff = mode === "off";
  const shareWhileActive = mode === "on";

  const scheduleEnabled = Boolean(idlePolicy.schedule_enabled);
  const scheduleStart = idlePolicy.schedule_start_hour ?? 22;
  const scheduleEnd = idlePolicy.schedule_end_hour ?? 7;
  const scheduleDays = idlePolicy.schedule_days ?? [0, 1, 2, 3, 4, 5, 6];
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

  const speedCap = idlePolicy.max_tok_per_sec ?? null;
  const delayLabel =
    idlePolicy.idle_delay_secs === 0
      ? "0s"
      : `${Math.round(idlePolicy.idle_delay_secs / 60)} min`;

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
                    : `Waiting for ${delayLabel} idle to share`;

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
  const screenGuardEnabled = idlePolicy.screen_guard ?? true;
  const activityPass = isAndroidHost
    ? !screenGuardEnabled || !snap.screen_interactive
    : !idlePolicy.game_guard || !snap.active_game_detected;

  const thermalDetail =
    peakSiliconTempC != null
      ? `${siliconReadingText} / ${maxSiliconTempC.toFixed(0)}°C${idleStatus.thermal_throttled ? " · Pacing" : ""}`
      : batteryTempC != null
        ? `${batteryTempC.toFixed(1)}°C / ${idlePolicy.max_battery_temp_celsius.toFixed(0)}°C${idleStatus.thermal_throttled ? " · Pacing" : ""}`
        : `${snap.power.thermal} (≤${(isAndroidHost ? idlePolicy.max_battery_temp_celsius : maxSiliconTempC).toFixed(0)}°C)`;

  const guardrailChecks = [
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
      label: "Battery",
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
          ? !screenGuardEnabled
            ? "Off"
            : snap.screen_interactive
              ? "Screen On"
              : "Screen Off"
          : snap.active_game_detected
            ? (snap.active_game_label ?? "Game Active")
            : "Clear",
    },
  ];

  const holdingChecks = guardrailChecks.filter((c) => !c.pass);
  const allGuardrailsPass = !isOff && holdingChecks.length === 0;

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
        paused_until_epoch_secs: null,
      });
    } else if (next === "idle") {
      void onPatchIdlePolicy({
        share_enabled: true,
        share_while_active: false,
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
    ? "Always"
    : scheduleDays.length === 0
      ? "No days"
      : scheduleDays.length === 7
        ? `${formatHour(scheduleStart)} – ${formatHour(scheduleEnd)}`
        : isWeekdaysOnly
          ? `Weekdays · ${scheduleWindowText}`
          : isWeekendsOnly
            ? `Weekends · ${scheduleWindowText}`
            : `${scheduleDays.length}d · ${scheduleWindowText}`;
  const thermalSummary = isAndroidHost
    ? `≤ ${Math.round(idlePolicy.max_battery_temp_celsius)}°C`
    : `≤ ${Math.round(maxSiliconTempC)}°C`;
  const batterySummary = idlePolicy.require_ac_power
    ? "AC Only"
    : `≥ ${idlePolicy.min_battery_pct_when_unplugged}%`;
  const guardrailsSummary =
    mode === "idle"
      ? `${idlePolicy.idle_delay_secs === 0 ? "0s" : `${Math.round(idlePolicy.idle_delay_secs / 60)}m`} delay`
      : mode === "on"
        ? "Active OK"
        : "Standby";

  return (
    <section className="mx-auto w-full max-w-4xl space-y-4">
      {/* 1. Hero & On / Idle / Off Selector Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 md:p-6 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-1 min-w-0">
            <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
              <span className="font-medium text-zinc-300">
                {localNode.manifest.display_name}
              </span>
              <span>·</span>
              <span className="font-mono">
                {status.hardware.os}/{status.hardware.arch} ·{" "}
                {status.hardware.recommended_backend}
              </span>
              {localNode.is_ca_issuer && (
                <MetaTag tone="emerald">Root CA</MetaTag>
              )}
            </div>
            <h3 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100">
              {heroHeadline}
            </h3>
            <p className="text-xs text-zinc-400">
              Model:{" "}
              <span className="font-mono text-zinc-200">
                {localNode.manifest.compute.loaded_model ?? "None"}
              </span>{" "}
              · {powerText} · {thermalText}
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2 shrink-0">
            <span
              className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-[11px] font-mono font-medium ${statePillClass}`}
            >
              {nodeState === "COMPUTING" && !isOff && (
                <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 animate-pulse" />
              )}
              {statePillLabel}
            </span>

            {(nodeState === "COMPUTING" || nodeState === "MODEL_WARM") &&
              !isOff && (
                <button
                  type="button"
                  onClick={() => void onTriggerFastYield()}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-rose-500/15 hover:bg-rose-500/25 border border-rose-400/35 text-rose-200 text-xs font-medium transition"
                >
                  <Square className="h-3 w-3" />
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
          {MODE_OPTIONS.map((opt) => {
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
                  <span className={`h-2.5 w-2.5 rounded-full border ${dotClass}`} />
                </div>
                <div className="text-[11px] text-zinc-400 mt-0.5 truncate">
                  {opt.sub}
                </div>
              </button>
            );
          })}
        </div>

        {/* Collapsible Live Guardrail / Sensor Health Summary */}
        <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/60 overflow-hidden">
          <button
            type="button"
            onClick={() => setSensorsOpen((prev) => !prev)}
            className="w-full px-3.5 py-2.5 flex items-center justify-between gap-2 text-xs hover:bg-zinc-900/50 transition"
          >
            <span className="inline-flex items-center gap-2 font-medium text-zinc-200 text-left">
              <span
                className={`h-2 w-2 rounded-full shrink-0 ${
                  isOff
                    ? "bg-zinc-500"
                    : allGuardrailsPass
                      ? "bg-emerald-400"
                      : "bg-amber-400"
                }`}
              />
              {isOff
                ? "Sensors on standby (sharing off)"
                : allGuardrailsPass
                  ? `All 4 guardrails passing · ${thermalText} · ${powerText}${speedCap != null ? ` · ${speedCap.toFixed(0)} tok/s cap` : ""}`
                  : `${holdingChecks.length} guardrail${holdingChecks.length > 1 ? "s" : ""} holding (${holdingChecks.map((c) => c.label).join(", ")})`}
            </span>
            <span className="inline-flex items-center gap-1 text-zinc-400 shrink-0">
              {sensorsOpen ? "Hide" : "Inspect"}
              {sensorsOpen ? (
                <ChevronDown className="h-3.5 w-3.5" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5" />
              )}
            </span>
          </button>

          {sensorsOpen && (
            <div className="px-3.5 pb-3.5 pt-2.5 border-t border-zinc-800/80 space-y-3">
              <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
                {guardrailChecks.map((check) => (
                  <div
                    key={check.label}
                    className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2"
                  >
                    <div className="text-[11px] text-zinc-400">
                      {check.label}
                    </div>
                    <div
                      className={`text-xs font-mono font-medium mt-0.5 truncate ${
                        check.pass ? "text-emerald-300" : "text-amber-300"
                      }`}
                    >
                      {check.detail}
                    </div>
                  </div>
                ))}
              </div>

              {(fleet.recent_yield_events?.length ?? 0) > 0 && (
                <div className="space-y-1.5 pt-1">
                  <div className="text-[11px] font-medium text-zinc-400">
                    Recent Task Handoffs (&lt;500ms)
                  </div>
                  {fleet.recent_yield_events!.slice(0, 3).map((ev) => (
                    <div
                      key={`${ev.lease_id}-${ev.occurred_at}`}
                      className="flex flex-wrap items-center justify-between gap-2 text-[11px] font-mono text-zinc-300 bg-zinc-900/70 rounded-lg px-2.5 py-1.5"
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
          )}
        </div>
      </div>

      {/* 2. Sectioned Sharing Settings Cards Grid (Inline 2-Column) */}
      <div
        className={`grid grid-cols-1 md:grid-cols-2 gap-4 transition-opacity ${
          isOff ? "opacity-60" : ""
        }`}
      >
        {/* Schedule Card */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-3.5">
          <div className="flex items-center justify-between gap-2 pb-2.5 border-b border-zinc-800/80">
            <div className="flex items-center gap-2">
              <CalendarClock className="h-4 w-4 text-violet-400" />
              <h4 className="text-xs font-semibold text-zinc-100">Schedule</h4>
            </div>
            <span className="px-2 py-0.5 rounded-full border border-zinc-800 bg-zinc-950/70 text-[11px] font-mono text-zinc-300">
              {scheduleSummary}
            </span>
          </div>

          <div className="flex items-center justify-between gap-3">
            <div>
              <div className="text-xs font-medium text-zinc-100">
                Sharing Window
              </div>
              <div className="text-[11px] text-zinc-400">
                Restrict sharing to specific local days and hours
              </div>
            </div>
            <InlineToggle
              checked={scheduleEnabled}
              onChange={(next) =>
                void onPatchIdlePolicy({
                  schedule_enabled: next,
                  schedule_start_hour: scheduleStart,
                  schedule_end_hour: scheduleEnd,
                  schedule_days: scheduleDays,
                })
              }
              label="Sharing Window"
            />
          </div>

          {scheduleEnabled && (
            <div className="space-y-2.5 rounded-xl border border-zinc-800/90 bg-zinc-950/60 px-3 py-2.5 text-xs">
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
                      className={`h-8 w-8 rounded-full border text-xs font-semibold transition flex items-center justify-center ${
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

        {/* Battery Card */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-3.5">
          <div className="flex items-center justify-between gap-2 pb-2.5 border-b border-zinc-800/80">
            <div className="flex items-center gap-2">
              <BatteryCharging className="h-4 w-4 text-violet-400" />
              <h4 className="text-xs font-semibold text-zinc-100">Battery</h4>
            </div>
            <span className="px-2 py-0.5 rounded-full border border-zinc-800 bg-zinc-950/70 text-[11px] font-mono text-zinc-300">
              {batterySummary}
            </span>
          </div>

          <div className="flex items-center justify-between gap-3">
            <div>
              <div className="text-xs font-medium text-zinc-100">
                Plugged-in Only
              </div>
              <div className="text-[11px] text-zinc-400">
                Pause sharing whenever running on battery
              </div>
            </div>
            <InlineToggle
              checked={idlePolicy.require_ac_power}
              onChange={(next) =>
                void onPatchIdlePolicy({ require_ac_power: next })
              }
              label="Plugged-in Only"
            />
          </div>

          {!idlePolicy.require_ac_power && (
            <div className="flex items-center justify-between gap-3 pt-2.5 border-t border-zinc-800/70">
              <div>
                <div className="text-xs font-medium text-zinc-100">
                  Unplugged Battery Floor
                </div>
                <div className="text-[11px] text-zinc-400">
                  Pause below this charge level
                </div>
              </div>
              <Stepper
                value={`${idlePolicy.min_battery_pct_when_unplugged}%`}
                onDecrement={() =>
                  void onPatchIdlePolicy({
                    min_battery_pct_when_unplugged: Math.max(
                      15,
                      idlePolicy.min_battery_pct_when_unplugged - 5,
                    ),
                  })
                }
                onIncrement={() =>
                  void onPatchIdlePolicy({
                    min_battery_pct_when_unplugged: Math.min(
                      90,
                      idlePolicy.min_battery_pct_when_unplugged + 5,
                    ),
                  })
                }
                decLabel="Decrease battery floor"
                incLabel="Increase battery floor"
              />
            </div>
          )}

          <div className="flex items-center justify-between gap-3 pt-2.5 border-t border-zinc-800/70">
            <div>
              <div className="text-xs font-medium text-zinc-100">
                Keep Model Warm on AC
              </div>
              <div className="text-[11px] text-zinc-400">
                Skip cold-load latency while plugged in
              </div>
            </div>
            <InlineToggle
              checked={idlePolicy.keep_model_warm}
              onChange={(next) =>
                void onPatchIdlePolicy({ keep_model_warm: next })
              }
              label="Keep Model Warm on AC"
            />
          </div>
        </div>

        {/* Thermal Card */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-3.5">
          <div className="flex items-center justify-between gap-2 pb-2.5 border-b border-zinc-800/80">
            <div className="flex items-center gap-2">
              <Flame className="h-4 w-4 text-violet-400" />
              <h4 className="text-xs font-semibold text-zinc-100">Thermal</h4>
            </div>
            <span className="px-2 py-0.5 rounded-full border border-zinc-800 bg-zinc-950/70 text-[11px] font-mono text-zinc-300">
              {thermalSummary}
            </span>
          </div>

          {!isAndroidHost && (
            <div className="flex items-center justify-between gap-3">
              <div>
                <div className="text-xs font-medium text-zinc-100">
                  Silicon Thermal Ceiling
                </div>
                <div className="text-[11px] text-zinc-400">
                  Current: {siliconReadingText}
                </div>
              </div>
              <Stepper
                value={`${Math.round(maxSiliconTempC)}°C`}
                onDecrement={() =>
                  void onPatchIdlePolicy({
                    max_silicon_temp_celsius: Math.max(
                      70,
                      Math.round(maxSiliconTempC) - 1,
                    ),
                  })
                }
                onIncrement={() =>
                  void onPatchIdlePolicy({
                    max_silicon_temp_celsius: Math.min(
                      100,
                      Math.round(maxSiliconTempC) + 1,
                    ),
                  })
                }
                decLabel="Decrease silicon thermal ceiling"
                incLabel="Increase silicon thermal ceiling"
              />
            </div>
          )}

          {(isAndroidHost || batteryTempC != null) && (
            <div
              className={`flex items-center justify-between gap-3 ${
                !isAndroidHost ? "pt-2.5 border-t border-zinc-800/70" : ""
              }`}
            >
              <div>
                <div className="text-xs font-medium text-zinc-100">
                  Battery Thermal Ceiling
                </div>
                <div className="text-[11px] text-zinc-400">
                  Current: {batteryThermalText}
                </div>
              </div>
              <Stepper
                value={`${Math.round(idlePolicy.max_battery_temp_celsius)}°C`}
                onDecrement={() =>
                  void onPatchIdlePolicy({
                    max_battery_temp_celsius: Math.max(
                      35,
                      Math.round(idlePolicy.max_battery_temp_celsius) - 1,
                    ),
                  })
                }
                onIncrement={() =>
                  void onPatchIdlePolicy({
                    max_battery_temp_celsius: Math.min(
                      50,
                      Math.round(idlePolicy.max_battery_temp_celsius) + 1,
                    ),
                  })
                }
                decLabel="Decrease battery thermal ceiling"
                incLabel="Increase battery thermal ceiling"
              />
            </div>
          )}

          <div className="flex flex-wrap items-center justify-between gap-2.5 pt-2.5 border-t border-zinc-800/70">
            <div>
              <div className="text-xs font-medium text-zinc-100">
                Fan &amp; Speed Cap
              </div>
              <div className="text-[11px] text-zinc-400">
                Cap tok/s to keep fans quiet
              </div>
            </div>
            <SegmentedControl
              ariaLabel="Fan and speed cap"
              value={
                speedCap == null
                  ? "full"
                  : Math.abs(speedCap - 12) < 0.5
                    ? "quiet"
                    : "balanced"
              }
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
        </div>

        {/* Idle & Guardrails Card */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-3.5">
          <div className="flex items-center justify-between gap-2 pb-2.5 border-b border-zinc-800/80">
            <div className="flex items-center gap-2">
              <Shield className="h-4 w-4 text-violet-400" />
              <h4 className="text-xs font-semibold text-zinc-100">
                Idle &amp; Guardrails
              </h4>
            </div>
            <span className="px-2 py-0.5 rounded-full border border-zinc-800 bg-zinc-950/70 text-[11px] font-mono text-zinc-300">
              {guardrailsSummary}
            </span>
          </div>

          {mode === "idle" ? (
            <div className="flex flex-wrap items-center justify-between gap-2.5">
              <div>
                <div className="text-xs font-medium text-zinc-100">
                  Idle Delay
                </div>
                <div className="text-[11px] text-zinc-400">
                  Wait before accepting peer tasks
                </div>
              </div>
              <SegmentedControl
                ariaLabel="Idle delay"
                mono
                value={String(idlePolicy.idle_delay_secs)}
                onChange={(val) =>
                  void onPatchIdlePolicy({ idle_delay_secs: Number(val) })
                }
                options={DELAY_OPTIONS.map((opt) => ({
                  value: String(opt.secs),
                  label: opt.label,
                }))}
              />
            </div>
          ) : (
            <div className="rounded-xl border border-zinc-800/80 bg-zinc-950/50 px-3 py-2 text-[11px] text-zinc-400">
              {mode === "on"
                ? "Idle delay is bypassed while Sharing is set to On."
                : "Select Idle above to configure the idle delay timer."}
            </div>
          )}

          {!isAndroidHost ? (
            <div className="flex items-center justify-between gap-3 pt-2.5 border-t border-zinc-800/70">
              <div>
                <div className="text-xs font-medium text-zinc-100">
                  Game Process Guard
                </div>
                <div className="text-[11px] text-zinc-400">
                  Stop tasks in &lt;500ms if a fullscreen game launches
                </div>
              </div>
              <InlineToggle
                checked={idlePolicy.game_guard}
                onChange={(next) =>
                  void onPatchIdlePolicy({ game_guard: next })
                }
                label="Game Process Guard"
              />
            </div>
          ) : (
            <div className="flex items-center justify-between gap-3 pt-2.5 border-t border-zinc-800/70">
              <div>
                <div className="flex items-center gap-2">
                  <div className="text-xs font-medium text-zinc-100">
                    Screen Guard
                  </div>
                  <span className="font-mono text-[11px] text-zinc-400">
                    ({snap.screen_interactive ? "Screen On" : "Screen Off"})
                  </span>
                </div>
                <div className="text-[11px] text-zinc-400">
                  {screenGuardEnabled
                    ? "Automatically stops tasks when screen wakes"
                    : "Allow tasks to continue while screen is on"}
                </div>
              </div>
              <InlineToggle
                checked={screenGuardEnabled}
                onChange={(next) =>
                  void onPatchIdlePolicy({ screen_guard: next })
                }
                label="Screen Guard"
              />
            </div>
          )}
        </div>
      </div>

      {/* 3. Device, Runtime & Identity Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        {isAndroidHost ? (
          <div className="p-4 space-y-3">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="space-y-0.5">
                <div className="flex items-center gap-2">
                  <Smartphone className="h-3.5 w-3.5 text-violet-400" />
                  <span className="text-xs font-medium text-zinc-100">
                    Android Foreground Service
                  </span>
                  <span
                    className={`px-2 py-0.5 rounded-full text-[11px] font-medium ${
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
                <div className="text-[11px] text-zinc-400">
                  Locks:{" "}
                  <span className="font-mono text-zinc-300">
                    {status.android_runtime?.wake_lock_held
                      ? screenGuardEnabled
                        ? "HELD (Charging + Screen Off)"
                        : "HELD (Charging)"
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
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                >
                  <Activity className="h-3.5 w-3.5" />
                  {status.android_runtime?.service_running
                    ? "Stop Service"
                    : "Start Service"}
                </button>

                {!status.android_runtime?.ignoring_battery_optimizations && (
                  <button
                    type="button"
                    onClick={() => void onRequestDozeExemption()}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-amber-400/35 bg-amber-500/15 hover:bg-amber-500/25 text-amber-200 text-xs font-medium transition"
                  >
                    <ShieldCheck className="h-3.5 w-3.5" />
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
                <Server className="h-3.5 w-3.5 text-violet-400" />
                <span className="text-xs font-medium text-zinc-100">
                  Background &amp; Startup
                </span>
                <span className="px-2 py-0.5 rounded-full text-[11px] font-medium bg-emerald-500/15 text-emerald-300">
                  In-Process · :{status.daemon_port}
                </span>
              </div>
              <div className="text-[11px] text-zinc-400">
                Closing the window keeps Symphony running in the system tray.
              </div>
            </div>

            <button
              type="button"
              disabled={isServiceBusy}
              onClick={() => void onToggleAutostart()}
              className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium transition disabled:opacity-50 ${
                status.autostart_enabled
                  ? "bg-emerald-500/15 text-emerald-300 border border-emerald-500/35 hover:bg-emerald-500/25"
                  : "bg-zinc-800 hover:bg-zinc-700 text-zinc-100"
              }`}
            >
              <Activity className="h-3 w-3" />
              {status.autostart_enabled
                ? "Launch at Login: On"
                : "Launch at Login: Off"}
            </button>
          </div>
        )}

        {/* Usable Memory */}
        <div className="p-4 space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
            <span className="text-zinc-300 font-medium">Usable Memory</span>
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
          <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-zinc-400">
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

        {/* Collapsible Mesh Identity, Hardware & Certificates */}
        <div>
          <button
            type="button"
            onClick={() => setIdentityOpen((prev) => !prev)}
            className="w-full p-4 flex items-center justify-between gap-3 text-left hover:bg-zinc-800/40 transition"
          >
            <div className="min-w-0">
              <div className="text-xs font-medium text-zinc-100">
                Mesh Identity, Hardware &amp; Certificates
              </div>
              <div className="text-[11px] text-zinc-400 truncate mt-0.5">
                {keystoreLabel} · {localNode.primary_lan_endpoint} ·{" "}
                {status.hardware.cpu_brand}
              </div>
            </div>
            <span className="inline-flex items-center gap-1 text-xs text-zinc-400 shrink-0">
              {identityOpen ? "Hide" : "Show"}
              {identityOpen ? (
                <ChevronDown className="h-3.5 w-3.5" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5" />
              )}
            </span>
          </button>

          {identityOpen && (
            <div className="px-4 pb-4 pt-3 border-t border-zinc-800/80 space-y-3 text-xs">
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
          )}
        </div>
      </div>
    </section>
  );
}

function InlineToggle({
  checked,
  onChange,
  label,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-5.5 w-10 shrink-0 items-center rounded-full border transition ${
        checked
          ? "bg-violet-500 border-violet-400"
          : "bg-zinc-800 border-zinc-700"
      }`}
    >
      <span
        className={`inline-block h-4 w-4 transform rounded-full bg-white transition ${
          checked ? "translate-x-5" : "translate-x-0.5"
        }`}
      />
    </button>
  );
}

function Stepper({
  value,
  onDecrement,
  onIncrement,
  decLabel,
  incLabel,
}: {
  value: string;
  onDecrement: () => void;
  onIncrement: () => void;
  decLabel: string;
  incLabel: string;
}) {
  return (
    <div className="inline-flex items-center gap-1.5 rounded-xl border border-zinc-800 bg-zinc-950 px-1.5 py-1 shrink-0">
      <button
        type="button"
        onClick={onDecrement}
        className="h-6 w-6 rounded-lg hover:bg-zinc-800 text-zinc-300 text-xs font-semibold transition"
        aria-label={decLabel}
      >
        −
      </button>
      <span className="text-xs font-mono font-semibold text-zinc-100 w-10 text-center tabular-nums">
        {value}
      </span>
      <button
        type="button"
        onClick={onIncrement}
        className="h-6 w-6 rounded-lg hover:bg-zinc-800 text-zinc-300 text-xs font-semibold transition"
        aria-label={incLabel}
      >
        +
      </button>
    </div>
  );
}

function MiniStat({ label, value }: { label: string; value: string }) {
  return (
    <div className="space-y-1 min-w-0">
      <div className="text-[11px] text-zinc-400">{label}</div>
      <div className="text-xs font-semibold text-zinc-100 truncate font-mono">
        {value}
      </div>
    </div>
  );
}
