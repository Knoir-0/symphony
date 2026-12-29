import { invoke } from "@tauri-apps/api/core";

export const CHAT_DELTA_EVENT = "symphony://chat-delta";
export const CHAT_TITLE_UPDATED_EVENT = "symphony://chat-title-updated";
export const CHAT_TOOL_EVENT = "symphony://chat-tool";
export const CHAT_STATE_EVENT = "symphony://chat-state";
export const AUTOMATION_UPDATED_EVENT = "symphony://automation-updated";
export const WORKSPACE_MEMORIES_UPDATED_EVENT =
  "symphony://workspace-memories-updated";
export const PERMISSIONS_UPDATED_EVENT = "symphony://permissions-updated";
export const ERROR_LOG_UPDATED_EVENT = "symphony://error-log-updated";
export const NOTIFICATIONS_UPDATED_EVENT = "symphony://notifications-updated";
export const NOTIFICATION_NAVIGATE_EVENT = "symphony://notification-navigate";

type ApiErrorReporter = (
  source: string,
  message: string,
  details?: string | null,
) => void;

let apiErrorReporter: ApiErrorReporter | null = null;

export function setApiErrorReporter(reporter: ApiErrorReporter): void {
  apiErrorReporter = reporter;
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function openDevtools(): Promise<void> {
  if (!import.meta.env.DEV || !isTauriRuntime()) return;
  await invoke("open_devtools");
}

export async function openExternalUrl(url: string): Promise<void> {
  if (isTauriRuntime()) {
    await invoke("open_external_url", { url });
    return;
  }
  const opened = window.open(url, "_blank", "noopener,noreferrer");
  if (!opened) {
    throw new Error("Browser blocked opening the link.");
  }
}

export function formatBytes(bytes: number): string {
  if (bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const idx = Math.min(
    Math.floor(Math.log(bytes) / Math.log(1024)),
    units.length - 1,
  );
  const val = bytes / 1024 ** idx;
  return `${val >= 10 ? val.toFixed(1) : val.toFixed(2)} ${units[idx]}`;
}

export async function daemonFetch<T>(
  daemonPort: number,
  path: string,
  init?: RequestInit,
): Promise<T> {
  const method = (init?.method ?? "GET").toUpperCase();
  const isErrorLogPath = path.startsWith("/v1/logs/errors");
  let resp: Response;
  try {
    resp = await fetch(`http://127.0.0.1:${daemonPort}${path}`, {
      ...init,
      headers: {
        "Content-Type": "application/json",
        ...(init?.headers ?? {}),
      },
    });
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (!isErrorLogPath) {
      apiErrorReporter?.(
        "daemon::http",
        msg || `Network request failed (${method} ${path})`,
        `${method} http://127.0.0.1:${daemonPort}${path}`,
      );
    }
    throw err;
  }
  if (!resp.ok) {
    let msg = `HTTP ${resp.status}`;
    try {
      const body = (await resp.json()) as { error?: string };
      if (body.error) msg = body.error;
    } catch {
      // ignore parse errors
    }
    if (!isErrorLogPath) {
      apiErrorReporter?.(
        "daemon::http",
        msg,
        `${method} ${path} (HTTP ${resp.status})`,
      );
    }
    throw new Error(msg);
  }
  return (await resp.json()) as T;
}

