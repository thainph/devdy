// Composable that keeps the transcript pinned to the bottom ("follow mode")
// after the user sends a message or clicks the jump-to-latest button.
//
// State machine lives in src/lib/followScroll.ts.
//
// Design — detecting upward user scroll
//   The old approach (checking !isNearBottom inside the scroll event) has two
//   known failure modes:
//     (a) A large card (image, 384 px block) can render AFTER the follow RAF
//         sets scrollTop, so the scroll event handler sees scrollHeight has
//         grown but scrollTop hasn't caught up → isNearBottom returns false →
//         follow is wrongly cancelled.
//     (b) A light upward flick (<80 px) doesn't satisfy the threshold, so the
//         user is yanked back to the bottom while still reading.
//
//   We detect INTENT instead:
//     • wheel: deltaY < 0 fires immediately, before scrollTop moves.
//     • touchmove: downward finger movement (content moves up) fires before
//       the browser scrolls.
//     • scroll event fallback: read layout once per rAF (not per event).
//       Dispatches 'user-scroll-up' only when BOTH conditions hold:
//         (1) scrollTop decreased since the last baseline, AND
//         (2) the absolute distance to the bottom
//             (scrollHeight − scrollTop − clientHeight) is more than 2 px.
//       Using absolute distance (not a per-frame delta) means slow upward
//       scrolling (e.g. 1 px per frame via trackpad) accumulates across frames
//       instead of being swallowed by a threshold that resets every rAF tick.
//       After scrollToBottom the distance is ≈ 0, so any genuine user scroll
//       that opens a gap > 2 px is caught reliably.
//       The two-condition guard prevents false positives:
//         • Composer shrink: scrollTop is clamped down but clientHeight grows by
//           the same amount, so distance stays ≈ 0 — condition (2) fails.
//         • Content growth: scrollTop doesn't change — condition (1) fails.
//         • Window / pane resize: scrollTop doesn't decrease — condition (1) fails.
//       Covers scrollbar drag and keyboard (PageUp / ArrowUp / Home / etc.)
//       without needing a keydown listener that depends on focus heuristics.
//     • Explicit call: jumpToHistoryOffset, showToolInChat, and the prompt
//       navigator call onUserScrollUp() directly so follow ends even when the
//       destination is near the bottom.
//
//   Programmatic follow scrolls update the baseline (lastMetrics) immediately
//   after setting scrollTop so the next check sees no spurious change.

import { ref, computed, watch, onUnmounted, type Ref, type ComputedRef } from 'vue'
import { transition, isUserScrollUp, type FollowState, type ScrollMetrics } from '@/lib/followScroll'

