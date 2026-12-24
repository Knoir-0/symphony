import { AlertCircle, AlertTriangle, CheckCircle2, X } from "lucide-react";

export type BannerVariant = "error" | "success" | "warning";

interface BannerProps {
  variant: BannerVariant;
  message: string;
  onDismiss?: () => void;
  className?: string;
}

const VARIANT_STYLES: Record<
  BannerVariant,
  { container: string; icon: string; dismiss: string }
> = {
  error: {
    container: "border-rose-500/35 bg-rose-500/10 text-rose-200",
    icon: "text-rose-400",
    dismiss: "text-rose-300 hover:text-rose-100 hover:bg-rose-500/15",
  },
  success: {
    container: "border-emerald-500/35 bg-emerald-500/10 text-emerald-200",
    icon: "text-emerald-400",
    dismiss: "text-emerald-300 hover:text-emerald-100 hover:bg-emerald-500/15",
  },
  warning: {
    container: "border-amber-500/35 bg-amber-500/10 text-amber-200",
    icon: "text-amber-400",
    dismiss: "text-amber-300 hover:text-amber-100 hover:bg-amber-500/15",
  },
};

export function Banner({
  variant,
  message,
  onDismiss,
  className = "",
}: BannerProps) {
  const styles = VARIANT_STYLES[variant];
  const Icon =
    variant === "error"
      ? AlertCircle
      : variant === "success"
        ? CheckCircle2
        : AlertTriangle;

  return (
    <div
      role={variant === "error" ? "alert" : "status"}
      className={`rounded-xl border px-3.5 py-2.5 text-xs flex items-start justify-between gap-3 ${styles.container} ${className}`}
    >
      <div className="flex items-start gap-2 min-w-0">
        <Icon
          className={`h-4 w-4 shrink-0 mt-0.5 ${styles.icon}`}
          aria-hidden="true"
        />
        <span className="leading-relaxed break-words">{message}</span>
      </div>
      {onDismiss && (
        <button
          type="button"
          onClick={onDismiss}
          aria-label={`Dismiss ${variant} message`}
          className={`touch-target h-8 w-8 -mr-1 -my-1 rounded-full flex items-center justify-center shrink-0 transition ${styles.dismiss}`}
        >
          <X className="h-3.5 w-3.5" aria-hidden="true" />
        </button>
      )}
    </div>
  );
}
