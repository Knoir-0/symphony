export type ThemePreference = "auto" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";
export type AccentColorPreference =
  | "nightshade"
  | "mono"
  | "steel"
  | "slate"
  | "sand"
  | "plum"
  | "moss";
export type ColorPalettePreference = "default" | "rg-safe" | "by-safe" | "mono";
export type TextScalePreference = "small" | "default" | "large" | "xlarge";

export const THEME_STORAGE_KEY = "symphony.theme";
export const DEFAULT_THEME_PREFERENCE: ThemePreference = "dark";

export const ACCENT_STORAGE_KEY = "symphony.accent";
export const DEFAULT_ACCENT_PREFERENCE: AccentColorPreference = "nightshade";

export const PALETTE_STORAGE_KEY = "symphony.palette";
export const DEFAULT_PALETTE_PREFERENCE: ColorPalettePreference = "default";

export const TEXT_SCALE_STORAGE_KEY = "symphony.textScale";
export const DEFAULT_TEXT_SCALE_PREFERENCE: TextScalePreference = "default";

export const REDUCED_MOTION_STORAGE_KEY = "symphony.reducedMotion";
export const HEXAGONIFY_STORAGE_KEY = "symphony.hexagonify";
export const WORKSPACE_LAYOUT_RESET_EVENT = "symphony:layout-reset";

export const WORKSPACE_LAYOUT_STORAGE_KEYS = [
  "symphony.sidebarCollapsed",
  "symphony.sidebarWidth",
  "symphony.orchestrateRailOpen",
  "symphony.orchestrateRailWidth",
  "symphony.automateRailOpen",
  "symphony.automateRailWidth",
  "symphony.inboxRailOpen",
  "symphony.inboxRailWidth",
  "symphony.intelligenceRailOpen",
  "symphony.intelligenceRailWidth",
  "symphony.modelsRailOpen",
  "symphony.modelsRailWidth",
  "symphony.meshRailOpen",
  "symphony.meshRailWidth",
  "symphony.permissionsRailOpen",
  "symphony.permissionsRailWidth",
  "symphony.settingsRailOpen",
  "symphony.settingsRailWidth",
] as const;

export function isThemePreference(value: unknown): value is ThemePreference {
  return value === "auto" || value === "light" || value === "dark";
}

export function isAccentColorPreference(
  value: unknown,
): value is AccentColorPreference {
  return (
    value === "nightshade" ||
    value === "mono" ||
    value === "steel" ||
    value === "slate" ||
    value === "sand" ||
    value === "plum" ||
    value === "moss"
  );
}

export function isColorPalettePreference(
  value: unknown,
): value is ColorPalettePreference {
  return (
    value === "default" ||
    value === "rg-safe" ||
    value === "by-safe" ||
    value === "mono"
  );
}

export function isTextScalePreference(
  value: unknown,
): value is TextScalePreference {
  return (
    value === "small" ||
    value === "default" ||
    value === "large" ||
    value === "xlarge"
  );
}

export function loadThemePreference(): ThemePreference {
  try {
    const raw = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (isThemePreference(raw)) {
      return raw;
    }
  } catch {
    // Ignore storage read errors in restricted webviews.
  }
  return DEFAULT_THEME_PREFERENCE;
}

export function saveThemePreference(preference: ThemePreference): void {
  try {
    window.localStorage.setItem(THEME_STORAGE_KEY, preference);
  } catch {
    // Ignore storage write errors in restricted webviews.
  }
}

export function loadAccentPreference(): AccentColorPreference {
  try {
    const raw = window.localStorage.getItem(ACCENT_STORAGE_KEY);
    if (isAccentColorPreference(raw)) {
      return raw;
    }
  } catch {
    // Ignore storage read errors in restricted webviews.
  }
  return DEFAULT_ACCENT_PREFERENCE;
}

export function saveAccentPreference(preference: AccentColorPreference): void {
  try {
    window.localStorage.setItem(ACCENT_STORAGE_KEY, preference);
  } catch {
    // Ignore storage write errors in restricted webviews.
  }
}

export function applyAccentToDocument(preference: AccentColorPreference): void {
  const root = document.documentElement;
  if (preference === "nightshade") {
    delete root.dataset.accent;
  } else {
    root.dataset.accent = preference;
  }
}

export function loadPalettePreference(): ColorPalettePreference {
  try {
    const raw = window.localStorage.getItem(PALETTE_STORAGE_KEY);
    if (isColorPalettePreference(raw)) {
      return raw;
    }
  } catch {
    // Ignore storage read errors in restricted webviews.
  }
  return DEFAULT_PALETTE_PREFERENCE;
}

