import { useEffect, useMemo, useState } from "react";
import type { AutomationSchedule } from "../../types";
import { SegmentedControl } from "../ui/SegmentedControl";
import { Switch } from "../ui/Switch";

export type ScheduleKind = AutomationSchedule["kind"];
type SimpleScheduleKind = Exclude<ScheduleKind, "cron">;

export const WEEKDAY_LABELS = [
  "Sun",
  "Mon",
  "Tue",
  "Wed",
  "Thu",
  "Fri",
  "Sat",
] as const;

export const HOURLY_STEP_OPTIONS = [
  { label: "15 minutes", minutes: 15 },
  { label: "30 minutes", minutes: 30 },
  { label: "1 hour", minutes: 60 },
  { label: "2 hours", minutes: 120 },
  { label: "4 hours", minutes: 240 },
  { label: "6 hours", minutes: 360 },
  { label: "12 hours", minutes: 720 },
] as const;

export interface ScheduleDraftValues {
  scheduleKind: ScheduleKind;
  everyMinutes: number;
  startAtLocal: string;
  hour: number;
  minute: number;
  weekdays: number[];
  dayOfMonth: number;
  cronExpression: string;
  enabled: boolean;
}

export function formatTimeHm(hour: number, minute: number): string {
  return `${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}`;
}

export function formatOrdinal(day: number): string {
  if (day === 0) return "Last day";
  const mod100 = day % 100;
  if (mod100 >= 11 && mod100 <= 13) return `${day}th`;
  switch (day % 10) {
    case 1:
      return `${day}st`;
    case 2:
      return `${day}nd`;
    case 3:
      return `${day}rd`;
    default:
      return `${day}th`;
  }
}

