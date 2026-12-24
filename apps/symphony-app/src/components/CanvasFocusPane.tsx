import { useEffect, useState } from "react";
import {
  ArrowLeft,
  Check,
  ChevronLeft,
  ChevronRight,
  Code2,
  Copy,
  Eye,
  Loader2,
  Monitor,
  RotateCcw,
  ShieldCheck,
  Smartphone,
} from "lucide-react";
import {
  HtmlPreviewFrame,
  type HtmlPreviewItem,
} from "./HtmlPreviewFrame";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
} from "../hooks/useAndroidBackHandler";

interface CanvasFocusPaneProps {
  items: HtmlPreviewItem[];
  activeIndex: number;
  isGenerating: boolean;
  onSelectIndex: (index: number) => void;
  onClose: () => void;
}

export function CanvasFocusPane({
  items,
  activeIndex,
  isGenerating,
  onSelectIndex,
  onClose,
}: CanvasFocusPaneProps) {
  const [viewMode, setViewMode] = useState<"preview" | "code">("preview");
  const [viewport, setViewport] = useState<"full" | "mobile">("full");
  const [resetCounter, setResetCounter] = useState(0);
  const [copied, setCopied] = useState(false);

  const safeIndex = Math.max(0, Math.min(activeIndex, items.length - 1));
  const current = items[safeIndex];

  useAndroidBackHandler(
    Boolean(current),
    () => {
      onClose();
    },
    BACK_PRIORITY.OVERLAY,
  );

  useEffect(() => {
    function handleKeyDown(e: KeyboardEvent) {
      if (e.key !== "Escape") {
        return;
      }
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "TEXTAREA" ||
          target.tagName === "INPUT" ||
          target.isContentEditable)
      ) {
        return;
      }
      onClose();
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [onClose]);

  if (!current) {
    return null;
  }

  function handleCopy() {
    if (navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(current.code);
    }
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1800);
  }

  return (
    <div className="flex-1 min-h-0 flex flex-col bg-zinc-950">
      {/* Full-bleed Canvas Stage (zero top chrome) */}
      <div className="flex-1 min-h-0 w-full flex justify-center overflow-hidden bg-zinc-950">
        <div
          className={`h-full w-full transition-[max-width] duration-200 flex flex-col min-h-0 ${
            viewport === "mobile"
              ? "max-w-[390px] border-x border-zinc-800/90 shadow-2xl shadow-black/40"
              : ""
          }`}
        >
          {viewMode === "preview" ? (
            <HtmlPreviewFrame
              code={current.code}
              language={current.language}
              fillHeight
              resetCounter={resetCounter}
            />
          ) : (
            <div className="flex-1 min-h-0 overflow-auto p-4 bg-zinc-950">
              <pre className="text-xs leading-relaxed font-mono text-zinc-100 whitespace-pre-wrap break-words">
                <code>{current.code}</code>
              </pre>
            </div>
          )}
        </div>
      </div>

      {/* Compact Live Streaming Banner (appears above control dock while generating) */}
      {isGenerating && (
        <div className="shrink-0 border-t border-zinc-800/80 bg-zinc-900/90 px-3 sm:px-6 py-1.5">
          <div className="max-w-3xl mx-auto flex items-center justify-between gap-2 text-xs">
            <span className="inline-flex items-center gap-2 text-violet-300 font-medium min-w-0">
              <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" aria-hidden="true" />
              <span className="truncate">
                Generating update… canvas will refresh automatically
              </span>
            </span>
            <button
              type="button"
              onClick={onClose}
              className="shrink-0 text-zinc-400 hover:text-zinc-100 font-medium transition"
            >
              View chat
            </button>
          </div>
        </div>
      )}

      {/* Bottom Control Dock (anchored directly above the pinned composer) */}
      <div className="shrink-0 border-t border-zinc-800/90 bg-zinc-950/95 px-3 sm:px-6 py-1.5">
        <div className="max-w-3xl mx-auto flex flex-wrap items-center justify-between gap-2 text-xs">
          {/* Left: Back to Chat + Pager + Title */}
          <div className="flex items-center gap-1.5 min-w-0">
            <button
              type="button"
              onClick={onClose}
              className="inline-flex items-center gap-1 px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-100 font-medium transition shrink-0"
              title="Return to chat stream (Esc)"
            >
              <ArrowLeft className="h-3.5 w-3.5" aria-hidden="true" />
              <span>Chat</span>
            </button>

            {items.length > 1 && (
              <div className="inline-flex items-center rounded-full border border-zinc-800 bg-zinc-900/90 p-0.5 shrink-0">
                <button
                  type="button"
                  disabled={safeIndex <= 0}
                  onClick={() => onSelectIndex(safeIndex - 1)}
                  className="p-0.5 rounded-full text-zinc-300 hover:bg-zinc-800 disabled:opacity-35 disabled:cursor-not-allowed transition"
                  title="Previous mockup"
                  aria-label="Previous mockup"
                >
                  <ChevronLeft className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
                <span className="px-1.5 font-mono text-[0.6875rem] text-zinc-400 tabular-nums">
                  {safeIndex + 1}/{items.length}
                </span>
                <button
                  type="button"
                  disabled={safeIndex >= items.length - 1}
                  onClick={() => onSelectIndex(safeIndex + 1)}
                  className="p-0.5 rounded-full text-zinc-300 hover:bg-zinc-800 disabled:opacity-35 disabled:cursor-not-allowed transition"
                  title="Next mockup"
                  aria-label="Next mockup"
                >
                  <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
              </div>
            )}

            <span
              title={current.title}
              className="hidden sm:inline text-zinc-400 truncate max-w-[200px]"
            >
              {current.title}
            </span>

            <span
              className="hidden md:inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-zinc-900 border border-zinc-800/80 text-zinc-400 text-[0.625rem] shrink-0"
              title="Sandboxed iframe (no Tauri IPC, offline CSP)"
            >
              <ShieldCheck className="h-3 w-3 text-emerald-400" aria-hidden="true" />
              <span>sandboxed</span>
            </span>
          </div>

          {/* Right: Viewport + Preview/Code + Copy + Reset */}
          <div className="flex items-center gap-1.5 shrink-0">
            <div
              className="hidden sm:inline-flex items-center rounded-full border border-zinc-800 bg-zinc-900/90 p-0.5"
              role="group"
              aria-label="Canvas viewport width"
            >
              <button
                type="button"
                onClick={() => setViewport("full")}
                className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium transition ${
                  viewport === "full"
                    ? "bg-zinc-800 text-zinc-100"
                    : "text-zinc-400 hover:text-zinc-200"
                }`}
                title="Full width"
              >
                <Monitor className="h-3 w-3" aria-hidden="true" />
                <span>Full</span>
              </button>
              <button
                type="button"
                onClick={() => setViewport("mobile")}
                className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium transition ${
                  viewport === "mobile"
                    ? "bg-zinc-800 text-zinc-100"
                    : "text-zinc-400 hover:text-zinc-200"
                }`}
                title="Mobile width (390px)"
              >
                <Smartphone className="h-3 w-3" aria-hidden="true" />
                <span>390px</span>
              </button>
            </div>

            <button
              type="button"
              onClick={() =>
                setViewMode((m) => (m === "preview" ? "code" : "preview"))
              }
              className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-full border text-[0.6875rem] font-medium transition ${
                viewMode === "code"
                  ? "border-violet-500/60 bg-violet-600 text-white"
                  : "border-zinc-800 bg-zinc-900 text-zinc-300 hover:text-zinc-100 hover:bg-zinc-800"
              }`}
              title={viewMode === "preview" ? "View HTML source" : "Show live preview"}
            >
              {viewMode === "preview" ? (
                <>
                  <Code2 className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Code</span>
                </>
              ) : (
                <>
                  <Eye className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Preview</span>
                </>
              )}
            </button>

            <button
              type="button"
              onClick={handleCopy}
              className="inline-flex items-center gap-1 px-2 py-1 rounded-full border border-zinc-800 bg-zinc-900 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 transition"
              title="Copy HTML"
              aria-label="Copy HTML"
            >
              {copied ? (
                <Check className="h-3.5 w-3.5 text-emerald-400" aria-hidden="true" />
              ) : (
                <Copy className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>

            {viewMode === "preview" && (
              <button
                type="button"
                onClick={() => setResetCounter((c) => c + 1)}
                className="inline-flex items-center gap-1 px-2 py-1 rounded-full border border-zinc-800 bg-zinc-900 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 transition"
                title="Reset interactive preview"
                aria-label="Reset interactive preview"
              >
                <RotateCcw className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
