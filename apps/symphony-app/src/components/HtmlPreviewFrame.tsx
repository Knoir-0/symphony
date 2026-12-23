import { useEffect, useId, useMemo, useRef, useState } from "react";

const PREVIEW_CSP =
  "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data: blob:; font-src data:; form-action 'none'; base-uri 'none';";

export const PREVIEWABLE_HTML_LANGUAGES = new Set([
  "html",
  "htm",
  "svg",
  "html-preview",
]);

/**
 * Determines whether a previewable HTML/SVG block should auto-render in Preview
 * mode by default. Always auto-previews `html-preview` and `svg`; for plain
 * `html`/`htm`, auto-previews full documents or interactive widgets while
 * defaulting short markup snippets to Code mode (with an opt-in Preview tab).
 */
export function shouldAutoPreviewHtml(language: string, code: string): boolean {
  const lang = language.toLowerCase();
  if (lang === "html-preview" || lang === "svg") {
    return true;
  }
  if (lang !== "html" && lang !== "htm") {
    return false;
  }
  const trimmed = code.trim();
  if (
    /<!doctype\s+html/i.test(trimmed) ||
    /<html[\s>]/i.test(trimmed) ||
    /<style[\s>]/i.test(trimmed) ||
    /<script[\s>]/i.test(trimmed)
  ) {
    return true;
  }
  return trimmed.split("\n").length >= 10;
}

export interface HtmlPreviewItem {
  id: string;
  code: string;
  language: string;
  title: string;
}

const MIN_FRAME_HEIGHT = 88;
const MAX_FRAME_HEIGHT = 460;
const COMPACT_MAX_FRAME_HEIGHT = 320;

export function extractPreviewTitle(
  code: string,
  language: string,
  fallbackIndex: number,
): string {
  const titleMatch = /<title[^>]*>([\s\S]*?)<\/title>/i.exec(code);
  if (titleMatch) {
    const clean = titleMatch[1].replace(/\s+/g, " ").trim();
    if (clean.length > 0) {
      return clean.slice(0, 48);
    }
  }
  const headingMatch = /<h[1-3][^>]*>([\s\S]*?)<\/h[1-3]>/i.exec(code);
  if (headingMatch) {
    const clean = headingMatch[1]
      .replace(/<[^>]+>/g, "")
      .replace(/\s+/g, " ")
      .trim();
    if (clean.length > 0) {
      return clean.slice(0, 48);
    }
  }
  return language === "svg"
    ? `SVG Graphic #${fallbackIndex}`
    : `Mockup #${fallbackIndex}`;
}

/**
 * Extracts previewable HTML/SVG fenced code blocks from assistant markdown,
 * ignoring `<think>...</think>` and `<|channel>thought...<channel|>` reasoning blocks.
 */
export function extractHtmlPreviewsFromMarkdown(
  raw: string,
): Array<{ code: string; language: string; title: string }> {
  const withoutThinking = raw
    .replace(/<think>[\s\S]*?(?:<\/think>|$)/g, "")
    .replace(/<\|channel>thought[\s\S]*?(?:<channel\|>|$)/g, "");

  const results: Array<{ code: string; language: string; title: string }> = [];
  const fenceRegex = /```([\w-]+)[ \t]*\r?\n([\s\S]*?)```/g;
  let match: RegExpExecArray | null;
  while ((match = fenceRegex.exec(withoutThinking)) !== null) {
    const language = match[1].toLowerCase();
    if (!PREVIEWABLE_HTML_LANGUAGES.has(language)) {
      continue;
    }
    const code = match[2].replace(/\n$/, "");
    if (code.trim().length === 0) {
      continue;
    }
    results.push({
      code,
      language,
      title: extractPreviewTitle(code, language, results.length + 1),
    });
  }
  return results;
}

function getResolvedTheme(): "dark" | "light" {
  if (typeof document === "undefined") {
    return "dark";
  }
  return document.documentElement.classList.contains("dark") ? "dark" : "light";
}

function buildThemeCss(theme: "dark" | "light"): string {
  const isDark = theme === "dark";
  return `
:root {
  color-scheme: ${theme};
  --bg: ${isDark ? "#09090b" : "#e0e0e4"};
  --surface: ${isDark ? "#18181b" : "#ececef"};
  --surface-2: ${isDark ? "#27272a" : "#d2d2d8"};
  --border: ${isDark ? "#27272a" : "#bcbcc4"};
  --text: ${isDark ? "#f4f4f5" : "#151519"};
  --muted: ${isDark ? "#a1a1aa" : "#45454e"};
  --accent: ${isDark ? "#712aba" : "#6726aa"};
  --accent-fg: #ffffff;
  --success: ${isDark ? "#34d399" : "#047857"};
  --warning: ${isDark ? "#fbbf24" : "#b45309"};
  --danger: ${isDark ? "#fb7185" : "#be123c"};
}
*, *::before, *::after { box-sizing: border-box; }
html, body {
  margin: 0;
  padding: 0;
  background: var(--bg);
  color: var(--text);
  font-family: ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
  font-size: 13px;
  line-height: 1.5;
  -webkit-font-smoothing: antialiased;
}
body {
  padding: 12px;
}
button, input, select, textarea {
  font: inherit;
  color: inherit;
}
`;
}

