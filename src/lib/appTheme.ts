// Tahoe appearance runtime: resolves settings → ResolvedAppearance, applies
// it to the DOM, manages schedule timers and no-flash persistence.
//
// `resolveAppearance` is pure (no DOM) so it can be unit-tested with node:test.
// All DOM work lives in `applyAppearance` and helpers below.

import { getCurrentWindow } from '@tauri-apps/api/window'
import { invoke } from '@/lib/tauri'
import { applySystemAccent } from '@/lib/systemAccent'
import { tahoeBackgroundHex, tahoeTokens } from '@/lib/tahoePalette'
import {
  DEFAULT_CONTRAST,
  DEFAULT_SCHEDULE,
  DEFAULT_SOFTNESS,
  DEFAULT_TONE,
  normalizeAppearanceMode,
  normalizeContrast,
  normalizeSoftness,
  normalizeTone,
  type AppearanceMode,
  type ContrastPref,
  type ResolvedAppearance,
  type ScheduleSlot,
  type Softness,
  type TahoeTone,
} from '@/lib/appearanceContract'
import { activeSlot, nextBoundary, parseSchedule } from '@/lib/appearanceSchedule'
import {
  FALLBACK_BG_DARK,
  FALLBACK_BG_LIGHT,
  THEME_CACHE_KEY,
  activeBootSlot,
  hslTokenToHex,
  normalizeTransparency,
  parseThemeCache,
  resolveReduceTransparency,
  type SlotBoot,
  type ThemeCache,
  type TransparencyPref,
} from '@/lib/themeCache'
import { resolveAppearance } from '@/lib/appAppearance'

export { resolveAppearance }

// ---- DOM state --------------------------------------------------------------

const root = () => document.documentElement
const media = (q: string) => window.matchMedia(q)

const DARK_Q = '(prefers-color-scheme: dark)'
const REDUCE_Q = '(prefers-reduced-transparency: reduce)'
const CONTRAST_Q = '(prefers-contrast: more)'

interface State {
  mode: AppearanceMode
  tone: TahoeTone
  softness: Softness
  contrastPref: ContrastPref
  schedule: readonly ScheduleSlot[]
  reduceTransparency: TransparencyPref
}

const state: State = readInitialState()
let listening = false
let scheduleTimer: ReturnType<typeof setTimeout> | null = null
let crossfadeTimer: ReturnType<typeof setTimeout> | null = null
let lastSlotStart: string | null = null
let lastTokenKeys: Set<string> = new Set()

function readInitialState(): State {
  try {
    const c = parseThemeCache(localStorage.getItem(THEME_CACHE_KEY))
    return {
      mode: c.mode,
      tone: c.tone,
      softness: c.softness,
      contrastPref: DEFAULT_CONTRAST,
      schedule: DEFAULT_SCHEDULE.map((s) => ({ ...s })),
      reduceTransparency: c.reduceTransparency,
    }
  } catch {
    return {
      mode: 'system',
      tone: DEFAULT_TONE,
      softness: DEFAULT_SOFTNESS,
      contrastPref: DEFAULT_CONTRAST,
      schedule: DEFAULT_SCHEDULE.map((s) => ({ ...s })),
      reduceTransparency: 'system',
    }
  }
}

function ensureCrossfadeStyle(): void {
  if (document.getElementById('appearance-crossfade-style')) return
  const style = document.createElement('style')
  style.id = 'appearance-crossfade-style'
  style.textContent =
    'html.appearance-crossfade,html.appearance-crossfade *{transition:background-color .4s,color .4s,border-color .4s!important}' +
    '@media(prefers-reduced-motion:reduce){html.appearance-crossfade,html.appearance-crossfade *{transition:none!important}}'
  document.head.appendChild(style)
}

function triggerCrossfade(): void {
  ensureCrossfadeStyle()
  const el = root()
  if (crossfadeTimer) {
    clearTimeout(crossfadeTimer)
    el.classList.remove('appearance-crossfade')
  }
  el.classList.add('appearance-crossfade')
  crossfadeTimer = setTimeout(() => {
    el.classList.remove('appearance-crossfade')
    crossfadeTimer = null
  }, 400)
}

function clearScheduleTimer(): void {
  if (scheduleTimer) {
    clearTimeout(scheduleTimer)
    scheduleTimer = null
  }
}

