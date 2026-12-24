import { useMemo, useState } from "react";
import { Braces, ChevronDown, ChevronRight, Code2 } from "lucide-react";
import { CodeCopyButton } from "./blockUtils";

function JsonNode({
  label,
  value,
  depth,
}: {
  label?: string;
  value: unknown;
  depth: number;
}) {
  const [open, setOpen] = useState(depth < 2);

  if (value === null) {
    return (
      <div className="leading-relaxed">
        {label !== undefined && (
          <span className="text-violet-300">&quot;{label}&quot;: </span>
        )}
        <span className="text-zinc-500">null</span>
      </div>
    );
  }

  if (typeof value === "boolean") {
    return (
      <div className="leading-relaxed">
        {label !== undefined && (
          <span className="text-violet-300">&quot;{label}&quot;: </span>
        )}
        <span className="text-emerald-300">{String(value)}</span>
      </div>
    );
  }

  if (typeof value === "number") {
    return (
      <div className="leading-relaxed">
        {label !== undefined && (
          <span className="text-violet-300">&quot;{label}&quot;: </span>
        )}
        <span className="text-rose-300 tabular-nums">{value}</span>
      </div>
    );
  }

  if (typeof value === "string") {
    return (
      <div className="leading-relaxed break-words">
        {label !== undefined && (
          <span className="text-violet-300">&quot;{label}&quot;: </span>
        )}
        <span className="text-amber-300">&quot;{value}&quot;</span>
      </div>
    );
  }

  const isArray = Array.isArray(value);
  const entries = isArray
    ? value.map((v, i) => [String(i), v] as const)
    : Object.entries(value as Record<string, unknown>);

  if (entries.length === 0) {
    return (
      <div className="leading-relaxed">
        {label !== undefined && (
          <span className="text-violet-300">&quot;{label}&quot;: </span>
        )}
        <span className="text-zinc-400">{isArray ? "[]" : "{}"}</span>
      </div>
    );
  }

  return (
    <div className="leading-relaxed">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="inline-flex items-center gap-1 text-left hover:text-zinc-100 transition"
      >
        {open ? (
          <ChevronDown className="h-3 w-3 text-zinc-500 shrink-0" aria-hidden="true" />
        ) : (
          <ChevronRight className="h-3 w-3 text-zinc-500 shrink-0" aria-hidden="true" />
        )}
        {label !== undefined && (
          <span className="text-violet-300">&quot;{label}&quot;: </span>
        )}
        <span className="text-zinc-400">
          {isArray
            ? `[${entries.length} item${entries.length === 1 ? "" : "s"}]`
            : `{${entries.length} key${entries.length === 1 ? "" : "s"}}`}
        </span>
      </button>

      {open && (
        <div className="ml-3 pl-3 border-l border-zinc-800/80 space-y-0.5 mt-0.5">
          {entries.map(([k, v]) => (
            <JsonNode
              key={k}
              label={isArray ? k : k}
              value={v}
              depth={depth + 1}
            />
          ))}
        </div>
      )}
    </div>
  );
}

export function JsonTreeBlock({
  code,
  isStreaming,
  compact,
}: {
  code: string;
  isStreaming: boolean;
  compact: boolean;
}) {
  const [userMode, setUserMode] = useState<"tree" | "raw" | null>(null);

  const parsed = useMemo(() => {
    if (isStreaming || code.length > 80_000) return { ok: false as const, value: null };
    try {
      const val = JSON.parse(code) as unknown;
      const isContainer =
        val !== null && (typeof val === "object" || Array.isArray(val));
      return isContainer
        ? { ok: true as const, value: val }
        : { ok: false as const, value: null };
    } catch {
      return { ok: false as const, value: null };
    }
  }, [code, isStreaming]);

  const defaultMode: "tree" | "raw" = parsed.ok && !compact ? "tree" : "raw";
  const activeMode: "tree" | "raw" = parsed.ok ? (userMode ?? defaultMode) : "raw";

  const rootSummary = useMemo(() => {
    if (!parsed.ok) return null;
    if (Array.isArray(parsed.value)) {
      return `${parsed.value.length} item${parsed.value.length === 1 ? "" : "s"}`;
    }
    const count = Object.keys(parsed.value as Record<string, unknown>).length;
    return `${count} key${count === 1 ? "" : "s"}`;
  }, [parsed]);

  return (
    <div className="my-3 first:mt-0 last:mb-0 rounded-xl border border-zinc-800 bg-zinc-950/85 overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 border-b border-zinc-800/90 bg-zinc-900/80 text-[0.6875rem]">
        <div className="flex items-center gap-2 min-w-0">
          <span className="px-1.5 py-0.5 rounded-md border border-zinc-800 bg-zinc-950/70 font-mono text-zinc-400">
            json
          </span>
          {rootSummary && (
            <span className="font-mono text-zinc-500 text-[0.625rem]">
              {rootSummary}
            </span>
          )}
        </div>

        <div className="flex items-center gap-1.5">
          {parsed.ok && (
            <div
              className="inline-flex items-center rounded-full border border-zinc-800 bg-zinc-950/90 p-0.5"
              role="tablist"
              aria-label="JSON view mode"
            >
              <button
                type="button"
                role="tab"
                aria-selected={activeMode === "tree"}
                onClick={() => setUserMode("tree")}
                className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium transition ${
                  activeMode === "tree"
                    ? "bg-violet-500/25 text-violet-200 border border-violet-400/35"
                    : "text-zinc-400 hover:text-zinc-100 border border-transparent"
                }`}
              >
                <Braces className="h-3 w-3" aria-hidden="true" />
                <span>Tree</span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={activeMode === "raw"}
                onClick={() => setUserMode("raw")}
                className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium transition ${
                  activeMode === "raw"
                    ? "bg-zinc-800 text-zinc-100"
                    : "text-zinc-400 hover:text-zinc-100"
                }`}
              >
                <Code2 className="h-3 w-3" aria-hidden="true" />
                <span>Raw</span>
              </button>
            </div>
          )}
          <CodeCopyButton text={code} />
        </div>
      </div>

      {activeMode === "tree" && parsed.ok ? (
        <div className="p-3.5 overflow-x-auto font-mono text-xs text-zinc-200">
          <JsonNode value={parsed.value} depth={0} />
        </div>
      ) : (
        <pre className="overflow-x-auto p-3.5 text-xs leading-relaxed font-mono text-zinc-100">
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}
