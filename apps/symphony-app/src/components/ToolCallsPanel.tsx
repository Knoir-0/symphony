import { useState } from "react";
import {
  AlertCircle,
  ArrowRightLeft,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Layers,
  Loader2,
  Sparkles,
  XCircle,
} from "lucide-react";
import type {
  LiveSubagentState,
  LiveToolCallItem,
  SessionContextSnapshot,
  ToolInvocationRecord,
} from "../types";
import type { ActivityStepItem } from "../orchestrateTimeline";

export function toLiveToolCallItem(rec: ToolInvocationRecord): LiveToolCallItem {
  return {
    id: rec.id,
    tool_name: rec.tool_name,
    arguments_json: rec.arguments_json,
    output_preview: rec.output_preview,
    status: rec.success ? "succeeded" : "failed",
    duration_ms: rec.duration_ms,
  };
}

function formatDuration(ms: number): string {
  if (ms < 1000) return `${ms}ms`;
  return `${(ms / 1000).toFixed(ms >= 10_000 ? 0 : 1)}s`;
}

function formatCompactTokens(tokens: number): string {
  if (tokens >= 10_000) return `${(tokens / 1000).toFixed(1)}k`;
  if (tokens >= 1_000) return `${(tokens / 1000).toFixed(1)}k`;
  return `${tokens}`;
}

interface CompactionStartMeta {
  trigger?: string;
  before_tokens?: number;
  context_length?: number;
  usage_pct?: number;
}

interface CompactionReportPayload {
  trigger: string;
  before_tokens: number;
  after_tokens: number;
  context_length?: number;
  turns_trimmed: number;
  modified_files?: string[];
  snapshots?: string[];
  handoff_summary: string;
}

function parseCompactionStartMeta(argsJson: string): CompactionStartMeta | null {
  const parsed = parseArguments(argsJson);
  if (!parsed) return null;
  return {
    trigger: typeof parsed.trigger === "string" ? parsed.trigger : undefined,
    before_tokens:
      typeof parsed.before_tokens === "number" ? parsed.before_tokens : undefined,
    context_length:
      typeof parsed.context_length === "number" ? parsed.context_length : undefined,
    usage_pct: typeof parsed.usage_pct === "number" ? parsed.usage_pct : undefined,
  };
}

function parseCompactionReport(outputPreview?: string): CompactionReportPayload | null {
  if (!outputPreview) return null;
  try {
    const parsed = JSON.parse(outputPreview);
    if (
      parsed &&
      typeof parsed === "object" &&
      typeof parsed.before_tokens === "number" &&
      typeof parsed.after_tokens === "number" &&
      typeof parsed.handoff_summary === "string"
    ) {
      return parsed as CompactionReportPayload;
    }
  } catch {
    return null;
  }
  return null;
}

function compactionTriggerLabel(trigger?: string, usagePct?: number): string {
  if (trigger === "auto") {
    return usagePct != null ? `auto · ${usagePct}%` : "auto";
  }
  if (trigger === "overflow") return "overflow";
  return "agent";
}

function CompactionDetails({ item }: { item: LiveToolCallItem }) {
  const report = parseCompactionReport(item.output_preview);
  if (!report) {
    return <ToolCallDetails item={item} />;
  }

  const triggerText =
    report.trigger === "auto"
      ? "Auto (threshold)"
      : report.trigger === "overflow"
        ? "Auto (overflow recovery)"
        : "Agent";
  const beforePct =
    report.context_length && report.context_length > 0
      ? Math.min(100, Math.round((report.before_tokens * 100) / report.context_length))
      : null;
  const afterPct =
    report.context_length && report.context_length > 0
      ? Math.min(100, Math.round((report.after_tokens * 100) / report.context_length))
      : null;
  const modifiedFiles = report.modified_files ?? [];
  const snapshots = report.snapshots ?? [];

  return (
    <div className="space-y-2.5 text-xs">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[0.6875rem] font-mono text-zinc-400">
        <span>
          Trigger: <strong className="text-zinc-200 font-medium">{triggerText}</strong>
        </span>
        {beforePct != null && afterPct != null && report.context_length && (
          <span>
            Window:{" "}
            <strong className="text-zinc-200 font-medium">
              {beforePct}% → {afterPct}%
            </strong>{" "}
            ({formatCompactTokens(report.context_length)})
          </span>
        )}
        <span>
          Turns trimmed:{" "}
          <strong className="text-zinc-200 font-medium">{report.turns_trimmed}</strong>
        </span>
      </div>

      {(modifiedFiles.length > 0 || snapshots.length > 0) && (
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="text-[0.625rem] uppercase tracking-wider text-zinc-500 mr-1">
            Preserved:
          </span>
          {modifiedFiles.map((file) => (
            <span
              key={file}
              className="px-1.5 py-0.5 rounded-md border border-zinc-700/70 bg-zinc-800/80 font-mono text-[0.6875rem] text-zinc-300"
            >
              {file}
            </span>
          ))}
          {snapshots.map((snap) => (
            <span
              key={snap}
              className="px-1.5 py-0.5 rounded-md border border-violet-400/35 bg-violet-500/15 font-mono text-[0.6875rem] text-violet-200"
            >
              snapshot: {snap}
            </span>
          ))}
        </div>
      )}

      <div className="rounded-lg border border-zinc-800/80 bg-zinc-900/60 p-2.5 space-y-1">
        <div className="text-[0.625rem] uppercase tracking-wider font-medium text-zinc-400">
          Handoff Summary
        </div>
        <div className="whitespace-pre-wrap leading-relaxed text-xs text-zinc-300">
          {report.handoff_summary}
        </div>
      </div>
    </div>
  );
}

function parseArguments(argsJson: string): Record<string, unknown> | null {
  if (!argsJson || argsJson === "{}") return null;
  try {
    const parsed = JSON.parse(argsJson);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return null;
    }
    return parsed as Record<string, unknown>;
  } catch {
    return null;
  }
}

function extractToolAction(
  parsed: Record<string, unknown> | null,
): string | null {
  if (!parsed) return null;
  const raw = parsed.action;
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 24 || /\s/.test(trimmed)) return null;
  return trimmed;
}

function actionBadgeTone(action: string): string {
  const normalized = action.toLowerCase();
  if (
    normalized === "delete" ||
    normalized === "remove" ||
    normalized === "rm"
  ) {
    return "bg-rose-500/15 border-rose-400/35 text-rose-300";
  }
  if (
    normalized === "edit" ||
    normalized === "write" ||
    normalized === "move" ||
    normalized === "save" ||
    normalized === "append" ||
    normalized === "create" ||
    normalized === "update" ||
    normalized === "rename" ||
    normalized === "patch"
  ) {
    return "bg-amber-500/15 border-amber-400/35 text-amber-300";
  }
  return "bg-zinc-800/80 border-zinc-700/70 text-zinc-300";
}