function buildAutoResizeScript(frameId: string): string {
  const safeId = JSON.stringify(frameId);
  return `<script>
(function () {
  var frameId = ${safeId};
  var lastHeight = 0;
  function postHeight() {
    try {
      var body = document.body;
      var html = document.documentElement;
      if (!body || !html) return;
      var h = Math.ceil(Math.max(body.scrollHeight, body.offsetHeight, html.scrollHeight));
      if (h > 0 && h !== lastHeight) {
        lastHeight = h;
        window.parent.postMessage({ type: "symphony-preview-height", frameId: frameId, height: h }, "*");
      }
    } catch (_) {}
  }
  if (typeof ResizeObserver !== "undefined") {
    var ro = new ResizeObserver(postHeight);
    if (document.documentElement) ro.observe(document.documentElement);
    if (document.body) ro.observe(document.body);
  }
  window.addEventListener("load", postHeight);
  window.addEventListener("resize", postHeight);
  setTimeout(postHeight, 0);
  setTimeout(postHeight, 120);
})();
</script>`;
}

/**
 * Wraps raw HTML or SVG markup into a self-contained, offline-CSP-hardened
 * `srcDoc` document with Symphony theme variables and automatic height reporting.
 */
function buildSandboxedSrcDoc(
  code: string,
  language: string,
  theme: "dark" | "light",
  frameId: string,
): string {
  const headInjection = `<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1.0" />
<meta http-equiv="Content-Security-Policy" content="${PREVIEW_CSP}" />
<style data-symphony-base>${buildThemeCss(theme)}</style>`;

  const resizeScript = buildAutoResizeScript(frameId);
  const trimmed = code.trim();

  if (language === "svg") {
    return `<!DOCTYPE html>
<html lang="en" class="${theme}">
<head>${headInjection}
<style>
body { display: flex; align-items: center; justify-content: center; min-height: 88px; }
svg { max-width: 100%; height: auto; display: block; }
</style>
</head>
<body>${trimmed}${resizeScript}</body>
</html>`;
  }

  const hasHtmlShell = /<html[\s>]/i.test(trimmed) || /<!doctype\s+html/i.test(trimmed);

  if (!hasHtmlShell) {
    return `<!DOCTYPE html>
<html lang="en" class="${theme}">
<head>${headInjection}</head>
<body>${trimmed}${resizeScript}</body>
</html>`;
  }

  // Inject CSP + base styles right after <head> (or prepend if no <head>),
  // and inject resize script before </body> (or append).
  let doc = trimmed;
  if (/<head[\s>]/i.test(doc)) {
    doc = doc.replace(/<head([^>]*)>/i, `<head$1>\n${headInjection}\n`);
  } else if (/<html[^>]*>/i.test(doc)) {
    doc = doc.replace(/<html([^>]*)>/i, `<html$1>\n<head>${headInjection}</head>\n`);
  } else {
    doc = `<head>${headInjection}</head>\n${doc}`;
  }

  if (/<\/body>/i.test(doc)) {
    doc = doc.replace(/<\/body>/i, `${resizeScript}\n</body>`);
  } else {
    doc = `${doc}\n${resizeScript}`;
  }

  return doc;
}

export interface HtmlPreviewFrameProps {
  code: string;
  language: string;
  compact?: boolean;
  fillHeight?: boolean;
  resetCounter?: number;
}

export function HtmlPreviewFrame({
  code,
  language,
  compact = false,
  fillHeight = false,
  resetCounter = 0,
}: HtmlPreviewFrameProps) {
  const rawId = useId();
  const frameId = `sym-preview-${rawId}-${resetCounter}`;
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const [theme, setTheme] = useState<"dark" | "light">(getResolvedTheme);
  const maxHeight = compact ? COMPACT_MAX_FRAME_HEIGHT : MAX_FRAME_HEIGHT;
  const [height, setHeight] = useState<number>(compact ? 180 : 220);

  // Sync with Symphony's live theme class changes on <html>.
  useEffect(() => {
    const root = document.documentElement;
    const sync = () => setTheme(getResolvedTheme());
    sync();

    const observer = new MutationObserver(sync);
    observer.observe(root, {
      attributes: true,
      attributeFilter: ["class", "data-theme"],
    });
    return () => observer.disconnect();
  }, []);

  // Listen for auto-height messages strictly from this iframe instance (inline mode only).
  useEffect(() => {
    if (fillHeight) {
      return;
    }
    function handleMessage(event: MessageEvent) {
      const win = iframeRef.current?.contentWindow;
      if (!win || event.source !== win) {
        return;
      }
      const data = event.data as
        | { type?: unknown; frameId?: unknown; height?: unknown }
        | null
        | undefined;
      if (
        !data ||
        data.type !== "symphony-preview-height" ||
        data.frameId !== frameId ||
        typeof data.height !== "number" ||
        !Number.isFinite(data.height)
      ) {
        return;
      }
      const clamped = Math.max(
        MIN_FRAME_HEIGHT,
        Math.min(maxHeight, Math.ceil(data.height)),
      );
      setHeight(clamped);
    }

    window.addEventListener("message", handleMessage);
    return () => window.removeEventListener("message", handleMessage);
  }, [fillHeight, frameId, maxHeight]);

  const srcDoc = useMemo(
    () => buildSandboxedSrcDoc(code, language, theme, frameId),
    [code, language, theme, frameId],
  );

  return (
    <div
      className={
        fillHeight ? "w-full h-full bg-zinc-950/90" : "w-full bg-zinc-950/80"
      }
    >
      <iframe
        key={frameId}
        ref={iframeRef}
        title="Interactive HTML preview"
        sandbox="allow-scripts allow-forms"
        srcDoc={srcDoc}
        style={fillHeight ? undefined : { height: `${height}px` }}
        className={
          fillHeight
            ? "block w-full h-full border-0 bg-transparent"
            : "block w-full border-0 bg-transparent transition-[height] duration-150"
        }
      />
    </div>
  );
}