export function savePalettePreference(
  preference: ColorPalettePreference,
): void {
  try {
    window.localStorage.setItem(PALETTE_STORAGE_KEY, preference);
  } catch {
    // Ignore storage write errors in restricted webviews.
  }
}

export function applyPaletteToDocument(
  preference: ColorPalettePreference,
): void {
  const root = document.documentElement;
  if (preference === "default") {
    delete root.dataset.palette;
  } else {
    root.dataset.palette = preference;
  }
}

export function loadTextScalePreference(): TextScalePreference {
  try {
    const raw = window.localStorage.getItem(TEXT_SCALE_STORAGE_KEY);
    if (isTextScalePreference(raw)) {
      return raw;
    }
  } catch {
    // Ignore storage read errors in restricted webviews.
  }
  return DEFAULT_TEXT_SCALE_PREFERENCE;
}

export function saveTextScalePreference(
  preference: TextScalePreference,
): void {
  try {
    window.localStorage.setItem(TEXT_SCALE_STORAGE_KEY, preference);
  } catch {
    // Ignore storage write errors in restricted webviews.
  }
}

export function applyTextScaleToDocument(
  preference: TextScalePreference,
): void {
  const root = document.documentElement;
  if (preference === "default") {
    delete root.dataset.textScale;
  } else {
    root.dataset.textScale = preference;
  }
}

export function getSystemTheme(): ResolvedTheme {
  if (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-color-scheme: light)").matches
  ) {
    return "light";
  }
  return "dark";
}

export function resolveTheme(preference: ThemePreference): ResolvedTheme {
  if (preference === "auto") {
    return getSystemTheme();
  }
  return preference;
}

interface AndroidSystemUiBridge {
  setLightSystemBars?: (isLight: boolean) => void;
  requestInsetsSync?: () => void;
}

declare global {
  interface Window {
    __SYMPHONY_ANDROID_UI__?: AndroidSystemUiBridge;
  }
}

export function applyThemeToDocument(preference: ThemePreference): ResolvedTheme {
  const resolved = resolveTheme(preference);
  const root = document.documentElement;
  root.classList.toggle("dark", resolved === "dark");
  root.classList.toggle("light", resolved === "light");
  root.dataset.theme = resolved;
  root.dataset.themePreference = preference;

  if (typeof document !== "undefined") {
    const meta = document.querySelector('meta[name="theme-color"]');
    if (meta) {
      meta.setAttribute("content", resolved === "light" ? "#bdbdc5" : "#09090b");
    }
  }
  if (typeof window !== "undefined") {
    try {
      window.__SYMPHONY_ANDROID_UI__?.setLightSystemBars?.(resolved === "light");
      window.__SYMPHONY_ANDROID_UI__?.requestInsetsSync?.();
    } catch {
      // Ignore transient WebView bridge errors.
    }
  }
  return resolved;
}

export function loadReducedMotionPreference(): boolean {
  try {
    return window.localStorage.getItem(REDUCED_MOTION_STORAGE_KEY) === "true";
  } catch {
    // Ignore storage read errors in restricted webviews.
    return false;
  }
}

export function saveReducedMotionPreference(reduced: boolean): void {
  try {
    window.localStorage.setItem(
      REDUCED_MOTION_STORAGE_KEY,
      reduced ? "true" : "false",
    );
  } catch {
    // Ignore storage write errors in restricted webviews.
  }
}

export function applyReducedMotionToDocument(reduced: boolean): void {
  const root = document.documentElement;
  if (reduced) {
    root.dataset.reducedMotion = "true";
  } else {
    delete root.dataset.reducedMotion;
  }
}

export function loadHexagonifyPreference(): boolean {
  try {
    return window.localStorage.getItem(HEXAGONIFY_STORAGE_KEY) === "true";
  } catch {
    // Ignore storage read errors in restricted webviews.
    return false;
  }
}

export function saveHexagonifyPreference(enabled: boolean): void {
  try {
    window.localStorage.setItem(
      HEXAGONIFY_STORAGE_KEY,
      enabled ? "true" : "false",
    );
  } catch {
    // Ignore storage write errors in restricted webviews.
  }
}

export function applyHexagonifyToDocument(enabled: boolean): void {
  const root = document.documentElement;
  if (enabled) {
    root.dataset.hexagonify = "true";
  } else {
    delete root.dataset.hexagonify;
  }
}

export function resetWorkspaceLayoutStorage(): void {
  try {
    for (const key of WORKSPACE_LAYOUT_STORAGE_KEYS) {
      window.localStorage.removeItem(key);
    }
  } catch {
    // Ignore storage write errors in restricted webviews.
  }
  if (typeof window !== "undefined") {
    window.dispatchEvent(new CustomEvent(WORKSPACE_LAYOUT_RESET_EVENT));
  }
}
