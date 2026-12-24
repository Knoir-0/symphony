import { useMemo, useState } from "react";
import { ArrowDown, ArrowUp, Code2, Table2 } from "lucide-react";
import { CodeCopyButton } from "./blockUtils";

function parseDelimited(raw: string, delimiter: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let inQuotes = false;

  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i];
    if (inQuotes) {
      if (ch === '"' && raw[i + 1] === '"') {
        cell += '"';
        i++;
      } else if (ch === '"') {
        inQuotes = false;
      } else {
        cell += ch;
      }
    } else if (ch === '"') {
      inQuotes = true;
    } else if (ch === delimiter) {
      row.push(cell.trim());
      cell = "";
    } else if (ch === "\n" || ch === "\r") {
      if (ch === "\r" && raw[i + 1] === "\n") i++;
      row.push(cell.trim());
      if (row.some((c) => c.length > 0)) {
        rows.push(row);
      }
      row = [];
      cell = "";
    } else {
      cell += ch;
    }
  }

  if (cell.length > 0 || row.length > 0) {
    row.push(cell.trim());
    if (row.some((c) => c.length > 0)) {
      rows.push(row);
    }
  }

  return rows;
}

export function CsvTableBlock({
  code,
  language,
  isStreaming,
}: {
  code: string;
  language: string;
  isStreaming: boolean;
}) {
  const [mode, setMode] = useState<"table" | "raw">("table");
  const [sortCol, setSortCol] = useState<number | null>(null);
  const [sortAsc, setSortAsc] = useState(true);

  const delimiter = language === "tsv" ? "\t" : ",";
  const parsedRows = useMemo(
    () => parseDelimited(code, delimiter),
    [code, delimiter],
  );

  const canRenderTable =
    !isStreaming && parsedRows.length >= 2 && parsedRows[0].length >= 2;
  const activeMode = canRenderTable ? mode : "raw";

  const headers = parsedRows[0] ?? [];
  const dataRows = useMemo(() => {
    const body = parsedRows.slice(1);
    if (sortCol === null) return body;
    return [...body].sort((a, b) => {
      const av = a[sortCol] ?? "";
      const bv = b[sortCol] ?? "";
      const an = Number(av.replace(/[,%$]/g, ""));
      const bn = Number(bv.replace(/[,%$]/g, ""));
      const cmp =
        av !== "" && bv !== "" && Number.isFinite(an) && Number.isFinite(bn)
          ? an - bn
          : av.localeCompare(bv);
      return sortAsc ? cmp : -cmp;
    });
  }, [parsedRows, sortCol, sortAsc]);

  function handleSort(colIdx: number) {
    if (sortCol === colIdx) {
      setSortAsc((prev) => !prev);
    } else {
      setSortCol(colIdx);
      setSortAsc(true);
    }
  }

  return (
    <div className="my-3 first:mt-0 last:mb-0 rounded-xl border border-zinc-800 bg-zinc-950/85 overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 border-b border-zinc-800/90 bg-zinc-900/80 text-[0.6875rem]">
        <div className="flex items-center gap-2 min-w-0">
          <span className="px-1.5 py-0.5 rounded-md border border-zinc-800 bg-zinc-950/70 font-mono text-zinc-400 lowercase">
            {language || "csv"}
          </span>
          {canRenderTable && (
            <span className="font-mono text-zinc-500 text-[0.625rem] tabular-nums">
              {dataRows.length} row{dataRows.length === 1 ? "" : "s"}
            </span>
          )}
        </div>

        <div className="flex items-center gap-1.5">
          {canRenderTable && (
            <div
              className="inline-flex items-center rounded-full border border-zinc-800 bg-zinc-950/90 p-0.5"
              role="tablist"
              aria-label="CSV view mode"
            >
              <button
                type="button"
                role="tab"
                aria-selected={activeMode === "table"}
                onClick={() => setMode("table")}
                className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium transition ${
                  activeMode === "table"
                    ? "bg-violet-500/25 text-violet-200 border border-violet-400/35"
                    : "text-zinc-400 hover:text-zinc-100 border border-transparent"
                }`}
              >
                <Table2 className="h-3 w-3" aria-hidden="true" />
                <span>Table</span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={activeMode === "raw"}
                onClick={() => setMode("raw")}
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

      {activeMode === "table" ? (
        <div className="overflow-x-auto">
          <table className="w-full border-collapse text-left text-xs">
            <thead className="bg-zinc-900/70 border-b border-zinc-800 text-zinc-200">
              <tr>
                {headers.map((header, idx) => (
                  <th
                    key={idx}
                    className="px-3 py-2 font-semibold whitespace-nowrap"
                  >
                    <button
                      type="button"
                      onClick={() => handleSort(idx)}
                      className="inline-flex items-center gap-1 hover:text-violet-300 transition"
                    >
                      <span>{header || `Col ${idx + 1}`}</span>
                      {sortCol === idx &&
                        (sortAsc ? (
                          <ArrowUp className="h-3 w-3 text-violet-400" aria-hidden="true" />
                        ) : (
                          <ArrowDown className="h-3 w-3 text-violet-400" aria-hidden="true" />
                        ))}
                    </button>
                  </th>
                ))}
              </tr>
            </thead>
            <tbody className="divide-y divide-zinc-800/70">
              {dataRows.map((row, rIdx) => (
                <tr key={rIdx} className="hover:bg-zinc-900/40 transition">
                  {headers.map((_, cIdx) => (
                    <td
                      key={cIdx}
                      className="px-3 py-2 text-zinc-300 align-top font-mono text-[0.75rem]"
                    >
                      {row[cIdx] ?? ""}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <pre className="overflow-x-auto p-3.5 text-xs leading-relaxed font-mono text-zinc-100">
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}
