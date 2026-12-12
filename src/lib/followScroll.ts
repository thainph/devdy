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

export type FollowEvent =
  /** User sent a message (Enter / send button). */
  | 'send'
  /** User clicked the jump-to-latest / "latest" button (any run status). */
  | 'latest-click'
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
    case 'reached-bottom':
      return 'following'
    case 'user-scroll-up':
    case 'switch-run':
      return 'off'
  }
}
