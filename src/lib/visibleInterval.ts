// A setInterval that sleeps while the window is hidden. Background polls
// (process list, Remote Control status, budget clock, Focus board…) have no one
// to show their result to while the window is minimised or on another Space, so
// they stop and wake the CPU for nothing. On becoming visible again the
// callback runs once at once (the data is stale) and the interval restarts.
//
// Kept free of Vue / Tauri / `@/` imports so it can be unit-tested with
// `node --test`; the visibility source is injectable for the same reason.

export interface VisibilitySource {
  isHidden(): boolean
  /** Subscribe to visibility changes; returns the unsubscribe function. */
  onChange(cb: () => void): () => void
}

/** The page's own visibility (`document.hidden`), or null outside a browser. */
export function documentVisibility(): VisibilitySource | null {
  if (typeof document === 'undefined') return null
  return {
    isHidden: () => document.hidden,
    onChange(cb) {
      document.addEventListener('visibilitychange', cb)
      return () => document.removeEventListener('visibilitychange', cb)
    },
  }
}

export interface VisibleIntervalOptions {
  /** Defaults to `documentVisibility()`; without one the interval always runs. */
  source?: VisibilitySource | null
  /** Run `fn` right away when the window becomes visible again. Default true. */
  refreshOnVisible?: boolean
}

/**
 * Call `fn` every `ms` while the window is visible. Does NOT call `fn` up front
 * — callers usually load once themselves. Returns the function that stops it.
 */
export function visibleInterval(
  fn: () => void,
  ms: number,
  opts: VisibleIntervalOptions = {},
): () => void {
  const source = opts.source === undefined ? documentVisibility() : opts.source
  const refreshOnVisible = opts.refreshOnVisible ?? true
  let timer: ReturnType<typeof setInterval> | null = null
  let stopped = false

  const arm = () => {
    if (!timer) timer = setInterval(fn, ms)
  }
  const disarm = () => {
    if (timer) clearInterval(timer)
    timer = null
  }

  if (!source?.isHidden()) arm()
  const unsubscribe = source?.onChange(() => {
    if (stopped) return
    if (source.isHidden()) {
      disarm()
    } else if (!timer) {
      if (refreshOnVisible) fn()
      arm()
    }
  })

  return () => {
    if (stopped) return
    stopped = true
    disarm()
    unsubscribe?.()
  }
}
