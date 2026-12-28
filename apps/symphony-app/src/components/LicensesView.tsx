import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  ChevronDown,
  ExternalLink,
  Scale,
  Search,
  ShieldCheck,
  X,
} from "lucide-react";
import { copyTextToClipboard, openExternalUrl } from "../api";
import {
  LICENSE_MANIFEST,
  type AttributionEntry,
  type LicenseCategory,
} from "../data/licenses.generated";
import { CopyButton } from "./ui/CopyableField";
import { SegmentedControl } from "./ui/SegmentedControl";

type CategoryFilter = "all" | LicenseCategory;
type OwnLicenseTab = "mit" | "apache";

export type LicensesSection = "all" | "licenses" | "attributions";

interface LicensesViewProps {
  onBack?: () => void;
  embedded?: boolean;
  section?: LicensesSection;
}

const CATEGORY_LABELS: Record<LicenseCategory, string> = {
  native: "Native",
  rust: "Rust",
  web: "Web",
};

function formatOwnLicensesForCopy(): string {
  const { own, licenseTexts } = LICENSE_MANIFEST;
  return [
    `${own.name} v${own.version}`,
    `${own.copyright}`,
    `License: ${own.spdx}`,
    "",
    "=== MIT LICENSE ===",
    licenseTexts[own.mitTextIndex] ?? "",
    "",
    "=== APACHE LICENSE 2.0 ===",
    licenseTexts[own.apacheTextIndex] ?? "",
  ].join("\n");
}

function formatAttributionsForCopy(): string {
  const { attributions, licenseTexts } = LICENSE_MANIFEST;
  const sections: string[] = [
    "=== THIRD-PARTY OPEN-SOURCE ATTRIBUTIONS ===",
  ];

  for (const item of attributions) {
    sections.push("");
    sections.push(
      `--- ${item.name} (${item.version}) [${item.license}] ---`,
    );
    sections.push(`Author: ${item.author}`);
    if (item.repository) {
      sections.push(`Source: ${item.repository}`);
    }
    if (item.licenseTextIndex !== null && licenseTexts[item.licenseTextIndex]) {
      sections.push("");
      sections.push(licenseTexts[item.licenseTextIndex]);
    }
  }

  return sections.join("\n");
}

function formatAllNoticesForCopy(): string {
  return `${formatOwnLicensesForCopy()}\n\n${formatAttributionsForCopy()}`;
}

