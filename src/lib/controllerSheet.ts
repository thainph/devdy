/**
 * Heights of the session's permission bottom sheet (A3). They follow the A1
 * visual-viewport height when known, so the sheet still fits above the iOS
 * soft keyboard (raw `dvh` keeps the full layout height there); `dvh` is the
 * fallback before the first viewport reading.
 */

/** Share of the visible height the collapsed sheet takes. */
export const SHEET_COLLAPSED = 0.4
/** Share of the visible height the expanded sheet takes. */
export const SHEET_EXPANDED = 0.85

/** CSS height of the sheet for a visible height (px, or null = unknown). */
export function sheetHeight(viewportHeight: number | null | undefined, expanded: boolean): string {
  const share = expanded ? SHEET_EXPANDED : SHEET_COLLAPSED
  return viewportHeight && viewportHeight > 0 ? `${Math.round(viewportHeight * share)}px` : `${share * 100}dvh`
}
