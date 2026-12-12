import { useState } from "react";
import {
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Loader2,
  Sparkles,
  XCircle,
} from "lucide-react";
import type { LiveToolCallItem, ToolInvocationRecord } from "../types";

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

function summarizeArguments(argsJson: string): string | null {
  if (!argsJson || argsJson === "{}") return null;
  try {
    const parsed = JSON.parse(argsJson) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return null;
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
      "name",
      "skill_name",
      "key",
      "scope",
    ];
    for (const k of preferredKeys) {
      const v = parsed[k];
      if (typeof v === "string" && v.trim()) {
        return v.trim();
      }
    }
    for (const v of Object.values(parsed)) {
      if (typeof v === "string" && v.trim()) {
        return v.trim();
      }
    }
    return null;
  } catch {
    return null;
  }
}

function formatArgsPretty(argsJson: string): string {
  try {
    return JSON.stringify(JSON.parse(argsJson), null, 2);
  } catch {
    return argsJson;
  }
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
  const [open, setOpen] = useState(defaultOpen);
  const [expandedItemIds, setExpandedItemIds] = useState<
    Record<string, boolean>
  >({});

  if (items.length === 0) return null;

  const skillCount = items.filter((i) => i.is_skill).length;
  const toolItems = items.filter((i) => !i.is_skill);
  const toolCount = toolItems.length;
  const runningItem = [...items].reverse().find((i) => i.status === "running");
  const failedCount = items.filter((i) => i.status === "failed").length;
  const totalDurationMs = items.reduce(
    (sum, item) => sum + (item.duration_ms ?? 0),
    0,
  );

  const summaryText = (() => {
    if (runningItem) {
      return `Running ${runningItem.tool_name}…`;
    }
    const parts: string[] = [];
    if (toolCount > 0) {
      parts.push(
        `${isRunning ? "Ran" : "Used"} ${toolCount} tool${toolCount === 1 ? "" : "s"}`,
      );
    }
    if (skillCount > 0) {
      parts.push(`${skillCount} skill${skillCount === 1 ? "" : "s"}`);
    }
    return parts.join(" · ") || `${items.length} step${items.length === 1 ? "" : "s"}`;
  })();

  const toolNamePreview = (() => {
    const names = Array.from(new Set(items.map((i) => i.tool_name)));
    if (names.length === 0) return "";
    if (names.length <= 3) return names.join(", ");
    return `${names.slice(0, 3).join(", ")} +${names.length - 3}`;
  })();

  const toggleItem = (id: string) => {
    setExpandedItemIds((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  return (
    <div className="my-1 mx-0.5">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className={`w-full flex items-center justify-between gap-2 px-2.5 py-2 rounded-lg border text-left text-xs transition ${
          runningItem || isRunning
            ? "border-violet-500/30 bg-violet-500/5 hover:bg-violet-500/10"
            : failedCount > 0
              ? "border-amber-500/25 bg-amber-500/5 hover:bg-amber-500/10"
              : "border-transparent hover:border-zinc-800/80 hover:bg-zinc-900/55"
        }`}
      >
        <div className="flex items-center gap-2 min-w-0">
          {runningItem || isRunning ? (
            <Loader2 className="h-3.5 w-3.5 text-violet-400 animate-spin shrink-0" />
          ) : failedCount > 0 ? (
            <AlertCircle className="h-3.5 w-3.5 text-amber-400 shrink-0" />
          ) : (
            <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
          )}
          <span className="font-medium text-zinc-300 shrink-0">
            {summaryText}
          </span>
          {!runningItem && toolNamePreview && (
            <span className="font-mono text-[11px] text-zinc-500 truncate">
              — {toolNamePreview}
            </span>
          )}
          {runningItem && toolCount > 1 && (
            <span className="text-[11px] font-mono text-zinc-400 shrink-0">
              ({toolCount} calls)
            </span>
          )}
          {failedCount > 0 && (
            <span className="px-1.5 py-0.5 rounded-md bg-rose-500/15 border border-rose-500/30 text-rose-300 text-[10px] font-mono shrink-0">
              {failedCount} failed
            </span>
          )}
        </div>

        <div className="flex items-center gap-1.5 shrink-0 text-[11px] font-mono text-zinc-500">
          {totalDurationMs > 0 && <span>{formatDuration(totalDurationMs)}</span>}
          {open ? (
            <ChevronDown className="h-3.5 w-3.5 text-zinc-500" />
          ) : (
            <ChevronRight className="h-3.5 w-3.5 text-zinc-500" />
          )}
        </div>
      </button>

      {open && (
        <div className="mt-1 ml-3 pl-3 border-l border-zinc-800/80 space-y-0.5 py-1">
          {items.map((item) => {
            const argSummary = summarizeArguments(item.arguments_json);
            const isExpanded = !!expandedItemIds[item.id];
            const hasDetails =
              (item.arguments_json && item.arguments_json !== "{}") ||
              !!item.output_preview;

            return (
              <div key={item.id} className="py-0.5">
                <button
                  type="button"
                  disabled={!hasDetails}
                  onClick={() => hasDetails && toggleItem(item.id)}
                  className={`w-full flex items-center justify-between gap-2 text-left text-xs py-0.5 rounded px-1.5 transition ${
                    hasDetails
                      ? "cursor-pointer hover:bg-zinc-900/60 hover:text-zinc-100"
                      : "cursor-default"
                  }`}
                >
                  <div className="flex items-center gap-2 min-w-0">
                    {item.is_skill ? (
                      <Sparkles className="h-3 w-3 text-violet-400 shrink-0" />
                    ) : item.status === "running" ? (
                      <Loader2 className="h-3 w-3 text-violet-400 animate-spin shrink-0" />
                    ) : item.status === "succeeded" ? (
                      <CheckCircle2 className="h-3 w-3 text-emerald-400 shrink-0" />
                    ) : (
                      <XCircle className="h-3 w-3 text-rose-400 shrink-0" />
                    )}
                    <span className="font-mono text-[11px] font-medium text-zinc-200 shrink-0">
                      {item.tool_name}
                    </span>
                    {argSummary && (
                      <span className="font-mono text-[11px] text-zinc-400 truncate">
                        {argSummary}
                      </span>
                    )}
                  </div>

                  <div className="flex items-center gap-1.5 shrink-0 text-[11px] font-mono text-zinc-500">
                    {item.duration_ms != null && item.duration_ms > 0 && (
                      <span>{formatDuration(item.duration_ms)}</span>
                    )}
                    {hasDetails &&
                      (isExpanded ? (
                        <ChevronDown className="h-3 w-3 text-zinc-500" />
                      ) : (
                        <ChevronRight className="h-3 w-3 text-zinc-500" />
                      ))}
                  </div>
                </button>

                {isExpanded && hasDetails && (
                  <div className="mt-1.5 mb-1 ml-6 space-y-1.5">
                    {item.arguments_json && item.arguments_json !== "{}" && (
                      <div>
                        <div className="text-[10px] uppercase tracking-wider text-zinc-500 mb-0.5">
                          Arguments
                        </div>
                        <pre className="rounded-lg border border-zinc-800/80 bg-zinc-900/60 p-2 text-[11px] font-mono text-zinc-300 overflow-x-auto max-h-32 whitespace-pre-wrap break-words">
                          {formatArgsPretty(item.arguments_json)}
                        </pre>
                      </div>
                    )}
                    {item.output_preview && (
                      <div>
                        <div className="text-[10px] uppercase tracking-wider text-zinc-500 mb-0.5">
                          Output
                        </div>
                        <pre className="rounded-lg border border-zinc-800/80 bg-zinc-900/60 p-2 text-[11px] font-mono text-zinc-300 overflow-x-auto max-h-40 whitespace-pre-wrap break-words">
                          {item.output_preview}
                        </pre>
                      </div>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
