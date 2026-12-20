import type { SemanticTone } from "../ui/Badge";

export interface SessionStatusIndicator {
  tone: SemanticTone;
  pulse?: boolean;
  label: string;
}

export interface SessionStatusContext {
  status: string;
  isGenerating?: boolean;
  hasPendingQuestions?: boolean;
  hasError?: boolean;
  isUnread?: boolean;
  hasWorktree?: boolean;
}

export function sessionStatusIndicator(
  ctx: SessionStatusContext,
): SessionStatusIndicator | null {
  if (ctx.isGenerating) {
    return { tone: "violet", pulse: true, label: "Generating…" };
  }
  if (ctx.hasPendingQuestions) {
    return { tone: "violet", pulse: true, label: "Waiting for your input" };
  }
  if (ctx.status === "planning") {
    return { tone: "violet", pulse: true, label: "Planning…" };
  }
  if (ctx.status === "running" && ctx.hasWorktree) {
    return { tone: "violet", pulse: true, label: "Running…" };
  }
  if (ctx.hasError) {
    return { tone: "rose", label: "Error" };
  }
  if (ctx.status === "failed") {
    return { tone: "rose", label: "Failed" };
  }
  if (ctx.status === "ready_for_review") {
    return { tone: "amber", label: "Ready for review" };
  }
  if (ctx.isUnread) {
    return { tone: "emerald", label: "New reply" };
  }
  if (ctx.status === "merged") {
    return { tone: "emerald", label: "Merged" };
  }
  return null;
}

export function sessionStatusDot(status: string): string | null {
  if (status === "ready_for_review") return "bg-amber-400";
  if (status === "planning") return "bg-violet-400 animate-pulse";
  if (status === "merged") return "bg-emerald-400";
  if (status === "failed") return "bg-rose-400";
  return null;
}

export function formatShortTime(iso: string): string {
  const dt = new Date(iso);
  if (Number.isNaN(dt.getTime())) return "";
  return dt.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

export function formatRelativeTime(iso: string): string {
  const ts = new Date(iso).getTime();
  if (Number.isNaN(ts)) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 60) return "now";
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}m`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h`;
  const diffDay = Math.floor(diffHr / 24);
  if (diffDay < 30) return `${diffDay}d`;
  return new Date(ts).toLocaleDateString([], { month: "short", day: "numeric" });
}
