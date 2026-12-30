import type { ReactNode } from "react";
import type { HardwareFitBadge } from "../../types";

export type SemanticTone = "neutral" | "violet" | "emerald" | "amber" | "rose";

const PILL_TONES: Record<SemanticTone, string> = {
  neutral: "bg-zinc-800 border-zinc-700 text-zinc-300",
  violet: "bg-violet-500/15 border-violet-400/35 text-violet-200",
  emerald: "bg-emerald-500/15 border-emerald-400/35 text-emerald-200",
  amber: "bg-amber-500/15 border-amber-400/35 text-amber-200",
  rose: "bg-rose-500/15 border-rose-400/35 text-rose-200",
};

const TAG_TONES: Record<SemanticTone, string> = {
  neutral: "bg-zinc-800 text-zinc-300",
  violet: "bg-violet-500/15 text-violet-300",
  emerald: "bg-emerald-500/15 text-emerald-300",
  amber: "bg-amber-500/15 text-amber-300",
  rose: "bg-rose-500/15 text-rose-300",
};

const DOT_TONES: Record<SemanticTone, string> = {
  neutral: "text-zinc-400",
  violet: "text-violet-400",
  emerald: "text-emerald-400",
  amber: "text-amber-400",
  rose: "text-rose-400",
};

const DOT_SIZES: Record<"sm" | "md", string> = {
  sm: "h-2.5 w-2.5",
  md: "h-3 w-3",
};

const CIRCLE_OUTER = "M8 1a7 7 0 1 0 0 14A7 7 0 0 0 8 1Z";
const HEX_OUTER = "M8 .2 14.75 4.1v7.8L8 15.8 1.25 11.9V4.1L8 .2Z";

const CIRCLE_CUTOUTS: Record<SemanticTone, string> = {
  amber: "M8 3.6 12.2 11.1H3.8L8 3.6Z",
  rose: "M5.4 3.9 8 6.5l2.6-2.6 1.5 1.5L9.5 8l2.6 2.6-1.5 1.5L8 9.5l-2.6 2.6-1.5-1.5L6.5 8 3.9 5.4 5.4 3.9Z",
  emerald: "M6.8 3.6h2.4v3.2h3.2v2.4H9.2v3.2H6.8V9.2H3.6V6.8h3.2V3.6Z",
  violet: "M8 5.6a2.4 2.4 0 1 0 0 4.8 2.4 2.4 0 0 0 0-4.8Z",
  neutral: "M8 3.4a4.6 4.6 0 1 0 0 9.2 4.6 4.6 0 0 0 0-9.2Z",
};

const HEX_CUTOUTS: Record<SemanticTone, string> = {
  amber: CIRCLE_CUTOUTS.amber,
  rose: CIRCLE_CUTOUTS.rose,
  emerald: CIRCLE_CUTOUTS.emerald,
  violet: "M8 5.2 10.42 6.6v2.8L8 10.8 5.58 9.4V6.6L8 5.2Z",
  neutral: "M8 3 12.33 5.5v5L8 13 3.67 10.5v-5L8 3Z",
};

/**
 * Accessible semantic status indicator with full 5-tone shape redundancy
 * (uniform circular medallion — or pointy-top vertical hexagon under
 * Hexagonify — with distinct inner cutouts):
 * - neutral: hollow ring / hollow hexagon
 * - violet (accent): center dot / mini hexagon cutout
 * - emerald (success): plus (+) cutout
 * - amber (warning): upward triangle cutout
 * - rose (error): X cutout
 */
export function StatusDot({
  tone = "neutral",
  size = "sm",
  pulse = false,
  className = "",
}: {
  tone?: SemanticTone;
  size?: "sm" | "md";
  pulse?: boolean;
  className?: string;
}) {
  const colorClass = /\btext-/.test(className) ? "" : DOT_TONES[tone];
  const circlePath = `${CIRCLE_OUTER}${CIRCLE_CUTOUTS[tone]}`;
  const hexPath = `${HEX_OUTER}${HEX_CUTOUTS[tone]}`;
  return (
    <svg
      viewBox="0 0 16 16"
      fill="currentColor"
      aria-hidden="true"
      className={`symphony-status-dot inline-block shrink-0 ${DOT_SIZES[size]} ${colorClass} ${
        pulse ? "animate-pulse" : ""
      } ${className}`}
    >
      <path
        className="symphony-status-dot-circle"
        fillRule="evenodd"
        clipRule="evenodd"
        d={circlePath}
      />
      <path
        className="symphony-status-dot-hex"
        fillRule="evenodd"
        clipRule="evenodd"
        d={hexPath}
      />
    </svg>
  );
}

function inferDotTone(dotColor: string, fallback: SemanticTone): SemanticTone {
  if (dotColor.includes("amber")) return "amber";
  if (dotColor.includes("rose")) return "rose";
  if (dotColor.includes("emerald")) return "emerald";
  if (dotColor.includes("violet")) return "violet";
  if (dotColor.includes("zinc")) return "neutral";
  return fallback;
}

/** Live / semantic state badge — always rounded-full. */
export function StatusPill({
  tone = "neutral",
  pulse = false,
  dotColor,
  mono = false,
  bordered = true,
  children,
  className = "",
}: {
  tone?: SemanticTone;
  pulse?: boolean;
  dotColor?: string;
  mono?: boolean;
  bordered?: boolean;
  children: ReactNode;
  className?: string;
}) {
  const resolvedDotTone = dotColor ? inferDotTone(dotColor, tone) : tone;
  const dotColorClass = dotColor ? dotColor.replace(/\bbg-/g, "text-") : "";

  return (
    <span
      className={`hex-badge inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[0.6875rem] font-medium shrink-0 ${
        bordered ? "border" : ""
      } ${mono ? "font-mono" : ""} ${PILL_TONES[tone]} ${className}`}
    >
      {dotColor && (
        <StatusDot
          tone={resolvedDotTone}
          size="sm"
          pulse={pulse}
          className={dotColorClass}
        />
      )}
      {children}
    </span>
  );
}

/** Static metadata attribute chip — always rounded-md. */
export function MetaTag({
  tone = "neutral",
  mono = false,
  title,
  children,
  className = "",
}: {
  tone?: SemanticTone;
  mono?: boolean;
  title?: string;
  children: ReactNode;
  className?: string;
}) {
  return (
    <span
      title={title}
      className={`hex-badge inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md text-[0.625rem] font-medium shrink-0 ${
        mono ? "font-mono" : ""
      } ${TAG_TONES[tone]} ${className}`}
    >
      {children}
    </span>
  );
}

export function FitBadgePill({ badge }: { badge: HardwareFitBadge }) {
  if (badge === "fast") {
    return (
      <StatusPill tone="emerald" dotColor="bg-emerald-400" bordered={false}>
        Fast
      </StatusPill>
    );
  }
  if (badge === "balanced") {
    return (
      <StatusPill tone="amber" dotColor="bg-amber-400" bordered={false}>
        Balanced
      </StatusPill>
    );
  }
  return (
    <StatusPill tone="rose" dotColor="bg-rose-400" bordered={false}>
      Too Large
    </StatusPill>
  );
}
