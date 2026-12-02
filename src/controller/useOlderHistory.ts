/**
 * "Load older" for the Controller transcript: asks for the page above the
 * window when the reader nears the top (or taps the button), then keeps what
 * they were reading in place once the older entries are prepended.
 */
import { nextTick, watch, type Ref } from 'vue'
import type { StreamEntry } from '@/lib/streamEvents'

/** How close to the top (px) scrolling has to get to fetch the page above. */
const TOP_THRESHOLD = 240

export function useOlderHistory(opts: {
  scroller: Ref<HTMLElement | null>
  entries: () => StreamEntry[]
  hasOlder: () => boolean
  loading: () => boolean
  request: () => void
}) {
  // Scroll geometry when the request went out; restored against the new height.
  let anchor: { height: number; top: number; first: StreamEntry | undefined; restoring?: boolean } | null = null

  function load(): void {
    const el = opts.scroller.value
    if (!el || anchor || !opts.hasOlder() || opts.loading()) return
    anchor = { height: el.scrollHeight, top: el.scrollTop, first: opts.entries()[0] }
    opts.request()
    // The request was refused on the spot (offline, nothing older after all).
    void nextTick(() => {
      if (anchor && !opts.loading()) anchor = null
    })
  }

  /** Call from the scroller's scroll handler. */
  function onScroll(): void {
    const el = opts.scroller.value
    if (el && el.scrollTop <= TOP_THRESHOLD) load()
  }

  // The array is replaced on every rebuild; a live append keeps it.
  // Held (`anchored`) until the DOM has the new entries, so watchers of the
  // same flush don't pin the view to the bottom meanwhile.
  watch(opts.entries, (next) => {
    const a = anchor
    if (!a || a.restoring || next[0] === a.first) return
    a.restoring = true
    void nextTick(() => {
      const el = opts.scroller.value
      if (el) el.scrollTop = a.top + (el.scrollHeight - a.height)
      if (anchor === a) anchor = null
    })
  })

  // Answered without a prepend (stale page, timeout): stop holding the anchor.
  // Deferred so the entries watcher of the same flush gets it first.
  watch(opts.loading, (on) => {
    if (on) return
    void nextTick(() => {
      if (!anchor?.restoring) anchor = null
      fill()
    })
  })

  /** A window shorter than the screen can't be scrolled to the top: load on. */
  function fill(): void {
    const el = opts.scroller.value
    if (el && el.scrollHeight <= el.clientHeight) load()
  }
  watch(opts.hasOlder, (has) => {
    if (has) void nextTick(fill)
  })

  return {
    onScroll,
    load,
    /** A prepend is pending: the bottom-pinning logic must leave the view be. */
    anchored: (): boolean => anchor !== null,
  }
}