function armScheduleTimer(): void {
  clearScheduleTimer()
  const now = new Date()
  const boundary = nextBoundary(state.schedule, now)
  const delay = Math.max(0, boundary.getTime() - now.getTime())
  scheduleTimer = setTimeout(() => {
    scheduleTimer = null
    applyFromState()
  }, delay)
}

function syncTransparency(): void {
  const on = resolveReduceTransparency(state.reduceTransparency, media(REDUCE_Q).matches, media(CONTRAST_Q).matches)
  root().dataset.reduceTransparency = on ? 'true' : 'false'
}

/** Apply the resolved appearance to the DOM. */
export function applyAppearance(resolved: ResolvedAppearance): void {
  const el = root()
  el.classList.toggle('dark', resolved.dark)
  el.style.colorScheme = resolved.dark ? 'dark' : 'light'
  el.setAttribute('data-theme', 'tahoe')
  el.setAttribute('data-tone', resolved.tone)
  el.setAttribute('data-softness', String(resolved.softness))
  el.setAttribute('data-high-contrast', resolved.highContrast ? 'true' : 'false')

  // Write Tahoe CSS tokens (palette worker implements tahoeTokens fully)
  const tokens = tahoeTokens(resolved)
  const newKeys = new Set(Object.keys(tokens))
  for (const key of lastTokenKeys) {
    if (!newKeys.has(key)) el.style.removeProperty(key)
  }
  for (const [prop, val] of Object.entries(tokens)) {
    el.style.setProperty(prop, val)
  }
  lastTokenKeys = newKeys

  // System accent refits surfaces on every tone/softness/contrast change
  applySystemAccent('tahoe')

  syncTransparency()
  persist(resolved)
}

function applyFromState(): void {
  const now = new Date()
  const resolved = resolveAppearance(
    {
      theme: state.mode,
      tahoe_tone: state.tone,
      tahoe_softness: String(state.softness),
      increase_contrast: state.contrastPref,
    },
    state.schedule,
    now,
    media(DARK_Q).matches,
    media(CONTRAST_Q).matches,
  )

  if (state.mode === 'schedule') {
    const slot = activeSlot(state.schedule, now)
    const isSlotChange = lastSlotStart !== null && lastSlotStart !== slot.start
    if (isSlotChange) triggerCrossfade()
    lastSlotStart = slot.start
    armScheduleTimer()
  } else {
    clearScheduleTimer()
    lastSlotStart = null
  }

  applyAppearance(resolved)
}

function persist(resolved: ResolvedAppearance): void {
  const el = root()
  const token = getComputedStyle(el).getPropertyValue('--background')
  const bg = token ? hslTokenToHex(token) : null

  const next: ThemeCache = {
    mode: state.mode,
    tone: resolved.tone,
    softness: resolved.softness,
    highContrast: resolved.highContrast,
    reduceTransparency: state.reduceTransparency,
  }
  if (bg) {
    next.bg = bg
    next.bgDark = resolved.dark
    syncNativeBackground(bg)
  }

  if (state.mode === 'schedule' && state.schedule.length > 0) {
    next.slots = state.schedule.map((slot): SlotBoot => ({
      start: slot.start,
      dark: slot.mode === 'dark',
      bgHex: tahoeBackgroundHex({ dark: slot.mode === 'dark', tone: slot.tone, softness: slot.softness, highContrast: false }),
    }))
  }

  try {
    const raw = JSON.stringify(next)
    if (localStorage.getItem(THEME_CACHE_KEY) !== raw) localStorage.setItem(THEME_CACHE_KEY, raw)
  } catch {
    // Storage unavailable: next launch falls back to neutral boot fill.
  }

  // Persist bg hexes for Rust's startup_window_rgb (fire-and-forget)
  const lightBg = tahoeBackgroundHex({ dark: false, tone: resolved.tone, softness: resolved.softness, highContrast: resolved.highContrast })
  const darkBg = tahoeBackgroundHex({ dark: true, tone: resolved.tone, softness: resolved.softness, highContrast: resolved.highContrast })
  invoke('update_setting', { key: 'tahoe_bg_light', value: lightBg }).catch(() => {})
  invoke('update_setting', { key: 'tahoe_bg_dark', value: darkBg }).catch(() => {})
}

let lastNativeBg: string | null = null

// The macOS title bar is tinted by the native window background, which is only
// set at creation (popouts) or launch (main, from Rust). Keep it in step with
// the live theme so a runtime theme change recolours the title bar too.
function syncNativeBackground(bg: string): void {
  if (bg === lastNativeBg) return
  lastNativeBg = bg
  getCurrentWindow().setBackgroundColor(bg).catch(() => {})
}

