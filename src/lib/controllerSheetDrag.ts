/**
 * Swipe-down-to-close for the Remote Control bottom sheet (`ControllerSheet`):
 * how far the sheet follows the finger, and whether letting go dismisses it.
 * A slow drag must pass a distance threshold; a quick flick closes it sooner.
 */

/** A drag past this share of the sheet's height closes it… */
export const DISMISS_SHARE = 0.25
/** …capped at this many px, so a tall sheet doesn't need a long drag. */
export const DISMISS_MAX_PX = 120
/** A flick at least this fast (px/ms, downward) closes it… */
export const FLICK_VELOCITY = 0.5
/** …once it has moved at least this far (px), so a tap never counts. */
export const FLICK_MIN_PX = 24

/** How far (px) the sheet sits below its rest position: it never rises above it. */
export function sheetDragOffset(startY: number, currentY: number): number {
  return Math.max(0, currentY - startY)
}

/** Whether a drag that ended `dy` px down after `dtMs` closes a sheet `heightPx` tall. */
export function shouldDismissSheet(dy: number, dtMs: number, heightPx: number): boolean {
  if (dy <= 0) return false
  const threshold = heightPx > 0 ? Math.min(DISMISS_MAX_PX, heightPx * DISMISS_SHARE) : DISMISS_MAX_PX
  if (dy >= threshold) return true
  return dtMs > 0 && dy >= FLICK_MIN_PX && dy / dtMs >= FLICK_VELOCITY
}
