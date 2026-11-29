import { onActivated, onBeforeUnmount, onDeactivated, onMounted } from 'vue'
import { getCurrentWindow } from '@tauri-apps/api/window'

/**
 * Resync a list whose data can change with no event to say so (MCP sidecar
 * writes go straight to the DB): on focus of its window, and on re-show as a
 * tab of the main window. A tab kept alive while hidden skips the focus
 * refresh (nobody is looking at it) and catches up when shown again.
 *
 * The throttle (on the last attempt) is only there to absorb bursts — a focus
 * landing together with a re-show, quick window flicking — so an agent's write
 * still shows up on the next look.
 *
 * `canRefresh` vetoes a refresh (e.g. while an edit is open).
 */
export function useFocusRefresh(
  refresh: () => void | Promise<void>,
  opts: { minIntervalMs?: number; canRefresh?: () => boolean } = {},
) {
  const minIntervalMs = opts.minIntervalMs ?? 4_000
  // The view loads its data on mount: that counts as the first attempt.
  let last = Date.now()
  let shown = true

  function maybeRefresh() {
    if (!shown || (opts.canRefresh && !opts.canRefresh())) return
    if (Date.now() - last < minIntervalMs) return
    last = Date.now()
    void refresh()
  }

  // Only inside <KeepAlive> (a tab): activated on mount too, which the
  // throttle absorbs.
  onActivated(() => {
    shown = true
    maybeRefresh()
  })
  onDeactivated(() => {
    shown = false
  })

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
