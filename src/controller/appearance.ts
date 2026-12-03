// Mirror the desktop's look in the Controller: light / dark / system / time-of-
// day schedule, Tahoe tone, softness, Increase contrast and Reduce
// transparency. The Host pushes an `appearance` frame on pairing and whenever
// one of those settings changes; the last one is cached so the next load (and
// the link / OTP screens before pairing) starts in the same look instead of
// flashing the default one. The phone always wears the macOS Tahoe skin
// (`data-theme` is fixed in controller.html) — the desktop's color theme is
// not mirrored. A schedule runs on this device's clock.
//
// This device can override the look (the theme sheet); an override is kept on
// this device only and wins over the Host's.

import { readonly, ref } from 'vue'
import { activeSlot } from '@/lib/appearanceSchedule'
import {
  clearResolvedAppearance,
  createScheduleTimer,
  triggerCrossfade,
  writeResolvedAppearance,
} from '@/lib/appearanceDom'
import {
  NO_OVERRIDE,
  parseAppearance,
  parseOverride,
  resolveControllerAppearance,
  resolveLook,
  storedAppearance,
  type Appearance,
  type AppearanceOverride,
} from '@/lib/controllerAppearance'
import { hslTokenToHex, resolveReduceTransparency } from '@/lib/themeCache'

export type { Appearance, AppearanceOverride }

const STORAGE_KEY = 'devdy.controller.appearance'
const OVERRIDE_KEY = 'devdy.controller.appearanceOverride'

const darkQuery = window.matchMedia('(prefers-color-scheme: dark)')
const contrastQuery = window.matchMedia('(prefers-contrast: more)')
const reduceQuery = window.matchMedia('(prefers-reduced-transparency: reduce)')

/** The Host's last appearance (null until one is known). */
const host = ref<Appearance | null>(null)
const override = ref<AppearanceOverride>({ ...NO_OVERRIDE })

/** The Host's look and this device's choice, for the theme sheet. */
export const hostAppearance = readonly(host)
export const appearanceOverride = readonly(override)

let tokenKeys: Set<string> = new Set()
let lastSlotStart: string | null = null
const scheduleTimer = createScheduleTimer(() => applyCurrent())

/** Status-bar / browser chrome color follows the page background. */
function syncThemeColor(): void {
  const meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]')
  // Bare `H S% L%` channels (base.css / tahoeTokens).
  const bg = getComputedStyle(document.documentElement).getPropertyValue('--background').trim()
  if (!meta || !bg) return
  const content = hslTokenToHex(bg) ?? `hsl(${bg})`
  if (meta.content !== content) meta.content = content
}

function applyCurrent(): void {
  const look = resolveLook(host.value, override.value)
  const now = new Date()
  const resolved = resolveControllerAppearance(look, now, darkQuery.matches, contrastQuery.matches)

  if (look.mode === 'schedule') {
    const slot = activeSlot(look.schedule, now)
    if (lastSlotStart !== null && lastSlotStart !== slot.start) triggerCrossfade()
    lastSlotStart = slot.start
    scheduleTimer.arm(look.schedule)
  } else {
    scheduleTimer.clear()
    lastSlotStart = null
  }

  const root = document.documentElement
  if (look.tokens) {
    tokenKeys = writeResolvedAppearance(root, resolved, tokenKeys)
  } else {
    // A Host that only mirrors light / dark: the stylesheet's own palette.
    tokenKeys = clearResolvedAppearance(root, tokenKeys)
    root.classList.toggle('dark', resolved.dark)
    root.style.colorScheme = resolved.dark ? 'dark' : 'light'
  }
  const reduce = resolveReduceTransparency(look.reduceTransparency, reduceQuery.matches, contrastQuery.matches)
  root.dataset.reduceTransparency = reduce ? 'true' : 'false'
  syncThemeColor()
}

darkQuery.addEventListener('change', applyCurrent)
contrastQuery.addEventListener('change', applyCurrent)
reduceQuery.addEventListener('change', applyCurrent)
// A sleeping phone / background tab delays timers: re-check the schedule on return.
function onActive(): void {
  if (lastSlotStart !== null) applyCurrent()
}
document.addEventListener('visibilitychange', () => {
  if (!document.hidden) onActive()
})
window.addEventListener('focus', onActive)

function store(key: string, value: unknown): void {
  try {
    localStorage.setItem(key, JSON.stringify(value))
  } catch {
    // Private mode / storage full: the look still applies for this load.
  }
}

function load(key: string): unknown {
  try {
    const raw = localStorage.getItem(key)
    return raw ? JSON.parse(raw) : null
  } catch {
    // A corrupt entry just means nothing stored.
    return null
  }
}

/** Apply and remember the Host's look (an override still wins). */
export function setAppearance(frame: unknown): void {
  host.value = parseAppearance(frame)
  applyCurrent()
  if (host.value) store(STORAGE_KEY, storedAppearance(host.value))
}

/** Apply and remember this device's own choices (fields not given are kept). */
export function setAppearanceOverride(patch: Partial<AppearanceOverride>): void {
  override.value = parseOverride({ ...override.value, ...patch })
  applyCurrent()
  store(OVERRIDE_KEY, override.value)
}

/** Apply the last Host look and this device's override (call before mounting). */
export function restoreAppearance(): void {
  host.value = parseAppearance(load(STORAGE_KEY))
  override.value = parseOverride(load(OVERRIDE_KEY))
  applyCurrent()
}