function listen(): void {
  if (listening) return
  listening = true

  media(DARK_Q).addEventListener('change', () => {
    if (state.mode !== 'system') return
    applyFromState()
  })

  const onTransparency = () => {
    if (state.reduceTransparency === 'system') syncTransparency()
  }
  media(REDUCE_Q).addEventListener('change', onTransparency)
  media(CONTRAST_Q).addEventListener('change', () => {
    onTransparency()
    if (state.contrastPref === 'system') applyFromState()
  })

  // Visibility / focus / wake: re-eval schedule in case the machine slept
  const onActive = () => {
    if (state.mode === 'schedule') applyFromState()
  }
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) onActive()
  })
  window.addEventListener('focus', onActive)

  // Another window changed the appearance: follow it.
  window.addEventListener('storage', (e) => {
    if (e.key !== THEME_CACHE_KEY || !e.newValue) return
    const c = parseThemeCache(e.newValue)
    state.mode = c.mode
    state.tone = c.tone
    state.softness = c.softness
    state.contrastPref = DEFAULT_CONTRAST  // not stored in cache; keep current
    state.reduceTransparency = c.reduceTransparency
    applyFromState()
  })
}

// ---- public API -------------------------------------------------------------

/** Initialise appearance from full settings; sets up schedule timers and listeners. */
export function initAppearance(
  settings: Partial<{
    theme: string
    tahoe_tone: string
    tahoe_softness: string
    increase_contrast: string
    appearance_schedule: string
    reduce_transparency: string
  }> | null,
): void {
  state.mode = normalizeAppearanceMode(settings?.theme)
  state.tone = normalizeTone(settings?.tahoe_tone)
  state.softness = normalizeSoftness(settings?.tahoe_softness)
  state.contrastPref = normalizeContrast(settings?.increase_contrast)
  state.schedule = parseSchedule(settings?.appearance_schedule)
  state.reduceTransparency = normalizeTransparency(settings?.reduce_transparency)
  applyFromState()
  listen()
}

// ---- backward-compat shims (SettingsView.vue uses these) --------------------

/** Update light / dark / system / schedule mode and re-apply. */
export function applyTheme(theme: string): void {
  state.mode = normalizeAppearanceMode(theme)
  applyFromState()
  listen()
}

/** No-op — desktop is always Tahoe; kept for SettingsView compat. */
export function applyColorTheme(_: string): void {
  // Tahoe is the only desktop theme; always set by applyFromState.
}

/** Update tone / softness / contrast / schedule and re-apply. Called by SettingsView on change. */
export function applyTahoeSettings(opts: {
  tone?: string
  softness?: string
  contrast?: string
  schedule?: string
}): void {
  if (opts.tone !== undefined) state.tone = normalizeTone(opts.tone)
  if (opts.softness !== undefined) state.softness = normalizeSoftness(opts.softness)
  if (opts.contrast !== undefined) state.contrastPref = normalizeContrast(opts.contrast)
  if (opts.schedule !== undefined) state.schedule = parseSchedule(opts.schedule)
  applyFromState()
}

/** Reduce transparency preference; kept for SettingsView compat. */
export function applyReduceTransparency(pref: string): void {
  state.reduceTransparency = normalizeTransparency(pref)
  syncTransparency()
  persist(resolveAppearance(
    { theme: state.mode, tahoe_tone: state.tone, tahoe_softness: String(state.softness), increase_contrast: state.contrastPref },
    state.schedule,
    new Date(), media(DARK_Q).matches, media(CONTRAST_Q).matches,
  ))
  listen()
}

/** Native window background color for new popout windows (boot-script fallback). */
export function windowBackgroundColor(): string {
  try {
    const c = parseThemeCache(localStorage.getItem(THEME_CACHE_KEY))
    if (c.mode === 'schedule' && c.slots && c.slots.length > 0) {
      const slot = activeBootSlot(c.slots, new Date())
      return slot.bgHex
    }
    const dark = c.mode === 'dark' || (c.mode === 'system' && media(DARK_Q).matches)
    if (c.bg && c.bgDark === dark) return c.bg
    return dark ? FALLBACK_BG_DARK : FALLBACK_BG_LIGHT
  } catch {
    return media(DARK_Q).matches ? FALLBACK_BG_DARK : FALLBACK_BG_LIGHT
  }
}
