export interface SwitchProps {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
  disabled?: boolean;
  size?: "sm" | "md";
  className?: string;
}

export function Switch({
  checked,
  onChange,
  label,
  disabled = false,
  size = "md",
  className = "",
}: SwitchProps) {
  const trackSize = size === "sm" ? "h-4.5 w-8" : "h-5 w-9";
  const thumbSize = size === "sm" ? "h-3 w-3" : "h-3.5 w-3.5";
  const thumbTranslate = checked ? "translate-x-4" : "translate-x-0.5";

  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`touch-target relative inline-flex ${trackSize} shrink-0 items-center rounded-full border transition disabled:opacity-50 ${
        checked
          ? "bg-violet-500 border-violet-400"
          : "bg-zinc-800 border-zinc-700"
      } ${className}`}
    >
      <span
        className={`inline-block ${thumbSize} rounded-full bg-white transition-transform ${thumbTranslate}`}
      />
    </button>
  );
}