function summarizeArguments(
  parsed: Record<string, unknown> | null,
  action: string | null,
): string | null {
  if (!parsed) return null;

  if (
    action === "move" &&
    typeof parsed.path === "string" &&
    parsed.path.trim() &&
    typeof parsed.dest_path === "string" &&
    parsed.dest_path.trim()
  ) {
    return `${parsed.path.trim()} → ${parsed.dest_path.trim()}`;
  }

  if (
    action === "grep" &&
    typeof parsed.query === "string" &&
    parsed.query.trim()
  ) {
    const q = parsed.query.trim();
    const p = typeof parsed.path === "string" ? parsed.path.trim() : "";
    return p && p !== "." ? `${q} (${p})` : q;
  }

  if (Array.isArray(parsed.argv)) {
    const joined = parsed.argv
      .filter((v): v is string => typeof v === "string" && v.trim().length > 0)
      .join(" ");
    if (joined) {
      const cwd =
        typeof parsed.cwd === "string" ? parsed.cwd.trim() : "";
      return cwd && cwd !== "." ? `${joined} (${cwd})` : joined;
    }
  }

  const preferredKeys = [
    "path",
    "file_path",
    "file",
    "command",
    "query",
    "pattern",
    "glob",
    "url",
    "rev",
    "base_ref",
    "name",
    "skill_name",
    "key",
    "tag",
    "scope",
  ];
  for (const k of preferredKeys) {
    const v = parsed[k];
    if (typeof v === "string" && v.trim()) {
      return v.trim();
    }
  }
  for (const [k, v] of Object.entries(parsed)) {
    if (k === "action") continue;
    if (typeof v === "string" && v.trim()) {
      return v.trim();
    }
  }
  return null;
}

function formatArgsPretty(argsJson: string): string {
  try {
    return JSON.stringify(JSON.parse(argsJson), null, 2);
  } catch {
    return argsJson;
  }
}

function summarizeThought(text: string, liveTail = false): string {
  if (liveTail) {
    const lines = text
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0);
    const last = lines[lines.length - 1] ?? "";
    return last.length > 140 ? `${last.slice(0, 140)}…` : last;
  }
  const collapsed = text.replace(/\s+/g, " ").trim();
  if (!collapsed) return "";
  return collapsed.length > 140 ? `${collapsed.slice(0, 140)}…` : collapsed;
}

function summarizeSessionContext(snapshot: SessionContextSnapshot): string {
  const parts: string[] = [];
  parts.push(
    `${snapshot.tools.length} tool${snapshot.tools.length === 1 ? "" : "s"}`,
  );
  const autoCount = snapshot.skills.filter((s) => s.auto_loaded).length;
  if (snapshot.skills.length > 0) {
    const skillLabel = `${snapshot.skills.length} skill${snapshot.skills.length === 1 ? "" : "s"}`;
    parts.push(autoCount > 0 ? `${skillLabel} (${autoCount} auto)` : skillLabel);
  }
  return parts.join(" · ");
}

function sessionContextModeLabel(mode: string): string {
  if (mode === "plan") return "Plan mode";
  if (mode === "agent") return "Agent mode";
  return mode;
}

function SessionContextDetails({
  snapshot,
}: {
  snapshot: SessionContextSnapshot;
}) {
  const sortedSkills = [...snapshot.skills].sort((a, b) => {
    if (a.auto_loaded !== b.auto_loaded) return a.auto_loaded ? -1 : 1;
    return a.name.localeCompare(b.name);
  });
  const autoCount = sortedSkills.filter((s) => s.auto_loaded).length;
  const hasOnDemandSkills = sortedSkills.length > autoCount;

  return (
    <div className="space-y-2.5 text-xs">
      <div>
        <div className="flex items-center justify-between gap-2 mb-1.5">
          <span className="text-[0.625rem] uppercase tracking-wider font-medium text-zinc-400">
            Tools ({snapshot.tools.length})
          </span>
          <span className="font-mono text-[0.6875rem] text-zinc-500">
            {sessionContextModeLabel(snapshot.mode)}
          </span>
        </div>
        {snapshot.tools.length > 0 ? (
          <div className="flex flex-wrap gap-1.5">
            {snapshot.tools.map((tool) => {
              const toneClass =
                tool.category === "mcp"
                  ? "bg-violet-500/15 border-violet-400/35 text-violet-200"
                  : !tool.read_only
                    ? "bg-amber-500/15 border-amber-400/35 text-amber-200"
                    : "bg-zinc-800/80 border-zinc-700/70 text-zinc-300";
              return (
                <span
                  key={tool.name}
                  className={`inline-flex items-center px-1.5 py-0.5 rounded-md border font-mono text-[0.6875rem] ${toneClass}`}
                  title={`${tool.name} (${tool.category}${tool.read_only ? ", read-only" : ""})`}
                >
                  {tool.name}
                </span>
              );
            })}
          </div>
        ) : (
          <div className="text-[0.6875rem] text-zinc-500">No tools loaded</div>
        )}
      </div>

      <div>
        <div className="flex items-center justify-between gap-2 mb-1.5">
          <span className="text-[0.625rem] uppercase tracking-wider font-medium text-zinc-400">
            Skills ({sortedSkills.length}
            {autoCount > 0 ? ` · ${autoCount} auto-loaded` : ""})
          </span>
          {hasOnDemandSkills && (
            <span className="text-[0.6875rem] text-zinc-500">
              {autoCount > 0 ? "others via " : "on demand via "}
              <code className="font-mono text-zinc-400">load_skill</code>
            </span>
          )}
        </div>
        {sortedSkills.length > 0 ? (
          <div className="flex flex-wrap gap-1.5">
            {sortedSkills.map((skill) => (
              <span
                key={skill.name}
                className={`inline-flex items-center gap-1.5 px-2 py-0.5 rounded-md border text-[0.6875rem] ${
                  skill.auto_loaded
                    ? "bg-violet-500/15 border-violet-400/35 text-violet-200"
                    : "bg-zinc-800/80 border-zinc-700/70 text-zinc-300"
                }`}
              >
                {skill.auto_loaded && (
                  <Sparkles
                    className="h-3 w-3 text-violet-400 shrink-0"
                    aria-hidden="true"
                  />
                )}
                <span className="font-mono">{skill.name}</span>
                <span className="text-[0.625rem] text-zinc-400">
                  {skill.auto_loaded ? `auto · ${skill.scope}` : skill.scope}
                </span>
              </span>
            ))}
          </div>
        ) : (
          <div className="text-[0.6875rem] text-zinc-500">No skills enabled</div>
        )}
      </div>
    </div>
  );
}

function ToolCallDetails({ item }: { item: LiveToolCallItem }) {
  return (
    <div className="space-y-1.5">
      {item.arguments_json && item.arguments_json !== "{}" && (
        <div>
          <div className="text-[0.625rem] uppercase tracking-wider text-zinc-500 mb-0.5">
            Arguments
          </div>
          <pre className="rounded-lg border border-zinc-800/80 bg-zinc-900/60 p-2 text-[0.6875rem] font-mono text-zinc-300 overflow-x-auto max-h-32 whitespace-pre-wrap break-words">
            {formatArgsPretty(item.arguments_json)}
          </pre>
        </div>
      )}
      {item.output_preview && (
        <div>
          <div className="text-[0.625rem] uppercase tracking-wider text-zinc-500 mb-0.5">
            Output
          </div>
          <pre className="rounded-lg border border-zinc-800/80 bg-zinc-900/60 p-2 text-[0.6875rem] font-mono text-zinc-300 overflow-x-auto max-h-40 whitespace-pre-wrap break-words">
            {item.output_preview}
          </pre>
        </div>
      )}
    </div>
  );
}

