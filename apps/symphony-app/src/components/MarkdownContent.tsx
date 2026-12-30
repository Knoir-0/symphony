import {
  Children,
  cloneElement,
  createContext,
  isValidElement,
  memo,
  useContext,
  useState,
  type ReactNode,
} from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Code2,
  Copy,
  Eye,
  Info,
  Lightbulb,
  Maximize2,
  RotateCcw,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
} from "lucide-react";
import { openExternalUrl } from "../api";
import {
  HtmlPreviewFrame,
  PREVIEWABLE_HTML_LANGUAGES,
  shouldAutoPreviewHtml,
} from "./HtmlPreviewFrame";
import { parseFenceMeta } from "./markdown/blockUtils";
import { DiffCodeBlock } from "./markdown/DiffCodeBlock";
import { EnhancedCodeBlock } from "./markdown/EnhancedCodeBlock";
import { CsvTableBlock } from "./markdown/CsvTableBlock";
import { JsonTreeBlock } from "./markdown/JsonTreeBlock";
import { MermaidBlock } from "./markdown/MermaidBlock";
import { MathBlock } from "./markdown/MathBlock";

interface MdastNode {
  type: string;
  value?: string;
  children?: MdastNode[];
}

function transformSoftBreaks(node: MdastNode): void {
  if (!Array.isArray(node.children)) return;
  const next: MdastNode[] = [];
  let changed = false;

  for (const child of node.children) {
    if (
      child.type === "text" &&
      typeof child.value === "string" &&
      child.value.includes("\n")
    ) {
      changed = true;
      const parts = child.value.split(/\r?\n/);
      for (let i = 0; i < parts.length; i += 1) {
        if (parts[i].length > 0) {
          next.push({ type: "text", value: parts[i] });
        }
        if (i < parts.length - 1) {
          next.push({ type: "break" });
        }
      }
    } else {
      transformSoftBreaks(child);
      next.push(child);
    }
  }

  if (changed) {
    node.children = next;
  }
}

function remarkSoftBreaks() {
  return (tree: MdastNode) => {
    transformSoftBreaks(tree);
  };
}

const REMARK_PLUGINS = [remarkGfm];
const REMARK_PLUGINS_WITH_BREAKS = [remarkGfm, remarkSoftBreaks];

const DIFF_LANGUAGES = new Set(["diff", "patch"]);
const CSV_LANGUAGES = new Set(["csv", "tsv"]);
const MATH_LANGUAGES = new Set(["math", "latex", "tex"]);

export interface ExpandPreviewPayload {
  code: string;
  language: string;
  title?: string;
}

const ExpandPreviewContext = createContext<
  ((payload: ExpandPreviewPayload) => void) | undefined
>(undefined);

function extractText(node: ReactNode): string {
  if (typeof node === "string" || typeof node === "number") {
    return String(node);
  }
  if (Array.isArray(node)) {
    return node.map(extractText).join("");
  }
  if (isValidElement<{ children?: ReactNode }>(node)) {
    return extractText(node.props.children);
  }
  return "";
}

type CalloutKind = "note" | "tip" | "important" | "warning" | "caution";

const CALLOUT_STYLES: Record<
  CalloutKind,
  {
    label: string;
    container: string;
    title: string;
    Icon: typeof Info;
  }
> = {
  note: {
    label: "Note",
    container: "border-violet-500/60 bg-violet-500/10",
    title: "text-violet-300",
    Icon: Info,
  },
  tip: {
    label: "Tip",
    container: "border-emerald-500/60 bg-emerald-500/10",
    title: "text-emerald-300",
    Icon: Lightbulb,
  },
  important: {
    label: "Important",
    container: "border-violet-400/70 bg-violet-500/12",
    title: "text-violet-200",
    Icon: Sparkles,
  },
  warning: {
    label: "Warning",
    container: "border-amber-500/60 bg-amber-500/10",
    title: "text-amber-300",
    Icon: AlertTriangle,
  },
  caution: {
    label: "Caution",
    container: "border-rose-500/60 bg-rose-500/10",
    title: "text-rose-300",
    Icon: ShieldAlert,
  },
};

