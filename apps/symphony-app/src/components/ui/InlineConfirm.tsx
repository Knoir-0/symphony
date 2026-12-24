import { Loader2 } from "lucide-react";

interface InlineConfirmProps {
  prompt?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  busy?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
  variant?: "bar" | "inline";
  className?: string;
}

export function InlineConfirm({
  prompt,
  confirmLabel = "Confirm",
  cancelLabel = "Cancel",
  busy = false,
  onConfirm,
  onCancel,
  variant = "inline",
  className = "",
}: InlineConfirmProps) {
  if (variant === "bar") {
    return (
      <div
        className={`px-4 py-2.5 border-t border-rose-500/25 bg-rose-500/10 flex flex-wrap items-center justify-between gap-2 text-xs ${className}`}
      >
        {prompt && <span className="text-rose-200">{prompt}</span>}
        <div className="flex items-center gap-2 shrink-0">
          <button
            type="button"
            disabled={busy}
            onClick={onConfirm}
            className="inline-flex items-center justify-center gap-1.5 min-h-10 px-4 py-2 rounded-full bg-rose-600 hover:bg-rose-500 disabled:opacity-50 text-white text-xs font-medium transition"
          >
            {busy && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
            {confirmLabel}
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={onCancel}
            className="inline-flex items-center justify-center min-h-10 px-4 py-2 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs transition"
          >
            {cancelLabel}
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className={`inline-flex items-center gap-2 ${className}`}>
      {prompt && <span className="text-[0.6875rem] text-rose-300">{prompt}</span>}
      <button
        type="button"
        disabled={busy}
        onClick={onConfirm}
        className="inline-flex items-center justify-center gap-1 min-h-10 px-4 py-2 rounded-full bg-rose-600 hover:bg-rose-500 disabled:opacity-50 text-white text-xs font-medium transition"
      >
        {busy && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
        {confirmLabel}
      </button>
      <button
        type="button"
        disabled={busy}
        onClick={onCancel}
        className="inline-flex items-center justify-center min-h-10 px-4 py-2 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs transition"
      >
        {cancelLabel}
      </button>
    </div>
  );
}
