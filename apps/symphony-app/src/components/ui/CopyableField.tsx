import { Check, Copy } from "lucide-react";

interface CopyableFieldProps {
  label: string;
  value: string;
  copied: boolean;
  onCopy: () => void;
  title?: string;
  className?: string;
}

export function CopyableField({
  label,
  value,
  copied,
  onCopy,
  title,
  className = "",
}: CopyableFieldProps) {
  return (
    <div
      className={`flex items-center justify-between gap-2 rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-3 py-2 ${className}`}
    >
      <span className="text-zinc-400 shrink-0">{label}</span>
      <button
        type="button"
        onClick={onCopy}
        className="inline-flex items-center gap-1.5 font-mono text-zinc-200 hover:text-violet-300 truncate transition"
        title={title ?? `Copy ${label}`}
      >
        <span className="truncate">{value}</span>
        {copied ? (
          <Check className="h-3.5 w-3.5 text-emerald-400 shrink-0" aria-hidden="true" />
        ) : (
          <Copy className="h-3 w-3 text-zinc-400 shrink-0" aria-hidden="true" />
        )}
      </button>
    </div>
  );
}

interface CopyButtonProps {
  copied: boolean;
  onCopy: () => void;
  label?: string;
  copiedLabel?: string;
  title?: string;
  className?: string;
}

export function CopyButton({
  copied,
  onCopy,
  label,
  copiedLabel = "Copied",
  title = "Copy to clipboard",
  className = "",
}: CopyButtonProps) {
  return (
    <button
      type="button"
      onClick={onCopy}
      title={title}
      aria-label={title}
      className={
        className ||
        "inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 text-zinc-200 text-xs font-medium transition shrink-0"
      }
    >
      {copied ? (
        <Check className="h-3.5 w-3.5 text-emerald-400 shrink-0" aria-hidden="true" />
      ) : (
        <Copy className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
      )}
      {label !== undefined && <span>{copied ? copiedLabel : label}</span>}
    </button>
  );
}
