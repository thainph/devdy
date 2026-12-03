/**
 * Back for the Controller's bottom sheets: every open {@link ControllerSheet}
 * registers here, App pushes one 'sheet' history layer for it, and the phone's
 * Back closes the top-most sheet before anything under it. Sheets App already
 * gives a layer of their own (More, project picker, changed files) opt out.
 */
import type { InjectionKey } from 'vue'

export interface SheetNav {
  /** A sheet opened; `close` is what Back runs. Returns its handle. */
  opened: (close: () => void) => number
  /** That sheet is gone (closed by Back, a button or its owner). */
  closed: (handle: number) => void
}

export const SHEET_NAV_KEY: InjectionKey<SheetNav> = Symbol('controller-sheet-nav')
