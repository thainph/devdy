import { onActivated, onBeforeUnmount, onDeactivated, onMounted } from 'vue'
import { getCurrentWindow } from '@tauri-apps/api/window'

/**
 * Resync a list whose data can change with no event to say so (MCP sidecar
 * writes go straight to the DB): on window focus in its own OS window, on
 * re-show as a tab of the main window. Throttled on the last attempt, so
 * flicking between windows doesn't re-read everything each time.
 *
 * A tab never listens to the main window's focus: kept alive while hidden, it
 * would reload on every focus of the app for a list nobody is looking at.
 * Re-showing the tab refreshes it instead.
 *
 * `canRefresh` vetoes a refresh (e.g. while an edit is open).
 */
export function useFocusRefresh(
  refresh: () => void | Promise<void>,
  opts: { standalone: boolean; minIntervalMs?: number; canRefresh?: () => boolean },
) {
  const minIntervalMs = opts.minIntervalMs ?? 60_000
  // The view loads its data on mount: that counts as the first attempt.
  let last = Date.now()
  let shown = true

  function maybeRefresh() {
    if (!shown || (opts.canRefresh && !opts.canRefresh())) return
    if (Date.now() - last < minIntervalMs) return
    last = Date.now()
    void refresh()
  }

  // Inside <KeepAlive> (a tab): activated on mount too, which the throttle absorbs.
  onActivated(() => {
    shown = true
    if (!opts.standalone) maybeRefresh()
  })
  onDeactivated(() => {
    shown = false
  })

  if (!opts.standalone) return
  let off: (() => void) | null = null
  let disposed = false
  onMounted(async () => {
    try {
      const unlisten = await getCurrentWindow().onFocusChanged(({ payload: focused }) => {
        if (focused) maybeRefresh()
      })
      if (disposed) unlisten()
      else off = unlisten
    } catch {
      /* outside the Tauri shell */
    }
  })
  onBeforeUnmount(() => {
    disposed = true
    off?.()
  })
}
