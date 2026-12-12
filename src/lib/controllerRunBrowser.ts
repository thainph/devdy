/**
 * The phone session list's touch handling. Pure helper; the view is
 * `src/controller/components/RunBrowserView.vue`.
 */

/** How far (px) a finger may drift and still count as a tap / long-press. */
export const TAP_SLOP_PX = 10

/** Whether a touch moved far enough from where it started to be a scroll, not
 * a tap: it then neither opens the row nor turns into a long-press. */
export function exceedsTapSlop(
  start: { x: number; y: number },
  point: { x: number; y: number },
  slop: number = TAP_SLOP_PX,
): boolean {
  return Math.hypot(point.x - start.x, point.y - start.y) > slop
}
