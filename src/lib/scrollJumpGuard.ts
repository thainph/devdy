// Decisions for the run view's guard against the transcript jumping to the top
// on its own (see `composables/useScrollJumpGuard.ts`).
//
// WebKit drops a scroller's position to 0 when, for a moment, the scroller is
// taken out of the document or its content collapses while something reads
// layout — and it stays there once the content is back. The app log
// (`devdy::scroll_diag`) shows exactly that around turn ends: the reader's
// scrollTop goes from thousands to 0 with no code setting it and no input from
// them, while scrollHeight is back to full. Mostly while following the stream
// (the reader scrolled down to the end to read): follow re-pins only after the
// jump has shown and pulled older pages in; a reader who had scrolled up stays
// at the top of the window.

/** A drop this large, ending this close to the top, is a jump (not a nudge). */
export const JUMP_MIN_DROP = 800
export const TOP_ZONE = 200
/** Input this recent (wheel, touch, scroll key, pointer) means the reader did it. */
export const INPUT_GRACE_MS = 1500
/** How long a lost position may still be put back while the content regrows. */
export const RESTORE_WINDOW_MS = 1500

export interface JumpCheck {
  /** The position before the scroll event (the last one the guard accepted). */
  from: number
  /** The position now. */
  to: number
  /** Since the reader's last input that can scroll the transcript. */
  msSinceInput: number
  /** A programmatic move (opening a run, jumping to a prompt) is under way. */
  allowed: boolean
}

/** Whether a move to the top is the layout's doing, not the reader's or the app's. */
export function isUnexplainedJump(c: JumpCheck): boolean {
  if (c.allowed) return false
  if (c.msSinceInput <= INPUT_GRACE_MS) return false
  return c.from - c.to >= JUMP_MIN_DROP && c.to <= TOP_ZONE
}

/** Whether the content is tall enough again to hold `top`. */
export function canHold(top: number, scrollHeight: number, clientHeight: number): boolean {
  return scrollHeight - clientHeight >= top - 1
}
