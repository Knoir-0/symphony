import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from "react";
import { AlertCircle, AlertTriangle, CheckCircle2, Info, X } from "lucide-react";

export type ToastVariant = "success" | "info" | "warning" | "error";

export interface ToastOptions {
  /** Override auto-dismiss duration in ms. Pass `null` to keep sticky. */
  durationMs?: number | null;
  /** Optional stable key for deduplicating updates to the same notification. */
  id?: string;
}

export interface ToastApi {
  show: (variant: ToastVariant, message: string, options?: ToastOptions) => string;
  success: (message: string, options?: ToastOptions) => string;
  info: (message: string, options?: ToastOptions) => string;
  warning: (message: string, options?: ToastOptions) => string;
  error: (message: string, options?: ToastOptions) => string;
  dismiss: (id: string) => void;
  clear: () => void;
}

interface ToastItem {
  id: string;
  variant: ToastVariant;
  message: string;
  durationMs: number | null;
  resetKey: number;
  exiting: boolean;
}

const MAX_VISIBLE_TOASTS = 3;
const DEFAULT_AUTO_DISMISS_MS = 4000;
const EXIT_ANIMATION_MS = 160;
const SWIPE_DISMISS_THRESHOLD_PX = -28;

const VARIANT_STYLES: Record<
  ToastVariant,
  {
    border: string;
    rail: string;
    iconWrap: string;
    progress: string;
  }
> = {
  success: {
    border: "border-emerald-500/30",
    rail: "bg-emerald-400",
    iconWrap: "bg-emerald-500/15 text-emerald-300",
    progress: "bg-emerald-400/70",
  },
  info: {
    border: "border-violet-400/35",
    rail: "bg-violet-400",
    iconWrap: "bg-violet-500/15 text-violet-300",
    progress: "bg-violet-400/75",
  },
  warning: {
    border: "border-amber-500/30",
    rail: "bg-amber-400",
    iconWrap: "bg-amber-500/15 text-amber-300",
    progress: "bg-amber-400/70",
  },
  error: {
    border: "border-rose-500/35",
    rail: "bg-rose-400",
    iconWrap: "bg-rose-500/15 text-rose-300",
    progress: "bg-rose-400/70",
  },
};

const ToastContext = createContext<ToastApi | null>(null);

