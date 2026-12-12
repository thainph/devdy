// Pure state machine for the "follow after send" scroll behaviour.
//
// The transcript follows (auto-scrolls to the bottom as content grows)
// whenever the user has explicitly asked to see the latest output — by
// sending a message or clicking the jump-to-latest button.  The user ends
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
 * intentionally scrolled up — both scrollTop decreased AND the distance to
 * the bottom grew by more than 2 px.
 *
 * The two-condition guard prevents false positives:
 *   • Composer shrinks: browser clamps scrollTop down (scrollTop decreases)
 *     but clientHeight grows by the same amount, so distance stays ≈ 0.
 *   • Content grows without a programmatic scroll: scrollTop stays the same
 *     (first condition fails), so this never fires.
 *   • Window / pane resize: scrollTop doesn't decrease, so this never fires.
 */
export function isUserScrollUp(prev: ScrollMetrics, next: ScrollMetrics): boolean {
  const prevDist = prev.scrollHeight - prev.scrollTop - prev.clientHeight
  const nextDist = next.scrollHeight - next.scrollTop - next.clientHeight
  return next.scrollTop < prev.scrollTop && nextDist > prevDist + 2
}

export type FollowEvent =
  /** User sent a message (Enter / send button). */
  | 'send'
  /** User clicked the jump-to-latest / "latest" button (any run status). */
  | 'latest-click'
  /** User intentionally scrolled the transcript upward. */
  | 'user-scroll-up'
  /** The viewed run changed (a different run is now on screen). */
  | 'switch-run'

export function transition(_state: FollowState, event: FollowEvent): FollowState {
  switch (event) {
    case 'send':
    case 'latest-click':
      return 'following'
    case 'user-scroll-up':
    case 'switch-run':
      return 'off'
  }
}
