import type { ReactNode } from "react";

export interface SegmentedOption<T extends string> {
  value: T;
  label: string;
  icon?: ReactNode;
  badge?: string | number;
  title?: string;
}

interface SegmentedControlProps<T extends string> {
  options: Array<SegmentedOption<T>>;
  value: T;
  onChange: (value: T) => void;
  size?: "sm" | "md";
  mono?: boolean;
  fullWidth?: boolean;
  fullWidthMobile?: boolean;
  ariaLabel?: string;
  className?: string;
}

export function SegmentedControl<T extends string>({
  options,
  value,
  onChange,
  size = "md",
  mono = false,
  fullWidth = false,
  fullWidthMobile = false,
  ariaLabel,
  className = "",
}: SegmentedControlProps<T>) {
  const trackClasses = fullWidth
    ? `grid w-full rounded-full border border-zinc-800 bg-zinc-950 ${
        size === "sm" ? "p-0.5 gap-0.5" : "p-1 gap-1"
      }`
    : fullWidthMobile
      ? `grid lg:inline-flex rounded-full border border-zinc-800 bg-zinc-950 ${
          size === "sm" ? "p-0.5 gap-0.5" : "p-1 gap-1"
        }`
      : `inline-flex items-center rounded-full border border-zinc-800 bg-zinc-950 ${
          size === "sm" ? "p-0.5 gap-0.5" : "p-1 gap-1"
        }`;

  const gridStyle =
    fullWidth || fullWidthMobile
      ? { gridTemplateColumns: `repeat(${options.length}, minmax(0, 1fr))` }
      : undefined;

  return (
    <div
      role="tablist"
      aria-label={ariaLabel}
      style={gridStyle}
      className={`${trackClasses} ${className}`}
    >
      {options.map((opt) => {
        const active = opt.value === value;
        return (
          <button
            key={opt.value}
            type="button"
            role="tab"
            aria-selected={active}
            title={opt.title}
            onClick={() => onChange(opt.value)}
            className={`inline-flex items-center justify-center gap-1.5 transition min-w-0 ${
              size === "sm"
                ? "min-h-9 px-3 py-1.5 rounded-full text-[0.6875rem]"
                : "min-h-10 px-3.5 py-2 rounded-full text-xs"
            } ${mono ? "font-mono" : ""} ${
              active
                ? "bg-violet-500/25 text-violet-200 border border-violet-400/35 font-semibold"
                : "text-zinc-400 hover:text-zinc-200 border border-transparent font-medium"
            }`}
          >
            {opt.icon}
            <span className="truncate">{opt.label}</span>
            {opt.badge !== undefined && (
              <span
                className={`text-[0.6875rem] px-1.5 py-0.5 rounded-full font-mono leading-none ${
                  active
                    ? "bg-violet-500/25 text-violet-100"
                    : "bg-zinc-800 text-zinc-400"
                }`}
              >
                {opt.badge}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}