function ToastCard({
  item,
  onDismiss,
}: {
  item: ToastItem;
  onDismiss: (id: string) => void;
}) {
  const styles = VARIANT_STYLES[item.variant];
  const Icon =
    item.variant === "success"
      ? CheckCircle2
      : item.variant === "info"
        ? Info
        : item.variant === "warning"
          ? AlertTriangle
          : AlertCircle;

  const [paused, setPaused] = useState(false);
  const [dragY, setDragY] = useState(0);
  const [dragging, setDragging] = useState(false);

  const remainingMsRef = useRef<number>(item.durationMs ?? 0);
  const startedAtRef = useRef<number>(0);
  const touchStartYRef = useRef<number | null>(null);
  const pointerIdRef = useRef<number | null>(null);

  // Reset remaining duration whenever the toast is newly created or refreshed
  useEffect(() => {
    remainingMsRef.current = item.durationMs ?? 0;
  }, [item.durationMs, item.resetKey]);

  // Pause-aware auto-dismiss timer (works even when prefers-reduced-motion disables animations)
  useEffect(() => {
    if (item.durationMs === null || item.exiting || paused) {
      return;
    }
    const remaining = Math.max(0, remainingMsRef.current);
    startedAtRef.current = Date.now();
    const timer = window.setTimeout(() => {
      onDismiss(item.id);
    }, remaining);

    return () => {
      window.clearTimeout(timer);
      const elapsed = Date.now() - startedAtRef.current;
      remainingMsRef.current = Math.max(0, remainingMsRef.current - elapsed);
    };
  }, [item.id, item.durationMs, item.exiting, item.resetKey, paused, onDismiss]);

  const handlePointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    // Only hijack swipe-up on touch pointers so desktop users can select/copy error text
    if (e.pointerType !== "touch") return;
    if ((e.target as HTMLElement).closest("button")) return;
    touchStartYRef.current = e.clientY;
    pointerIdRef.current = e.pointerId;
    setDragging(true);
    setPaused(true);
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // Ignore if pointer capture is unavailable
    }
  };

  const handlePointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (touchStartYRef.current === null || pointerIdRef.current !== e.pointerId) {
      return;
    }
    const delta = Math.min(0, e.clientY - touchStartYRef.current);
    setDragY(delta);
  };

  const finishTouchDrag = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (touchStartYRef.current === null || pointerIdRef.current !== e.pointerId) {
      return;
    }
    const finalDelta = Math.min(0, e.clientY - touchStartYRef.current);
    touchStartYRef.current = null;
    pointerIdRef.current = null;
    setDragging(false);

    if (finalDelta <= SWIPE_DISMISS_THRESHOLD_PX) {
      onDismiss(item.id);
    } else {
      setDragY(0);
      setPaused(false);
    }
  };

  const dragStyle =
    dragY < 0
      ? {
          transform: `translateY(${dragY}px)`,
          opacity: Math.max(0.25, 1 + dragY / 80),
          transition: dragging ? "none" : "transform 160ms ease, opacity 160ms ease",
        }
      : dragging
        ? undefined
        : {
            transition: "transform 160ms ease, opacity 160ms ease",
          };

  return (
    <div
      role={item.variant === "error" ? "alert" : "status"}
      aria-live={item.variant === "error" ? "assertive" : "polite"}
      onMouseEnter={() => setPaused(true)}
      onMouseLeave={() => setPaused(false)}
      onFocus={() => setPaused(true)}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
          setPaused(false);
        }
      }}
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={finishTouchDrag}
      onPointerCancel={finishTouchDrag}
      style={dragStyle}
      className={`pointer-events-auto relative w-full max-w-[420px] md:max-w-none overflow-hidden rounded-xl border bg-zinc-900/95 backdrop-blur-md shadow-2xl shadow-black/35 text-zinc-100 touch-pan-x ${styles.border} ${
        item.exiting ? "symphony-toast-exit" : "symphony-toast-enter"
      }`}
    >
      <span
        aria-hidden="true"
        className={`absolute left-0 top-0 bottom-0 w-[3px] ${styles.rail}`}
      />
      <div className="flex items-start gap-2.5 pl-3.5 pr-2.5 py-2.5">
        <div
          className={`h-6 w-6 rounded-lg shrink-0 flex items-center justify-center mt-0.5 ${styles.iconWrap}`}
        >
          <Icon className="h-3.5 w-3.5" />
        </div>
        <div className="flex-1 min-w-0 text-xs leading-relaxed pt-0.5 break-words text-zinc-100">
          {item.message}
        </div>
        <button
          type="button"
          onClick={() => onDismiss(item.id)}
          aria-label={`Dismiss ${item.variant} notification`}
          className="touch-target h-8 w-8 -mr-1 -mt-0.5 rounded-full shrink-0 flex items-center justify-center text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition"
        >
          <X className="h-3.5 w-3.5" aria-hidden="true" />
        </button>
      </div>
      {item.durationMs !== null && (
        <div
          aria-hidden="true"
          className="h-[2px] w-full bg-transparent overflow-hidden"
        >
          <div
            key={item.resetKey}
            className={`h-full w-full origin-left symphony-toast-progress ${styles.progress}`}
            style={{
              animationDuration: `${item.durationMs}ms`,
              animationPlayState: paused || item.exiting ? "paused" : "running",
            }}
          />
        </div>
      )}
    </div>
  );
}

