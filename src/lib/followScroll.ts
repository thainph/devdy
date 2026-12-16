// Pure state machine for the "follow after send" scroll behaviour.
//
// The transcript follows (auto-scrolls to the bottom as content grows)
// after a run is opened at its newest output, or the user asked to see it —
// by sending a message or clicking the jump-to-latest button.  The user ends
// follow at any time by scrolling up; switching to a different run resets it.
// A run ending does NOT stop follow, so the last streamed output stays
// visible without an extra click.
//
// Tests: src/lib/__tests__/followScroll.test.mjs

export type FollowState = 'off' | 'following'

export type ScrollMetrics = {
  scrollTop: number
  scrollHeight: number
  clientHeight: number
}

/**
 * Returns true when the change in scroll position indicates the user
 * intentionally scrolled up — both scrollTop decreased AND the absolute
 * distance to the bottom is more than 2 px.
 *
 * Using absolute distance (not delta from baseline) means slow scrolling
 * (e.g. 1 px per frame) accumulates across frames instead of being swallowed
 * by a per-frame delta threshold that resets on every rAF tick.
 * After a programmatic scrollToBottom the distance is clamped to ≈ 0, so any
 * user scroll that opens a gap of > 2 px is caught reliably.
 *
 * The two-condition guard prevents false positives:
 *   • Composer shrinks: browser clamps scrollTop down (scrollTop decreases)
 *     but clientHeight grows by the same amount, so distance stays ≈ 0.
 *   • Content grows without a programmatic scroll: scrollTop stays the same
 *     (first condition fails), so this never fires.
 *   • Window / pane resize: scrollTop doesn't decrease, so this never fires.
 */
export function isUserScrollUp(prev: ScrollMetrics, next: ScrollMetrics): boolean {
  const nextDist = next.scrollHeight - next.scrollTop - next.clientHeight
  return next.scrollTop < prev.scrollTop && nextDist > 2
}

/** How long after a user input (wheel, touch, key, pointer) a scrollTop drop
 * may still be blamed on the user. */
export const USER_INPUT_WINDOW_MS = 800

/**
 * Whether a scrollTop drop seen by the scroll check can come from the user:
 * the pointer is held down (scrollbar drag) or the user touched an input
 * within USER_INPUT_WINDOW_MS. Otherwise the drop is the layout's own doing —
 * e.g. a turn ending re-renders its streamed text, the content shrinks for a
 * frame (scrollTop clamped down) and grows back (markdown, highlighting)
 * before the check runs, which looks like "scrolled up" but isn't.
 */
export function isUserDrivenScroll(lastInputAt: number, now: number, pointerDown: boolean): boolean {
  return pointerDown || now - lastInputAt <= USER_INPUT_WINDOW_MS
}

const SCROLL_KEYS = new Set(['PageUp', 'PageDown', 'ArrowUp', 'ArrowDown', 'Home', 'End', ' '])

/**
 * Whether a keydown can scroll the transcript: a scroll key pressed outside a
 * text field. Typing — above all Enter sending a message — is not scrolling,
 * and counting it would blame the layout settling right after a send on the user.
 */
export function isScrollKey(key: string, inEditable: boolean): boolean {
  return !inEditable && SCROLL_KEYS.has(key)
}

export type FollowEvent =
  /** User sent a message (Enter / send button). */
  | 'send'
  /** User clicked the jump-to-latest / "latest" button (any run status). */
  | 'latest-click'
  /** A run was opened at its newest output. */
  | 'open'
  /** User intentionally scrolled the transcript upward. */
  | 'user-scroll-up'
  /** The viewed run changed (a different run is now on screen). */
  | 'switch-run'
  /** User scrolled back to near the bottom while follow was off — restores
   * follow so a streaming run stays pinned without requiring a Latest click. */
  | 'reached-bottom'

export function transition(_state: FollowState, event: FollowEvent): FollowState {
  switch (event) {
    case 'send':
    case 'latest-click':
    case 'open':
    case 'reached-bottom':
      return 'following'
    case 'user-scroll-up':
    case 'switch-run':
      return 'off'
  }
}