function stripCalloutTag(
  children: ReactNode,
): { kind: CalloutKind; body: ReactNode } | null {
  const items = Children.toArray(children).filter(
    (child) => !(typeof child === "string" && child.trim() === ""),
  );
  if (items.length === 0) return null;

  const first = items[0];
  if (!isValidElement<{ children?: ReactNode }>(first)) return null;

  const firstText = extractText(first.props.children).trimStart();
  const tagMatch = /^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\](?:\s*\n|\s+)?/i.exec(
    firstText,
  );
  if (!tagMatch) return null;

  const kind = tagMatch[1].toLowerCase() as CalloutKind;
  const firstChildren = Children.toArray(first.props.children);
  let stripped = false;
  const nextFirstChildren = firstChildren.map((part) => {
    if (!stripped && typeof part === "string") {
      const m = /^\s*\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\](?:\s*\n|\s+)?/i.exec(
        part,
      );
      if (m) {
        stripped = true;
        return part.slice(m[0].length);
      }
    }
    return part;
  });

  const hasRemainingInFirst = nextFirstChildren.some(
    (part) => !(typeof part === "string" && part.trim() === ""),
  );

  const rest = items.slice(1);
  const body = hasRemainingInFirst
    ? [cloneElement(first, { key: "callout-first" }, nextFirstChildren), ...rest]
    : rest;

  return { kind, body };
}

