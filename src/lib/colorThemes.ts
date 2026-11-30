// Named color palettes (Settings → Color theme). Each id matches the
// `[data-theme='<id>']` blocks in src/assets/themes/<id>.css; `default` has no
// attribute (the :root / .dark tokens in base.css). Pure data, shared by the desktop picker and the phone Controller.

export interface ColorThemeDef {
  id: string
  /** Follows the macOS accent color (System Settings → Appearance) when the
   *  webview exposes it; the CSS `--primary` is the fallback. */
  systemAccent?: boolean
}

export const COLOR_THEME_DEFS: readonly ColorThemeDef[] = [
  { id: 'default' },
  { id: 'contrast' },
  { id: 'warmnight' },
  { id: 'tahoe', systemAccent: true },
]

export const COLOR_THEMES: readonly string[] = COLOR_THEME_DEFS.map((d) => d.id)

/**
 * A saved palette id → one that still exists. Retired palettes (macos,
 * graphite, crt, midautumn, monokai, tokyonight, nord) and anything unknown
 * fall back to 'default'. Keep in sync with the index.html boot script and
 * `normalize_color_theme` in src-tauri/src/commands/settings.rs.
 */
export function resolveColorTheme(id: unknown): string {
  return typeof id === 'string' && COLOR_THEMES.includes(id) ? id : 'default'
}

/** i18n key of a palette's name, e.g. `warmnight` → `settings.general.colorWarmnight`. */
export function colorThemeLabelKey(id: string): string {
  return `settings.general.color${id.charAt(0).toUpperCase()}${id.slice(1)}`
}

/** Whether a palette tints `--primary` with the macOS accent color. */
export function followsSystemAccent(id: string): boolean {
  return COLOR_THEME_DEFS.some((d) => d.id === id && d.systemAccent)
}
