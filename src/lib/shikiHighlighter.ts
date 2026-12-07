// Shared lazy-loaded Shiki highlighter — reused across all file views so
// grammars are compiled once, not once per component instance. No Tauri imports:
// safe for the controller bundle.
import type { createHighlighterCore } from 'shiki/core'

type Highlighter = Awaited<ReturnType<typeof createHighlighterCore>>

let _hl: Highlighter | null = null
let _init: Promise<Highlighter> | null = null
const _loadedLangs = new Set<string>()
const _loadedThemes = new Set<string>()

async function hl(): Promise<Highlighter> {
  if (_hl) return _hl
  if (_init) return _init
  _init = (async () => {
    const [{ createHighlighterCore }, { createJavaScriptRegexEngine }] = await Promise.all([
      import('shiki/core'),
      import('shiki/engine/javascript'),
    ])
    _hl = await createHighlighterCore({ themes: [], langs: [], engine: createJavaScriptRegexEngine() })
    return _hl
  })()
  return _init
}

/**
 * Returns the shared highlighter, ensuring `lang` and `theme` are loaded.
 * Returns null if the lang/theme is not bundled or loading fails.
 */
export async function getHighlighter(lang: string, theme: string): Promise<Highlighter | null> {
  try {
    const [highlighter, { bundledLanguages }, { bundledThemes }] = await Promise.all([
      hl(),
      import('shiki/langs'),
      import('shiki/themes'),
    ])
    const langLoader = bundledLanguages[lang as keyof typeof bundledLanguages]
    const themeLoader = bundledThemes[theme as keyof typeof bundledThemes]
    if (!langLoader || !themeLoader) return null
    if (!_loadedThemes.has(theme)) {
      await highlighter.loadTheme(themeLoader)
      _loadedThemes.add(theme)
    }
    if (!_loadedLangs.has(lang)) {
      await highlighter.loadLanguage(langLoader)
      _loadedLangs.add(lang)
    }
    return highlighter
  } catch {
    return null
  }
}
