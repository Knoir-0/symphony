import { useMemo, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import type { AutomationSchedule } from "../../types";
import { SegmentedControl } from "../ui/SegmentedControl";
import { Switch } from "../ui/Switch";

export type ScheduleKind = AutomationSchedule["kind"];

export const WEEKDAY_LABELS = [
  "Sun",
  "Mon",
  "Tue",
  "Wed",
  "Thu",
  "Fri",
  "Sat",
] as const;

export const INTERVAL_PRESETS = [
  { label: "15m", minutes: 15 },
  { label: "30m", minutes: 30 },
  { label: "1h", minutes: 60 },
  { label: "6h", minutes: 360 },
  { label: "12h", minutes: 720 },
  { label: "24h", minutes: 1440 },
] as const;

const TIME_PRESETS = [
  { label: "08:00", hour: 8, minute: 0 },
  { label: "09:00", hour: 9, minute: 0 },
  { label: "12:00", hour: 12, minute: 0 },
  { label: "18:00", hour: 18, minute: 0 },
  { label: "00:00", hour: 0, minute: 0 },
] as const;

const CRON_PRESETS = [
  { label: "Weekdays 09:00", expression: "0 9 * * 1-5" },
  { label: "Every 6h", expression: "0 */6 * * *" },
  { label: "1st of month", expression: "0 9 1 * *" },
] as const;

const CRON_FIELD_LABELS = ["Min", "Hour", "Day", "Mon", "DOW"] as const;

export interface ScheduleDraftValues {
  scheduleKind: ScheduleKind;
  everyMinutes: number;
  startAtLocal: string;
  hour: number;
  minute: number;
  weekdays: number[];
  cronExpression: string;
  enabled: boolean;
}

export function formatTimeHm(hour: number, minute: number): string {
  return `${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}`;
}

export function isoToLocalDateTimeInput(
  iso: string | null | undefined,
): string {
  if (!iso) return "";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

export function localDateTimeInputToIso(value: string): string | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$/.exec(value.trim());
  if (!match) return null;
  const [, y, mo, d, h, mi] = match;
  const date = new Date(
    Number(y),
    Number(mo) - 1,
    Number(d),
    Number(h),
    Number(mi),
    0,
    0,
  );
  if (Number.isNaN(date.getTime())) return null;
  return date.toISOString();
}

export function formatScheduleStartAt(
  iso: string | null | undefined,
): string | null {
  if (!iso) return null;
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return null;
  const monthDay = date.toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
  });
  return `${monthDay}, ${formatTimeHm(date.getHours(), date.getMinutes())}`;
}

export function describeSchedule(schedule: AutomationSchedule): string {
  switch (schedule.kind) {
    case "interval": {
      const m = schedule.every_minutes;
      let base: string;
      if (m % 1440 === 0) {
        const d = m / 1440;
        base = d === 1 ? "Every day" : `Every ${d} days`;
      } else if (m % 60 === 0) {
        const h = m / 60;
        base = h === 1 ? "Every hour" : `Every ${h} hours`;
      } else {
        base = `Every ${m} min`;
      }
      const startLabel = formatScheduleStartAt(schedule.start_at);
      return startLabel ? `${base} · from ${startLabel}` : base;
    }
    case "daily":
      return `Daily at ${formatTimeHm(schedule.hour, schedule.minute)}`;
    case "weekly": {
      const days = [...schedule.weekdays]
        .sort((a, b) => a - b)
        .map((d) => WEEKDAY_LABELS[d] ?? "?")
        .join(", ");
      return `${days || "Weekly"} at ${formatTimeHm(schedule.hour, schedule.minute)}`;
    }
    case "cron":
      return `Cron: ${schedule.expression}`;
  }
}

