export type ThemePreference = "auto" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";
export type ColorPalettePreference = "default" | "rg-safe" | "by-safe" | "mono";
export type TextScalePreference = "small" | "default" | "large" | "xlarge";

export const THEME_STORAGE_KEY = "symphony.theme";
export const DEFAULT_THEME_PREFERENCE: ThemePreference = "dark";

export const PALETTE_STORAGE_KEY = "symphony.palette";
export const DEFAULT_PALETTE_PREFERENCE: ColorPalettePreference = "default";

export const TEXT_SCALE_STORAGE_KEY = "symphony.textScale";
export const DEFAULT_TEXT_SCALE_PREFERENCE: TextScalePreference = "default";

export function isThemePreference(value: unknown): value is ThemePreference {
  return value === "auto" || value === "light" || value === "dark";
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

export function applyThemeToDocument(preference: ThemePreference): ResolvedTheme {
  const resolved = resolveTheme(preference);
  const root = document.documentElement;
  root.classList.toggle("dark", resolved === "dark");
  root.classList.toggle("light", resolved === "light");
  root.dataset.theme = resolved;
  root.dataset.themePreference = preference;
  return resolved;
}
