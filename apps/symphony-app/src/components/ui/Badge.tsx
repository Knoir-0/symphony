import type { ReactNode } from "react";
import type { HardwareFitBadge } from "../../types";

type SemanticTone = "neutral" | "violet" | "emerald" | "amber" | "rose";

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
  return (
    <span
      className={`inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[11px] font-medium shrink-0 ${
        bordered ? "border" : ""
      } ${mono ? "font-mono" : ""} ${PILL_TONES[tone]} ${className}`}
    >
      {dotColor && (
        <span
          className={`h-1.5 w-1.5 rounded-full shrink-0 ${dotColor} ${
            pulse ? "animate-pulse" : ""
          }`}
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
  children,
  className = "",
}: {
  tone?: SemanticTone;
  mono?: boolean;
  children: ReactNode;
  className?: string;
}) {
  return (
    <span
      className={`inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md text-[10px] font-medium shrink-0 ${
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
      <StatusPill tone="emerald" bordered={false}>
        Fast
      </StatusPill>
    );
  }
  if (badge === "balanced") {
    return (
      <StatusPill tone="amber" bordered={false}>
        Balanced
      </StatusPill>
    );
  }
  return (
    <StatusPill tone="rose" bordered={false}>
      Too Large
    </StatusPill>
  );
}