function formatMinutesLabel(minutes: number): string {
  if (minutes % 1440 === 0) {
    const days = minutes / 1440;
    return days === 1 ? "1 day" : `${days} days`;
  }
  if (minutes % 60 === 0) {
    const hrs = minutes / 60;
    return hrs === 1 ? "1 hour" : `${hrs} hours`;
  }
  return `${minutes} minutes`;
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

function formatWeekdaysSummary(weekdays: number[]): string {
  const sorted = [...new Set(weekdays)].sort((a, b) => a - b);
  if (sorted.length === 0) return "Weekly";
  const key = sorted.join(",");
  if (key === "1,2,3,4,5") return "Weekdays";
  if (key === "0,6") return "Weekends";
  if (sorted.length === 7) return "Every day";
  return sorted.map((d) => WEEKDAY_LABELS[d] ?? "?").join(", ");
}

export function describeSchedule(schedule: AutomationSchedule): string {
  let base: string;
  switch (schedule.kind) {
    case "interval": {
      const m = schedule.every_minutes;
      if (m % 1440 === 0) {
        const d = m / 1440;
        base = d === 1 ? "Every day" : `Every ${d} days`;
      } else if (m % 60 === 0) {
        const h = m / 60;
        base = h === 1 ? "Every hour" : `Every ${h} hours`;
      } else {
        base = `Every ${m} min`;
      }
      break;
    }
    case "daily":
      base = `Daily at ${formatTimeHm(schedule.hour, schedule.minute)}`;
      break;
    case "weekly":
      base = `${formatWeekdaysSummary(schedule.weekdays)} at ${formatTimeHm(schedule.hour, schedule.minute)}`;
      break;
    case "monthly":
      base =
        schedule.day_of_month === 0
          ? `Last day of month at ${formatTimeHm(schedule.hour, schedule.minute)}`
          : `Monthly on the ${formatOrdinal(schedule.day_of_month)} at ${formatTimeHm(schedule.hour, schedule.minute)}`;
      break;
    case "cron":
      base = `Cron: ${schedule.expression}`;
      break;
  }
  const startLabel = formatScheduleStartAt(schedule.start_at);
  return startLabel ? `${base} · from ${startLabel}` : base;
}

export function buildScheduleFromValues(
  values: ScheduleDraftValues,
): AutomationSchedule {
  const startAt = localDateTimeInputToIso(values.startAtLocal);
  const startPatch = startAt ? { start_at: startAt } : {};
  const hour = Math.max(0, Math.min(23, Math.round(values.hour || 0)));
  const minute = Math.max(0, Math.min(59, Math.round(values.minute || 0)));

  switch (values.scheduleKind) {
    case "interval":
      return {
        kind: "interval",
        every_minutes: Math.max(
          1,
          Math.min(43200, Math.round(values.everyMinutes || 60)),
        ),
        ...startPatch,
      };
    case "daily":
      return {
        kind: "daily",
        hour,
        minute,
        ...startPatch,
      };
    case "weekly":
      return {
        kind: "weekly",
        weekdays: [...values.weekdays].sort((a, b) => a - b),
        hour,
        minute,
        ...startPatch,
      };
    case "monthly":
      return {
        kind: "monthly",
        day_of_month: Math.max(
          0,
          Math.min(31, Math.round(values.dayOfMonth ?? 1)),
        ),
        hour,
        minute,
        ...startPatch,
      };
    case "cron":
      return {
        kind: "cron",
        expression: values.cronExpression.trim(),
        ...startPatch,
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
  const parsedStart = schedule.start_at ? Date.parse(schedule.start_at) : NaN;
  const startMs = Number.isNaN(parsedStart) ? null : parsedStart;
  const anchorActive = startMs !== null && startMs > nowMs;
  const floorMs = anchorActive ? startMs : nowMs;
  const floorDate = new Date(floorMs);
  const out: string[] = [];

  if (schedule.kind === "interval") {
    const stepMs = Math.max(1, schedule.every_minutes) * 60_000;
    let firstMs = nowMs + stepMs;
    if (startMs !== null) {
      if (startMs > nowMs) {
        firstMs = startMs;
      } else {
        const elapsed = nowMs - startMs;
        const steps = Math.floor(elapsed / stepMs) + 1;
        firstMs = startMs + steps * stepMs;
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
    const base = new Date(floorDate);
    base.setHours(schedule.hour, schedule.minute, 0, 0);
    if (anchorActive ? base.getTime() < floorMs : base.getTime() <= nowMs) {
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
    const cursor = new Date(floorDate);
    cursor.setHours(schedule.hour, schedule.minute, 0, 0);
    for (let offset = 0; offset < 28 && out.length < 2; offset++) {
      const dt = new Date(cursor);
      dt.setDate(cursor.getDate() + offset);
      const validTime = anchorActive
        ? dt.getTime() >= floorMs
        : dt.getTime() > nowMs;
      if (days.includes(dt.getDay()) && validTime) {
        out.push(formatPreviewSlot(dt));
      }
    }
    return out;
  }

  if (schedule.kind === "monthly") {
    let year = floorDate.getFullYear();
    let month = floorDate.getMonth();
    for (let i = 0; i < 6 && out.length < 2; i++) {
      const lastDay = new Date(year, month + 1, 0).getDate();
      const day =
        schedule.day_of_month === 0
          ? lastDay
          : Math.min(schedule.day_of_month, lastDay);
      const candidate = new Date(
        year,
        month,
        day,
        schedule.hour,
        schedule.minute,
        0,
        0,
      );
      const validTime = anchorActive
        ? candidate.getTime() >= floorMs
        : candidate.getTime() > nowMs;
      if (validTime) {
        out.push(formatPreviewSlot(candidate));
      }
      month += 1;
      if (month > 11) {
        month = 0;
        year += 1;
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

function defaultNextHourLocalInput(): string {
  const next = new Date(Date.now() + 3600_000);
  next.setMinutes(0, 0, 0);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${next.getFullYear()}-${pad(next.getMonth() + 1)}-${pad(next.getDate())}T${pad(next.getHours())}:${pad(next.getMinutes())}`;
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
  const [showStartPicker, setShowStartPicker] = useState(
    () => Boolean(draft.startAtLocal),
  );
  const [lastSimpleKind, setLastSimpleKind] = useState<SimpleScheduleKind>(() =>
    draft.scheduleKind === "cron" ? "daily" : draft.scheduleKind,
  );

  useEffect(() => {
    if (!isEditing) {
      setShowStartPicker(false);
    }
  }, [isEditing]);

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

  const startPickerVisible = showStartPicker || Boolean(draft.startAtLocal);
  const hasCustomHourlyStep = !HOURLY_STEP_OPTIONS.some(
    (opt) => opt.minutes === draft.everyMinutes,
  );

  const handleTimeChange = (value: string) => {
    const [h, m] = value.split(":").map(Number);
    if (!Number.isNaN(h) && !Number.isNaN(m)) {
      onChangeDraft({ hour: h, minute: m });
    }
  };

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
              {/* Optional Start Time Row (above cadence controls) */}
              <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-2 pb-3 border-b border-zinc-800/80 text-xs">
                <div className="flex items-center gap-2 min-w-0">
                  <label
                    htmlFor="automation-schedule-start-at"
                    className="text-zinc-400 shrink-0"
                  >
                    Start
                  </label>
                  {!startPickerVisible && (
                    <span className="text-zinc-200 font-medium">
                      Immediately
                    </span>
                  )}
                </div>

                {!startPickerVisible ? (
                  <button
                    type="button"
                    onClick={() => {
                      setShowStartPicker(true);
                      if (!draft.startAtLocal) {
                        onChangeDraft({
                          startAtLocal: defaultNextHourLocalInput(),
                        });
                      }
                    }}
                    className="self-start sm:self-auto h-8 px-2.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-xs text-zinc-300 transition"
                  >
                    Set start time…
                  </button>
                ) : (
                  <div className="flex items-center gap-1.5 w-full sm:w-auto">
                    <input
                      id="automation-schedule-start-at"
                      type="datetime-local"
                      value={draft.startAtLocal}
                      onChange={(e) =>
                        onChangeDraft({ startAtLocal: e.target.value })
                      }
                      className="flex-1 sm:flex-none h-8 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 text-xs font-mono text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                    />
                    <button
                      type="button"
                      onClick={() => {
                        setShowStartPicker(false);
                        onChangeDraft({ startAtLocal: "" });
                      }}
                      className="h-8 px-2.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-xs text-zinc-300 transition shrink-0"
                    >
                      Clear
                    </button>
                  </div>
                )}
              </div>

              {draft.scheduleKind !== "cron" ? (
                <div className="space-y-4">
                  <SegmentedControl<SimpleScheduleKind>
                    ariaLabel="Schedule cadence"
                    size="sm"
                    fullWidth
                    value={draft.scheduleKind}
                    onChange={(kind) => {
                      setLastSimpleKind(kind);
                      onChangeDraft({ scheduleKind: kind });
                    }}
                    options={[
                      { value: "interval", label: "Hourly" },
                      { value: "daily", label: "Daily" },
                      { value: "weekly", label: "Weekly" },
                      { value: "monthly", label: "Monthly" },
                    ]}
                  />

                  {draft.scheduleKind === "interval" && (
                    <div className="flex flex-wrap items-center gap-2 text-xs">
                      <label
                        htmlFor="automation-hourly-step"
                        className="text-zinc-400"
                      >
                        Run every
                      </label>
                      <select
                        id="automation-hourly-step"
                        value={draft.everyMinutes}
                        onChange={(e) =>
                          onChangeDraft({
                            everyMinutes: Math.max(
                              1,
                              Number(e.target.value) || 60,
                            ),
                          })
                        }
                        className="h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 text-xs font-mono text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                      >
                        {HOURLY_STEP_OPTIONS.map((opt) => (
                          <option key={opt.minutes} value={opt.minutes}>
                            {opt.label}
                          </option>
                        ))}
                        {hasCustomHourlyStep && (
                          <option value={draft.everyMinutes}>
                            {formatMinutesLabel(draft.everyMinutes)} (custom)
                          </option>
                        )}
                      </select>
                    </div>
                  )}

                  {draft.scheduleKind === "daily" && (
                    <div className="flex flex-wrap items-center gap-2 text-xs">
                      <label
                        htmlFor="automation-local-time"
                        className="text-zinc-400"
                      >
                        Run every day at
                      </label>
                      <input
                        id="automation-local-time"
                        type="time"
                        value={formatTimeHm(draft.hour, draft.minute)}
                        onChange={(e) => handleTimeChange(e.target.value)}
                        className="h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 text-xs font-mono tabular-nums text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                      />
                      <span className="text-zinc-400">local time</span>
                    </div>
                  )}

                  {draft.scheduleKind === "weekly" && (
                    <div className="space-y-3 text-xs">
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-zinc-400">Repeat on</span>
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            onClick={() =>
                              onChangeDraft({ weekdays: [1, 2, 3, 4, 5] })
                            }
                            className="px-2 py-1 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-[0.6875rem] text-zinc-300 transition"
                          >
                            Weekdays
                          </button>
                          <button
                            type="button"
                            onClick={() => onChangeDraft({ weekdays: [0, 6] })}
                            className="px-2 py-1 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-[0.6875rem] text-zinc-300 transition"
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
                              className={`h-10 sm:h-9 rounded-full text-xs font-medium border transition ${
                                active
                                  ? "bg-violet-500/20 border-violet-400/40 text-violet-200 font-semibold"
                                  : "bg-zinc-950/70 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                              }`}
                            >
                              <span className="sm:hidden">{label[0]}</span>
                              <span className="hidden sm:inline">{label}</span>
                            </button>
                          );
                        })}
                      </div>

                      <div className="flex flex-wrap items-center gap-2">
                        <label
                          htmlFor="automation-local-time"
                          className="text-zinc-400"
                        >
                          at
                        </label>
                        <input
                          id="automation-local-time"
                          type="time"
                          value={formatTimeHm(draft.hour, draft.minute)}
                          onChange={(e) => handleTimeChange(e.target.value)}
                          className="h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 text-xs font-mono tabular-nums text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                        />
                        <span className="text-zinc-400">local time</span>
                      </div>
                    </div>
                  )}

                  {draft.scheduleKind === "monthly" && (
                    <div className="flex flex-wrap items-center gap-2 text-xs">
                      <label
                        htmlFor="automation-month-day"
                        className="text-zinc-400"
                      >
                        On the
                      </label>
                      <select
                        id="automation-month-day"
                        value={draft.dayOfMonth}
                        onChange={(e) =>
                          onChangeDraft({
                            dayOfMonth: Math.max(
                              0,
                              Math.min(31, Number(e.target.value) || 0),
                            ),
                          })
                        }
                        className="h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 text-xs font-mono text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                      >
                        {Array.from({ length: 31 }, (_, i) => i + 1).map(
                          (day) => (
                            <option key={day} value={day}>
                              {formatOrdinal(day)}
                            </option>
                          ),
                        )}
                        <option value={0}>Last day</option>
                      </select>
                      <span className="text-zinc-400">of each month at</span>
                      <input
                        id="automation-local-time"
                        type="time"
                        value={formatTimeHm(draft.hour, draft.minute)}
                        onChange={(e) => handleTimeChange(e.target.value)}
                        className="h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 text-xs font-mono tabular-nums text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                      />
                    </div>
                  )}

                  <div className="pt-0.5">
                    <button
                      type="button"
                      onClick={() => onChangeDraft({ scheduleKind: "cron" })}
                      className="text-xs text-zinc-400 hover:text-zinc-200 underline underline-offset-4 transition"
                    >
                      Use custom cron expression…
                    </button>
                  </div>
                </div>
              ) : (
                <div className="space-y-3 text-xs">
                  <div className="flex items-center justify-between gap-2">
                    <label
                      htmlFor="automation-cron-expression"
                      className="font-medium text-zinc-200"
                    >
                      Custom cron (5 fields, local time)
                    </label>
                    <button
                      type="button"
                      onClick={() =>
                        onChangeDraft({ scheduleKind: lastSimpleKind })
                      }
                      className="text-zinc-400 hover:text-zinc-200 underline underline-offset-4 transition"
                    >
                      Back to simple
                    </button>
                  </div>
                  <input
                    id="automation-cron-expression"
                    type="text"
                    aria-describedby="automation-cron-help"
                    value={draft.cronExpression}
                    onChange={(e) =>
                      onChangeDraft({ cronExpression: e.target.value })
                    }
                    placeholder="0 9 * * 1-5"
                    className="w-full h-9 rounded-xl border border-zinc-700 bg-zinc-950 px-3 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                  />
                  <p
                    id="automation-cron-help"
                    className="text-[0.6875rem] text-zinc-500"
                  >
                    Format:{" "}
                    <code className="font-mono text-zinc-400">
                      min hour day-of-month month day-of-week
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
