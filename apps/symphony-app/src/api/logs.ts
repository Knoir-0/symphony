import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { ErrorLogEntry, ErrorLogLevel } from "../types";
import {
  ERROR_LOG_UPDATED_EVENT,
  isTauriRuntime,
  setApiErrorReporter,
} from "./core";

const FALLBACK_STORAGE_KEY = "symphony.errorLog.fallback.v1";
const MAX_FALLBACK_ENTRIES = 250;

type ErrorLogListener = () => void;
const listeners = new Set<ErrorLogListener>();

let globalHandlersInstalled = false;
let backendEventSubscribed = false;
let notifyTimer: number | null = null;

function flushListeners(): void {
  notifyTimer = null;
  for (const listener of listeners) {
    try {
      listener();
    } catch {
      // Ignore listener errors to avoid recursive error logging.
    }
  }
}

function notifyListeners(): void {
  if (typeof window === "undefined") {
    flushListeners();
    return;
  }
  if (notifyTimer !== null) return;
  notifyTimer = window.setTimeout(flushListeners, 50);
}

function ensureBackendEventSubscription(): void {
  if (backendEventSubscribed || !isTauriRuntime()) return;
  backendEventSubscribed = true;
  void listen(ERROR_LOG_UPDATED_EVENT, () => {
    notifyListeners();
  }).catch(() => {
    backendEventSubscribed = false;
  });
}

export function subscribeErrorLogUpdates(
  listener: ErrorLogListener,
): () => void {
  ensureBackendEventSubscription();
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function readFallbackEntries(): ErrorLogEntry[] {
  try {
    const raw = window.localStorage.getItem(FALLBACK_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (item): item is ErrorLogEntry =>
        Boolean(item) &&
        typeof item === "object" &&
        typeof item.id === "string" &&
        typeof item.timestamp === "string" &&
        (item.level === "error" || item.level === "warn") &&
        typeof item.source === "string" &&
        typeof item.message === "string",
    );
  } catch {
    return [];
  }
}

function writeFallbackEntries(entries: ErrorLogEntry[]): void {
  try {
    window.localStorage.setItem(
      FALLBACK_STORAGE_KEY,
      JSON.stringify(entries.slice(0, MAX_FALLBACK_ENTRIES)),
    );
  } catch {
    // Ignore storage write failures in restricted webviews.
  }
}

export interface RecordErrorLogInput {
  level?: ErrorLogLevel;
  source: string;
  message: string;
  details?: string | null;
}

export async function listErrorLogs(): Promise<ErrorLogEntry[]> {
  if (!isTauriRuntime()) {
    return readFallbackEntries();
  }
  try {
    return await invoke<ErrorLogEntry[]>("list_error_logs");
  } catch {
    return readFallbackEntries();
  }
}

export async function recordErrorLog(
  input: RecordErrorLogInput,
): Promise<ErrorLogEntry | null> {
  const level: ErrorLogLevel = input.level ?? "error";
  const source = input.source.trim() || "ui";
  const message = input.message.trim();
  if (!message) return null;
  const details = input.details?.trim() || null;

  const appendFallback = (): ErrorLogEntry => {
    const nowIso = new Date().toISOString();
    const nowMs = Date.now();
    const existing = readFallbackEntries();
    const repeatWindowMs = 15 * 60 * 1000;
    const matchIdx = existing.findIndex(
      (item, idx) =>
        idx < 32 &&
        item.level === level &&
        item.source === source &&
        item.message === message &&
        nowMs - Date.parse(item.timestamp) <= repeatWindowMs,
    );

    if (matchIdx >= 0) {
      const prev = existing[matchIdx];
      const updated: ErrorLogEntry = {
        ...prev,
        first_timestamp: prev.first_timestamp ?? prev.timestamp,
        timestamp: nowIso,
        occurrences: Math.max(1, prev.occurrences ?? 1) + 1,
        ...(details ? { details } : {}),
      };
      const next = [
        updated,
        ...existing.slice(0, matchIdx),
        ...existing.slice(matchIdx + 1),
      ].slice(0, MAX_FALLBACK_ENTRIES);
      writeFallbackEntries(next);
      notifyListeners();
      return updated;
    }

    const entry: ErrorLogEntry = {
      id:
        typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
          ? crypto.randomUUID()
          : `${Date.now()}-${Math.random().toString(36).slice(2, 10)}`,
      timestamp: nowIso,
      level,
      source,
      message,
      ...(details ? { details } : {}),
      occurrences: 1,
    };
    const next = [entry, ...existing].slice(0, MAX_FALLBACK_ENTRIES);
    writeFallbackEntries(next);
    notifyListeners();
    return entry;
  };

  if (!isTauriRuntime()) {
    return appendFallback();
  }

  try {
    const entry = await invoke<ErrorLogEntry>("record_error_log", {
      level,
      source,
      message,
      details,
    });
    notifyListeners();
    return entry;
  } catch {
    return appendFallback();
  }
}

export async function clearErrorLogs(): Promise<void> {
  writeFallbackEntries([]);
  if (isTauriRuntime()) {
    await invoke<boolean>("clear_error_logs");
  }
  notifyListeners();
}

export function formatErrorLogEntryForCopy(entry: ErrorLogEntry): string {
  const occurrences = entry.occurrences ?? 1;
  const repeatSuffix =
    occurrences > 1
      ? entry.first_timestamp && entry.first_timestamp !== entry.timestamp
        ? ` [×${occurrences}, first: ${entry.first_timestamp}]`
        : ` [×${occurrences}]`
      : "";
  const header = `[${entry.timestamp}] [${entry.level.toUpperCase()}] [${entry.source}]${repeatSuffix}`;
  const lines = [header, entry.message];
  if (entry.details && entry.details.trim()) {
    lines.push(`Details:\n${entry.details.trim()}`);
  }
  return lines.join("\n");
}

export async function copyTextToClipboard(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through to legacy textarea copy for restricted/Android webviews.
  }
  try {
    const textarea = document.createElement("textarea");
    textarea.value = text;
    textarea.setAttribute("readonly", "");
    textarea.style.position = "fixed";
    textarea.style.opacity = "0";
    textarea.style.pointerEvents = "none";
    document.body.appendChild(textarea);
    textarea.focus();
    textarea.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(textarea);
    return ok;
  } catch {
    return false;
  }
}

