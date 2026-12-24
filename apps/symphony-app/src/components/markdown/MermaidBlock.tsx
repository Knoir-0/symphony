import { useEffect, useId, useState } from "react";
import { AlertCircle, Code2, Eye, Loader2, Maximize2 } from "lucide-react";
import { CodeCopyButton } from "./blockUtils";

function readThemePalette() {
  const styles = getComputedStyle(document.documentElement);
  const isDark = document.documentElement.classList.contains("dark");
  const get = (v: string, fallback: string) =>
    styles.getPropertyValue(v).trim() || fallback;

  return {
    isDark,
    bg: get("--color-zinc-950", isDark ? "rgb(9 9 11)" : "rgb(211 211 217)"),
    surface: get("--color-zinc-900", isDark ? "rgb(24 24 27)" : "rgb(224 224 229)"),
    border: get("--color-zinc-700", isDark ? "rgb(63 63 70)" : "rgb(174 174 184)"),
    text: get("--color-zinc-100", isDark ? "rgb(244 244 245)" : "rgb(21 21 25)"),
    muted: get("--color-zinc-400", isDark ? "rgb(161 161 170)" : "rgb(60 60 69)"),
    violet: get("--color-violet-500", "rgb(124 58 237)"),
    violetSoft: get("--color-violet-950", isDark ? "rgb(38 22 64)" : "rgb(220 211 238)"),
  };
}

export function MermaidBlock({
  code,
  isStreaming,
  compact,
  onExpandSvg,
}: {
  code: string;
  isStreaming: boolean;
  compact: boolean;
  onExpandSvg?: (svg: string) => void;
}) {
  const rawId = useId();
  const [userMode, setUserMode] = useState<"diagram" | "code" | null>(null);
  const [svg, setSvg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [themeRevision, setThemeRevision] = useState(0);

  const defaultMode: "diagram" | "code" = !isStreaming && !compact ? "diagram" : "code";
  const activeMode: "diagram" | "code" = isStreaming ? "code" : (userMode ?? defaultMode);

  useEffect(() => {
    const observer = new MutationObserver(() => {
      setThemeRevision((n) => n + 1);
    });
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["class", "data-accent", "data-palette"],
    });
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    if (isStreaming || activeMode !== "diagram") {
      return;
    }

    let cancelled = false;
    setLoading(true);
    setError(null);

    void (async () => {
      try {
        const mod = await import("mermaid");
        const mermaid = mod.default;
        const palette = readThemePalette();
        mermaid.initialize({
          startOnLoad: false,
          securityLevel: "strict",
          theme: "base",
          themeVariables: {
            darkMode: palette.isDark,
            background: "transparent",
            primaryColor: palette.violetSoft,
            primaryTextColor: palette.text,
            primaryBorderColor: palette.violet,
            secondaryColor: palette.surface,
            secondaryTextColor: palette.text,
            secondaryBorderColor: palette.border,
            tertiaryColor: palette.bg,
            lineColor: palette.muted,
            textColor: palette.text,
            mainBkg: palette.surface,
            nodeBorder: palette.border,
            clusterBkg: palette.surface,
            clusterBorder: palette.border,
            fontFamily:
              'ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif',
            fontSize: "13px",
          },
        });

        const safeId = `sym-mmd-${rawId.replace(/[^a-zA-Z0-9_-]/g, "")}-${themeRevision}`;
        const rendered = await mermaid.render(safeId, code);
        if (!cancelled) {
          setSvg(rendered.svg);
          setError(null);
        }
      } catch (err) {
        if (!cancelled) {
          setSvg(null);
          setError(err instanceof Error ? err.message : "Failed to render Mermaid diagram");
        }
      } finally {
        if (!cancelled) {
          setLoading(false);
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [code, isStreaming, activeMode, rawId, themeRevision]);

  return (
    <div className="my-3 first:mt-0 last:mb-0 rounded-xl border border-zinc-800 bg-zinc-950/85 overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 border-b border-zinc-800/90 bg-zinc-900/80 text-[0.6875rem]">
        <span className="px-1.5 py-0.5 rounded-md border border-zinc-800 bg-zinc-950/70 font-mono text-zinc-400">
          mermaid
        </span>

        <div className="flex items-center gap-1.5">
          <div
            className="inline-flex items-center rounded-full border border-zinc-800 bg-zinc-950/90 p-0.5"
            role="tablist"
            aria-label="Mermaid block view mode"
          >
            <button
              type="button"
              role="tab"
              aria-selected={activeMode === "diagram"}
              disabled={isStreaming}
              onClick={() => setUserMode("diagram")}
              className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium transition ${
                activeMode === "diagram"
                  ? "bg-violet-500/25 text-violet-200 border border-violet-400/35"
                  : "text-zinc-400 hover:text-zinc-100 border border-transparent disabled:opacity-45"
              }`}
            >
              <Eye className="h-3 w-3" aria-hidden="true" />
              <span>Diagram</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={activeMode === "code"}
              onClick={() => setUserMode("code")}
              className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium transition ${
                activeMode === "code"
                  ? "bg-zinc-800 text-zinc-100"
                  : "text-zinc-400 hover:text-zinc-100"
              }`}
            >
              <Code2 className="h-3 w-3" aria-hidden="true" />
              <span>Code</span>
            </button>
          </div>

          {svg && !isStreaming && onExpandSvg && (
            <button
              type="button"
              onClick={() => onExpandSvg(svg)}
              className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-full text-zinc-300 hover:text-white hover:bg-violet-600/80 transition"
              title="Expand diagram to Canvas Focus"
            >
              <Maximize2 className="h-3 w-3" aria-hidden="true" />
              <span>Expand</span>
            </button>
          )}

          <CodeCopyButton text={code} />
        </div>
      </div>

      {activeMode === "diagram" ? (
        <div className="p-4 overflow-x-auto bg-zinc-950/60">
          {loading ? (
            <div className="flex items-center justify-center gap-2 py-6 text-xs text-zinc-400">
              <Loader2 className="h-3.5 w-3.5 animate-spin text-violet-400" aria-hidden="true" />
              <span>Rendering diagram…</span>
            </div>
          ) : error ? (
            <div className="space-y-2">
              <div className="flex items-center gap-1.5 text-xs text-amber-300">
                <AlertCircle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>Could not render Mermaid diagram — showing source.</span>
              </div>
              <pre className="overflow-x-auto p-3 rounded-lg border border-zinc-800 bg-zinc-900/60 text-xs leading-relaxed font-mono text-zinc-200">
                <code>{code}</code>
              </pre>
            </div>
          ) : svg ? (
            <div
              className="flex justify-center [&_svg]:max-w-full [&_svg]:h-auto"
              dangerouslySetInnerHTML={{ __html: svg }}
            />
          ) : null}
        </div>
      ) : (
        <pre className="overflow-x-auto p-3.5 text-xs leading-relaxed font-mono text-zinc-100">
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}