export function useFollowAfterSend(
  scrollEl: Ref<HTMLElement | null> | ComputedRef<HTMLElement | null>,
) {
  const state = ref<FollowState>('off')
  /** True when the scroll container is more than NEAR_BOTTOM_PX from the end.
   * Drives the jump-to-latest button visibility (mirrors the desktop check). */
  const awayFromBottom = ref(false)
  const NEAR_BOTTOM_PX = 80

  // rAF handle for the follow scroll itself
  let followFrame = 0

  // Observers
  let ro: ResizeObserver | null = null
  let mo: MutationObserver | null = null

  // Scroll-metrics baseline (read once per rAF, not per event)
  let lastMetrics: ScrollMetrics = { scrollTop: 0, scrollHeight: 0, clientHeight: 0 }
  let scrollCheckFrame = 0

  // Touch tracking
  let lastTouchY = 0

  // ── Core scroll ────────────────────────────────────────────────────────────

  function scrollToBottom() {
    const el = scrollEl.value
    if (!el) return
    el.scrollTop = el.scrollHeight
    // Keep the baseline in sync so the next check doesn't see a spurious change.
    lastMetrics = { scrollTop: el.scrollTop, scrollHeight: el.scrollHeight, clientHeight: el.clientHeight }
  }

  function scheduleFollowScroll() {
    if (state.value !== 'following' || followFrame) return
    followFrame = requestAnimationFrame(() => {
      followFrame = 0
      if (state.value === 'following') scrollToBottom()
    })
  }

  // ── Observers ──────────────────────────────────────────────────────────────

  function setupObservers(container: HTMLElement | null, prev: HTMLElement | null) {
    // Remove old listeners first
    if (prev) removeListeners(prev)

    ro?.disconnect()
    mo?.disconnect()
    ro = null
    mo = null

    if (!container) return

    lastMetrics = { scrollTop: container.scrollTop, scrollHeight: container.scrollHeight, clientHeight: container.clientHeight }

    addListeners(container)

    // Observe the container itself (catches viewport resize) and its direct
    // children (StreamLog grows as content streams in; images / code blocks
    // render asynchronously and also resize the child).
    ro = new ResizeObserver(scheduleFollowScroll)
    ro.observe(container)
    for (const child of container.children) ro.observe(child)

    // When the v-if branch switches (loading spinner → StreamLog, etc.) new
    // children appear; start / stop observing them.
    mo = new MutationObserver((mutations) => {
      for (const m of mutations) {
        for (const node of m.addedNodes) {
          if (node instanceof Element) ro!.observe(node)
        }
        for (const node of m.removedNodes) {
          if (node instanceof Element) ro!.unobserve(node)
        }
      }
      scheduleFollowScroll()
    })
    mo.observe(container, { childList: true })
  }

  watch(
    scrollEl,
    (el, prev) => setupObservers(el ?? null, prev ?? null),
    { immediate: true },
  )

  onUnmounted(() => {
    const el = scrollEl.value
    if (el) removeListeners(el)
    ro?.disconnect()
    mo?.disconnect()
    if (followFrame) { cancelAnimationFrame(followFrame); followFrame = 0 }
    if (scrollCheckFrame) { cancelAnimationFrame(scrollCheckFrame); scrollCheckFrame = 0 }
  })

  // ── Intent detection ───────────────────────────────────────────────────────

  // Fallback: detect user-initiated upward scroll inside a rAF (one layout
  // read per animation frame, not per scroll event).
  function scheduleScrollCheck() {
    if (scrollCheckFrame) return
    scrollCheckFrame = requestAnimationFrame(() => {
      scrollCheckFrame = 0
      const el = scrollEl.value
      if (!el) return
      const next: ScrollMetrics = { scrollTop: el.scrollTop, scrollHeight: el.scrollHeight, clientHeight: el.clientHeight }
      const distFromBottom = next.scrollHeight - next.scrollTop - next.clientHeight
      if (state.value === 'following' && isUserScrollUp(lastMetrics, next)) {
        dispatch('user-scroll-up')
      } else if (state.value === 'off' && distFromBottom <= NEAR_BOTTOM_PX) {
        // User scrolled back near the bottom — restore follow so streaming
        // content stays pinned without requiring a Latest button click.
        dispatch('reached-bottom')
      }
      lastMetrics = next
      awayFromBottom.value = distFromBottom > NEAR_BOTTOM_PX
    })
  }

  function handleWheel(e: WheelEvent) {
    // deltaY < 0: wheel rolling up → content scrolls up → user is reading up.
    // Fires before scrollTop moves, giving instant cancellation.
    if (state.value === 'following' && e.deltaY < 0) dispatch('user-scroll-up')
  }

  function handleTouchStart(e: TouchEvent) {
    lastTouchY = e.touches[0]?.clientY ?? 0
  }

  function handleTouchMove(e: TouchEvent) {
    if (state.value !== 'following') return
    const y = e.touches[0]?.clientY ?? 0
    // Finger moving DOWN means the content moves UP → scrolling up.
    if (y > lastTouchY) dispatch('user-scroll-up')
    lastTouchY = y
  }

  function handleScroll() {
    // Trigger the scrollTop-decrease fallback check.
    // Covers scrollbar drag, keyboard (PageUp/etc.), and any other path that
    // doesn't fire a wheel or touch event.
    scheduleScrollCheck()
  }

  function addListeners(el: HTMLElement) {
    el.addEventListener('wheel', handleWheel, { passive: true })
    el.addEventListener('touchstart', handleTouchStart, { passive: true })
    el.addEventListener('touchmove', handleTouchMove, { passive: true })
    el.addEventListener('scroll', handleScroll, { passive: true })
  }

  function removeListeners(el: HTMLElement) {
    el.removeEventListener('wheel', handleWheel)
    el.removeEventListener('touchstart', handleTouchStart)
    el.removeEventListener('touchmove', handleTouchMove)
    el.removeEventListener('scroll', handleScroll)
  }

  // ── State dispatch ─────────────────────────────────────────────────────────

  function dispatch(event: Parameters<typeof transition>[1]) {
    state.value = transition(state.value, event)
  }

  // ── Public API ─────────────────────────────────────────────────────────────

  /** User sent a message (Enter / send button / Run button). */
  function onSend() {
    dispatch('send')
    scheduleFollowScroll()
  }

  /** User clicked the jump-to-latest / "latest" button (any run status). */
  function onLatestClick() {
    dispatch('latest-click')
    scheduleFollowScroll()
  }

  /**
   * Programmatic jump to a specific position (prompt navigator, "Show in chat",
   * jumpToHistoryOffset).  Explicitly cancels follow even if the destination
   * is near the bottom, where the scroll-decrease check would miss it.
   */
  function onUserScrollUp() {
    dispatch('user-scroll-up')
  }

  /** The viewed run changed; resets follow to off for the new run. */
  function onSwitchRun() {
    dispatch('switch-run')
  }

  return {
    /** Whether the transcript is currently in follow mode. */
    following: computed(() => state.value === 'following'),
    /** Whether the scroll container is scrolled more than 80px above its end.
     * When true the jump-to-latest button should be shown. */
    awayFromBottom,
    onSend,
    onLatestClick,
    onUserScrollUp,
    onSwitchRun,
  }
}
