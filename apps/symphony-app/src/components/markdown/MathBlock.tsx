import { useEffect, useState } from "react";
import { Code2, Sigma } from "lucide-react";
import { CodeCopyButton } from "./blockUtils";

export function MathBlock({
  code,
  language,
  isStreaming,
}: {
  code: string;
  language: string;
  isStreaming: boolean;
}) {
  const [userMode, setUserMode] = useState<"rendered" | "raw" | null>(null);
  const [html, setHtml] = useState<string | null>(null);

  const activeMode: "rendered" | "raw" = isStreaming
    ? "raw"
    : (userMode ?? "rendered");

  useEffect(() => {
    if (isStreaming || activeMode !== "rendered") return;
    let cancelled = false;

    void (async () => {
      try {
        const [katexMod] = await Promise.all([
          import("katex"),
          import("katex/dist/katex.min.css"),
        ]);
        const rendered = katexMod.default.renderToString(code, {
          displayMode: true,
          throwOnError: false,
          strict: false,
        });
        if (!cancelled) {
          setHtml(rendered);
        }
      } catch {
        if (!cancelled) {
          setHtml(null);
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [code, isStreaming, activeMode]);

  return (
    <div className="my-3 first:mt-0 last:mb-0 rounded-xl border border-zinc-800 bg-zinc-950/85 overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 border-b border-zinc-800/90 bg-zinc-900/80 text-[0.6875rem]">
        <span className="px-1.5 py-0.5 rounded-md border border-zinc-800 bg-zinc-950/70 font-mono text-zinc-400 lowercase">
          {language || "math"}
        </span>

        <div className="flex items-center gap-1.5">
          <div
            className="inline-flex items-center rounded-full border border-zinc-800 bg-zinc-950/90 p-0.5"
            role="tablist"
            aria-label="Math view mode"
          >
            <button
              type="button"
              role="tab"
              aria-selected={activeMode === "rendered"}
              disabled={isStreaming}
              onClick={() => setUserMode("rendered")}
              className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium transition ${
                activeMode === "rendered"
                  ? "bg-violet-500/25 text-violet-200 border border-violet-400/35"
                  : "text-zinc-400 hover:text-zinc-100 border border-transparent disabled:opacity-45"
              }`}
            >
              <Sigma className="h-3 w-3" aria-hidden="true" />
              <span>Rendered</span>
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
              <span>TeX</span>
            </button>
          </div>
          <CodeCopyButton text={code} />
        </div>
      </div>

      {activeMode === "rendered" && html ? (
        <div
          className="p-4 overflow-x-auto text-center text-zinc-100"
          dangerouslySetInnerHTML={{ __html: html }}
        />
      ) : (
        <pre className="overflow-x-auto p-3.5 text-xs leading-relaxed font-mono text-zinc-100">
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}
