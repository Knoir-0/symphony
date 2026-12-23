import {
  ChevronRight,
  Monitor,
  Moon,
  Palette,
  Scale,
  ScrollText,
  ShieldCheck,
  Sun,
} from "lucide-react";
import type { FoundationStatus } from "../types";
import type {
  ColorPalettePreference,
  ResolvedTheme,
  TextScalePreference,
  ThemePreference,
} from "../theme";
import { StatusDot } from "./ui/Badge";

interface SettingsViewProps {
  themePreference: ThemePreference;
  resolvedTheme: ResolvedTheme;
  onChangeTheme: (preference: ThemePreference) => void;
  palettePreference: ColorPalettePreference;
  onChangePalette: (preference: ColorPalettePreference) => void;
  textScalePreference: TextScalePreference;
  onChangeTextScale: (preference: TextScalePreference) => void;
  status: FoundationStatus;
  errorLogCount: number;
  onOpenErrorLog: () => void;
  onOpenLicenses: () => void;
}

const THEME_OPTIONS: Array<{
  value: ThemePreference;
  label: string;
  description: string;
  icon: typeof Monitor;
}> = [
  {
    value: "auto",
    label: "Auto",
    description: "Match your operating system appearance automatically.",
    icon: Monitor,
  },
  {
    value: "light",
    label: "Light",
    description: "Bright neutral Zinc surfaces with crisp Violet accents.",
    icon: Sun,
  },
  {
    value: "dark",
    label: "Dark",
    description: "Default neutral dark Zinc surfaces with Violet accents.",
    icon: Moon,
  },
];

const PALETTE_OPTIONS: Array<{
  value: ColorPalettePreference;
  label: string;
  description: string;
}> = [
  {
    value: "default",
    label: "Default",
    description: "Standard Emerald, Amber, and Rose status colors.",
  },
  {
    value: "rg-safe",
    label: "Red–Green Safe",
    description:
      "Protanopia & Deuteranopia friendly (Sky, Gold, and Vermilion).",
  },
  {
    value: "by-safe",
    label: "Blue–Yellow Safe",
    description: "Tritanopia friendly (Teal, Coral, and Crimson).",
  },
  {
    value: "mono",
    label: "Monochrome",
    description: "Luminance-stepped neutral palette for Achromatopsia.",
  },
];

const TEXT_SCALE_OPTIONS: Array<{
  value: TextScalePreference;
  label: string;
  scaleLabel: string;
  description: string;
  previewClass: string;
}> = [
  {
    value: "small",
    label: "Small",
    scaleLabel: "87.5%",
    description: "Compact density",
    previewClass: "text-[12px]",
  },
  {
    value: "default",
    label: "Default",
    scaleLabel: "100%",
    description: "Standard scale",
    previewClass: "text-[14px]",
  },
  {
    value: "large",
    label: "Large",
    scaleLabel: "112.5%",
    description: "Easier reading",
    previewClass: "text-[16px]",
  },
  {
    value: "xlarge",
    label: "Extra Large",
    scaleLabel: "125%",
    description: "Maximum legibility",
    previewClass: "text-[18px]",
  },
];