export function buildScheduleFromValues(
  values: ScheduleDraftValues,
): AutomationSchedule {
  switch (values.scheduleKind) {
    case "interval": {
      const startAt = localDateTimeInputToIso(values.startAtLocal);
      return {
        kind: "interval",
        every_minutes: Math.max(
          1,
          Math.min(43200, Math.round(values.everyMinutes || 1)),
        ),
        ...(startAt ? { start_at: startAt } : {}),
      };
    }
    case "daily":
      return {
        kind: "daily",
        hour: Math.max(0, Math.min(23, Math.round(values.hour || 0))),
        minute: Math.max(0, Math.min(59, Math.round(values.minute || 0))),
      };
    case "weekly":
      return {
        kind: "weekly",
        weekdays: [...values.weekdays].sort((a, b) => a - b),
        hour: Math.max(0, Math.min(23, Math.round(values.hour || 0))),
        minute: Math.max(0, Math.min(59, Math.round(values.minute || 0))),
      };
    case "cron":
      return {
        kind: "cron",
        expression: values.cronExpression.trim(),
      };
  }
}

function formatPreviewSlot(date: Date): string {
  const day = date.toLocaleDateString(undefined, {
    weekday: "short",
    month: "short",
    day: "numeric",
  });
  return `${day} · ${formatTimeHm(date.getHours(), date.getMinutes())}`;
}

function computeUpcomingSlots(
  schedule: AutomationSchedule,
  nowMs: number,
  nextRunAtIso: string | null,
): string[] {
  const now = new Date(nowMs);
  const out: string[] = [];

  if (schedule.kind === "interval") {
    const stepMs = Math.max(1, schedule.every_minutes) * 60_000;
    let firstMs = nowMs + stepMs;
    if (schedule.start_at) {
      const anchor = Date.parse(schedule.start_at);
      if (!Number.isNaN(anchor)) {
        if (anchor > nowMs) {
          firstMs = anchor;
        } else {
          const elapsed = nowMs - anchor;
          const steps = Math.floor(elapsed / stepMs) + 1;
          firstMs = anchor + steps * stepMs;
        }
      }
    } else if (nextRunAtIso) {
      const parsed = Date.parse(nextRunAtIso);
      if (!Number.isNaN(parsed) && parsed >= nowMs) {
        firstMs = parsed;
      }
    }
    for (let i = 0; i < 2; i++) {
      out.push(formatPreviewSlot(new Date(firstMs + i * stepMs)));
    }
    return out;
  }

  if (schedule.kind === "daily") {
    const base = new Date(now);
    base.setHours(schedule.hour, schedule.minute, 0, 0);
    if (base.getTime() <= nowMs) {
      base.setDate(base.getDate() + 1);
    }
    for (let i = 0; i < 2; i++) {
      const dt = new Date(base);
      dt.setDate(base.getDate() + i);
      out.push(formatPreviewSlot(dt));
    }
    return out;
  }

  if (schedule.kind === "weekly") {
    const days = [...schedule.weekdays].sort((a, b) => a - b);
    if (days.length === 0) return ["Select at least one weekday"];
    const cursor = new Date(now);
    cursor.setHours(schedule.hour, schedule.minute, 0, 0);
    for (let offset = 0; offset < 28 && out.length < 2; offset++) {
      const dt = new Date(cursor);
      dt.setDate(cursor.getDate() + offset);
      if (days.includes(dt.getDay()) && dt.getTime() > nowMs) {
        out.push(formatPreviewSlot(dt));
      }
    }
    return out;
  }

  // Cron
  const fields = schedule.expression.trim().split(/\s+/).filter(Boolean);
  if (fields.length !== 5) {
    return ["Enter 5 cron fields (local time)"];
  }
  if (nextRunAtIso) {
    const parsed = Date.parse(nextRunAtIso);
    if (!Number.isNaN(parsed)) {
      return [formatPreviewSlot(new Date(parsed))];
    }
  }
  return ["Evaluated in local time"];
}

export interface ScheduleBuilderCardProps {
  isEditing: boolean;
  schedule: AutomationSchedule;
  enabled: boolean;
  nextRunAt: string | null;
  nextRunCountdown: string | null;
  nowMs: number;
  toggleDisabled?: boolean;
  draft: ScheduleDraftValues;
  onToggleLiveEnabled: () => void;
  onChangeDraft: (patch: Partial<ScheduleDraftValues>) => void;
  onToggleWeekday: (day: number) => void;
}