export function LicensesView({
  onBack,
  embedded = false,
  section = "all",
}: LicensesViewProps) {
  const [ownTab, setOwnTab] = useState<OwnLicenseTab>("mit");
  const [categoryFilter, setCategoryFilter] = useState<CategoryFilter>("all");
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({});
  const [copiedAll, setCopiedAll] = useState<boolean>(false);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const { own, attributions, licenseTexts } = LICENSE_MANIFEST;

  const counts = useMemo(() => {
    let native = 0;
    let rust = 0;
    let web = 0;
    for (const item of attributions) {
      if (item.category === "native") native += 1;
      else if (item.category === "rust") rust += 1;
      else web += 1;
    }
    return { all: attributions.length, native, rust, web };
  }, [attributions]);

  const filteredAttributions = useMemo(() => {
    const terms = searchQuery
      .trim()
      .toLowerCase()
      .split(/\s+/)
      .filter(Boolean);

    return attributions.filter((entry) => {
      if (categoryFilter !== "all" && entry.category !== categoryFilter) {
        return false;
      }
      if (terms.length === 0) return true;
      const haystack = [
        entry.name,
        entry.version,
        entry.license,
        entry.author,
        entry.category,
        entry.description ?? "",
      ]
        .join(" ")
        .toLowerCase();
      return terms.every((term) => haystack.includes(term));
    });
  }, [attributions, categoryFilter, searchQuery]);

  const toggleExpanded = useCallback((id: string) => {
    setExpandedIds((prev) => ({ ...prev, [id]: !prev[id] }));
  }, []);

  const showLicenses = section === "all" || section === "licenses";
  const showAttributions = section === "all" || section === "attributions";

  const handleCopyAllNotices = useCallback(async () => {
    const text =
      section === "licenses"
        ? formatOwnLicensesForCopy()
        : section === "attributions"
          ? formatAttributionsForCopy()
          : formatAllNoticesForCopy();
    const ok = await copyTextToClipboard(text);
    if (!ok) return;
    setCopiedAll(true);
    if (copyTimerRef.current !== null) {
      window.clearTimeout(copyTimerRef.current);
    }
    copyTimerRef.current = window.setTimeout(() => {
      setCopiedAll(false);
    }, 1800);
  }, [section]);

  const copyLabel =
    section === "licenses" ? "Copy Licenses" : "Copy All Notices";
  const copyTitle =
    section === "licenses"
      ? "Copy Symphony MIT and Apache-2.0 licenses"
      : section === "attributions"
        ? "Copy all third-party open-source notices"
        : "Copy Symphony licenses and all third-party notices";

  const ownLicenseText =
    ownTab === "mit"
      ? (licenseTexts[own.mitTextIndex] ?? "")
      : (licenseTexts[own.apacheTextIndex] ?? "");

  return (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      {/* Top Bar */}
      <div
        className={`flex flex-wrap items-center gap-2.5 ${
          embedded ? "justify-end" : "justify-between"
        }`}
      >
        {!embedded && onBack && (
          <button
            type="button"
            onClick={onBack}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
          >
            <ArrowLeft className="h-3.5 w-3.5" aria-hidden="true" />
            Back to Settings
          </button>
        )}

        <CopyButton
          copied={copiedAll}
          onCopy={() => void handleCopyAllNotices()}
          label={copyLabel}
          copiedLabel="Copied"
          title={copyTitle}
        />
      </div>

      {/* Symphony Own Dual-License Card */}
      {showLicenses && (
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 space-y-3.5">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="flex items-start gap-3 min-w-0">
              <div className="h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-500/30 flex items-center justify-center text-violet-300 shrink-0">
                <ShieldCheck className="h-4 w-4" aria-hidden="true" />
              </div>
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="text-sm font-semibold text-zinc-100">
                    {own.name} v{own.version}
                  </h2>
                  <span className="inline-flex items-center px-2 py-0.5 rounded-full text-[0.6875rem] font-mono font-medium border border-violet-500/35 bg-violet-500/15 text-violet-200">
                    {own.spdx}
                  </span>
                </div>
                <p className="text-xs text-zinc-400 mt-0.5">
                  {own.copyright} · Dual-licensed under MIT or Apache-2.0 at your
                  option.
                </p>
              </div>
            </div>

            <SegmentedControl<OwnLicenseTab>
              value={ownTab}
              onChange={setOwnTab}
              ariaLabel="Symphony license text"
              size="sm"
              options={[
                { value: "mit", label: "MIT" },
                { value: "apache", label: "Apache-2.0" },
              ]}
            />
          </div>

          <pre
            className={`rounded-xl border border-zinc-800 bg-zinc-950/70 p-3.5 text-[0.6875rem] font-mono text-zinc-300 whitespace-pre-wrap leading-relaxed overflow-y-auto select-text ${
              section === "licenses" ? "max-h-[65vh]" : "max-h-60"
            }`}
          >
            {ownLicenseText}
          </pre>
        </div>
      )}

      {/* Third-Party Open-Source Attributions */}
      {showAttributions && (
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 sm:p-5 space-y-3.5">
          <div className="flex flex-wrap items-start justify-between gap-2.5">
            <div className="flex items-start gap-3 min-w-0">
              <div className="h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-500/30 flex items-center justify-center text-violet-300 shrink-0">
                <Scale className="h-4 w-4" aria-hidden="true" />
              </div>
              <div className="min-w-0">
                <h3 className="text-sm font-semibold text-zinc-100">
                  Open-Source Attributions
                </h3>
                <p className="text-xs text-zinc-400 mt-0.5">
                  Bundled native engines, direct Rust workspace crates, and
                  frontend libraries used by Symphony.
                </p>
              </div>
            </div>
            <span className="inline-flex items-center px-2.5 py-0.5 rounded-full text-[0.6875rem] font-mono font-medium border border-zinc-800 bg-zinc-950/70 text-zinc-300 shrink-0">
              {filteredAttributions.length} of {attributions.length}
            </span>
          </div>

          {/* Search & Category Filter */}
          <div className="flex flex-col sm:flex-row sm:items-center gap-2.5">
            <div className="relative flex-1 min-w-0">
              <Search
                className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 h-4 w-4 text-zinc-400"
                aria-hidden="true"
              />
              <input
                type="search"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder="Search package, license (MIT, Apache-2.0, BSD…), or author…"
                aria-label="Search open-source attributions"
                className="w-full rounded-xl border border-zinc-800 bg-zinc-950/80 pl-9 pr-9 py-2 text-xs sm:text-sm text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500/60 focus:ring-1 focus:ring-violet-500/30 transition"
              />
              {searchQuery && (
                <button
                  type="button"
                  onClick={() => setSearchQuery("")}
                  aria-label="Clear search filter"
                  className="absolute right-2.5 top-1/2 -translate-y-1/2 p-1 rounded-full text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/80 transition"
                >
                  <X className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
              )}
            </div>

            <SegmentedControl<CategoryFilter>
              value={categoryFilter}
              onChange={setCategoryFilter}
              ariaLabel="Filter by dependency category"
              fullWidthMobile
              size="sm"
              options={[
                { value: "all", label: "All", badge: counts.all },
                { value: "native", label: "Native", badge: counts.native },
                { value: "rust", label: "Rust", badge: counts.rust },
                { value: "web", label: "Web", badge: counts.web },
              ]}
            />
          </div>

          {/* Attribution List */}
          {filteredAttributions.length === 0 ? (
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-6 text-center text-xs text-zinc-400">
              No attributions match your current search or category filter.
            </div>
          ) : (
            <div className="space-y-2">
              {filteredAttributions.map((entry) => (
                <AttributionRow
                  key={entry.id}
                  entry={entry}
                  expanded={Boolean(expandedIds[entry.id])}
                  licenseText={
                    entry.licenseTextIndex !== null
                      ? (licenseTexts[entry.licenseTextIndex] ?? null)
                      : null
                  }
                  onToggle={() => toggleExpanded(entry.id)}
                />
              ))}
            </div>
          )}
        </div>
      )}
    </section>
  );
}

