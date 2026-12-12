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
//     • scroll event fallback: compare scrollTop to its last-known value inside
//       a rAF (one layout read per frame, not per event). If scrollTop DECREASED
//       while scrollHeight did NOT shrink, the user scrolled up. This covers
//       scrollbar drag and keyboard (PageUp / ArrowUp / Home / etc.) without
//       needing a keydown listener that depends on focus heuristics.
//     • Explicit call: jumpToHistoryOffset, showToolInChat, and the prompt
//       navigator call onUserScrollUp() directly so follow ends even when the
//       destination is near the bottom.
//
//   Programmatic follow scrolls (scrollTop = scrollHeight) always INCREASE
//   scrollTop (they scroll DOWN), so they never trigger the decrease check.

import { ref, computed, watch, onUnmounted, type Ref, type ComputedRef } from 'vue'
import { transition, type FollowState } from '@/lib/followScroll'

export function useFollowAfterSend(
  scrollEl: Ref<HTMLElement | null> | ComputedRef<HTMLElement | null>,
  /** When true, the `reached-bottom` re-follow is suppressed. Pass a computed
   * ref that is true while a jump window is active or newer pages exist, so
   * reaching the bottom of an intermediate page does not re-engage follow. */
  blocked?: Ref<boolean> | ComputedRef<boolean>,
) {
  const state = ref<FollowState>('off')
  /** True when the scroll container is more than NEAR_BOTTOM_PX from the end.
   * Drives the jump-to-latest button visibility (mirrors the desktop check). */
  const awayFromBottom = ref(false)
  const NEAR_BOTTOM_PX = 80
  /** Tighter threshold for the user deliberately scrolling BACK to the bottom:
   * must be within 4 px so we do not re-engage during a light upward flick. */
  const REACH_BOTTOM_PX = 4

  // rAF handle for the follow scroll itself
  let followFrame = 0

  // Observers
  let ro: ResizeObserver | null = null
  let mo: MutationObserver | null = null

  // Scroll-decrease fallback state (read once per rAF, not per event)
  let lastScrollTop = 0
  let lastScrollHeight = 0
  let scrollCheckFrame = 0

  // Touch tracking
  let lastTouchY = 0

  // Suppress the reached-bottom re-follow after a programmatic jump (or when
  // the user scrolled up). Cleared only by an explicit downward user action
  // (wheel down or upward finger swipe).
  let suppressReachBottom = false

  // ── Core scroll ────────────────────────────────────────────────────────────

  function scrollToBottom() {
    const el = scrollEl.value
    if (!el) return
    el.scrollTop = el.scrollHeight
    // Keep the baseline in sync so the next check doesn't see a spurious decrease.
    lastScrollTop = el.scrollTop   // already clamped by the browser
    lastScrollHeight = el.scrollHeight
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

    lastScrollTop = container.scrollTop
    lastScrollHeight = container.scrollHeight
    suppressReachBottom = false

    addListeners(container)

    // Observe the container itself (catches viewport resize) and its direct
    // children (StreamLog grows as content streams in; images / code blocks
    // render asynchronously and also resize the child).
    ro = new ResizeObserver(() => {
      scheduleFollowScroll()
      // Content grew: recalculate awayFromBottom so the Latest button appears
      // even when no scroll event fires (state === 'off', user at the bottom).
      scheduleScrollCheck()
    })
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
      scheduleScrollCheck()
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

  // Fallback: detect scrollTop decrease inside a rAF (one layout read per
  // animation frame, not per scroll event).
  function scheduleScrollCheck() {
    if (scrollCheckFrame) return
    scrollCheckFrame = requestAnimationFrame(() => {
      scrollCheckFrame = 0
      const el = scrollEl.value
      if (!el) return
      const newTop = el.scrollTop
      const newHeight = el.scrollHeight
      const distFromBottom = newHeight - newTop - el.clientHeight
      if (
        state.value === 'following' &&
        newTop < lastScrollTop &&
        newHeight >= lastScrollHeight // scrollHeight shrinking means content was removed, not user scroll
      ) {
        dispatch('user-scroll-up')
      } else if (
        state.value === 'off' &&
        !suppressReachBottom &&
        !(blocked?.value) &&
        newTop > lastScrollTop &&   // user is scrolling DOWN (not content growth, not code jump)
        distFromBottom <= REACH_BOTTOM_PX   // actually reached the bottom (4 px tolerance)
      ) {
        // User scrolled all the way back to the bottom — restore follow so
        // streaming content stays pinned without requiring a Latest click.
        dispatch('reached-bottom')
      }
      awayFromBottom.value = distFromBottom > NEAR_BOTTOM_PX
      lastScrollTop = newTop
      lastScrollHeight = newHeight
    })
  }

  function handleWheel(e: WheelEvent) {
    // deltaY < 0: wheel rolling up → content scrolls up → user is reading up.
    // Fires before scrollTop moves, giving instant cancellation.
    if (state.value === 'following' && e.deltaY < 0) dispatch('user-scroll-up')
    // deltaY > 0: wheel rolling down → user is intentionally scrolling towards
    // the bottom. Clear the programmatic-jump suppress so they can re-engage follow.
    if (e.deltaY > 0) suppressReachBottom = false
  }

  function handleTouchStart(e: TouchEvent) {
    lastTouchY = e.touches[0]?.clientY ?? 0
  }

  function handleTouchMove(e: TouchEvent) {
    const y = e.touches[0]?.clientY ?? 0
    // Finger moving DOWN means the content moves UP → scrolling up.
    if (y > lastTouchY) {
      if (state.value === 'following') dispatch('user-scroll-up')
    } else if (y < lastTouchY) {
      // Finger moving UP means content moves DOWN (scrolling towards bottom).
      // Clear the suppress so a deliberate scroll-to-bottom re-engages follow.
      suppressReachBottom = false
    }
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
   * Also sets `suppressReachBottom` so that reaching the jump destination's
   * bottom does not accidentally re-engage follow; only an explicit downward
   * scroll gesture clears the suppress.
   */
  function onUserScrollUp() {
    suppressReachBottom = true
    dispatch('user-scroll-up')
  }

  /** The viewed run changed; resets follow to off for the new run. */
  function onSwitchRun() {
    suppressReachBottom = false
    awayFromBottom.value = false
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