export function ScheduleBuilderCard({
  isEditing,
  schedule,
  enabled,
  nextRunAt,
  nextRunCountdown,
  nowMs,
  toggleDisabled = false,
  draft,
  onToggleLiveEnabled,
  onChangeDraft,
  onToggleWeekday,
}: ScheduleBuilderCardProps) {
  const [showStartAnchor, setShowStartAnchor] = useState(
    () => Boolean(draft.startAtLocal),
  );

  const activeSchedule = useMemo(
    () => (isEditing ? buildScheduleFromValues(draft) : schedule),
    [draft, isEditing, schedule],
  );
  const activeEnabled = isEditing ? draft.enabled : enabled;
  const scheduleSummary = useMemo(
    () => describeSchedule(activeSchedule),
    [activeSchedule],
  );
  const upcomingSlots = useMemo(
    () =>
      computeUpcomingSlots(
        activeSchedule,
        nowMs,
        isEditing ? null : nextRunAt,
      ),
    [activeSchedule, isEditing, nextRunAt, nowMs],
  );

  const cronFields = useMemo(
    () => draft.cronExpression.trim().split(/\s+/).filter(Boolean),
    [draft.cronExpression],
  );

  return (
    <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden">
      {/* Top Summary Row (anchored in both Detail and Edit modes) */}
      <div className="px-4 py-3.5 flex items-center justify-between gap-3">
        <div className="min-w-0">
          <div className="text-xs text-zinc-400">Schedule</div>
          <div className="text-sm font-medium font-mono tabular-nums text-zinc-100 mt-0.5 truncate">
            {scheduleSummary}
          </div>
        </div>

        <div className="flex items-center gap-2.5 shrink-0">
          <span className="text-xs text-zinc-400">
            {activeEnabled ? "Armed" : "Paused"}
          </span>
          <Switch
            checked={activeEnabled}
            label={activeEnabled ? "Pause schedule" : "Arm schedule"}
            disabled={!isEditing && toggleDisabled}
            onChange={(next) => {
              if (isEditing) {
                onChangeDraft({ enabled: next });
              } else {
                onToggleLiveEnabled();
              }
            }}
          />
        </div>
      </div>

      {/* Smooth In-Place Expandable Editor */}
      <div
        className={`grid transition-[grid-template-rows,opacity] duration-200 ease-out ${
          isEditing
            ? "grid-rows-[1fr] opacity-100"
            : "grid-rows-[0fr] opacity-0 pointer-events-none"
        }`}
        aria-hidden={!isEditing}
      >
        <div className="overflow-hidden">
          {isEditing && (
            <div className="px-4 pb-4 pt-3.5 border-t border-zinc-800/80 space-y-4">
              <SegmentedControl<ScheduleKind>
                ariaLabel="Schedule cadence"
                size="sm"
                fullWidth
                value={draft.scheduleKind}
                onChange={(kind) => onChangeDraft({ scheduleKind: kind })}
                options={[
                  { value: "interval", label: "Interval" },
                  { value: "daily", label: "Daily" },
                  { value: "weekly", label: "Weekly" },
                  { value: "cron", label: "Cron" },
                ]}
              />

              {draft.scheduleKind === "interval" && (
                <div className="space-y-3">
                  <div className="flex flex-wrap gap-2">
                    {INTERVAL_PRESETS.map((preset) => {
                      const active = draft.everyMinutes === preset.minutes;
                      return (
                        <button
                          key={preset.minutes}
                          type="button"
                          onClick={() =>
                            onChangeDraft({ everyMinutes: preset.minutes })
                          }
                          className={`h-9 px-3 rounded-xl text-xs font-mono border transition ${
                            active
                              ? "bg-violet-500/20 border-violet-400/40 text-violet-200 font-semibold"
                              : "bg-zinc-950/70 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                          }`}
                        >
                          {preset.label}
                        </button>
                      );
                    })}
                  </div>

                  <div className="flex items-center justify-between gap-3 pt-0.5">
                    <label
                      htmlFor="automation-every-minutes"
                      className="text-xs text-zinc-400"
                    >
                      Custom interval
                    </label>
                    <div className="flex items-center gap-2">
                      <input
                        id="automation-every-minutes"
                        type="number"
                        min={1}
                        max={43200}
                        aria-describedby="automation-every-minutes-unit"
                        value={draft.everyMinutes}
                        onChange={(e) =>
                          onChangeDraft({
                            everyMinutes: Math.max(
                              1,
                              Number(e.target.value) || 1,
                            ),
                          })
                        }
                        className="w-24 h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-3 text-xs font-mono tabular-nums text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                      />
                      <span
                        id="automation-every-minutes-unit"
                        className="text-xs text-zinc-400"
                      >
                        min
                      </span>
                    </div>
                  </div>

                  <div className="pt-0.5">
                    <button
                      type="button"
                      onClick={() => setShowStartAnchor((prev) => !prev)}
                      className="inline-flex items-center gap-1 text-xs text-zinc-400 hover:text-zinc-200 transition"
                    >
                      {showStartAnchor || draft.startAtLocal ? (
                        <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                      ) : (
                        <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                      <span>Optional start-time anchor</span>
                    </button>

                    {(showStartAnchor || draft.startAtLocal) && (
                      <div className="mt-2.5 space-y-1.5">
                        <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-2">
                          <label
                            htmlFor="automation-interval-start-at"
                            className="text-xs text-zinc-400"
                          >
                            Start at
                          </label>
                          <div className="flex items-center gap-2">
                            <input
                              id="automation-interval-start-at"
                              type="datetime-local"
                              aria-describedby="automation-interval-start-at-help"
                              value={draft.startAtLocal}
                              onChange={(e) =>
                                onChangeDraft({ startAtLocal: e.target.value })
                              }
                              className="flex-1 sm:flex-none h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 text-xs font-mono text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                            />
                            {draft.startAtLocal && (
                              <button
                                type="button"
                                onClick={() =>
                                  onChangeDraft({ startAtLocal: "" })
                                }
                                className="h-9 px-2.5 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-xs text-zinc-300 transition shrink-0"
                              >
                                Clear
                              </button>
                            )}
                          </div>
                        </div>
                        <p
                          id="automation-interval-start-at-help"
                          className="text-[0.6875rem] text-zinc-500"
                        >
                          Leave blank to start immediately; past times align to
                          the next interval slot.
                        </p>
                      </div>
                    )}
                  </div>
                </div>
              )}

              {(draft.scheduleKind === "daily" ||
                draft.scheduleKind === "weekly") && (
                <div className="space-y-4">
                  {draft.scheduleKind === "weekly" && (
                    <div className="space-y-2.5">
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-xs text-zinc-400">Repeat on</span>
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            onClick={() =>
                              onChangeDraft({ weekdays: [1, 2, 3, 4, 5] })
                            }
                            className="px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-[0.6875rem] text-zinc-300 transition"
                          >
                            Weekdays
                          </button>
                          <button
                            type="button"
                            onClick={() => onChangeDraft({ weekdays: [0, 6] })}
                            className="px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-[0.6875rem] text-zinc-300 transition"
                          >
                            Weekends
                          </button>
                        </div>
                      </div>
                      <div className="grid grid-cols-7 gap-1.5">
                        {WEEKDAY_LABELS.map((label, idx) => {
                          const active = draft.weekdays.includes(idx);
                          return (
                            <button
                              key={label}
                              type="button"
                              onClick={() => onToggleWeekday(idx)}
                              aria-pressed={active}
                              aria-label={label}
                              className={`h-10 sm:h-9 rounded-xl text-xs font-medium border transition ${
                                active
                                  ? "bg-violet-500/20 border-violet-400/40 text-violet-200"
                                  : "bg-zinc-950/70 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                              }`}
                            >
                              <span className="sm:hidden">{label[0]}</span>
                              <span className="hidden sm:inline">{label}</span>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}

                  <div className="space-y-2.5">
                    <div className="flex items-center justify-between gap-3">
                      <label
                        htmlFor="automation-local-time"
                        className="text-xs text-zinc-400"
                      >
                        Local time
                      </label>
                      <input
                        id="automation-local-time"
                        type="time"
                        value={formatTimeHm(draft.hour, draft.minute)}
                        onChange={(e) => {
                          const [h, m] = e.target.value.split(":").map(Number);
                          if (!Number.isNaN(h) && !Number.isNaN(m)) {
                            onChangeDraft({ hour: h, minute: m });
                          }
                        }}
                        className="h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-3 text-xs font-mono tabular-nums text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                      />
                    </div>

                    <div className="flex items-center gap-1.5 overflow-x-auto no-scrollbar">
                      {TIME_PRESETS.map((preset) => {
                        const active =
                          draft.hour === preset.hour &&
                          draft.minute === preset.minute;
                        return (
                          <button
                            key={preset.label}
                            type="button"
                            onClick={() =>
                              onChangeDraft({
                                hour: preset.hour,
                                minute: preset.minute,
                              })
                            }
                            className={`h-8 px-2.5 rounded-lg border font-mono text-xs shrink-0 transition ${
                              active
                                ? "bg-violet-500/20 border-violet-400/40 text-violet-200"
                                : "bg-zinc-950/70 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                            }`}
                          >
                            {preset.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                </div>
              )}

              {draft.scheduleKind === "cron" && (
                <div className="space-y-3">
                  <div>
                    <label
                      htmlFor="automation-cron-expression"
                      className="sr-only"
                    >
                      Cron expression
                    </label>
                    <input
                      id="automation-cron-expression"
                      type="text"
                      aria-describedby="automation-cron-help"
                      value={draft.cronExpression}
                      onChange={(e) =>
                        onChangeDraft({ cronExpression: e.target.value })
                      }
                      placeholder="0 9 * * 1-5"
                      className="w-full h-10 rounded-xl border border-zinc-700 bg-zinc-950 px-3 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                    />
                  </div>

                  <div className="flex items-center gap-1.5 overflow-x-auto no-scrollbar">
                    {CRON_PRESETS.map((preset) => (
                      <button
                        key={preset.expression}
                        type="button"
                        onClick={() =>
                          onChangeDraft({ cronExpression: preset.expression })
                        }
                        className="h-8 px-2.5 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-xs text-zinc-300 shrink-0 transition"
                      >
                        {preset.label}
                      </button>
                    ))}
                  </div>

                  <div className="grid grid-cols-5 gap-1.5 text-center">
                    {CRON_FIELD_LABELS.map((label, idx) => (
                      <div
                        key={label}
                        className="rounded-lg border border-zinc-800/80 bg-zinc-950/70 py-1.5 px-1"
                      >
                        <div className="font-mono text-xs font-semibold text-zinc-100 truncate">
                          {cronFields[idx] ?? "—"}
                        </div>
                        <div className="text-[0.6875rem] text-zinc-500">
                          {label}
                        </div>
                      </div>
                    ))}
                  </div>

                  <p
                    id="automation-cron-help"
                    className="text-[0.6875rem] text-zinc-500"
                  >
                    5 fields in local time:{" "}
                    <code className="font-mono text-zinc-400">
                      minute hour day-of-month month day-of-week
                    </code>
                  </p>
                </div>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Quiet Next-Run Footer Strip (anchored in both Detail and Edit modes) */}
      <div className="px-4 py-2.5 border-t border-zinc-800/80 bg-zinc-950/60 flex flex-col sm:flex-row sm:items-center justify-between gap-1 sm:gap-3 text-xs">
        <span className="text-zinc-400 shrink-0">
          {activeEnabled
            ? !isEditing && nextRunCountdown
              ? `Next run · ${nextRunCountdown}`
              : "Upcoming runs (local)"
            : "Paused — manual runs only"}
        </span>
        {activeEnabled && upcomingSlots.length > 0 && (
          <span className="font-mono tabular-nums text-zinc-200 truncate">
            <span className="sm:hidden">{upcomingSlots[0]}</span>
            <span className="hidden sm:inline">
              {upcomingSlots.join("  ·  ")}
            </span>
          </span>
        )}
      </div>
    </section>
  );
}
