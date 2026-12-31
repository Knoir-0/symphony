import { useState } from "react";
import { ChevronDown, ChevronRight, Square } from "lucide-react";
import type { SubagentRun, SubagentStatus } from "../../types";

interface SubagentActivityCardProps {
  subagents: SubagentRun[];
  onCancel?: (subagentId: string) => void | Promise<void>;
}

function formatDuration(ms: number): string {
  if (ms < 1000) return `${ms}ms`;
  return `${(ms / 1000).toFixed(ms >= 10_000 ? 0 : 1)}s`;
}

function statusDotClass(status: SubagentStatus): string {
  switch (status) {
    case "running":
      return "bg-violet-400 animate-pulse";
    case "paused_approval":
      return "bg-amber-400 animate-pulse";
    case "succeeded":
      return "bg-emerald-400";
    case "failed":
    case "cancelled":
      return "bg-rose-400";
  }
}

export function SubagentActivityCard({
  subagents,
  onCancel,
}: SubagentActivityCardProps) {
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({});
  const [cancellingIds, setCancellingIds] = useState<Record<string, boolean>>(
    {},
  );

  if (subagents.length === 0) return null;

  const activeCount = subagents.filter((s) => s.status === "running").length;
  const pausedCount = subagents.filter(
    (s) => s.status === "paused_approval",
  ).length;
  const succeededCount = subagents.filter(
    (s) => s.status === "succeeded",
  ).length;
  const failedCount = subagents.filter(
    (s) => s.status === "failed" || s.status === "cancelled",
  ).length;

  const lanCount = subagents.filter(
    (s) =>
      (s.status === "running" || s.status === "paused_approval") &&
      s.route_label.includes("LAN"),
  ).length;
  const cloudCount = subagents.filter(
    (s) =>
      (s.status === "running" || s.status === "paused_approval") &&
      s.route_label.includes("Cloud"),
  ).length;
  const localCount = activeCount + pausedCount - lanCount - cloudCount;
  const maxDurationMs = subagents.reduce(
    (max, s) => Math.max(max, s.duration_ms),
    0,
  );

  const summaryParts: string[] = [];
  if (activeCount > 0 || pausedCount > 0) {
    if (activeCount > 0) summaryParts.push(`${activeCount} active`);
    if (pausedCount > 0)
      summaryParts.push(`${pausedCount} paused for approval`);
    if (lanCount > 0) summaryParts.push(`${lanCount} LAN peer`);
    if (cloudCount > 0) summaryParts.push(`${cloudCount} cloud`);
    if (localCount > 0 && (lanCount > 0 || cloudCount > 0))
      summaryParts.push(`${localCount} local`);
  } else {
    if (succeededCount > 0) summaryParts.push(`${succeededCount} succeeded`);
    if (failedCount > 0) summaryParts.push(`${failedCount} stopped`);
    if (maxDurationMs > 0)
      summaryParts.push(`${formatDuration(maxDurationMs)} total`);
  }

  const groupDot =
    pausedCount > 0
      ? "bg-amber-400 animate-pulse"
      : activeCount > 0
        ? "bg-violet-400 animate-pulse"
        : failedCount > 0 && succeededCount === 0
          ? "bg-rose-400"
          : "bg-emerald-400";

  const toggleRow = (id: string) => {
    setExpandedIds((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const handleCancel = async (id: string) => {
    if (!onCancel || cancellingIds[id]) return;
    setCancellingIds((prev) => ({ ...prev, [id]: true }));
    try {
      await onCancel(id);
    } finally {
      setCancellingIds((prev) => {
        const next = { ...prev };
        delete next[id];
        return next;
      });
    }
  };

  return (
    <div className="rounded-xl border border-zinc-800 bg-zinc-900/55 overflow-hidden">
      <div className="px-3.5 py-2.5 border-b border-zinc-800/80 flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2 min-w-0">
          <span
            className={`h-2 w-2 rounded-full shrink-0 ${groupDot}`}
            aria-hidden="true"
          />
          <span className="text-xs font-semibold text-zinc-100">Subagents</span>
          <span className="text-[0.6875rem] font-mono text-zinc-400 truncate">
            {summaryParts.join(" · ")}
          </span>
        </div>
        <span className="hidden sm:inline text-[0.6875rem] font-mono text-zinc-500 shrink-0">
          Click a row to inspect trace
        </span>
      </div>

      <div className="divide-y divide-zinc-800/80">
        {subagents.map((sa) => {
          const expanded = Boolean(expandedIds[sa.id]);
          const isActive =
            sa.status === "running" || sa.status === "paused_approval";
          const turnsText =
            sa.turns_used > 0
              ? isActive
                ? `T${sa.turns_used}`
                : `${sa.turns_used} ${sa.turns_used === 1 ? "turn" : "turns"}`
              : null;

          return (
            <div key={sa.id} className="p-3.5 space-y-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <button
                  type="button"
                  onClick={() => toggleRow(sa.id)}
                  aria-expanded={expanded}
                  className="flex items-center gap-2 min-w-0 flex-1 text-left rounded-lg py-0.5 hover:text-zinc-50 transition"
                >
                  {expanded ? (
                    <ChevronDown
                      className="h-3.5 w-3.5 text-zinc-400 shrink-0"
                      aria-hidden="true"
                    />
                  ) : (
                    <ChevronRight
                      className="h-3.5 w-3.5 text-zinc-400 shrink-0"
                      aria-hidden="true"
                    />
                  )}
                  <span
                    className={`h-2 w-2 rounded-full shrink-0 ${statusDotClass(sa.status)}`}
                    aria-hidden="true"
                  />
                  <span className="text-xs font-mono font-semibold text-zinc-100 truncate">
                    {sa.role}
                  </span>
                  <span
                    className={`px-1.5 py-0.5 rounded-md border font-mono text-[0.625rem] shrink-0 ${
                      sa.mode === "write"
                        ? "border-amber-400/35 bg-amber-500/15 text-amber-200"
                        : "border-emerald-400/35 bg-emerald-500/15 text-emerald-200"
                    }`}
                  >
                    {sa.mode === "write" ? "write" : "read-only"}
                  </span>
                  <span className="px-1.5 py-0.5 rounded-md border border-zinc-800 bg-zinc-950 font-mono text-[0.625rem] text-zinc-400 truncate">
                    {sa.route_label}
                  </span>
                </button>

                <div className="flex items-center gap-2 shrink-0">
                  {sa.status === "cancelled" ? (
                    <span className="text-[0.6875rem] font-mono text-rose-300">
                      cancelled
                    </span>
                  ) : (
                    <span className="text-[0.6875rem] font-mono tabular-nums text-zinc-400">
                      {turnsText ? `${turnsText} · ` : ""}
                      {formatDuration(sa.duration_ms)}
                    </span>
                  )}
                  {isActive && onCancel && (
                    <button
                      type="button"
                      disabled={Boolean(cancellingIds[sa.id])}
                      onClick={() => void handleCancel(sa.id)}
                      aria-label={`Cancel subagent ${sa.role}`}
                      title={`Cancel ${sa.role}`}
                      className="touch-target inline-flex items-center gap-1 px-2.5 py-1 rounded-full border border-rose-500/30 bg-rose-500/15 hover:bg-rose-500/25 text-rose-200 text-[0.6875rem] font-medium transition disabled:opacity-50"
                    >
                      <Square className="h-2.5 w-2.5" aria-hidden="true" />
                      <span>Cancel</span>
                    </button>
                  )}
                </div>
              </div>

              {expanded && (
                <div className="rounded-xl border border-zinc-800/80 bg-zinc-950/65 p-3 space-y-2.5 text-xs">
                  <p className="text-zinc-400 leading-relaxed">{sa.task}</p>

                  {sa.trace.length > 0 && (
                    <div className="space-y-1.5">
                      <div className="text-[0.625rem] font-mono uppercase tracking-wider text-zinc-500">
                        Tool Trace
                      </div>
                      {sa.trace.map((step, idx) => (
                        <div
                          key={`${sa.id}-step-${idx}`}
                          className="flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-lg border border-zinc-800/80 bg-zinc-900/60"
                        >
                          <div className="flex items-center gap-2 min-w-0">
                            <span
                              className={`h-1.5 w-1.5 rounded-full shrink-0 ${
                                step.status === "ok"
                                  ? "bg-emerald-400"
                                  : step.status === "paused"
                                    ? "bg-amber-400 animate-pulse"
                                    : step.status === "error"
                                      ? "bg-rose-400"
                                      : "bg-violet-400 animate-pulse"
                              }`}
                              aria-hidden="true"
                            />
                            <span className="font-mono font-medium text-zinc-200 shrink-0">
                              {step.tool_name}
                            </span>
                            {step.args_summary && (
                              <span className="font-mono text-[0.6875rem] text-zinc-400 truncate">
                                {step.args_summary}
                              </span>
                            )}
                          </div>
                          <span className="font-mono text-[0.6875rem] tabular-nums text-zinc-500 shrink-0">
                            {step.status === "paused"
                              ? "waiting"
                              : step.duration_ms != null
                                ? formatDuration(step.duration_ms)
                                : "…"}
                          </span>
                        </div>
                      ))}
                    </div>
                  )}

                  {sa.modified_files.length > 0 && (
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-[0.625rem] font-mono uppercase tracking-wider text-zinc-500">
                        Modified:
                      </span>
                      {sa.modified_files.map((file) => (
                        <span
                          key={file}
                          className="px-1.5 py-0.5 rounded-md border border-zinc-800 bg-zinc-900 font-mono text-[0.6875rem] text-zinc-300"
                        >
                          {file}
                        </span>
                      ))}
                    </div>
                  )}

                  {sa.summary_output && (
                    <div
                      className={`rounded-lg border p-2.5 leading-relaxed whitespace-pre-wrap break-words ${
                        sa.status === "succeeded"
                          ? "border-emerald-400/35 bg-emerald-500/10 text-zinc-100"
                          : "border-rose-500/30 bg-rose-500/10 text-rose-200"
                      }`}
                    >
                      <span
                        className={`font-mono font-semibold mr-1.5 ${
                          sa.status === "succeeded"
                            ? "text-emerald-300"
                            : "text-rose-300"
                        }`}
                      >
                        Result:
                      </span>
                      {sa.summary_output}
                    </div>
                  )}
                </div>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
