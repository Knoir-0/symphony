import { useState } from "react";
import { Check, Copy } from "lucide-react";

export interface ParsedFenceMeta {
  path?: string;
  title?: string;
}

/**
 * Parses optional `path=...`, `file=...`, or `title=...` metadata from a fenced
 * code block's info string (e.g. ```rust path=crates/symphony-idle/src/lib.rs).
 */
export function parseFenceMeta(meta?: string | null): ParsedFenceMeta {
  if (!meta) return {};
  const result: ParsedFenceMeta = {};
  const regex = /\b(path|file|filename|title)=(?:"([^"]+)"|'([^']+)'|(\S+))/gi;
  let match: RegExpExecArray | null;
  while ((match = regex.exec(meta)) !== null) {
    const key = match[1].toLowerCase();
    const val = (match[2] ?? match[3] ?? match[4] ?? "").trim();
    if (!val) continue;
    if (key === "title") {
      result.title = val;
    } else if (!result.path) {
      result.path = val;
    }
  }
  return result;
}

export function CodeCopyButton({
  text,
  label = "Copy",
}: {
  text: string;
  label?: string;
}) {
  const [copied, setCopied] = useState(false);

  function handleCopy() {
    if (navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(text);
    }
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1800);
  }

  return (
    <button
      type="button"
      onClick={handleCopy}
      className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition"
      title={`Copy ${label.toLowerCase()}`}
    >
      {copied ? (
        <>
          <Check className="h-3 w-3 text-emerald-400" aria-hidden="true" />
          <span className="text-emerald-300">Copied</span>
        </>
      ) : (
        <>
          <Copy className="h-3 w-3" aria-hidden="true" />
          <span>{label}</span>
        </>
      )}
    </button>
  );
}
