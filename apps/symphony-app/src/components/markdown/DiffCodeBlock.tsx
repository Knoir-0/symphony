import { useMemo, useState } from "react";
import { Hash } from "lucide-react";
import { CodeCopyButton } from "./blockUtils";

interface DiffLine {
  kind: "hunk" | "add" | "del" | "meta" | "ctx";
  oldNum: string;
  newNum: string;
  text: string;
}

interface ParsedDiff {
  lines: DiffLine[];
  additions: number;
  deletions: number;
  inferredPath: string | null;
}

function parseUnifiedDiff(raw: string): ParsedDiff {
  const rawLines = raw.split("\n");
  const lines: DiffLine[] = [];
  let additions = 0;
  let deletions = 0;
  let inferredPath: string | null = null;
  let oldLine = 0;
  let newLine = 0;
  let inHunk = false;

  for (const text of rawLines) {
    if (text.startsWith("+++ ")) {
      const candidate = text.slice(4).trim().replace(/^b\//, "");
      if (candidate && candidate !== "/dev/null") {
        inferredPath = candidate;
      }
      lines.push({ kind: "meta", oldNum: "", newNum: "", text });
      continue;
    }
    if (
      text.startsWith("--- ") ||
      text.startsWith("diff --git ") ||
      text.startsWith("index ")
    ) {
      lines.push({ kind: "meta", oldNum: "", newNum: "", text });
      continue;
    }

    const hunkMatch = /^@@\s+-(\d+)(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s+@@/.exec(text);
    if (hunkMatch) {
      oldLine = Number(hunkMatch[1]);
      newLine = Number(hunkMatch[2]);
      inHunk = true;
      lines.push({ kind: "hunk", oldNum: "", newNum: "", text });
      continue;
    }

    if (text.startsWith("+")) {
      additions += 1;
      lines.push({
        kind: "add",
        oldNum: "",
        newNum: inHunk ? String(newLine++) : "",
        text,
      });
      continue;
    }

    if (text.startsWith("-")) {
      deletions += 1;
      lines.push({
        kind: "del",
        oldNum: inHunk ? String(oldLine++) : "",
        newNum: "",
        text,
      });
      continue;
    }

    lines.push({
      kind: "ctx",
      oldNum: inHunk ? String(oldLine++) : "",
      newNum: inHunk ? String(newLine++) : "",
      text,
    });
  }

  return { lines, additions, deletions, inferredPath };
}

export function DiffCodeBlock({
  code,
  language,
  filePath,
}: {
  code: string;
  language: string;
  filePath?: string;
}) {
  const [showLineNumbers, setShowLineNumbers] = useState(true);
  const parsed = useMemo(() => parseUnifiedDiff(code), [code]);
  const displayPath = filePath || parsed.inferredPath;
  const hasLineNums = parsed.lines.some((l) => l.oldNum || l.newNum);

  return (
    <div className="my-3 first:mt-0 last:mb-0 rounded-xl border border-zinc-800 bg-zinc-950/85 overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 border-b border-zinc-800/90 bg-zinc-900/80 text-[0.6875rem]">
        <div className="flex items-center gap-2 min-w-0">
          <span className="px-1.5 py-0.5 rounded-md border border-zinc-800 bg-zinc-950/70 font-mono text-zinc-400 lowercase shrink-0">
            {language || "diff"}
          </span>
          {displayPath && (
            <span
              className="font-mono text-zinc-200 truncate"
              title={displayPath}
            >
              {displayPath}
            </span>
          )}
        </div>

        <div className="flex items-center gap-1.5 shrink-0 font-mono">
          {parsed.additions > 0 && (
            <span className="px-1.5 py-0.5 rounded-md bg-emerald-500/15 text-emerald-300 text-[0.625rem] tabular-nums">
              +{parsed.additions}
            </span>
          )}
          {parsed.deletions > 0 && (
            <span className="px-1.5 py-0.5 rounded-md bg-rose-500/15 text-rose-300 text-[0.625rem] tabular-nums">
              -{parsed.deletions}
            </span>
          )}
          {hasLineNums && (
            <button
              type="button"
              onClick={() => setShowLineNumbers((v) => !v)}
              className={`inline-flex items-center gap-1 px-1.5 py-0.5 rounded-full border text-[0.625rem] font-sans transition ${
                showLineNumbers
                  ? "border-violet-400/35 bg-violet-500/15 text-violet-200"
                  : "border-zinc-800 text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70"
              }`}
              title="Toggle diff line numbers"
            >
              <Hash className="h-2.5 w-2.5" aria-hidden="true" />
              <span>Lines</span>
            </button>
          )}
          <CodeCopyButton text={code} />
        </div>
      </div>

      <div className="py-1.5 overflow-x-auto font-mono text-xs leading-relaxed">
        {parsed.lines.map((line, idx) => {
          const rowClass =
            line.kind === "add"
              ? "bg-emerald-500/10 text-emerald-200"
              : line.kind === "del"
                ? "bg-rose-500/10 text-rose-200"
                : line.kind === "hunk"
                  ? "bg-violet-500/10 text-violet-300"
                  : line.kind === "meta"
                    ? "text-zinc-500"
                    : "text-zinc-300";

          return (
            <div key={idx} className={`px-3 py-0.5 whitespace-pre ${rowClass}`}>
              {hasLineNums && showLineNumbers && (
                <>
                  <span className="inline-block w-8 pr-2 text-right select-none text-zinc-500 tabular-nums">
                    {line.oldNum}
                  </span>
                  <span className="inline-block w-8 pr-2 text-right select-none text-zinc-500 tabular-nums">
                    {line.newNum}
                  </span>
                </>
              )}
              <span>{line.text || " "}</span>
            </div>
          );
        })}
      </div>
    </div>
  );
}
