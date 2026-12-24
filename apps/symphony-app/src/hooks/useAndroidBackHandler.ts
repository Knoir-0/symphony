import { useEffect, useRef, useState } from "react";

export const BACK_PRIORITY = {
  ROOT_FALLBACK: 10,
  MOBILE_DETAIL: 20,
  NESTED_DETAIL: 30,
  INLINE_EDITOR: 40,
  OVERLAY: 50,
  POPOVER: 60,
} as const;

export type BackPriority = (typeof BACK_PRIORITY)[keyof typeof BACK_PRIORITY] | number;

/**
 * Handler invoked when Android's system Back button/gesture fires.
 * Return `false` if the handler chose not to consume the event so lower-priority
 * handlers can run; returning `true` or `void` marks the back press as handled.
 */
export type BackHandler = () => boolean | void;

interface BackEntry {
  id: number;
  priority: number;
  order: number;
  handler: BackHandler;
}

interface AndroidBackBridge {
  setCanGoBack: (canGoBack: boolean) => void;
}

declare global {
  interface Window {
    __SYMPHONY_ANDROID_BACK__?: AndroidBackBridge;
    __symphonyHandleBack?: () => boolean;
  }
}

const entries = new Map<number, BackEntry>();
let nextEntryId = 1;
let nextOrder = 1;
let exitOverrideDepth = 0;
let lastNotifiedCanGoBack: boolean | null = null;

function computeCanGoBack(): boolean {
  if (exitOverrideDepth > 0) {
    return false;
  }
  return entries.size > 0;
}

function syncAndroidBackState(force = false): void {
  if (typeof window === "undefined") return;
  const bridge = window.__SYMPHONY_ANDROID_BACK__;
  if (!bridge || typeof bridge.setCanGoBack !== "function") return;
  const canGoBack = computeCanGoBack();
  if (!force && lastNotifiedCanGoBack === canGoBack) return;
  lastNotifiedCanGoBack = canGoBack;
  try {
    bridge.setCanGoBack(canGoBack);
  } catch {
    // Ignore transient WebView bridge errors during teardown.
  }
}

function dispatchAndroidBack(): boolean {
  if (exitOverrideDepth > 0) {
    return false;
  }
  if (entries.size === 0) {
    syncAndroidBackState(true);
    return false;
  }

  const ordered = Array.from(entries.values()).sort((a, b) => {
    if (b.priority !== a.priority) return b.priority - a.priority;
    return b.order - a.order;
  });

  for (const entry of ordered) {
    try {
      const result = entry.handler();
      if (result !== false) {
        return true;
      }
    } catch {
      // Continue to lower-priority handlers if a handler throws.
    }
  }

  syncAndroidBackState(true);
  return false;
}

if (typeof window !== "undefined") {
  window.__symphonyHandleBack = dispatchAndroidBack;
}

/**
 * Registers a back handler while `enabled` is true.
 * Handlers execute in descending `priority` order, then LIFO registration order.
 */
export function useAndroidBackHandler(
  enabled: boolean,
  handler: BackHandler,
  priority: BackPriority = BACK_PRIORITY.MOBILE_DETAIL,
): void {
  const handlerRef = useRef<BackHandler>(handler);
  handlerRef.current = handler;

  useEffect(() => {
    if (!enabled) return;

    const id = nextEntryId++;
    const order = nextOrder++;
    entries.set(id, {
      id,
      priority,
      order,
      handler: () => handlerRef.current(),
    });
    syncAndroidBackState();

    return () => {
      entries.delete(id);
      syncAndroidBackState();
    };
  }, [enabled, priority]);
}

/**
 * When `active` is true, forces `canGoBack` to `false` so pressing Android Back
 * exits the app directly (e.g. when the mobile navigation drawer is open).
 */
export function useAndroidBackExitOverride(active: boolean): void {
  useEffect(() => {
    if (!active) return;
    exitOverrideDepth += 1;
    syncAndroidBackState();
    return () => {
      exitOverrideDepth = Math.max(0, exitOverrideDepth - 1);
      syncAndroidBackState();
    };
  }, [active]);
}

/**
 * Reactive media-query helper for viewport-gated mobile back handlers
 * (e.g. `(max-width: 767px)` for `< md`, `(max-width: 1023px)` for `< lg`).
 */
export function useMediaQuery(query: string): boolean {
  const [matches, setMatches] = useState<boolean>(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return false;
    }
    return window.matchMedia(query).matches;
  });

  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const mql = window.matchMedia(query);
    const onChange = (event: MediaQueryListEvent) => setMatches(event.matches);
    setMatches(mql.matches);
    if (typeof mql.addEventListener === "function") {
      mql.addEventListener("change", onChange);
      return () => mql.removeEventListener("change", onChange);
    }
    mql.addListener(onChange);
    return () => mql.removeListener(onChange);
  }, [query]);

  return matches;
}
