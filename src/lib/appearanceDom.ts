// DOM side of the Tahoe appearance, shared by the desktop (appTheme.ts) and
// the phone Controller (src/controller/appearance.ts): writing a resolved
// appearance onto <html>, the schedule timer and the slot-change crossfade.
// No Tauri imports — the Controller bundle runs in a plain browser.

import type { ResolvedAppearance, ScheduleSlot } from './appearanceContract.ts'
import { nextBoundary } from './appearanceSchedule.ts'
import { tahoeTokens } from './tahoePalette.ts'

const TONE_ATTRS = ['data-tone', 'data-softness', 'data-high-contrast'] as const

/**
 * Mode, tone attributes and every Tahoe token of `resolved` onto `el`. Tokens
 * written last time (`previous`) but not now are removed. Returns the keys
 * written, to pass back next time.
 */
export function writeResolvedAppearance(
  el: HTMLElement,
  resolved: ResolvedAppearance,
  previous: ReadonlySet<string>,
): Set<string> {
  el.classList.toggle('dark', resolved.dark)
  el.style.colorScheme = resolved.dark ? 'dark' : 'light'
  el.setAttribute('data-tone', resolved.tone)
  el.setAttribute('data-softness', String(resolved.softness))
  el.setAttribute('data-high-contrast', resolved.highContrast ? 'true' : 'false')

  const tokens = tahoeTokens(resolved)
  const keys = new Set(Object.keys(tokens))
  for (const key of previous) {
    if (!keys.has(key)) el.style.removeProperty(key)
  }
  for (const [prop, val] of Object.entries(tokens)) el.style.setProperty(prop, val)
  return keys
}

/** Undo {@link writeResolvedAppearance}'s tone attributes and tokens (the mode class stays). */
export function clearResolvedAppearance(el: HTMLElement, previous: ReadonlySet<string>): Set<string> {
  for (const key of previous) el.style.removeProperty(key)
  for (const attr of TONE_ATTRS) el.removeAttribute(attr)
  return new Set()
}

let crossfadeTimer: ReturnType<typeof setTimeout> | null = null

function ensureCrossfadeStyle(): void {
  if (document.getElementById('appearance-crossfade-style')) return
  const style = document.createElement('style')
  style.id = 'appearance-crossfade-style'
  style.textContent =
    'html.appearance-crossfade,html.appearance-crossfade *{transition:background-color .4s,color .4s,border-color .4s!important}' +
    '@media(prefers-reduced-motion:reduce){html.appearance-crossfade,html.appearance-crossfade *{transition:none!important}}'
  document.head.appendChild(style)
}

/** Fade colors over 0.4s (none under prefers-reduced-motion) for the next paint. */
export function triggerCrossfade(): void {
  ensureCrossfadeStyle()
  const el = document.documentElement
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

/** One timer that fires `onBoundary` when the schedule's active slot next changes. */
export function createScheduleTimer(onBoundary: () => void): { arm(slots: readonly ScheduleSlot[]): void; clear(): void } {
  let timer: ReturnType<typeof setTimeout> | null = null
  const clear = () => {
    if (timer) {
      clearTimeout(timer)
      timer = null
    }
  }
  return {
    arm(slots) {
      clear()
      const now = new Date()
      const delay = Math.max(0, nextBoundary(slots, now).getTime() - now.getTime())
      timer = setTimeout(() => {
        timer = null
        onBoundary()
      }, delay)
    },
    clear,
  }
}
