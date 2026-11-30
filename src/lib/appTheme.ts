// Appearance of a desktop window: Light / Dark / System (`.dark` on <html>),
// the named palette (`data-theme`) and Reduce transparency
// (`data-reduce-transparency`, see assets/accessibility.css).
//
// One set of media listeners per window, registered on first use: they follow
// the OS only while the matching setting is 'system', so an explicit choice is
// never overridden, and switching never stacks listeners.
//
// Every apply caches the result (lib/themeCache.ts) so the boot script in
// index.html paints the same theme before Vue mounts, and other windows of the
// app pick the change up live through the `storage` event.

import { applySystemAccent } from '@/lib/systemAccent'
import {
  THEME_CACHE_KEY,
  bootBackground,
  hslTokenToHex,
  normalizeColorTheme,
  normalizeMode,
  normalizeTransparency,
  parseThemeCache,
  resolveDark,
  resolveReduceTransparency,
  type ThemeCache,
} from '@/lib/themeCache'

const root = () => document.documentElement
const media = (q: string) => window.matchMedia(q)
const DARK_Q = '(prefers-color-scheme: dark)'
const REDUCE_Q = '(prefers-reduced-transparency: reduce)'
const CONTRAST_Q = '(prefers-contrast: more)'

// Seeded from what the boot script applied, so a lone apply never resets the rest.
const state: ThemeCache = readCache()
let listening = false

function readCache(): ThemeCache {
  try {
    return parseThemeCache(localStorage.getItem(THEME_CACHE_KEY))
  } catch {
    return parseThemeCache(null)
  }
}

function syncDark(): void {
  const dark = resolveDark(state.mode, media(DARK_Q).matches)
  const el = root()
  el.classList.toggle('dark', dark)
  // Native controls (selects, date pickers, scrollbars) follow the app, not the OS.
  el.style.colorScheme = dark ? 'dark' : 'light'
  // The boot script's pre-CSS fill; the stylesheet's body background takes over.
  el.style.removeProperty('background-color')
}

function syncTransparency(): void {
  const on = resolveReduceTransparency(state.reduceTransparency, media(REDUCE_Q).matches, media(CONTRAST_Q).matches)
  root().dataset.reduceTransparency = on ? 'true' : 'false'
}

function persist(): void {
  const el = root()
  const token = getComputedStyle(el).getPropertyValue('--background')
  const next: ThemeCache = { mode: state.mode, colorTheme: state.colorTheme, reduceTransparency: state.reduceTransparency }
  const bg = token ? hslTokenToHex(token) : null
  if (bg) {
    next.bg = bg
    next.bgDark = el.classList.contains('dark')
  }
  try {
    const raw = JSON.stringify(next)
    if (localStorage.getItem(THEME_CACHE_KEY) !== raw) localStorage.setItem(THEME_CACHE_KEY, raw)
  } catch {
    // Storage unavailable: the next launch just falls back to the neutral boot fill.
  }
}

function listen(): void {
  if (listening) return
  listening = true
  media(DARK_Q).addEventListener('change', () => {
    if (state.mode !== 'system') return
    syncDark()
    persist()
  })
  const onTransparency = () => {
    if (state.reduceTransparency === 'system') syncTransparency()
  }
  media(REDUCE_Q).addEventListener('change', onTransparency)
  media(CONTRAST_Q).addEventListener('change', onTransparency)
  // Another window changed the appearance: follow it. Applied as a whole and
  // never written back, so windows can't bounce half-applied states around.
  window.addEventListener('storage', (e) => {
    if (e.key !== THEME_CACHE_KEY || !e.newValue) return
    const c = parseThemeCache(e.newValue)
    if (c.colorTheme !== state.colorTheme) setColorTheme(c.colorTheme)
    if (c.mode !== state.mode) {
      state.mode = c.mode
      syncDark()
    }
    if (c.reduceTransparency !== state.reduceTransparency) {
      state.reduceTransparency = c.reduceTransparency
      syncTransparency()
    }
  })
}

function setColorTheme(theme: string): void {
  state.colorTheme = normalizeColorTheme(theme)
  if (state.colorTheme) root().setAttribute('data-theme', state.colorTheme)
  else root().removeAttribute('data-theme')
  applySystemAccent(state.colorTheme)
}

/** Apply the Light / Dark / System setting ('light' | 'dark' | anything else = system). */
export function applyTheme(theme: string): void {
  state.mode = normalizeMode(theme)
  syncDark()
  listen()
  persist()
}

/** Named color palette: `data-theme` on <html> (see base.css); 'default' clears it. */
export function applyColorTheme(theme: string): void {
  setColorTheme(theme)
  listen()
  persist()
}

/** Native background for a new window (`backgroundColor`), so it never paints white before the page loads. */
export function windowBackgroundColor(): string {
  return bootBackground(readCache(), media(DARK_Q).matches)
}

/** Reduce transparency: 'on' | 'off' | anything else = follow the OS. */
export function applyReduceTransparency(pref: string): void {
  state.reduceTransparency = normalizeTransparency(pref)
  syncTransparency()
  listen()
  persist()
}
