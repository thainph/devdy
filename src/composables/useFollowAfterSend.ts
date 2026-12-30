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
//       Even so, the layout can pass both conditions on its own: right after
//       a send the composer shrinks (the viewport grows, scrollTop is clamped
//       down) in the same frame as the echoed message grows the content, so
//       the end sits ~100 px below a lowered scrollTop; a turn's streamed
//       text re-rendering as it settles does the same. So a drop only counts while the
//       user is giving input (wheel / touch / a scroll key outside a text
//       field within USER_INPUT_WINDOW_MS, or the pointer held on the
//       scrollbar); otherwise follow re-pins. Enter sending a message is not
//       scrolling: the layout settling right after a send must not end follow.
//
//   Programmatic follow scrolls update the baseline (lastMetrics) immediately
//   after setting scrollTop so the next check sees no spurious change.

import { ref, computed, watch, onUnmounted, type Ref, type ComputedRef } from 'vue'
import {
  transition,
  isUserScrollUp,
  isUserDrivenScroll,
  isScrollKey,
  type FollowState,
  type ScrollMetrics,
} from '@/lib/followScroll'
import { prefersReducedMotion } from '@/lib/windowActivity'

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
  // A smooth jump-to-latest is gliding until then: growth waits for it
  // instead of cutting it short with an instant scroll.
  let smoothUntil = 0
  let smoothTimer: ReturnType<typeof setTimeout> | undefined
  const SMOOTH_SCROLL_MS = 600

  // Observers
  let ro: ResizeObserver | null = null
  let mo: MutationObserver | null = null

  // Scroll-metrics baseline (read once per rAF, not per event)
  let lastMetrics: ScrollMetrics = { scrollTop: 0, scrollHeight: 0, clientHeight: 0 }
  let scrollCheckFrame = 0

  // Touch tracking
  let lastTouchY = 0

  // Last user input that can scroll the transcript (wheel, touch, key, pointer)
  // and whether the pointer is held (scrollbar drag). A scrollTop drop with
  // neither is the layout's own (see isUserDrivenScroll), not the user.
  let lastUserInputAt = 0
  let pointerDown = false
  // Following must not move the transcript under someone using it: while the
  // pointer is held on the content or text in it is selected it waits, and a
  // click that grew the content (a tool step expanded) ends it.
  let contentPointerDown = false
  let lastContentClickAt = -Infinity
  const CLICK_GROWTH_MS = 600

  function contentInUse(el: HTMLElement): boolean {
    if (contentPointerDown) return true
    const sel = window.getSelection()
    if (!sel || sel.isCollapsed) return false
    return el.contains(sel.anchorNode) || el.contains(sel.focusNode)
  }

  function handleContentClick() {
    lastContentClickAt = performance.now()
  }
  const noteUserInput = () => { lastUserInputAt = performance.now() }

  function handleKeyDown(e: KeyboardEvent) {
    const t = e.target as HTMLElement | null
    const inEditable = !!t && (t.isContentEditable || t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT')
    if (isScrollKey(e.key, inEditable)) noteUserInput()
  }

  // Suppress the reached-bottom re-follow after a programmatic jump (or when
  // the user scrolled up). Cleared only by an explicit downward user action
  // (wheel down or upward finger swipe).
  let suppressReachBottom = false

  // ── Core scroll ────────────────────────────────────────────────────────────

  function scrollToBottom() {
    const el = scrollEl.value
    if (!el) return
    el.scrollTop = el.scrollHeight
    // Keep the baseline in sync so the next check doesn't see a spurious change.
    lastMetrics = { scrollTop: el.scrollTop, scrollHeight: el.scrollHeight, clientHeight: el.clientHeight }
  }

  /** `force`: the reader asked for it (a send, Latest), whatever they hold. */
  function scheduleFollowScroll(force = false) {
    if (state.value !== 'following') return
    if (!force && performance.now() < smoothUntil) return
    if (followFrame) {
      if (!force) return
      cancelAnimationFrame(followFrame)
    }
    followFrame = requestAnimationFrame(() => {
      followFrame = 0
      if (state.value !== 'following') return
      const el = scrollEl.value
      if (!force && el) {
        if (contentInUse(el)) return
        const dist = el.scrollHeight - el.scrollTop - el.clientHeight
        if (performance.now() - lastContentClickAt < CLICK_GROWTH_MS && dist > NEAR_BOTTOM_PX) {
          onUserScrollUp()
          return
        }
      }
      scrollToBottom()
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
    window.removeEventListener('keydown', handleKeyDown)
    window.removeEventListener('pointerup', handlePointerUp)
    window.removeEventListener('pointercancel', handlePointerUp)
    ro?.disconnect()
    mo?.disconnect()
    if (followFrame) { cancelAnimationFrame(followFrame); followFrame = 0 }
    if (scrollCheckFrame) { cancelAnimationFrame(scrollCheckFrame); scrollCheckFrame = 0 }
    clearTimeout(smoothTimer)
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
        if (isUserDrivenScroll(lastUserInputAt, performance.now(), pointerDown)) {
          dispatch('user-scroll-up')
        } else {
          // Content shrank then grew back (a turn's text settling): stay pinned.
          scrollToBottom()
          awayFromBottom.value = false
          return
        }
      } else if (
        state.value === 'off' &&
        !suppressReachBottom &&
        !(blocked?.value) &&
        next.scrollTop > lastMetrics.scrollTop &&   // user is scrolling DOWN (not content growth, not code jump)
        distFromBottom <= REACH_BOTTOM_PX   // actually reached the bottom (4 px tolerance)
      ) {
        // User scrolled all the way back to the bottom — restore follow so
        // streaming content stays pinned without requiring a Latest click.
        dispatch('reached-bottom')
      }
      lastMetrics = next
      awayFromBottom.value = distFromBottom > NEAR_BOTTOM_PX
    })
  }

  function handleWheel(e: WheelEvent) {
    noteUserInput()
    // deltaY < 0: wheel rolling up → content scrolls up → user is reading up.
    // Fires before scrollTop moves, giving instant cancellation.
    if (state.value === 'following' && e.deltaY < 0) dispatch('user-scroll-up')
    // deltaY > 0: wheel rolling down → user is intentionally scrolling towards
    // the bottom. Clear the programmatic-jump suppress so they can re-engage follow.
    if (e.deltaY > 0) suppressReachBottom = false
  }

  function handleTouchStart(e: TouchEvent) {
    noteUserInput()
    lastTouchY = e.touches[0]?.clientY ?? 0
  }

  function handleTouchMove(e: TouchEvent) {
    noteUserInput()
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

  // Scrollbar drag: held from a pointerdown on the container itself (its
  // scrollbar — a click on the content targets a child) until released anywhere.
  function handlePointerDown(e: PointerEvent) {
    if (e.target !== e.currentTarget) {
      if (e.button === 0) contentPointerDown = true
      return
    }
    noteUserInput()
    pointerDown = true
  }

  function handlePointerUp() {
    if (contentPointerDown) {
      contentPointerDown = false
      scheduleFollowScroll() // what came in meanwhile
    }
    if (!pointerDown) return
    noteUserInput()
    pointerDown = false
  }

  function addListeners(el: HTMLElement) {
    el.addEventListener('wheel', handleWheel, { passive: true })
    el.addEventListener('touchstart', handleTouchStart, { passive: true })
    el.addEventListener('touchmove', handleTouchMove, { passive: true })
    el.addEventListener('scroll', handleScroll, { passive: true })
    el.addEventListener('pointerdown', handlePointerDown, { passive: true })
    el.addEventListener('click', handleContentClick, { passive: true, capture: true })
  }

  function removeListeners(el: HTMLElement) {
    el.removeEventListener('wheel', handleWheel)
    el.removeEventListener('touchstart', handleTouchStart)
    el.removeEventListener('touchmove', handleTouchMove)
    el.removeEventListener('scroll', handleScroll)
    el.removeEventListener('pointerdown', handlePointerDown)
    el.removeEventListener('click', handleContentClick, { capture: true })
  }

  // Keyboard scrolling (PageUp / ArrowUp / Home / Space) and releasing a drag
  // outside the container are seen on the window.
  window.addEventListener('keydown', handleKeyDown, { passive: true })
  window.addEventListener('pointerup', handlePointerUp, { passive: true })
  window.addEventListener('pointercancel', handlePointerUp, { passive: true })

  // ── State dispatch ─────────────────────────────────────────────────────────

  function dispatch(event: Parameters<typeof transition>[1]) {
    state.value = transition(state.value, event)
  }

  // ── Public API ─────────────────────────────────────────────────────────────

  /** User sent a message (Enter / send button / Run button). */
  function onSend() {
    dispatch('send')
    scheduleFollowScroll(true)
  }

  /**
   * User clicked the jump-to-latest / "latest" button (any run status).
   * `smooth`: glide there (not under reduced motion); following resumes, with
   * an instant catch-up for anything that grew meanwhile, once it has landed.
   */
  function onLatestClick(smooth = false) {
    dispatch('latest-click')
    const el = scrollEl.value
    if (smooth && el && typeof el.scrollTo === 'function' && !prefersReducedMotion()) {
      if (followFrame) { cancelAnimationFrame(followFrame); followFrame = 0 }
      smoothUntil = performance.now() + SMOOTH_SCROLL_MS
      el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' })
      clearTimeout(smoothTimer)
      smoothTimer = setTimeout(() => {
        smoothUntil = 0
        scheduleFollowScroll(true)
      }, SMOOTH_SCROLL_MS)
      return
    }
    scheduleFollowScroll(true)
  }

  /** A run was opened at its newest output. */
  function onOpen() {
    dispatch('open')
    scheduleFollowScroll(true)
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
    onOpen,
    onUserScrollUp,
    onSwitchRun,
  }
}
