/**
 * The Controller's per-browser layout preference (auto / phone / desktop),
 * stored in localStorage. Shared between Root.vue (which provides it) and
 * SettingsPane (which injects and updates it).
 */
import { type InjectionKey, type Ref } from 'vue'

export type LayoutChoice = 'auto' | 'phone' | 'desktop'

export const LAYOUT_KEY = 'devdy.controller.layout'

/** Read the current layout choice (also applies a `?layout=` URL param). */
export function readLayoutChoice(): LayoutChoice {
  try {
    const asked = new URLSearchParams(window.location.search).get('layout')
    if (asked === 'desktop' || asked === 'phone') {
      localStorage.setItem(LAYOUT_KEY, asked)
    } else if (asked === 'auto') {
      localStorage.removeItem(LAYOUT_KEY)
    }
    const stored = localStorage.getItem(LAYOUT_KEY)
    if (stored === 'phone' || stored === 'desktop') return stored
    return 'auto'
  } catch {
    return 'auto'
  }
}

/**
 * Whether the desktop layout shows: `desktop` always, `phone` never, `auto`
 * when the window is wide enough (≥1024px, `wide`).
 */
export function showsDesktopLayout(choice: LayoutChoice, wide: boolean): boolean {
  if (choice === 'desktop') return true
  if (choice === 'phone') return false
  return wide
}

/** Persist a layout choice to localStorage. */
export function saveLayoutChoice(choice: LayoutChoice): void {
  try {
    if (choice === 'auto') localStorage.removeItem(LAYOUT_KEY)
    else localStorage.setItem(LAYOUT_KEY, choice)
  } catch {
    /* storage unavailable */
  }
}

/** Provided by Root.vue, injected by SettingsPane (and the phone's Setting menu,
 * which offers the way back from a forced phone layout) to change the layout. */
export const LAYOUT_CHOICE_KEY: InjectionKey<Ref<LayoutChoice>> = Symbol('controller-layout-choice')
