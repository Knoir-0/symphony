import { useMemo, useState, type ReactNode } from "react";
import { ChevronDown, ChevronUp, FileCode2 } from "lucide-react";
import { CodeCopyButton } from "./blockUtils";

const COLLAPSE_LINE_THRESHOLD = 30;
const COLLAPSED_PREVIEW_LINES = 14;

const KEYWORDS = new Set([
  "async",
  "await",
  "break",
  "case",
  "catch",
  "class",
  "const",
  "continue",
  "crate",
  "default",
  "def",
  "elif",
  "else",
  "enum",
  "export",
  "extern",
  "false",
  "finally",
  "fn",
  "for",
  "from",
  "func",
  "function",
  "if",
  "impl",
  "import",
  "in",
  "interface",
  "let",
  "loop",
  "match",
  "mod",
  "mut",
  "new",
  "None",
  "null",
  "package",
  "private",
  "pub",
  "public",
  "raise",
  "readonly",
  "ref",
  "return",
  "self",
  "Self",
  "Some",
  "static",
  "struct",
  "super",
  "switch",
  "this",
  "throw",
  "trait",
  "true",
  "True",
  "False",
  "try",
  "type",
  "typeof",
  "undefined",
  "unsafe",
  "use",
  "var",
  "void",
  "where",
  "while",
  "yield",
]);

const HIGHLIGHTABLE_LANGUAGES = new Set([
  "rust",
  "rs",
  "ts",
  "tsx",
  "typescript",
  "js",
  "jsx",
  "javascript",
  "py",
  "python",
  "go",
  "golang",
  "c",
  "cpp",
  "h",
  "hpp",
  "java",
  "kotlin",
  "swift",
  "bash",
  "sh",
  "zsh",
  "shell",
  "toml",
  "yaml",
  "yml",
  "sql",
  "css",
  "scss",
]);

const TOKEN_REGEX =
  /(\/\/[^\n]*|\/\*[\s\S]*?\*\/|#[^\n]*|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`|\b\d+(?:\.\d+)?\b|\b[A-Za-z_][A-Za-z0-9_]*\b)/g;

function highlightCode(code: string, language: string): ReactNode {
  if (!HIGHLIGHTABLE_LANGUAGES.has(language) || code.length > 24_000) {
    return code;
  }

  const isHashCommentLang =
    language === "py" ||
    language === "python" ||
    language === "bash" ||
    language === "sh" ||
    language === "zsh" ||
    language === "shell" ||
    language === "toml" ||
    language === "yaml" ||
    language === "yml";

  const nodes: ReactNode[] = [];
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let keyIdx = 0;
  TOKEN_REGEX.lastIndex = 0;

  while ((match = TOKEN_REGEX.exec(code)) !== null) {
    if (match.index > lastIndex) {
      nodes.push(code.slice(lastIndex, match.index));
    }
    const token = match[0];
    let cls: string | null = null;

    if (
      token.startsWith("//") ||
      token.startsWith("/*") ||
      (isHashCommentLang && token.startsWith("#"))
    ) {
      cls = "text-zinc-500 italic";
    } else if (
      token.startsWith('"') ||
      token.startsWith("'") ||
      token.startsWith("`")
    ) {
      cls = "text-amber-300";
    } else if (/^\d/.test(token)) {
      cls = "text-rose-300";
    } else if (KEYWORDS.has(token)) {
      cls = "text-violet-300";
    } else if (/^[A-Z][A-Za-z0-9_]*$/.test(token)) {
      cls = "text-emerald-300";
    }

    if (cls) {
      nodes.push(
        <span key={keyIdx++} className={cls}>
          {token}
        </span>,
      );
    } else {
      nodes.push(token);
    }
    lastIndex = match.index + token.length;
  }

  if (lastIndex < code.length) {
    nodes.push(code.slice(lastIndex));
  }

  return nodes;
}

export function EnhancedCodeBlock({
  code,
  language,
  filePath,
  title,
  isStreaming,
  compact,
}: {
  code: string;
  language: string;
  filePath?: string;
  title?: string;
  isStreaming: boolean;
  compact: boolean;
}) {
  const lines = useMemo(() => code.split("\n"), [code]);
  const lineCount = lines.length;
  const isCollapsible =
    !isStreaming && !compact && lineCount > COLLAPSE_LINE_THRESHOLD;
  const [userExpanded, setUserExpanded] = useState<boolean | null>(null);
  const isCollapsed = isCollapsible && !(userExpanded ?? false);

  const visibleCode = useMemo(() => {
    if (!isCollapsed) return code;
    return lines.slice(0, COLLAPSED_PREVIEW_LINES).join("\n");
  }, [code, isCollapsed, lines]);

  const highlighted = useMemo(
    () => highlightCode(visibleCode, language),
    [visibleCode, language],
  );

  const labelText = filePath || title;

  return (
    <div className="my-3 first:mt-0 last:mb-0 rounded-xl border border-zinc-800 bg-zinc-950/85 overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 border-b border-zinc-800/90 bg-zinc-900/80 text-[0.6875rem]">
        <div className="flex items-center gap-2 min-w-0">
          <span className="px-1.5 py-0.5 rounded-md border border-zinc-800 bg-zinc-950/70 font-mono text-zinc-400 lowercase shrink-0">
            {language || "code"}
          </span>
          {labelText && (
            <span
              className="inline-flex items-center gap-1 font-mono text-zinc-200 truncate"
              title={labelText}
            >
              <FileCode2
                className="h-3 w-3 text-violet-400 shrink-0"
                aria-hidden="true"
              />
              <span className="truncate">{labelText}</span>
            </span>
          )}
          {lineCount > 1 && (
            <span className="font-mono text-zinc-500 text-[0.625rem] tabular-nums shrink-0">
              {lineCount} lines
            </span>
          )}
        </div>

        <div className="flex items-center gap-1.5 shrink-0">
          {isCollapsible && (
            <button
              type="button"
              onClick={() => setUserExpanded((prev) => !(prev ?? false))}
              className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-full border border-zinc-800 bg-zinc-950/70 text-zinc-300 hover:text-zinc-100 hover:border-zinc-700 text-[0.6875rem] transition"
            >
              {isCollapsed ? (
                <>
                  <ChevronDown className="h-3 w-3" aria-hidden="true" />
                  <span>Expand</span>
                </>
              ) : (
                <>
                  <ChevronUp className="h-3 w-3" aria-hidden="true" />
                  <span>Collapse</span>
                </>
              )}
            </button>
          )}
          <CodeCopyButton text={code} />
        </div>
      </div>

      <pre className="overflow-x-auto p-3.5 text-xs leading-relaxed font-mono text-zinc-100">
        <code>{highlighted}</code>
      </pre>

      {isCollapsed && (
        <button
          type="button"
          onClick={() => setUserExpanded(true)}
          className="w-full py-1.5 px-3 border-t border-zinc-800/80 bg-zinc-900/60 hover:bg-zinc-900 text-center text-[0.6875rem] font-medium text-violet-300 hover:text-violet-200 transition"
        >
          Show {lineCount - COLLAPSED_PREVIEW_LINES} more lines
        </button>
      )}
    </div>
  );
}