export function SettingsView({
  themePreference,
  resolvedTheme,
  onChangeTheme,
  palettePreference,
  onChangePalette,
  textScalePreference,
  onChangeTextScale,
  status,
  errorLogCount,
  onOpenErrorLog,
  onOpenLicenses,
}: SettingsViewProps) {
  return (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      {/* Appearance Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex items-start gap-3">
            <div className="h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-500/30 flex items-center justify-center text-violet-300 shrink-0">
              <Palette className="h-4 w-4" aria-hidden="true" />
            </div>
            <div>
              <h3 className="text-sm font-semibold text-zinc-100">
                Appearance
              </h3>
              <p className="text-xs text-zinc-400 mt-0.5">
                Choose how Symphony looks on this device. Defaults to Dark.
              </p>
            </div>
          </div>

          <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-[0.6875rem] font-medium border border-zinc-800 bg-zinc-950/70 text-zinc-300">
            <span
              className={`h-1.5 w-1.5 rounded-full ${
                resolvedTheme === "dark" ? "bg-violet-400" : "bg-amber-400"
              }`}
            />
            Active: {resolvedTheme === "dark" ? "Dark" : "Light"}
            {themePreference === "auto" ? " (System)" : ""}
          </span>
        </div>

        {/* Auto / Light / Dark Segmented Control */}
        <div
          role="radiogroup"
          aria-label="Theme mode"
          className="grid grid-cols-1 sm:grid-cols-3 gap-2.5"
        >
          {THEME_OPTIONS.map((option) => {
            const Icon = option.icon;
            const active = themePreference === option.value;
            return (
              <button
                key={option.value}
                type="button"
                role="radio"
                aria-checked={active}
                onClick={() => onChangeTheme(option.value)}
                className={`group text-left rounded-xl border p-3.5 transition ${
                  active
                    ? "border-violet-500/60 bg-violet-500/15 ring-1 ring-violet-500/30"
                    : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 hover:bg-zinc-900/80"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <Icon
                      aria-hidden="true"
                      className={`h-4 w-4 ${
                        active
                          ? "text-violet-300"
                          : "text-zinc-400 group-hover:text-zinc-200"
                      }`}
                    />
                    <span
                      className={`text-sm font-medium ${
                        active ? "text-violet-100" : "text-zinc-200"
                      }`}
                    >
                      {option.label}
                    </span>
                  </div>
                  <span
                    className={`h-4 w-4 rounded-full border flex items-center justify-center ${
                      active
                        ? "border-violet-400 bg-violet-600"
                        : "border-zinc-700 bg-zinc-900"
                    }`}
                  >
                    {active && (
                      <span className="h-1.5 w-1.5 rounded-full bg-white" />
                    )}
                  </span>
                </div>
                <p className="text-xs text-zinc-400 mt-2 leading-relaxed">
                  {option.description}
                </p>
              </button>
            );
          })}
        </div>

        {/* Color Palette Accessibility Selector */}
        <div className="pt-3 border-t border-zinc-800/80 space-y-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h4 className="text-xs font-semibold text-zinc-200">
                Color Palette
              </h4>
              <p className="text-xs text-zinc-400 mt-0.5">
                Remap status colors for color vision accessibility across Dark
                and Light modes.
              </p>
            </div>
            <span className="inline-flex items-center px-2.5 py-0.5 rounded-full text-[0.6875rem] font-medium border border-zinc-800 bg-zinc-950/70 text-zinc-300">
              {PALETTE_OPTIONS.find((p) => p.value === palettePreference)
                ?.label ?? "Default"}
            </span>
          </div>

          <div
            role="radiogroup"
            aria-label="Color palette"
            className="grid grid-cols-1 sm:grid-cols-2 gap-2.5"
          >
            {PALETTE_OPTIONS.map((option) => {
              const active = palettePreference === option.value;
              return (
                <button
                  key={option.value}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  onClick={() => onChangePalette(option.value)}
                  className={`group text-left rounded-xl border p-3.5 transition ${
                    active
                      ? "border-violet-500/60 bg-violet-500/15 ring-1 ring-violet-500/30"
                      : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 hover:bg-zinc-900/80"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2 min-w-0">
                      <span
                        className={`text-sm font-medium truncate ${
                          active ? "text-violet-100" : "text-zinc-200"
                        }`}
                      >
                        {option.label}
                      </span>
                      <span
                        data-palette={option.value}
                        className="palette-preview inline-flex items-center gap-1 shrink-0"
                        aria-hidden="true"
                      >
                        <StatusDot
                          tone="emerald"
                          size="sm"
                          className="text-emerald-500"
                        />
                        <StatusDot
                          tone="amber"
                          size="sm"
                          className="text-amber-500"
                        />
                        <StatusDot
                          tone="rose"
                          size="sm"
                          className="text-rose-500"
                        />
                      </span>
                    </div>
                    <span
                      className={`h-4 w-4 rounded-full border flex items-center justify-center shrink-0 ${
                        active
                          ? "border-violet-400 bg-violet-600"
                          : "border-zinc-700 bg-zinc-900"
                      }`}
                    >
                      {active && (
                        <span className="h-1.5 w-1.5 rounded-full bg-white" />
                      )}
                    </span>
                  </div>
                  <p className="text-xs text-zinc-400 mt-1.5 leading-relaxed">
                    {option.description}
                  </p>
                </button>
              );
            })}
          </div>
        </div>

        {/* Text Size Accessibility Selector */}
        <div className="pt-3 border-t border-zinc-800/80 space-y-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h4 className="text-xs font-semibold text-zinc-200">
                Text Size
              </h4>
              <p className="text-xs text-zinc-400 mt-0.5">
                Adjust interface text and control scale across all views.
              </p>
            </div>
            <span className="inline-flex items-center px-2.5 py-0.5 rounded-full text-[0.6875rem] font-medium border border-zinc-800 bg-zinc-950/70 text-zinc-300">
              {TEXT_SCALE_OPTIONS.find((t) => t.value === textScalePreference)
                ?.label ?? "Default"}{" "}
              (
              {TEXT_SCALE_OPTIONS.find((t) => t.value === textScalePreference)
                ?.scaleLabel ?? "100%"}
              )
            </span>
          </div>

          <div
            role="radiogroup"
            aria-label="Text size"
            className="grid grid-cols-2 sm:grid-cols-4 gap-2.5"
          >
            {TEXT_SCALE_OPTIONS.map((option) => {
              const active = textScalePreference === option.value;
              return (
                <button
                  key={option.value}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  onClick={() => onChangeTextScale(option.value)}
                  className={`group text-left rounded-xl border p-3 transition flex flex-col justify-between gap-1.5 ${
                    active
                      ? "border-violet-500/60 bg-violet-500/15 ring-1 ring-violet-500/30"
                      : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 hover:bg-zinc-900/80"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span
                      aria-hidden="true"
                      className={`font-semibold leading-none ${option.previewClass} ${
                        active ? "text-violet-200" : "text-zinc-300"
                      }`}
                    >
                      Aa
                    </span>
                    <span
                      className={`h-4 w-4 rounded-full border flex items-center justify-center shrink-0 ${
                        active
                          ? "border-violet-400 bg-violet-600"
                          : "border-zinc-700 bg-zinc-900"
                      }`}
                    >
                      {active && (
                        <span className="h-1.5 w-1.5 rounded-full bg-white" />
                      )}
                    </span>
                  </div>
                  <div>
                    <div
                      className={`text-sm font-medium ${
                        active ? "text-violet-100" : "text-zinc-200"
                      }`}
                    >
                      {option.label}
                    </div>
                    <p className="text-[0.6875rem] text-zinc-400 mt-0.5 leading-snug">
                      {option.scaleLabel} · {option.description}
                    </p>
                  </div>
                </button>
              );
            })}
          </div>
        </div>

        {/* Palette Swatches */}
        <div className="pt-3 border-t border-zinc-800/80 flex flex-wrap items-center justify-between gap-3 text-xs">
          <span className="text-zinc-400">Active palette tokens</span>
          <div className="flex flex-wrap items-center gap-2">
            <span className="inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-950 text-zinc-300">
              <span className="h-2.5 w-2.5 rounded-full bg-zinc-950 border border-zinc-600" />
              Surface
            </span>
            <span className="inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900 text-zinc-300">
              <StatusDot tone="violet" size="md" className="text-violet-500" />
              Accent
            </span>
            <span className="inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900 text-zinc-300">
              <StatusDot
                tone="emerald"
                size="md"
                className="text-emerald-500"
              />
              Success
            </span>
            <span className="inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900 text-zinc-300">
              <StatusDot tone="amber" size="md" className="text-amber-500" />
              Warning
            </span>
            <span className="inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900 text-zinc-300">
              <StatusDot tone="rose" size="md" className="text-rose-500" />
              Error
            </span>
          </div>
        </div>
      </div>

      {/* Environment Summary Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 space-y-3">
        <div className="flex items-center gap-2.5">
          <ShieldCheck className="h-4 w-4 text-violet-300" aria-hidden="true" />
          <h3 className="text-sm font-semibold text-zinc-100">
            Application & Runtime
          </h3>
        </div>
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 text-xs">
          <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
            <span className="text-zinc-400">Version</span>
            <span className="font-mono text-zinc-200">Symphony v0.1</span>
          </div>
          <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
            <span className="text-zinc-400">Runtime Mode</span>
            <span className="font-mono text-zinc-200">
              In-Process Engine (:{status.daemon_port})
            </span>
          </div>
          <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
            <span className="text-zinc-400">Mesh Port</span>
            <span className="font-mono text-zinc-200">
              :{status.mesh_port} (mTLS 1.3)
            </span>
          </div>
          <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
            <span className="text-zinc-400">Secret Storage</span>
            <span className="font-mono text-zinc-200">
              {status.secret_backend === "android_keystore"
                ? "Android Keystore"
                : status.secret_backend === "os_keychain"
                  ? "OS Keychain"
                  : "0600 Vault"}
            </span>
          </div>
        </div>
      </div>

      {/* Diagnostics & Error Log Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-start gap-3 min-w-0">
            <div className="h-9 w-9 rounded-xl bg-rose-500/15 border border-rose-500/30 flex items-center justify-center text-rose-300 shrink-0">
              <ScrollText className="h-4 w-4" aria-hidden="true" />
            </div>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="text-sm font-semibold text-zinc-100">
                  Error Log
                </h3>
                <span
                  className={`inline-flex items-center px-2 py-0.5 rounded-full text-[0.6875rem] font-mono font-medium border ${
                    errorLogCount > 0
                      ? "border-rose-500/35 bg-rose-500/15 text-rose-200"
                      : "border-zinc-800 bg-zinc-950/70 text-zinc-400"
                  }`}
                >
                  {errorLogCount} {errorLogCount === 1 ? "entry" : "entries"}
                </span>
              </div>
              <p className="text-xs text-zinc-400 mt-0.5">
                Inspect, search, and copy recorded runtime, mesh, inference, and
                interface errors.
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={onOpenErrorLog}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl border border-zinc-700 bg-zinc-950/80 hover:border-violet-500/50 hover:bg-violet-500/15 text-zinc-100 text-xs font-medium transition shrink-0"
          >
            Open Error Log
            <ChevronRight className="h-3.5 w-3.5 text-zinc-400" aria-hidden="true" />
          </button>
        </div>
      </div>

      {/* Licenses & Attributions Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-start gap-3 min-w-0">
            <div className="h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-500/30 flex items-center justify-center text-violet-300 shrink-0">
              <Scale className="h-4 w-4" aria-hidden="true" />
            </div>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="text-sm font-semibold text-zinc-100">
                  Licenses &amp; Attributions
                </h3>
                <span className="inline-flex items-center px-2 py-0.5 rounded-full text-[0.6875rem] font-mono font-medium border border-zinc-800 bg-zinc-950/70 text-zinc-400">
                  MIT / Apache-2.0
                </span>
              </div>
              <p className="text-xs text-zinc-400 mt-0.5">
                View Symphony&apos;s dual license and open-source attributions
                for bundled engines, Rust crates, and UI libraries.
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={onOpenLicenses}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl border border-zinc-700 bg-zinc-950/80 hover:border-violet-500/50 hover:bg-violet-500/15 text-zinc-100 text-xs font-medium transition shrink-0"
          >
            View Licenses
            <ChevronRight className="h-3.5 w-3.5 text-zinc-400" aria-hidden="true" />
          </button>
        </div>
      </div>
    </section>
  );
}
