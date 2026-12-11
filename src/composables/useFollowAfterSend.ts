// Composable that keeps the transcript pinned to the bottom ("follow mode")
// after the user sends a message or clicks the jump-to-latest button.
//
// State machine lives in src/lib/followScroll.ts.
//
// Design constraints (see RunView.vue history):
//   • A programmatic scroll that lands AT the bottom does not look like a
//     "user scrolled up" because isNearBottom() returns true right after it.
//     No separate "isProgrammaticScroll" flag is needed.
//   • ResizeObserver on the direct children of the scroll container detects
//     when the StreamLog grows (new messages, streaming text).  A
//     MutationObserver on the container watches for child list changes (the
//     loading/stream v-if switch) so we always observe the live child.
//   • Scroll events cascade through all user input methods (wheel, keyboard,
//     touch, scrollbar drag); onScroll() checks isNearBottom to decide.
//   • Prompt-navigator jumps call onUserScrollUp() explicitly to disable
//     follow even when the jump lands near the bottom.

import { ref, computed, watch, onUnmounted, type Ref, type ComputedRef } from 'vue'
import { transition, type FollowState } from '@/lib/followScroll'

const NEAR_BOTTOM_PX = 80 // matches RunView's SCROLL_PIN_THRESHOLD

function isNearBottom(el: HTMLElement): boolean {
  return el.scrollHeight - el.scrollTop - el.clientHeight <= NEAR_BOTTOM_PX
}

export function useFollowAfterSend(
  scrollEl: Ref<HTMLElement | null> | ComputedRef<HTMLElement | null>,
) {
  const state = ref<FollowState>('off')
  let followFrame = 0
  let ro: ResizeObserver | null = null
  let mo: MutationObserver | null = null

  function scrollToBottom() {
    const el = scrollEl.value
    if (!el) return
    el.scrollTop = el.scrollHeight
  }

  function scheduleFollowScroll() {
    if (state.value !== 'following' || followFrame) return
    followFrame = requestAnimationFrame(() => {
      followFrame = 0
      if (state.value === 'following') scrollToBottom()
    })
  }

  function setupObservers(container: HTMLElement | null) {
    ro?.disconnect()
    mo?.disconnect()
    ro = null
    mo = null
    if (!container) return

    // Observe each direct child for size changes (StreamLog grows as content
    // streams in; images / code blocks render asynchronously).
    ro = new ResizeObserver(scheduleFollowScroll)
    for (const child of container.children) ro.observe(child)

    // When the v-if branch switches (loading → StreamLog, etc.) new children
    // appear: start observing them too.
    mo = new MutationObserver((mutations) => {
      for (const m of mutations) {
        for (const node of m.addedNodes) {
          if (node instanceof Element) ro!.observe(node)
        }
      }
      scheduleFollowScroll()
    })
    mo.observe(container, { childList: true })
  }

  watch(scrollEl, setupObservers, { immediate: true })

  onUnmounted(() => {
    ro?.disconnect()
    mo?.disconnect()
    if (followFrame) {
      cancelAnimationFrame(followFrame)
      followFrame = 0
    }
  })

  function dispatch(event: Parameters<typeof transition>[1]) {
    state.value = transition(state.value, event)
  }

  // ── Public handlers ─────────────────────────────────────────────────────────

  /** Call from the scroll event handler to detect upward user scrolling. */
  function onScroll() {
    const el = scrollEl.value
    if (!el || state.value !== 'following') return
    if (!isNearBottom(el)) dispatch('user-scroll-up')
  }

  /** User sent a message (Enter / send button). Enables follow and scrolls. */
  function onSend() {
    dispatch('send')
    scheduleFollowScroll()
  }

  /**
   * User clicked the jump-to-latest button.
   * Enables follow regardless of run status and scrolls.
   */
  function onLatestClick() {
    dispatch('latest-click')
    scheduleFollowScroll()
  }

  /**
   * User jumped to a specific prompt via the navigator or history jump.
   * Explicitly disables follow even if the destination is near the bottom.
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
    onSend,
    onLatestClick,
    onUserScrollUp,
    onSwitchRun,
    onScroll,
  }
}
