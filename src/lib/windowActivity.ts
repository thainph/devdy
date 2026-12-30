// Marks <html> with `data-window-active` while the window is visible AND
// focused. Looping decorative motion (the chat's shimmer, see chat-motion.css)
// plays only under it: the app stays open all day, and a window in the
// background or behind another app should do no per-frame work.
//
// Installed once, on first use; idempotent.

let installed = false

export function trackWindowActivity(): void {
  if (installed || typeof window === 'undefined' || typeof document === 'undefined') return
  installed = true
  const update = () => {
    const active = document.visibilityState === 'visible' && document.hasFocus()
    document.documentElement.toggleAttribute('data-window-active', active)
  }
  window.addEventListener('focus', update)
  window.addEventListener('blur', update)
  document.addEventListener('visibilitychange', update)
  update()
}

/** The user asked the OS for reduced motion. */
export function prefersReducedMotion(): boolean {
  return typeof window !== 'undefined' && !!window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
}

/**
 * A motion token's duration in ms (`--motion-base` → 240), read from <html>,
 * for motion driven from JS; `fallback` when it can't be read.
 */
export function motionMs(token: string, fallback: number): number {
  if (typeof document === 'undefined' || typeof getComputedStyle !== 'function') return fallback
  const raw = getComputedStyle(document.documentElement).getPropertyValue(token).trim()
  const n = parseFloat(raw)
  if (!Number.isFinite(n)) return fallback
  return raw.endsWith('ms') ? n : raw.endsWith('s') ? n * 1000 : n
}