function AttributionRow({
  entry,
  expanded,
  licenseText,
  onToggle,
}: {
  entry: AttributionEntry;
  expanded: boolean;
  licenseText: string | null;
  onToggle: () => void;
}) {
  return (
    <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 overflow-hidden">
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={expanded}
        className="w-full text-left px-3.5 py-3 flex items-center justify-between gap-3 hover:bg-zinc-900/70 transition"
      >
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-1.5 sm:gap-2">
            <span className="text-xs sm:text-sm font-medium text-zinc-100">
              {entry.name}
            </span>
            <span className="text-[0.6875rem] font-mono text-zinc-400">
              {/^\d/.test(entry.version) ? `v${entry.version}` : entry.version}
            </span>
            <span className="inline-flex items-center px-2 py-0.5 rounded-full text-[0.6875rem] font-mono border border-zinc-800 bg-zinc-900 text-zinc-300">
              {entry.license}
            </span>
            <span className="inline-flex items-center px-1.5 py-0.5 rounded-md text-[0.625rem] font-medium uppercase tracking-wide border border-zinc-800/80 bg-zinc-900/70 text-zinc-400">
              {CATEGORY_LABELS[entry.category]}
            </span>
          </div>
          <p className="text-xs text-zinc-400 mt-0.5 truncate">
            {entry.author}
            {entry.description ? ` · ${entry.description}` : ""}
          </p>
        </div>
        <ChevronDown
          className={`h-4 w-4 text-zinc-400 shrink-0 transition-transform ${
            expanded ? "rotate-180" : ""
          }`}
          aria-hidden="true"
        />
      </button>

      {expanded && (
        <div className="px-3.5 pb-3.5 pt-2.5 border-t border-zinc-800/80 space-y-2.5">
          {entry.description && (
            <p className="text-xs text-zinc-300 leading-relaxed">
              {entry.description}
            </p>
          )}
          {licenseText ? (
            <pre className="rounded-lg border border-zinc-800/80 bg-zinc-900/60 p-3 text-[0.6875rem] font-mono text-zinc-300 whitespace-pre-wrap leading-relaxed max-h-64 overflow-y-auto select-text">
              {licenseText}
            </pre>
          ) : (
            <p className="text-xs text-zinc-400">
              Licensed under <span className="font-mono text-zinc-300">{entry.license}</span>.
              See the upstream repository for full license terms.
            </p>
          )}
          {entry.repository && (
            <div className="flex items-center gap-1.5 text-xs">
              <a
                href={entry.repository}
                target="_blank"
                rel="noopener noreferrer"
                onClick={(e) => {
                  if (entry.repository && /^https?:\/\//i.test(entry.repository)) {
                    e.preventDefault();
                    void openExternalUrl(entry.repository).catch(() => {});
                  }
                }}
                className="inline-flex items-center gap-1 text-violet-300 hover:text-violet-200 hover:underline truncate"
              >
                <span className="truncate">{entry.repository}</span>
                <ExternalLink className="h-3 w-3 shrink-0" aria-hidden="true" />
              </a>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