export function installGlobalErrorLogHandlers(): void {
  if (globalHandlersInstalled || typeof window === "undefined") {
    return;
  }
  globalHandlersInstalled = true;
  ensureBackendEventSubscription();

  setApiErrorReporter((source, message, details) => {
    void recordErrorLog({
      level: "error",
      source,
      message,
      details: details ?? null,
    });
  });

  window.addEventListener("error", (event) => {
    const message =
      event.message ||
      (event.error instanceof Error ? event.error.message : String(event.error));
    const detailParts: string[] = [];
    if (event.filename) {
      detailParts.push(
        `${event.filename}:${event.lineno ?? 0}:${event.colno ?? 0}`,
      );
    }
    if (event.error instanceof Error && event.error.stack) {
      detailParts.push(event.error.stack);
    }
    void recordErrorLog({
      level: "error",
      source: "frontend::window",
      message: message || "Uncaught window error",
      details: detailParts.length > 0 ? detailParts.join("\n") : null,
    });
  });

  window.addEventListener("unhandledrejection", (event) => {
    const reason = event.reason;
    const message =
      reason instanceof Error
        ? reason.message
        : typeof reason === "string"
          ? reason
          : "Unhandled promise rejection";
    const details =
      reason instanceof Error
        ? reason.stack ?? null
        : typeof reason === "object" && reason !== null
          ? (() => {
              try {
                return JSON.stringify(reason, null, 2);
              } catch {
                return String(reason);
              }
            })()
          : null;
    void recordErrorLog({
      level: "error",
      source: "frontend::promise",
      message,
      details,
    });
  });
}