function HtmlCodeBlock({
  code,
  language,
  compact,
  isStreaming,
  onExpandPreview,
}: {
  code: string;
  language: string;
  compact: boolean;
  isStreaming: boolean;
  onExpandPreview?: (payload: ExpandPreviewPayload) => void;
}) {
  const [copied, setCopied] = useState(false);
  const [userMode, setUserMode] = useState<"preview" | "code" | null>(null);
  const [resetCounter, setResetCounter] = useState(0);

  const autoPreview = shouldAutoPreviewHtml(language, code);
  const defaultMode: "preview" | "code" =
    autoPreview && !isStreaming && !compact ? "preview" : "code";
  const activeMode: "preview" | "code" = isStreaming
    ? "code"
    : (userMode ?? defaultMode);

  function handleCopy() {
    if (navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(code);
    }
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1800);
  }

  return (
    <div className="my-3 first:mt-0 last:mb-0 rounded-xl border border-zinc-800 bg-zinc-950/85 overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 border-b border-zinc-800/90 bg-zinc-900/80 text-[0.6875rem]">
        <div className="flex items-center gap-2 min-w-0">
          <span className="px-1.5 py-0.5 rounded-md border border-zinc-800 bg-zinc-950/70 font-mono text-zinc-400 lowercase">
            {language}
          </span>
          {activeMode === "preview" && (
            <span
              className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-emerald-500/10 border border-emerald-400/30 text-emerald-300 text-[0.625rem]"
              title="Sandboxed iframe (no Tauri IPC, offline CSP)"
            >
              <ShieldCheck className="h-3 w-3 shrink-0" aria-hidden="true" />
              <span>sandboxed</span>
            </span>
          )}
        </div>

        <div className="flex items-center gap-1.5">
          <div
            className="inline-flex items-center rounded-full border border-zinc-800 bg-zinc-950/90 p-0.5"
            role="tablist"
            aria-label="HTML block view mode"
          >
            <button
              type="button"
              role="tab"
              aria-selected={activeMode === "preview"}
              disabled={isStreaming}
              onClick={() => setUserMode("preview")}
              title={
                isStreaming
                  ? "Preview becomes available once streaming finishes"
                  : "Render interactive preview"
              }
              className={`touch-target inline-flex items-center gap-1 min-h-8 px-2.5 py-1 rounded-full text-[0.6875rem] font-medium transition ${
                activeMode === "preview"
                  ? "bg-violet-500/25 text-violet-200 border border-violet-400/35"
                  : "text-zinc-400 hover:text-zinc-100 border border-transparent disabled:opacity-45 disabled:cursor-not-allowed"
              }`}
            >
              <Eye className="h-3 w-3" aria-hidden="true" />
              <span>Preview</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={activeMode === "code"}
              onClick={() => setUserMode("code")}
              title="View raw source"
              className={`touch-target inline-flex items-center gap-1 min-h-8 px-2.5 py-1 rounded-full text-[0.6875rem] font-medium transition ${
                activeMode === "code"
                  ? "bg-zinc-800 text-zinc-100"
                  : "text-zinc-400 hover:text-zinc-100"
              }`}
            >
              <Code2 className="h-3 w-3" aria-hidden="true" />
              <span>Code</span>
            </button>
          </div>

          {!isStreaming && onExpandPreview && (
            <button
              type="button"
              onClick={() => onExpandPreview({ code, language })}
              className="touch-target inline-flex items-center gap-1 min-h-8 px-2 py-1 rounded-full text-zinc-300 hover:text-white hover:bg-violet-600/80 transition"
              title="Expand to Canvas Focus"
            >
              <Maximize2 className="h-3 w-3" aria-hidden="true" />
              <span>Expand</span>
            </button>
          )}

          {activeMode === "preview" && (
            <button
              type="button"
              onClick={() => setResetCounter((c) => c + 1)}
              className="touch-target inline-flex items-center justify-center gap-1 min-h-8 min-w-8 px-2 py-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition"
              title="Reset interactive preview"
              aria-label="Reset interactive preview"
            >
              <RotateCcw className="h-3 w-3" aria-hidden="true" />
            </button>
          )}

          <button
            type="button"
            onClick={handleCopy}
            className="touch-target inline-flex items-center gap-1 min-h-8 px-2 py-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition"
            title="Copy code"
          >
            {copied ? (
              <>
                <Check className="h-3 w-3 text-emerald-400" aria-hidden="true" />
                <span className="text-emerald-300">Copied</span>
              </>
            ) : (
              <>
                <Copy className="h-3 w-3" aria-hidden="true" />
                <span>Copy</span>
              </>
            )}
          </button>
        </div>
      </div>

      {activeMode === "preview" ? (
        <HtmlPreviewFrame
          code={code}
          language={language}
          compact={compact}
          resetCounter={resetCounter}
        />
      ) : (
        <pre className="overflow-x-auto p-3.5 text-xs leading-relaxed font-mono text-zinc-100">
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}

function CodeBlock({
  children,
  compact,
  isStreaming,
}: {
  children?: ReactNode;
  compact: boolean;
  isStreaming: boolean;
}) {
  const onExpandPreview = useContext(ExpandPreviewContext);

  let language = "";
  let codeText = "";
  let fenceMeta = "";

  if (
    isValidElement<{
      className?: string;
      children?: ReactNode;
      node?: { data?: { meta?: string } };
    }>(children)
  ) {
    const match = /language-([\w-]+)/.exec(children.props.className ?? "");
    if (match) {
      language = match[1].toLowerCase();
    }
    fenceMeta = children.props.node?.data?.meta ?? "";
    codeText = extractText(children.props.children);
  } else {
    codeText = extractText(children);
  }

  const trimmed = codeText.replace(/\n$/, "");
  const parsedMeta = parseFenceMeta(fenceMeta);

  if (DIFF_LANGUAGES.has(language) && trimmed.trim().length > 0) {
    return (
      <DiffCodeBlock
        code={trimmed}
        language={language}
        filePath={parsedMeta.path}
      />
    );
  }

  if (language === "mermaid" && trimmed.trim().length > 0) {
    return (
      <MermaidBlock
        code={trimmed}
        isStreaming={isStreaming}
        compact={compact}
        onExpandSvg={
          onExpandPreview
            ? (svg) =>
                onExpandPreview({
                  code: svg,
                  language: "svg",
                  title: parsedMeta.title || "Mermaid Diagram",
                })
            : undefined
        }
      />
    );
  }

  if (CSV_LANGUAGES.has(language) && trimmed.trim().length > 0) {
    return (
      <CsvTableBlock
        code={trimmed}
        language={language}
        isStreaming={isStreaming}
      />
    );
  }

  if (language === "json" && trimmed.trim().length > 0) {
    return (
      <JsonTreeBlock
        code={trimmed}
        isStreaming={isStreaming}
        compact={compact}
      />
    );
  }

  if (MATH_LANGUAGES.has(language) && trimmed.trim().length > 0) {
    return (
      <MathBlock
        code={trimmed}
        language={language}
        isStreaming={isStreaming}
      />
    );
  }

  if (PREVIEWABLE_HTML_LANGUAGES.has(language) && trimmed.trim().length > 0) {
    return (
      <HtmlCodeBlock
        code={trimmed}
        language={language}
        compact={compact}
        isStreaming={isStreaming}
        onExpandPreview={onExpandPreview}
      />
    );
  }

  return (
    <EnhancedCodeBlock
      code={trimmed}
      language={language}
      filePath={parsedMeta.path}
      title={parsedMeta.title}
      isStreaming={isStreaming}
      compact={compact}
    />
  );
}

function buildComponents(compact: boolean, isStreaming: boolean): Components {
  return {
    h1: ({ children }) => (
      <h1
        className={`${
          compact ? "text-sm mt-4 mb-2" : "text-lg mt-5 mb-2.5"
        } first:mt-0 font-semibold tracking-tight text-zinc-50 pb-1.5 border-b border-zinc-800/80`}
      >
        {children}
      </h1>
    ),
    h2: ({ children }) => (
      <h2
        className={`${
          compact ? "text-[0.8125rem] mt-3.5 mb-1.5" : "text-base mt-4 mb-2"
        } first:mt-0 font-semibold tracking-tight text-zinc-50 pb-1 border-b border-zinc-800/60`}
      >
        {children}
      </h2>
    ),
    h3: ({ children }) => (
      <h3
        className={`${
          compact ? "text-xs mt-3 mb-1" : "text-sm mt-3.5 mb-1.5"
        } first:mt-0 font-semibold text-zinc-100`}
      >
        {children}
      </h3>
    ),
    h4: ({ children }) => (
      <h4
        className={`${
          compact ? "text-xs mt-2.5 mb-1" : "text-sm mt-3 mb-1"
        } first:mt-0 font-medium text-zinc-200`}
      >
        {children}
      </h4>
    ),
    p: ({ children }) => (
      <p className="my-2.5 first:mt-0 last:mb-0 leading-relaxed">{children}</p>
    ),
    ul: ({ children }) => (
      <ul className="my-2.5 first:mt-0 last:mb-0 pl-5 list-disc space-y-1 marker:text-zinc-500">
        {children}
      </ul>
    ),
    ol: ({ children }) => (
      <ol className="my-2.5 first:mt-0 last:mb-0 pl-5 list-decimal space-y-1 marker:text-zinc-400">
        {children}
      </ol>
    ),
    li: ({ children }) => <li className="leading-relaxed">{children}</li>,
    a: ({ href, children }) => (
      <a
        href={href}
        target="_blank"
        rel="noopener noreferrer"
        onClick={(e) => {
          if (href && /^https?:\/\//i.test(href)) {
            e.preventDefault();
            void openExternalUrl(href).catch(() => {});
          }
        }}
        className="text-violet-400 hover:text-violet-300 underline underline-offset-2 break-all transition"
      >
        {children}
      </a>
    ),
    blockquote: ({ children }) => {
      const callout = stripCalloutTag(children);
      if (callout) {
        const cfg = CALLOUT_STYLES[callout.kind];
        const Icon = cfg.Icon;
        return (
          <div
            className={`my-3 first:mt-0 last:mb-0 border-l-2 pl-3.5 pr-3 py-2 rounded-r-xl text-zinc-200 ${cfg.container}`}
          >
            <div
              className={`flex items-center gap-1.5 text-xs font-semibold mb-1 ${cfg.title}`}
            >
              <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              <span>{cfg.label}</span>
            </div>
            <div className="text-xs leading-relaxed [&>p]:my-1 [&>p:first-child]:mt-0 [&>p:last-child]:mb-0">
              {callout.body}
            </div>
          </div>
        );
      }

      return (
        <blockquote className="my-3 first:mt-0 last:mb-0 border-l-2 border-violet-500/60 bg-violet-500/5 pl-3.5 pr-3 py-1.5 rounded-r-lg text-zinc-300">
          {children}
        </blockquote>
      );
    },
    hr: () => <hr className="my-4 border-zinc-800" />,
    strong: ({ children }) => (
      <strong className="font-semibold text-zinc-50">{children}</strong>
    ),
    em: ({ children }) => <em className="italic text-zinc-200">{children}</em>,
    del: ({ children }) => (
      <del className="line-through text-zinc-400">{children}</del>
    ),
    pre: ({ children }) => (
      <CodeBlock compact={compact} isStreaming={isStreaming}>
        {children}
      </CodeBlock>
    ),
    code: ({ children }) => (
      <code className="rounded-md bg-zinc-800/90 border border-zinc-700/60 px-1.5 py-0.5 font-mono text-[0.85em] text-violet-200 break-words">
        {children}
      </code>
    ),
    table: ({ children }) => (
      <div className="my-3 first:mt-0 last:mb-0 overflow-x-auto rounded-xl border border-zinc-800">
        <table className="w-full border-collapse text-left text-xs">
          {children}
        </table>
      </div>
    ),
    thead: ({ children }) => (
      <thead className="bg-zinc-900/90 border-b border-zinc-800 text-zinc-200">
        {children}
      </thead>
    ),
    tbody: ({ children }) => (
      <tbody className="divide-y divide-zinc-800/70">{children}</tbody>
    ),
    tr: ({ children }) => (
      <tr className="hover:bg-zinc-900/40 transition">{children}</tr>
    ),
    th: ({ children }) => (
      <th className="px-3 py-2 font-semibold text-zinc-100 whitespace-nowrap">
        {children}
      </th>
    ),
    td: ({ children }) => (
      <td className="px-3 py-2 text-zinc-300 align-top">{children}</td>
    ),
    input: ({ type, checked }) => {
      if (type === "checkbox") {
        return (
          <input
            type="checkbox"
            checked={Boolean(checked)}
            readOnly
            className="mr-1.5 align-middle accent-violet-500 rounded"
          />
        );
      }
      return null;
    },
    img: ({ src, alt }) => (
      <img
        src={src}
        alt={alt ?? ""}
        className="max-w-full rounded-xl border border-zinc-800 my-3"
      />
    ),
  };
}

const DEFAULT_COMPONENTS = buildComponents(false, false);
const COMPACT_COMPONENTS = buildComponents(true, false);
const STREAMING_COMPONENTS = buildComponents(false, true);
const COMPACT_STREAMING_COMPONENTS = buildComponents(true, true);

interface MarkdownContentProps {
  content: string;
  compact?: boolean;
  isStreaming?: boolean;
  disableThinking?: boolean;
  preserveLineBreaks?: boolean;
  onExpandPreview?: (payload: ExpandPreviewPayload) => void;
  className?: string;
}

export type ContentSegment =
  | { kind: "markdown"; text: string }
  | { kind: "thinking"; text: string; isStreaming: boolean };

/**
 * Splits assistant text into normal markdown segments and reasoning blocks
 * (`<think>...</think>` from `llama-server` / Qwen, or `<|channel>thought...<channel|>` from Gemma 4).
 */
export function splitThinkingSegments(raw: string): ContentSegment[] {
  const segments: ContentSegment[] = [];
  let rest = raw;

  while (rest.length > 0) {
    const thinkIdx = rest.indexOf("<think>");
    const gemmaIdx = rest.indexOf("<|channel>thought");

    let openIdx = -1;
    let openTagLen = 0;
    let closeTag = "";

    if (thinkIdx !== -1 && (gemmaIdx === -1 || thinkIdx < gemmaIdx)) {
      openIdx = thinkIdx;
      openTagLen = "<think>".length;
      closeTag = "</think>";
    } else if (gemmaIdx !== -1) {
      openIdx = gemmaIdx;
      openTagLen = "<|channel>thought".length;
      closeTag = "<channel|>";
    }

    if (openIdx === -1) {
      if (rest.trim().length > 0) {
        segments.push({ kind: "markdown", text: rest });
      }
      break;
    }

    const before = rest.slice(0, openIdx);
    if (before.trim().length > 0) {
      segments.push({ kind: "markdown", text: before });
    }

    const afterOpen = rest.slice(openIdx + openTagLen);
    const closeIdx = afterOpen.indexOf(closeTag);
    if (closeIdx === -1) {
      const thought = afterOpen.replace(/^\n+/, "");
      if (thought.length > 0) {
        segments.push({ kind: "thinking", text: thought, isStreaming: true });
      }
      break;
    }

    const thought = afterOpen.slice(0, closeIdx).trim();
    if (thought.length > 0) {
      segments.push({ kind: "thinking", text: thought, isStreaming: false });
    }
    rest = afterOpen.slice(closeIdx + closeTag.length);
  }

  return segments;
}

function ThinkingBlock({
  text,
  isStreaming,
  compact,
}: {
  text: string;
  isStreaming: boolean;
  compact: boolean;
}) {
  const [userExpanded, setUserExpanded] = useState<boolean | null>(null);
  const isOpen = userExpanded ?? isStreaming;

  return (
    <div className="my-2 first:mt-0 last:mb-0">
      <button
        type="button"
        onClick={() => setUserExpanded(!isOpen)}
        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-[0.6875rem] font-medium transition ${
          isStreaming
            ? "border-violet-400/35 bg-violet-500/10 text-violet-200"
            : "border-zinc-800/90 bg-zinc-900/55 text-zinc-400 hover:text-zinc-200 hover:border-zinc-700"
        }`}
      >
        <Sparkles
          className={`h-3 w-3 shrink-0 ${
            isStreaming ? "text-violet-400 animate-pulse" : "text-violet-400/80"
          }`}
          aria-hidden="true"
        />
        <span>{isStreaming ? "Thinking…" : "Thought process"}</span>
        {isOpen ? (
          <ChevronDown className="h-3 w-3 shrink-0 text-zinc-500" aria-hidden="true" />
        ) : (
          <ChevronRight className="h-3 w-3 shrink-0 text-zinc-500" aria-hidden="true" />
        )}
      </button>
      {isOpen && (
        <div
          className={`mt-1.5 rounded-xl border border-zinc-800/80 bg-zinc-950/65 px-3 py-2.5 whitespace-pre-wrap leading-relaxed text-zinc-400 ${
            compact ? "text-[0.6875rem]" : "text-xs"
          }`}
        >
          {text}
        </div>
      )}
    </div>
  );
}

export const MarkdownContent = memo(function MarkdownContent({
  content,
  compact = false,
  isStreaming = false,
  disableThinking = false,
  preserveLineBreaks = false,
  onExpandPreview,
  className = "",
}: MarkdownContentProps) {
  const segments: ContentSegment[] = disableThinking
    ? content.trim().length > 0
      ? [{ kind: "markdown", text: content }]
      : []
    : splitThinkingSegments(content);
  const remarkPlugins = preserveLineBreaks
    ? REMARK_PLUGINS_WITH_BREAKS
    : REMARK_PLUGINS;
  const components = compact
    ? isStreaming
      ? COMPACT_STREAMING_COMPONENTS
      : COMPACT_COMPONENTS
    : isStreaming
      ? STREAMING_COMPONENTS
      : DEFAULT_COMPONENTS;

  return (
    <ExpandPreviewContext.Provider value={onExpandPreview}>
      <div
        className={`min-w-0 break-words ${compact ? "text-xs" : "text-sm"} text-zinc-100 ${className}`}
      >
        {segments.map((seg, idx) =>
          seg.kind === "thinking" ? (
            <ThinkingBlock
              key={`think-${idx}`}
              text={seg.text}
              isStreaming={isStreaming && seg.isStreaming}
              compact={compact}
            />
          ) : (
            <ReactMarkdown
              key={`md-${idx}`}
              remarkPlugins={remarkPlugins}
              components={components}
            >
              {seg.text}
            </ReactMarkdown>
          ),
        )}
      </div>
    </ExpandPreviewContext.Provider>
  );
});
