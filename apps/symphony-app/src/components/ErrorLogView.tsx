import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  AlertTriangle,
  ArrowLeft,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  RefreshCw,
  Search,
  Trash2,
  X,
} from "lucide-react";
import {
  clearErrorLogs,
  copyTextToClipboard,
  formatErrorLogEntryForCopy,
  listErrorLogs,
  subscribeErrorLogUpdates,
} from "../api";
import type { ErrorLogEntry } from "../types";
import { MetaTag, StatusPill } from "./ui/Badge";
import { Banner } from "./ui/Banner";
import { CopyButton } from "./ui/CopyableField";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";

type LevelFilter = "all" | "error" | "warn";

interface ErrorLogViewProps {
  onBack?: () => void;
  onCountChange?: (count: number) => void;
  embedded?: boolean;
}

const LONG_DETAILS_CHAR_LIMIT = 420;
const LONG_DETAILS_LINE_LIMIT = 6;

function formatLocalTimestamp(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toLocaleString(undefined, {
    year: "numeric",
    month: "short",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

function formatShortLocalTime(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toLocaleTimeString(undefined, {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

function isLongDetails(details: string): boolean {
  if (details.length > LONG_DETAILS_CHAR_LIMIT) return true;
  return details.split("\n").length > LONG_DETAILS_LINE_LIMIT;
}

export function ErrorLogView({
  onBack,
  onCountChange,
  embedded = false,
}: ErrorLogViewProps) {
  const [entries, setEntries] = useState<ErrorLogEntry[]>([]);
  const [loading, setLoading] = useState<boolean>(true);
  const [clearing, setClearing] = useState<boolean>(false);
  const [confirmClear, setConfirmClear] = useState<boolean>(false);
  const [viewError, setViewError] = useState<string | null>(null);
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [levelFilter, setLevelFilter] = useState<LevelFilter>("all");
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [copiedAll, setCopiedAll] = useState<boolean>(false);
  const [expandedDetails, setExpandedDetails] = useState<
    Record<string, boolean>
  >({});

  const copyTimerRef = useRef<number | null>(null);
  const copyAllTimerRef = useRef<number | null>(null);

  const loadLogs = useCallback(async () => {
    setLoading(true);
    setViewError(null);
    try {
      const list = await listErrorLogs();
      setEntries(list);
      onCountChange?.(list.length);
    } catch (err) {
      setViewError(`Failed to load error log: ${String(err)}`);
    } finally {
      setLoading(false);
    }
  }, [onCountChange]);

  useEffect(() => {
    void loadLogs();
    const unsub = subscribeErrorLogUpdates(() => {
      void loadLogs();
    });
    return () => {
      unsub();
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      if (copyAllTimerRef.current !== null) {
        window.clearTimeout(copyAllTimerRef.current);
      }
    };
  }, [loadLogs]);

  const counts = useMemo(() => {
    let errors = 0;
    let warns = 0;
    for (const entry of entries) {
      if (entry.level === "error") errors += 1;
      else warns += 1;
    }
    return { all: entries.length, error: errors, warn: warns };
  }, [entries]);

  const filteredEntries = useMemo(() => {
    const terms = searchQuery
      .trim()
      .toLowerCase()
      .split(/\s+/)
      .filter(Boolean);

    return entries.filter((entry) => {
      if (levelFilter !== "all" && entry.level !== levelFilter) {
        return false;
      }
      if (terms.length === 0) return true;
      const haystack = [
        entry.level,
        entry.source,
        entry.message,
        entry.details ?? "",
        entry.timestamp,
        formatLocalTimestamp(entry.timestamp),
      ]
        .join(" ")
        .toLowerCase();
      return terms.every((term) => haystack.includes(term));
    });
  }, [entries, levelFilter, searchQuery]);

  const handleCopyEntry = useCallback(async (entry: ErrorLogEntry) => {
    const ok = await copyTextToClipboard(formatErrorLogEntryForCopy(entry));
    if (!ok) {
      setViewError("Clipboard access is unavailable in this environment.");
      return;
    }
    setCopiedId(entry.id);
    if (copyTimerRef.current !== null) {
      window.clearTimeout(copyTimerRef.current);
    }
    copyTimerRef.current = window.setTimeout(() => {
      setCopiedId((prev) => (prev === entry.id ? null : prev));
    }, 1800);
  }, []);

  const handleCopyAllVisible = useCallback(async () => {
    if (filteredEntries.length === 0) return;
    const formatted = filteredEntries
      .map(formatErrorLogEntryForCopy)
      .join("\n\n---\n\n");
    const ok = await copyTextToClipboard(formatted);
    if (!ok) {
      setViewError("Clipboard access is unavailable in this environment.");
      return;
    }
    setCopiedAll(true);
    if (copyAllTimerRef.current !== null) {
      window.clearTimeout(copyAllTimerRef.current);
    }
    copyAllTimerRef.current = window.setTimeout(() => {
      setCopiedAll(false);
    }, 1800);
  }, [filteredEntries]);

  const handleConfirmClear = useCallback(async () => {
    setClearing(true);
    setViewError(null);
    try {
      await clearErrorLogs();
      setEntries([]);
      onCountChange?.(0);
      setConfirmClear(false);
    } catch (err) {
      setViewError(`Failed to clear error log: ${String(err)}`);
    } finally {
      setClearing(false);
    }
  }, [onCountChange]);

  const hasActiveFilters = searchQuery.trim().length > 0 || levelFilter !== "all";

  return (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      {/* Top Bar */}
      <div
        className={`flex flex-wrap items-center gap-2.5 ${
          embedded ? "justify-end" : "justify-between"
        }`}
      >
        {!embedded && onBack && (
          <button
            type="button"
            onClick={onBack}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
          >
            <ArrowLeft className="h-3.5 w-3.5" aria-hidden="true" />
            Back to Settings
          </button>
        )}

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => void loadLogs()}
            disabled={loading}
            title="Refresh error log"
            className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`}
            />
            Refresh
          </button>

          {filteredEntries.length > 0 && (
            <CopyButton
              copied={copiedAll}
              onCopy={() => void handleCopyAllVisible()}
              label={hasActiveFilters ? "Copy Filtered" : "Copy All"}
              copiedLabel="Copied"
              title="Copy all visible error log entries"
            />
          )}

          {entries.length > 0 && !confirmClear && (
            <button
              type="button"
              onClick={() => setConfirmClear(true)}
              className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-full border border-rose-500/35 bg-rose-500/10 hover:bg-rose-500/20 text-rose-200 text-xs font-medium transition"
            >
              <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
              Clear
            </button>
          )}
        </div>
      </div>

      {confirmClear && (
        <div className="rounded-xl border border-rose-500/30 bg-zinc-900/60 overflow-hidden">
          <InlineConfirm
            variant="bar"
            prompt={`Clear all ${entries.length} recorded error log ${entries.length === 1 ? "entry" : "entries"}?`}
            confirmLabel="Clear Log"
            busy={clearing}
            onConfirm={() => void handleConfirmClear()}
            onCancel={() => setConfirmClear(false)}
          />
        </div>
      )}

      {viewError && (
        <Banner
          variant="error"
          message={viewError}
          onDismiss={() => setViewError(null)}
        />
      )}

      {/* Search & Filter Controls */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-3">
        <div className="flex flex-col sm:flex-row sm:items-center gap-2.5">
          <div className="relative flex-1 min-w-0">
            <Search className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 h-4 w-4 text-zinc-400" aria-hidden="true" />
            <input
              type="search"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="Search errors by message, source, details, or time…"
              aria-label="Search error log entries"
              className="w-full rounded-xl border border-zinc-800 bg-zinc-950/80 pl-9 pr-9 py-2 text-xs sm:text-sm text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500/60 focus:ring-1 focus:ring-violet-500/30 transition"
            />
            {searchQuery && (
              <button
                type="button"
                onClick={() => setSearchQuery("")}
                aria-label="Clear search filter"
                className="absolute right-2.5 top-1/2 -translate-y-1/2 p-1 rounded-full text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/80 transition"
              >
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}
          </div>

          <SegmentedControl<LevelFilter>
            value={levelFilter}
            onChange={setLevelFilter}
            ariaLabel="Filter by severity level"
            fullWidthMobile
            options={[
              { value: "all", label: "All", badge: counts.all },
              { value: "error", label: "Errors", badge: counts.error },
              { value: "warn", label: "Warnings", badge: counts.warn },
            ]}
          />
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 text-[0.6875rem] text-zinc-400">
          <span>
            {hasActiveFilters
              ? `Showing ${filteredEntries.length} of ${entries.length} ${entries.length === 1 ? "entry" : "entries"}`
              : `${entries.length} ${entries.length === 1 ? "entry" : "entries"} recorded (newest first)`}
          </span>
          {hasActiveFilters && (
            <button
              type="button"
              onClick={() => {
                setSearchQuery("");
                setLevelFilter("all");
              }}
              className="text-violet-300 hover:text-violet-200 font-medium transition"
            >
              Reset filters
            </button>
          )}
        </div>
      </div>

      {/* Entries List */}
      {loading && entries.length === 0 ? (
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/40 p-8 text-center text-xs text-zinc-400">
          Loading error log…
        </div>
      ) : entries.length === 0 ? (
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/40 p-8 text-center space-y-2">
          <div className="mx-auto h-10 w-10 rounded-xl bg-emerald-500/15 border border-emerald-500/30 flex items-center justify-center text-emerald-300">
            <CheckCircle2 className="h-5 w-5" aria-hidden="true" />
          </div>
          <h3 className="text-sm font-semibold text-zinc-100">
            No errors recorded
          </h3>
          <p className="text-xs text-zinc-400 max-w-md mx-auto leading-relaxed">
            Runtime, mesh, inference, and interface errors or warnings captured
            on this device will appear here.
          </p>
        </div>
      ) : filteredEntries.length === 0 ? (
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/40 p-8 text-center space-y-3">
          <p className="text-sm font-medium text-zinc-200">
            No matching log entries
          </p>
          <p className="text-xs text-zinc-400">
            Try adjusting your search query or severity filter.
          </p>
          <button
            type="button"
            onClick={() => {
              setSearchQuery("");
              setLevelFilter("all");
            }}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-200 text-xs font-medium transition"
          >
            Clear filters
          </button>
        </div>
      ) : (
        <div className="space-y-2.5">
          {filteredEntries.map((entry) => {
            const isError = entry.level === "error";
            const occurrences = entry.occurrences ?? 1;
            const hasFirstTimestamp =
              occurrences > 1 &&
              Boolean(entry.first_timestamp) &&
              entry.first_timestamp !== entry.timestamp;
            const details = entry.details?.trim() || "";
            const longDetails = details.length > 0 && isLongDetails(details);
            const isExpanded = Boolean(expandedDetails[entry.id]);

            return (
              <article
                key={entry.id}
                className={`rounded-2xl border p-4 space-y-2.5 transition ${
                  isError
                    ? "border-rose-500/25 bg-zinc-900/60"
                    : "border-amber-500/25 bg-zinc-900/60"
                }`}
              >
                <div className="flex items-start justify-between gap-3">
                  <div className="flex flex-wrap items-center gap-2 min-w-0">
                    <StatusPill tone={isError ? "rose" : "amber"}>
                      {isError ? (
                        <AlertCircle className="h-3 w-3 shrink-0" aria-hidden="true" />
                      ) : (
                        <AlertTriangle className="h-3 w-3 shrink-0" aria-hidden="true" />
                      )}
                      {isError ? "ERROR" : "WARN"}
                    </StatusPill>

                    {occurrences > 1 && (
                      <MetaTag
                        tone={isError ? "rose" : "amber"}
                        mono
                        title={`Occurred ${occurrences} times`}
                      >
                        ×{occurrences}
                      </MetaTag>
                    )}

                    <MetaTag tone="neutral" mono className="max-w-full truncate">
                      {entry.source}
                    </MetaTag>

                    <span className="inline-flex flex-wrap items-center gap-1.5 text-[0.6875rem] font-mono text-zinc-400">
                      <time
                        dateTime={entry.timestamp}
                        title={
                          hasFirstTimestamp && entry.first_timestamp
                            ? `Latest: ${entry.timestamp}\nFirst: ${entry.first_timestamp}`
                            : entry.timestamp
                        }
                      >
                        {formatLocalTimestamp(entry.timestamp)}
                      </time>
                      {hasFirstTimestamp && entry.first_timestamp && (
                        <span className="text-zinc-500">
                          (first: {formatShortLocalTime(entry.first_timestamp)})
                        </span>
                      )}
                    </span>
                  </div>

                  <CopyButton
                    copied={copiedId === entry.id}
                    onCopy={() => void handleCopyEntry(entry)}
                    label="Copy"
                    copiedLabel="Copied"
                    title="Copy error log entry"
                  />
                </div>

                <p className="text-xs sm:text-sm text-zinc-100 leading-relaxed break-words whitespace-pre-wrap">
                  {entry.message}
                </p>

                {details && (
                  <div className="space-y-1.5">
                    <pre
                      className={`rounded-xl border border-zinc-800/90 bg-zinc-950/75 px-3 py-2.5 text-[0.6875rem] font-mono text-zinc-300 whitespace-pre-wrap break-all overflow-x-auto ${
                        longDetails && !isExpanded ? "max-h-32 overflow-hidden" : ""
                      }`}
                    >
                      {details}
                    </pre>
                    {longDetails && (
                      <button
                        type="button"
                        onClick={() =>
                          setExpandedDetails((prev) => ({
                            ...prev,
                            [entry.id]: !prev[entry.id],
                          }))
                        }
                        className="inline-flex items-center gap-1 text-[0.6875rem] font-medium text-violet-300 hover:text-violet-200 transition"
                      >
                        {isExpanded ? (
                          <>
                            <ChevronUp className="h-3.5 w-3.5" aria-hidden="true" />
                            Show less
                          </>
                        ) : (
                          <>
                            <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                            Show full details
                          </>
                        )}
                      </button>
                    )}
                  </div>
                )}
              </article>
            );
          })}
        </div>
      )}
    </section>
  );
}