export function ToastProvider({ children }: { children: ReactNode }) {
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const seqRef = useRef(1);
  const exitTimersRef = useRef<Map<string, number>>(new Map());

  useEffect(() => {
    const timers = exitTimersRef.current;
    return () => {
      for (const timer of timers.values()) {
        window.clearTimeout(timer);
      }
      timers.clear();
    };
  }, []);

  const dismiss = useCallback((id: string) => {
    setToasts((prev) => {
      const target = prev.find((t) => t.id === id);
      if (!target || target.exiting) return prev;
      return prev.map((t) => (t.id === id ? { ...t, exiting: true } : t));
    });

    if (exitTimersRef.current.has(id)) return;
    const timer = window.setTimeout(() => {
      exitTimersRef.current.delete(id);
      setToasts((prev) => prev.filter((t) => t.id !== id));
    }, EXIT_ANIMATION_MS);
    exitTimersRef.current.set(id, timer);
  }, []);

  const clear = useCallback(() => {
    for (const timer of exitTimersRef.current.values()) {
      window.clearTimeout(timer);
    }
    exitTimersRef.current.clear();
    setToasts([]);
  }, []);

  const show = useCallback(
    (variant: ToastVariant, rawMessage: string, options?: ToastOptions): string => {
      const message = rawMessage.trim();
      if (!message) return "";

      const defaultDuration =
        variant === "success" || variant === "info" ? DEFAULT_AUTO_DISMISS_MS : null;
      const durationMs =
        options && "durationMs" in options
          ? (options.durationMs ?? null)
          : defaultDuration;

      const generatedId = options?.id ?? `toast-${seqRef.current++}`;
      let resolvedId = generatedId;

      setToasts((prev) => {
        const active = prev.filter((t) => !t.exiting);

        // Deduplicate by explicit id or identical active variant+message
        const existingIdx = active.findIndex((t) =>
          options?.id
            ? t.id === options.id
            : t.variant === variant && t.message === message,
        );

        if (existingIdx !== -1) {
          const existing = active[existingIdx];
          resolvedId = existing.id;
          const refreshed: ToastItem = {
            ...existing,
            variant,
            message,
            durationMs,
            resetKey: existing.resetKey + 1,
            exiting: false,
          };
          const remaining = prev.filter((t) => t.id !== existing.id);
          return [refreshed, ...remaining];
        }

        const nextItem: ToastItem = {
          id: generatedId,
          variant,
          message,
          durationMs,
          resetKey: 1,
          exiting: false,
        };

        const nextActive = [nextItem, ...active];
        if (nextActive.length <= MAX_VISIBLE_TOASTS) {
          const exiting = prev.filter((t) => t.exiting);
          return [...nextActive, ...exiting];
        }

        // Evict oldest auto-dismissible toast first; otherwise oldest overall
        let evictIdx = -1;
        for (let i = nextActive.length - 1; i >= 1; i--) {
          if (nextActive[i].durationMs !== null) {
            evictIdx = i;
            break;
          }
        }
        if (evictIdx === -1) {
          evictIdx = nextActive.length - 1;
        }

        const kept = nextActive.filter((_, idx) => idx !== evictIdx);
        const exiting = prev.filter((t) => t.exiting);
        return [...kept, ...exiting];
      });

      return resolvedId;
    },
    [],
  );

  const api = useMemo<ToastApi>(
    () => ({
      show,
      success: (message, options) => show("success", message, options),
      info: (message, options) => show("info", message, options),
      warning: (message, options) => show("warning", message, options),
      error: (message, options) => show("error", message, options),
      dismiss,
      clear,
    }),
    [show, dismiss, clear],
  );

  return (
    <ToastContext.Provider value={api}>
      {children}
      {toasts.length > 0 && (
        <div
          role="region"
          aria-label="Notifications"
          className="pointer-events-none fixed z-[60] top-[calc(max(0.75rem,env(safe-area-inset-top),var(--android-inset-top,0px))+3.5rem)] inset-x-3 flex flex-col items-center gap-2 md:inset-x-auto md:top-4 md:right-4 md:w-[360px] md:max-w-[calc(100vw-2rem)] md:items-stretch"
        >
          {toasts.map((item) => (
            <ToastCard key={item.id} item={item} onDismiss={dismiss} />
          ))}
        </div>
      )}
    </ToastContext.Provider>
  );
}

export function useToast(): ToastApi {
  const ctx = useContext(ToastContext);
  if (!ctx) {
    throw new Error("useToast must be used within a ToastProvider");
  }
  return ctx;
}