/**
 * Resolves the list of subagent states for a `delegate_subtasks` tool call by combining
 * live `subagent_progress` events with fallback parsing of `arguments_json` and `output_preview`
 * (so both live in-flight batches and historical persisted batches render identically).
 */
function resolveSubagentsForItem(item: LiveToolCallItem): LiveSubagentState[] {
  const byIndex = new Map<number, LiveSubagentState>();

  // 1. Seed planned subagents from arguments_json.subtasks
  if (item.arguments_json && item.arguments_json !== "{}") {
    try {
      const parsed = JSON.parse(item.arguments_json) as {
        allow_writes?: boolean;
        subtasks?: Array<{ title?: string; allow_writes?: boolean }>;
      };
      if (Array.isArray(parsed?.subtasks)) {
        parsed.subtasks.forEach((s, idx) => {
          const allowWrites = Boolean(s.allow_writes ?? parsed.allow_writes);
          byIndex.set(idx, {
            index: idx,
            title: s.title?.trim() || `Subtask ${idx + 1}`,
            allow_writes: allowWrites,
            status:
              item.status === "running"
                ? "queued"
                : item.status === "failed"
                  ? "failed"
                  : "completed",
            worker_display_name: null,
            model_id: null,
            tok_per_sec: null,
            duration_ms: null,
            current_tool: null,
            handoff_note: null,
            tools: [],
            output_preview: "",
          });
        });
      }
    } catch {
      // Ignore malformed arguments JSON
    }
  }

  // 2. Overlay parsed output_preview sections (for historical persisted records)
  if (item.output_preview && item.output_preview.includes("### Subagent ")) {
    const sections = item.output_preview.split(/(?=^### Subagent \d+:)/m);
    for (const sec of sections) {
      const m = sec.match(
        /^### Subagent (\d+):\s*(.+?)\s*\(([\w-]+)\s+on\s+(.+?)\s*·\s*([^,]+),\s*([\d.]+)\s*tok\/s\)\r?\n?([\s\S]*)$/,
      );
      if (!m) continue;
      const idx = Math.max(0, Number(m[1]) - 1);
      const title = m[2].trim();
      const modeTag = m[3].toLowerCase();
      const allowWrites = modeTag === "write" || modeTag === "coder";
      const worker = m[4].trim();
      const model = m[5].trim();
      const tps = Number(m[6]);
      const body = m[7].trim();
      const existing = byIndex.get(idx);
      const isUnavailable = worker === "unavailable";
      byIndex.set(idx, {
        index: idx,
        title: title || existing?.title || `Subtask ${idx + 1}`,
        allow_writes: existing?.allow_writes ?? allowWrites,
        status: isUnavailable ? "failed" : "completed",
        worker_display_name: isUnavailable ? null : worker,
        model_id: isUnavailable ? null : model,
        tok_per_sec: Number.isFinite(tps) && !isUnavailable ? tps : null,
        duration_ms: existing?.duration_ms ?? null,
        current_tool: null,
        handoff_note: existing?.handoff_note ?? null,
        tools: existing?.tools ?? [],
        output_preview: body,
      });
    }
  }

  // 3. Overlay live incremental subagent_progress updates (highest fidelity)
  if (item.subagents && item.subagents.length > 0) {
    for (const live of item.subagents) {
      const prev = byIndex.get(live.index);
      byIndex.set(live.index, {
        ...prev,
        ...live,
        output_preview: live.output_preview || prev?.output_preview || "",
      });
    }
  }

  return Array.from(byIndex.values()).sort((a, b) => a.index - b.index);
}

type SubagentFilter = "all" | "active" | "done" | "yielded";

function SubagentBatchFeed({
  item,
  embedded = false,
}: {
  item: LiveToolCallItem;
  embedded?: boolean;
}) {
  const [filter, setFilter] = useState<SubagentFilter>("all");
  const [expandedIndices, setExpandedIndices] = useState<Record<number, boolean>>({});
  const subagents = resolveSubagentsForItem(item);

  if (subagents.length === 0) return null;

  const total = subagents.length;
  const doneCount = subagents.filter((s) => s.status === "completed").length;
  const failedCount = subagents.filter((s) => s.status === "failed").length;
  const activeCount = subagents.filter(
    (s) => s.status === "running" || s.status === "queued" || s.status === "yielded",
  ).length;
  const yieldedCount = subagents.filter((s) => !!s.handoff_note || s.status === "yielded").length;
  const finishedCount = doneCount + failedCount;
  const pct = total > 0 ? Math.round((finishedCount / total) * 100) : 0;
  const isRunning = item.status === "running" && finishedCount < total;

  // Deduplicate active/completed devices with best reported tok/s
  const deviceChips = new Map<string, number | null>();
  for (const s of subagents) {
    if (!s.worker_display_name) continue;
    const prev = deviceChips.get(s.worker_display_name);
    if (prev == null || (s.tok_per_sec != null && s.tok_per_sec > prev)) {
      deviceChips.set(s.worker_display_name, s.tok_per_sec);
    }
  }

  const liveToolSubagent = [...subagents]
    .reverse()
    .find((s) => s.current_tool && (s.status === "running" || s.status === "yielded"));
  const liveYieldSubagent = [...subagents]
    .reverse()
    .find((s) => s.status === "yielded" && s.handoff_note);

  const filtered = subagents.filter((s) => {
    if (filter === "active") {
      return s.status === "running" || s.status === "queued" || s.status === "yielded";
    }
    if (filter === "done") return s.status === "completed" || s.status === "failed";
    if (filter === "yielded") return !!s.handoff_note || s.status === "yielded";
    return true;
  });

  const toggleRow = (idx: number) => {
    setExpandedIndices((prev) => ({ ...prev, [idx]: !prev[idx] }));
  };

  return (
    <div
      className={
        embedded
          ? "bg-zinc-950/65 overflow-hidden text-xs"
          : "rounded-lg border border-zinc-800/80 bg-zinc-900/45 overflow-hidden text-xs"
      }
    >
      {/* Progress Strip */}
      <div className="p-2.5 space-y-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-1.5 min-w-0">
            {isRunning ? (
              <Loader2 className="h-3.5 w-3.5 text-violet-400 animate-spin shrink-0" aria-hidden="true" />
            ) : failedCount > 0 ? (
              <AlertCircle className="h-3.5 w-3.5 text-amber-400 shrink-0" aria-hidden="true" />
            ) : (
              <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" aria-hidden="true" />
            )}
            <span className="font-medium text-zinc-200 truncate">
              {doneCount} of {total} subagent{total === 1 ? "" : "s"} done
            </span>
            {failedCount > 0 && (
              <span className="px-1.5 py-0.5 rounded bg-rose-500/15 border border-rose-500/30 text-rose-300 text-[0.625rem] font-mono">
                {failedCount} failed
              </span>
            )}
          </div>
          {deviceChips.size > 0 && (
            <div className="flex flex-wrap items-center gap-1 font-mono text-[0.625rem]">
              {Array.from(deviceChips.entries()).map(([dev, tps]) => (
                <span
                  key={dev}
                  className="px-1.5 py-0.5 rounded bg-zinc-800/90 border border-zinc-700/70 text-zinc-300"
                >
                  {dev}
                  {tps != null && tps > 0 ? ` · ${tps.toFixed(0)} t/s` : ""}
                </span>
              ))}
            </div>
          )}
        </div>

        <div className="h-1.5 rounded-full bg-zinc-800 overflow-hidden">
          <div
            className={`h-full transition-all duration-300 ${
              isRunning
                ? "bg-violet-500"
                : failedCount > 0
                  ? "bg-amber-500"
                  : "bg-emerald-500"
            }`}
            style={{ width: `${Math.max(isRunning ? 8 : 0, pct)}%` }}
          />
        </div>

        <div className="flex items-center justify-between gap-2 text-[0.6875rem] font-mono text-zinc-400">
          <span className="truncate">
            {liveToolSubagent
              ? `Live: ${liveToolSubagent.worker_display_name ?? "Worker"} → ${liveToolSubagent.current_tool}`
              : liveYieldSubagent
                ? `Handoff: ${liveYieldSubagent.handoff_note}`
                : isRunning
                  ? `Running across ${Math.max(1, deviceChips.size)} device${deviceChips.size === 1 ? "" : "s"}…`
                  : "All subagents returned verified briefs."}
          </span>
          <span className="shrink-0 text-zinc-500">{pct}%</span>
        </div>
      </div>

      {/* Filter Bar */}
      <div className="px-2.5 py-1.5 border-t border-zinc-800/80 bg-zinc-950/35 flex items-center gap-1 overflow-x-auto whitespace-nowrap text-[0.6875rem]">
        {(
          [
            ["all", `All (${total})`],
            ["active", `Active (${activeCount})`],
            ["done", `Done (${finishedCount})`],
            ...(yieldedCount > 0 ? ([["yielded", `Yielded (${yieldedCount})`]] as const) : []),
          ] as Array<[SubagentFilter, string]>
        ).map(([key, label]) => (
          <button
            key={key}
            type="button"
            onClick={() => setFilter(key)}
            className={`px-2 py-0.5 rounded-full font-medium transition ${
              filter === key
                ? "bg-violet-500/20 text-violet-200 border border-violet-500/35"
                : "text-zinc-400 hover:bg-zinc-800/70 border border-transparent"
            }`}
          >
            {label}
          </button>
        ))}
      </div>

      {/* Filtered Subagent Rows */}
      <div className="divide-y divide-zinc-800/70">
        {filtered.map((s) => {
          const isOpen = !!expandedIndices[s.index];
          const hasDetails =
            !!s.output_preview || s.tools.length > 0 || !!s.handoff_note;
          return (
            <div key={s.index} className="px-2.5 py-1.5">
              <button
                type="button"
                disabled={!hasDetails}
                onClick={() => hasDetails && toggleRow(s.index)}
                className={`w-full text-left flex items-center justify-between gap-2 ${
                  hasDetails ? "cursor-pointer" : "cursor-default"
                }`}
              >
                <div className="flex items-center gap-2 min-w-0">
                  {s.status === "completed" ? (
                    <CheckCircle2 className="h-3 w-3 text-emerald-400 shrink-0" aria-hidden="true" />
                  ) : s.status === "failed" ? (
                    <XCircle className="h-3 w-3 text-rose-400 shrink-0" aria-hidden="true" />
                  ) : s.status === "running" || s.status === "yielded" ? (
                    <Loader2 className="h-3 w-3 text-violet-400 animate-spin shrink-0" aria-hidden="true" />
                  ) : (
                    <span className="inline-block h-2.5 w-2.5 rounded-full border border-zinc-600 shrink-0" />
                  )}
                  <span className="font-medium text-zinc-200 truncate">{s.title}</span>
                  {(s.handoff_note || s.status === "yielded") && (
                    <ArrowRightLeft className="h-3 w-3 text-amber-400 shrink-0" aria-hidden="true" />
                  )}
                </div>

                <div className="flex items-center gap-1.5 font-mono text-[0.6875rem] text-zinc-400 shrink-0">
                  <span className="truncate max-w-[110px]">
                    {s.worker_display_name ?? (s.status === "queued" ? "queued" : "")}
                  </span>
                  {s.duration_ms != null && s.duration_ms > 0 && (
                    <span className="text-zinc-500">{formatDuration(s.duration_ms)}</span>
                  )}
                  {hasDetails &&
                    (isOpen ? (
                      <ChevronDown className="h-3 w-3 text-zinc-500" aria-hidden="true" />
                    ) : (
                      <ChevronRight className="h-3 w-3 text-zinc-500" aria-hidden="true" />
                    ))}
                </div>
              </button>

              {s.current_tool && !isOpen && (
                <div className="mt-0.5 pl-5 font-mono text-[0.6875rem] text-zinc-400 truncate">
                  ↳ {s.current_tool}
                </div>
              )}

              {isOpen && hasDetails && (
                <div className="mt-1.5 pl-5 space-y-1.5 text-[0.6875rem]">
                  {s.handoff_note && (
                    <div className="font-mono text-amber-300/90">
                      Handoff: {s.handoff_note}
                    </div>
                  )}
                  {s.tools.length > 0 && (
                    <div className="rounded border border-zinc-800/80 bg-zinc-950/45 px-2 py-1 space-y-0.5 font-mono text-zinc-400">
                      {s.tools.map((t, tIdx) => (
                        <div key={tIdx} className="truncate">
                          • {t.tool_name} {t.detail}
                        </div>
                      ))}
                    </div>
                  )}
                  {s.output_preview && (
                    <pre className="rounded border border-zinc-800/80 bg-zinc-950/50 p-2 font-mono text-[0.6875rem] text-zinc-300 whitespace-pre-wrap break-words max-h-48 overflow-y-auto">
                      {s.output_preview}
                    </pre>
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

export interface ActivityPanelProps {
  items: ActivityStepItem[];
  isRunning?: boolean;
  defaultOpen?: boolean;
}

export function ActivityPanel({
  items,
  isRunning = false,
  defaultOpen = false,
}: ActivityPanelProps) {
  const [userOpen, setUserOpen] = useState<boolean | null>(null);
  const [expandedItemIds, setExpandedItemIds] = useState<
    Record<string, boolean>
  >({});

  if (items.length === 0) return null;

  const isSingle = items.length === 1;
  const single = isSingle ? items[0] : null;

  const thoughtSteps = items.filter(
    (s): s is Extract<ActivityStepItem, { kind: "thought" }> =>
      s.kind === "thought",
  );
  const toolSteps = items.filter(
    (s): s is Extract<ActivityStepItem, { kind: "tool" }> => s.kind === "tool",
  );
  const toolItems = toolSteps.map((s) => s.item);

  const skillCount = toolItems.filter((i) => i.is_skill).length;
  const nonSkillToolCount = toolItems.length - skillCount;
  const failedCount = toolItems.filter((i) => i.status === "failed").length;
  const totalDurationMs = toolItems.reduce(
    (sum, item) => sum + (item.duration_ms ?? 0),
    0,
  );

  const runningTool = [...toolItems]
    .reverse()
    .find((i) => i.status === "running");
  const runningDelegation = [...toolItems]
    .reverse()
    .find((i) => i.tool_name === "delegate_subtasks" && i.status === "running");
  const streamingThought = [...thoughtSteps]
    .reverse()
    .find((t) => t.isStreaming);

  const isActive =
    isRunning || Boolean(runningTool) || Boolean(streamingThought);

  // Single-item inspection metadata
  const singleDelegationSubs =
    single &&
    single.kind === "tool" &&
    single.item.tool_name === "delegate_subtasks"
      ? resolveSubagentsForItem(single.item)
      : [];
  const isSingleDelegation = singleDelegationSubs.length > 0;
  const isSingleDelegationRunning =
    isSingleDelegation &&
    single?.kind === "tool" &&
    single.item.status === "running";

  const singleToolParsedArgs =
    single && single.kind === "tool" && !isSingleDelegation
      ? parseArguments(single.item.arguments_json)
      : null;
  const singleToolAction = extractToolAction(singleToolParsedArgs);
  const singleToolArgSummary = summarizeArguments(
    singleToolParsedArgs,
    singleToolAction,
  );
  const singleToolHasDetails =
    single?.kind === "tool"
      ? isSingleDelegation ||
        (Boolean(single.item.arguments_json) &&
          single.item.arguments_json !== "{}") ||
        Boolean(single.item.output_preview)
      : false;

  const canToggle = isSingle
    ? single!.kind === "thought" ||
      single!.kind === "session_context" ||
      singleToolHasDetails
    : true;

  const isOpen = canToggle
    ? (userOpen ?? (isSingleDelegationRunning ? true : defaultOpen))
    : false;

  // Multi-item summary labels
  const totalSubagents = toolItems.reduce((sum, item) => {
    if (item.tool_name !== "delegate_subtasks") return sum;
    return sum + resolveSubagentsForItem(item).length;
  }, 0);

  const countsSummary = (() => {
    const parts: string[] = [];
    if (thoughtSteps.length > 0) {
      parts.push(
        `${thoughtSteps.length} thought${thoughtSteps.length === 1 ? "" : "s"}`,
      );
    }
    if (nonSkillToolCount > 0) {
      parts.push(
        `${nonSkillToolCount} tool${nonSkillToolCount === 1 ? "" : "s"}`,
      );
    }
    if (skillCount > 0) {
      parts.push(`${skillCount} skill${skillCount === 1 ? "" : "s"}`);
    }
    if (totalSubagents > 0) {
      parts.push(
        `${totalSubagents} subagent${totalSubagents === 1 ? "" : "s"}`,
      );
    }
    return (
      parts.join(" · ") || `${items.length} step${items.length === 1 ? "" : "s"}`
    );
  })();

  const toolNamePreview = (() => {
    const names = Array.from(new Set(toolItems.map((i) => i.tool_name)));
    if (names.length === 0) return "";
    if (names.length <= 3) return names.join(", ");
    return `${names.slice(0, 3).join(", ")} +${names.length - 3}`;
  })();

  const toggleItem = (id: string) => {
    setExpandedItemIds((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const containerToneClass = isActive
    ? "border-violet-400/35 bg-violet-500/10"
    : failedCount > 0
      ? "border-amber-400/35 bg-amber-500/10"
      : "border-zinc-800/90 bg-zinc-900/55";

  const headerHoverClass = canToggle
    ? isActive
      ? "cursor-pointer hover:bg-violet-500/10"
      : failedCount > 0
        ? "cursor-pointer hover:bg-amber-500/10"
        : "cursor-pointer hover:bg-zinc-900/80"
    : "cursor-default";

  // Header left content (shared full-width structure for single & multi)
  const renderHeaderContent = () => {
    if (isSingle && single?.kind === "session_context") {
      return (
        <div className="flex items-center gap-2 min-w-0">
          <Layers
            className="h-3.5 w-3.5 text-violet-400/90 shrink-0"
            aria-hidden="true"
          />
          <span className="font-medium text-zinc-200 shrink-0">
            Session loaded
          </span>
          <span className="font-mono text-[0.6875rem] text-zinc-400 truncate">
            · {summarizeSessionContext(single.snapshot)}
          </span>
        </div>
      );
    }

    if (isSingle && single?.kind === "thought") {
      const thoughtActive = single.isStreaming || isRunning;
      const snippet = summarizeThought(single.text, thoughtActive);
      return (
        <div className="flex items-center gap-2 min-w-0">
          <Sparkles
            className={`h-3.5 w-3.5 shrink-0 ${
              thoughtActive
                ? "text-violet-400 animate-pulse"
                : "text-violet-400/80"
            }`}
            aria-hidden="true"
          />
          <span className="font-medium text-zinc-200 shrink-0">
            {thoughtActive ? "Thinking…" : "Thought process"}
          </span>
          {snippet && (
            <span className="text-[0.6875rem] text-zinc-400 truncate">
              · {snippet}
            </span>
          )}
        </div>
      );
    }

    if (isSingle && single?.kind === "tool" && isSingleDelegation) {
      const done = singleDelegationSubs.filter(
        (s) => s.status === "completed" || s.status === "failed",
      ).length;
      const subFailed = singleDelegationSubs.filter(
        (s) => s.status === "failed",
      ).length;
      const batchActive = single.item.status === "running" || isRunning;
      return (
        <div className="flex items-center gap-2 min-w-0">
          {batchActive ? (
            <Loader2
              className="h-3.5 w-3.5 text-violet-400 animate-spin shrink-0"
              aria-hidden="true"
            />
          ) : subFailed > 0 || single.item.status === "failed" ? (
            <AlertCircle
              className="h-3.5 w-3.5 text-amber-400 shrink-0"
              aria-hidden="true"
            />
          ) : (
            <CheckCircle2
              className="h-3.5 w-3.5 text-emerald-400 shrink-0"
              aria-hidden="true"
            />
          )}
          <span className="font-medium text-zinc-200 shrink-0">
            {single.item.status === "running"
              ? `Running ${singleDelegationSubs.length} subagent${singleDelegationSubs.length === 1 ? "" : "s"} (${done}/${singleDelegationSubs.length} done)…`
              : `${singleDelegationSubs.length} subagent${singleDelegationSubs.length === 1 ? "" : "s"} (${done}/${singleDelegationSubs.length} done)`}
          </span>
          <span className="font-mono text-[0.6875rem] text-zinc-500 truncate">
            · delegate_subtasks
          </span>
        </div>
      );
    }

    if (isSingle && single?.kind === "tool") {
      const item = single.item;
      const waitingNext = item.status !== "running" && isRunning;
      if (item.tool_name === "compact") {
        const meta = parseCompactionStartMeta(item.arguments_json);
        const report = parseCompactionReport(item.output_preview);
        const reductionPct =
          report && report.before_tokens > 0
            ? Math.max(
                0,
                Math.round(
                  ((report.before_tokens - report.after_tokens) * 100) /
                    report.before_tokens,
                ),
              )
            : null;
        return (
          <div className="flex items-center gap-2 min-w-0">
            {item.status === "running" ? (
              <Loader2
                className="h-3.5 w-3.5 text-violet-400 animate-spin shrink-0"
                aria-hidden="true"
              />
            ) : item.status === "succeeded" ? (
              <CheckCircle2
                className="h-3.5 w-3.5 text-emerald-400 shrink-0"
                aria-hidden="true"
              />
            ) : (
              <XCircle
                className="h-3.5 w-3.5 text-rose-400 shrink-0"
                aria-hidden="true"
              />
            )}
            <span className="font-medium text-zinc-200 shrink-0">
              {item.status === "running"
                ? "Compacting context…"
                : item.status === "succeeded"
                  ? "Context compacted"
                  : "Compaction failed"}
            </span>
            {item.status === "running" && (
              <>
                <span className="px-1.5 rounded border border-violet-400/35 bg-violet-500/15 font-mono text-[0.625rem] leading-4 text-violet-200 shrink-0">
                  {compactionTriggerLabel(meta?.trigger, meta?.usage_pct)}
                </span>
                {meta?.before_tokens != null && meta?.context_length != null && (
                  <span className="font-mono text-[0.6875rem] text-zinc-400 truncate">
                    {formatCompactTokens(meta.before_tokens)} /{" "}
                    {formatCompactTokens(meta.context_length)}
                  </span>
                )}
              </>
            )}
            {item.status === "succeeded" && report && (
              <>
                <span className="px-1.5 rounded border border-zinc-700/70 bg-zinc-800/80 font-mono text-[0.625rem] leading-4 text-zinc-200 shrink-0">
                  {formatCompactTokens(report.before_tokens)} →{" "}
                  {formatCompactTokens(report.after_tokens)}
                </span>
                {reductionPct != null && (
                  <span className="font-mono text-[0.6875rem] text-emerald-400 shrink-0">
                    −{reductionPct}%
                  </span>
                )}
              </>
            )}
            {item.status === "failed" && item.output_preview && (
              <span className="text-[0.6875rem] text-zinc-400 truncate">
                {item.output_preview}
              </span>
            )}
          </div>
        );
      }
      return (
        <div className="flex items-center gap-2 min-w-0">
          {item.is_skill ? (
            <Sparkles
              className="h-3.5 w-3.5 text-violet-400 shrink-0"
              aria-hidden="true"
            />
          ) : item.status === "running" || waitingNext ? (
            <Loader2
              className="h-3.5 w-3.5 text-violet-400 animate-spin shrink-0"
              aria-hidden="true"
            />
          ) : item.status === "succeeded" ? (
            <CheckCircle2
              className="h-3.5 w-3.5 text-emerald-400 shrink-0"
              aria-hidden="true"
            />
          ) : (
            <XCircle
              className="h-3.5 w-3.5 text-rose-400 shrink-0"
              aria-hidden="true"
            />
          )}
          <span className="font-mono text-[0.75rem] font-medium text-zinc-200 shrink-0">
            {item.tool_name}
          </span>
          {singleToolAction && (
            <span
              className={`px-1.5 rounded border font-mono text-[0.625rem] leading-4 shrink-0 ${actionBadgeTone(singleToolAction)}`}
            >
              {singleToolAction}
            </span>
          )}
          {singleToolArgSummary && (
            <span className="font-mono text-[0.6875rem] text-zinc-400 truncate">
              {singleToolArgSummary}
            </span>
          )}
          {waitingNext && (
            <span className="text-[0.6875rem] text-violet-300 shrink-0">
              · Thinking…
            </span>
          )}
        </div>
      );
    }

    // Multi-item header
    if (runningDelegation) {
      const subs = resolveSubagentsForItem(runningDelegation);
      const done = subs.filter(
        (s) => s.status === "completed" || s.status === "failed",
      ).length;
      const label =
        subs.length > 0
          ? `Running ${subs.length} subagent${subs.length === 1 ? "" : "s"} (${done}/${subs.length} done)…`
          : "Running subagents…";
      return (
        <div className="flex items-center gap-2 min-w-0">
          <Loader2
            className="h-3.5 w-3.5 text-violet-400 animate-spin shrink-0"
            aria-hidden="true"
          />
          <span className="font-medium text-zinc-200 shrink-0">{label}</span>
          <span className="font-mono text-[0.6875rem] text-zinc-400 truncate">
            ({countsSummary})
          </span>
        </div>
      );
    }

    if (runningTool) {
      if (runningTool.tool_name === "compact") {
        const meta = parseCompactionStartMeta(runningTool.arguments_json);
        return (
          <div className="flex items-center gap-2 min-w-0">
            <Loader2
              className="h-3.5 w-3.5 text-violet-400 animate-spin shrink-0"
              aria-hidden="true"
            />
            <span className="font-medium text-zinc-200 shrink-0">
              Compacting context…
            </span>
            <span className="px-1.5 rounded border border-violet-400/35 bg-violet-500/15 font-mono text-[0.625rem] leading-4 text-violet-200 shrink-0">
              {compactionTriggerLabel(meta?.trigger, meta?.usage_pct)}
            </span>
            {meta?.before_tokens != null && meta?.context_length != null && (
              <span className="font-mono text-[0.6875rem] text-zinc-400 truncate">
                {formatCompactTokens(meta.before_tokens)} /{" "}
                {formatCompactTokens(meta.context_length)}
              </span>
            )}
            <span className="font-mono text-[0.6875rem] text-zinc-500 shrink-0">
              ({countsSummary})
            </span>
          </div>
        );
      }
      const parsed = parseArguments(runningTool.arguments_json);
      const action = extractToolAction(parsed);
      const argSummary = summarizeArguments(parsed, action);
      const label = action
        ? `Running ${runningTool.tool_name} (${action})…`
        : `Running ${runningTool.tool_name}…`;
      return (
        <div className="flex items-center gap-2 min-w-0">
          <Loader2
            className="h-3.5 w-3.5 text-violet-400 animate-spin shrink-0"
            aria-hidden="true"
          />
          <span className="font-medium text-zinc-200 shrink-0">{label}</span>
          {argSummary && (
            <span className="font-mono text-[0.6875rem] text-zinc-400 truncate">
              {argSummary}
            </span>
          )}
          <span className="font-mono text-[0.6875rem] text-zinc-500 shrink-0">
            ({countsSummary})
          </span>
        </div>
      );
    }

    if (streamingThought) {
      const snippet = summarizeThought(streamingThought.text, true);
      return (
        <div className="flex items-center gap-2 min-w-0">
          <Sparkles
            className="h-3.5 w-3.5 text-violet-400 animate-pulse shrink-0"
            aria-hidden="true"
          />
          <span className="font-medium text-zinc-200 shrink-0">Thinking…</span>
          {snippet && (
            <span className="text-[0.6875rem] text-zinc-400 truncate">
              {snippet}
            </span>
          )}
          <span className="font-mono text-[0.6875rem] text-zinc-500 shrink-0">
            ({countsSummary})
          </span>
        </div>
      );
    }

    if (isRunning) {
      return (
        <div className="flex items-center gap-2 min-w-0">
          <Loader2
            className="h-3.5 w-3.5 text-violet-400 animate-spin shrink-0"
            aria-hidden="true"
          />
          <span className="font-medium text-zinc-200 shrink-0">Thinking…</span>
          <span className="font-mono text-[0.6875rem] text-zinc-400 truncate">
            ({countsSummary})
          </span>
        </div>
      );
    }

    const lastThoughtSnippet =
      toolItems.length === 0 && thoughtSteps.length > 0
        ? summarizeThought(thoughtSteps[thoughtSteps.length - 1].text)
        : "";

    return (
      <div className="flex items-center gap-2 min-w-0">
        {failedCount > 0 ? (
          <AlertCircle
            className="h-3.5 w-3.5 text-amber-400 shrink-0"
            aria-hidden="true"
          />
        ) : toolItems.length === 0 ? (
          <Sparkles
            className="h-3.5 w-3.5 text-violet-400/80 shrink-0"
            aria-hidden="true"
          />
        ) : (
          <CheckCircle2
            className="h-3.5 w-3.5 text-emerald-400 shrink-0"
            aria-hidden="true"
          />
        )}
        <span className="font-medium text-zinc-200 shrink-0">
          {countsSummary}
        </span>
        {toolNamePreview && (
          <span className="font-mono text-[0.6875rem] text-zinc-500 truncate">
            · {toolNamePreview}
          </span>
        )}
        {!toolNamePreview && lastThoughtSnippet && (
          <span className="text-[0.6875rem] text-zinc-400 truncate">
            · {lastThoughtSnippet}
          </span>
        )}
      </div>
    );
  };

  return (
    <div
      className={`my-0.5 w-full rounded-xl border overflow-hidden transition-colors ${containerToneClass}`}
    >
      <button
        type="button"
        disabled={!canToggle}
        aria-expanded={canToggle ? isOpen : undefined}
        onClick={() => canToggle && setUserOpen(!isOpen)}
        className={`w-full flex items-center justify-between gap-2 px-3 py-2 text-left text-xs transition ${headerHoverClass}`}
      >
        <div className="min-w-0 flex-1">{renderHeaderContent()}</div>

        <div className="flex items-center gap-1.5 shrink-0 text-[0.6875rem] font-mono text-zinc-500">
          {isSingle && single?.kind === "session_context" && (
            <span className="px-1.5 py-0.5 rounded-md border border-zinc-700/70 bg-zinc-800/80 text-zinc-300 text-[0.625rem] font-mono shrink-0">
              {single.snapshot.mode === "plan" ? "Plan" : "Agent"}
            </span>
          )}
          {failedCount > 0 && !isSingle && (
            <span className="px-1.5 py-0.5 rounded-md bg-rose-500/15 border border-rose-500/30 text-rose-300 text-[0.625rem] font-mono shrink-0">
              {failedCount} failed
            </span>
          )}
          {totalDurationMs > 0 && <span>{formatDuration(totalDurationMs)}</span>}
          {canToggle &&
            (isOpen ? (
              <ChevronDown
                className="h-3.5 w-3.5 text-zinc-500"
                aria-hidden="true"
              />
            ) : (
              <ChevronRight
                className="h-3.5 w-3.5 text-zinc-500"
                aria-hidden="true"
              />
            ))}
        </div>
      </button>

      {/* Collapsed multi-item card with active delegation: dock live SubagentBatchFeed flush inside card */}
      {!isSingle && !isOpen && runningDelegation && (
        <div className="border-t border-zinc-800/80">
          <SubagentBatchFeed item={runningDelegation} embedded />
        </div>
      )}

      {/* Expanded body */}
      {isOpen && (
        <>
          {isSingle && single?.kind === "session_context" && (
            <div className="border-t border-zinc-800/80 bg-zinc-950/65 px-3 py-2.5">
              <SessionContextDetails snapshot={single.snapshot} />
            </div>
          )}

          {isSingle && single?.kind === "thought" && (
            <div className="border-t border-zinc-800/80 bg-zinc-950/65 px-3 py-2.5 whitespace-pre-wrap leading-relaxed text-xs text-zinc-400">
              {single.text}
            </div>
          )}

          {isSingle && single?.kind === "tool" && isSingleDelegation && (
            <div className="border-t border-zinc-800/80">
              <SubagentBatchFeed item={single.item} embedded />
            </div>
          )}

          {isSingle && single?.kind === "tool" && !isSingleDelegation && (
            <div className="border-t border-zinc-800/80 bg-zinc-950/65 px-3 py-2.5">
              {single.item.tool_name === "compact" ? (
                <CompactionDetails item={single.item} />
              ) : (
                <ToolCallDetails item={single.item} />
              )}
            </div>
          )}

          {!isSingle && (
            <div className="border-t border-zinc-800/80 bg-zinc-950/65 divide-y divide-zinc-800/60">
              {items.map((step) => {
                if (step.kind === "session_context") {
                  const isExpanded = !!expandedItemIds[step.id];
                  return (
                    <div key={step.id} className="px-2.5 py-1.5">
                      <button
                        type="button"
                        aria-expanded={isExpanded}
                        onClick={() => toggleItem(step.id)}
                        className="w-full flex items-center justify-between gap-2 text-left text-xs py-0.5 rounded px-1 cursor-pointer hover:bg-zinc-900/60 hover:text-zinc-100 transition"
                      >
                        <div className="flex items-center gap-2 min-w-0">
                          <Layers
                            className="h-3 w-3 text-violet-400/90 shrink-0"
                            aria-hidden="true"
                          />
                          <span className="font-medium text-zinc-200 shrink-0">
                            Session loaded
                          </span>
                          <span className="font-mono text-[0.6875rem] text-zinc-400 truncate">
                            {summarizeSessionContext(step.snapshot)}
                          </span>
                        </div>
                        <div className="flex items-center shrink-0 text-zinc-500">
                          {isExpanded ? (
                            <ChevronDown
                              className="h-3 w-3"
                              aria-hidden="true"
                            />
                          ) : (
                            <ChevronRight
                              className="h-3 w-3"
                              aria-hidden="true"
                            />
                          )}
                        </div>
                      </button>

                      {isExpanded && (
                        <div className="mt-1.5 mb-1 ml-6 rounded-lg border border-zinc-800/80 bg-zinc-900/60 p-2.5">
                          <SessionContextDetails snapshot={step.snapshot} />
                        </div>
                      )}
                    </div>
                  );
                }

                if (step.kind === "thought") {
                  const isExpanded = !!expandedItemIds[step.id];
                  const snippet = summarizeThought(step.text, step.isStreaming);
                  return (
                    <div key={step.id} className="px-2.5 py-1.5">
                      <button
                        type="button"
                        aria-expanded={isExpanded}
                        onClick={() => toggleItem(step.id)}
                        className="w-full flex items-center justify-between gap-2 text-left text-xs py-0.5 rounded px-1 cursor-pointer hover:bg-zinc-900/60 hover:text-zinc-100 transition"
                      >
                        <div className="flex items-center gap-2 min-w-0">
                          <Sparkles
                            className={`h-3 w-3 shrink-0 ${
                              step.isStreaming
                                ? "text-violet-400 animate-pulse"
                                : "text-violet-400/80"
                            }`}
                            aria-hidden="true"
                          />
                          <span className="font-medium text-zinc-200 shrink-0">
                            {step.isStreaming ? "Thinking…" : "Thought"}
                          </span>
                          {snippet && (
                            <span className="text-[0.6875rem] text-zinc-400 truncate">
                              {snippet}
                            </span>
                          )}
                        </div>
                        <div className="flex items-center shrink-0 text-zinc-500">
                          {isExpanded ? (
                            <ChevronDown
                              className="h-3 w-3"
                              aria-hidden="true"
                            />
                          ) : (
                            <ChevronRight
                              className="h-3 w-3"
                              aria-hidden="true"
                            />
                          )}
                        </div>
                      </button>

                      {isExpanded && (
                        <div className="mt-1.5 mb-1 ml-6 rounded-lg border border-zinc-800/80 bg-zinc-900/60 px-2.5 py-2 whitespace-pre-wrap leading-relaxed text-xs text-zinc-400">
                          {step.text}
                        </div>
                      )}
                    </div>
                  );
                }

                const item = step.item;
                if (item.tool_name === "delegate_subtasks") {
                  const subs = resolveSubagentsForItem(item);
                  if (subs.length > 0) {
                    return (
                      <div key={step.id} className="p-2">
                        <SubagentBatchFeed item={item} />
                      </div>
                    );
                  }
                }

                if (item.tool_name === "compact") {
                  const meta = parseCompactionStartMeta(item.arguments_json);
                  const report = parseCompactionReport(item.output_preview);
                  const reductionPct =
                    report && report.before_tokens > 0
                      ? Math.max(
                          0,
                          Math.round(
                            ((report.before_tokens - report.after_tokens) * 100) /
                              report.before_tokens,
                          ),
                        )
                      : null;
                  const isExpanded = !!expandedItemIds[step.id];
                  const hasDetails = Boolean(item.output_preview);
                  return (
                    <div key={step.id} className="px-2.5 py-1.5">
                      <button
                        type="button"
                        disabled={!hasDetails}
                        aria-expanded={hasDetails ? isExpanded : undefined}
                        onClick={() => hasDetails && toggleItem(step.id)}
                        className={`w-full flex items-center justify-between gap-2 text-left text-xs py-0.5 rounded px-1 transition ${
                          hasDetails
                            ? "cursor-pointer hover:bg-zinc-900/60 hover:text-zinc-100"
                            : "cursor-default"
                        }`}
                      >
                        <div className="flex items-center gap-2 min-w-0">
                          {item.status === "running" ? (
                            <Loader2
                              className="h-3 w-3 text-violet-400 animate-spin shrink-0"
                              aria-hidden="true"
                            />
                          ) : item.status === "succeeded" ? (
                            <CheckCircle2
                              className="h-3 w-3 text-emerald-400 shrink-0"
                              aria-hidden="true"
                            />
                          ) : (
                            <XCircle
                              className="h-3 w-3 text-rose-400 shrink-0"
                              aria-hidden="true"
                            />
                          )}
                          <span className="font-medium text-zinc-200 shrink-0">
                            {item.status === "running"
                              ? "Compacting context…"
                              : item.status === "succeeded"
                                ? "Context compacted"
                                : "Compaction failed"}
                          </span>
                          {item.status === "running" && (
                            <span className="px-1.5 rounded border border-violet-400/35 bg-violet-500/15 font-mono text-[0.625rem] leading-4 text-violet-200 shrink-0">
                              {compactionTriggerLabel(meta?.trigger, meta?.usage_pct)}
                            </span>
                          )}
                          {item.status === "succeeded" && report && (
                            <>
                              <span className="px-1.5 rounded border border-zinc-700/70 bg-zinc-800/80 font-mono text-[0.625rem] leading-4 text-zinc-200 shrink-0">
                                {formatCompactTokens(report.before_tokens)} →{" "}
                                {formatCompactTokens(report.after_tokens)}
                              </span>
                              {reductionPct != null && (
                                <span className="font-mono text-[0.6875rem] text-emerald-400 shrink-0">
                                  −{reductionPct}%
                                </span>
                              )}
                            </>
                          )}
                        </div>
                        <div className="flex items-center gap-1.5 shrink-0 text-[0.6875rem] font-mono text-zinc-500">
                          {item.duration_ms != null && item.duration_ms > 0 && (
                            <span>{formatDuration(item.duration_ms)}</span>
                          )}
                          {hasDetails &&
                            (isExpanded ? (
                              <ChevronDown
                                className="h-3 w-3 text-zinc-500"
                                aria-hidden="true"
                              />
                            ) : (
                              <ChevronRight
                                className="h-3 w-3 text-zinc-500"
                                aria-hidden="true"
                              />
                            ))}
                        </div>
                      </button>

                      {isExpanded && hasDetails && (
                        <div className="mt-1.5 mb-1 ml-6">
                          <CompactionDetails item={item} />
                        </div>
                      )}
                    </div>
                  );
                }

                const parsedArgs = parseArguments(item.arguments_json);
                const action = extractToolAction(parsedArgs);
                const argSummary = summarizeArguments(parsedArgs, action);
                const isExpanded = !!expandedItemIds[step.id];
                const hasDetails =
                  (Boolean(item.arguments_json) &&
                    item.arguments_json !== "{}") ||
                  Boolean(item.output_preview);

                return (
                  <div key={step.id} className="px-2.5 py-1.5">
                    <button
                      type="button"
                      disabled={!hasDetails}
                      aria-expanded={hasDetails ? isExpanded : undefined}
                      onClick={() => hasDetails && toggleItem(step.id)}
                      className={`w-full flex items-center justify-between gap-2 text-left text-xs py-0.5 rounded px-1 transition ${
                        hasDetails
                          ? "cursor-pointer hover:bg-zinc-900/60 hover:text-zinc-100"
                          : "cursor-default"
                      }`}
                    >
                      <div className="flex items-center gap-2 min-w-0">
                        {item.is_skill ? (
                          <Sparkles
                            className="h-3 w-3 text-violet-400 shrink-0"
                            aria-hidden="true"
                          />
                        ) : item.status === "running" ? (
                          <Loader2
                            className="h-3 w-3 text-violet-400 animate-spin shrink-0"
                            aria-hidden="true"
                          />
                        ) : item.status === "succeeded" ? (
                          <CheckCircle2
                            className="h-3 w-3 text-emerald-400 shrink-0"
                            aria-hidden="true"
                          />
                        ) : (
                          <XCircle
                            className="h-3 w-3 text-rose-400 shrink-0"
                            aria-hidden="true"
                          />
                        )}
                        <span className="font-mono text-[0.6875rem] font-medium text-zinc-200 shrink-0">
                          {item.tool_name}
                        </span>
                        {action && (
                          <span
                            className={`px-1.5 rounded border font-mono text-[0.625rem] leading-4 shrink-0 ${actionBadgeTone(action)}`}
                          >
                            {action}
                          </span>
                        )}
                        {argSummary && (
                          <span className="font-mono text-[0.6875rem] text-zinc-400 truncate">
                            {argSummary}
                          </span>
                        )}
                      </div>

                      <div className="flex items-center gap-1.5 shrink-0 text-[0.6875rem] font-mono text-zinc-500">
                        {item.duration_ms != null && item.duration_ms > 0 && (
                          <span>{formatDuration(item.duration_ms)}</span>
                        )}
                        {hasDetails &&
                          (isExpanded ? (
                            <ChevronDown
                              className="h-3 w-3 text-zinc-500"
                              aria-hidden="true"
                            />
                          ) : (
                            <ChevronRight
                              className="h-3 w-3 text-zinc-500"
                              aria-hidden="true"
                            />
                          ))}
                      </div>
                    </button>

                    {isExpanded && hasDetails && (
                      <div className="mt-1.5 mb-1 ml-6">
                        <ToolCallDetails item={item} />
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </>
      )}
    </div>
  );
}

export interface ToolCallsPanelProps {
  items: LiveToolCallItem[];
  isRunning?: boolean;
  defaultOpen?: boolean;
}

export function ToolCallsPanel({
  items,
  isRunning = false,
  defaultOpen = false,
}: ToolCallsPanelProps) {
  return (
    <ActivityPanel
      items={items.map((item) => ({ kind: "tool", id: item.id, item }))}
      isRunning={isRunning}
      defaultOpen={defaultOpen}
    />
  );
}
