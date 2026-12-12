/**
 * Pure layout / interaction rules of the Remote Control session screen on a
 * phone: the composer's single action button, its height limits, the
 * tap-twice Stop confirmation, keyboard detection and the permission sheet's
 * auto-expansion. Kept DOM-free so they can be unit-tested with node:test.
 */

/** What the composer's one right-hand button does right now. */
export type ComposerButtonMode = 'send' | 'menu'

/**
 * Text or attachments waiting → the button sends (long-press still opens the
 * menu); an empty field → "⋯" opens the menu (stop, run settings, …).
 */
export function composerButtonMode(state: { hasContent: boolean }): ComposerButtonMode {
  return state.hasContent ? 'send' : 'menu'
}

/** Share of the visible height an auto-growing composer may take. */
export const COMPOSER_MAX_SHARE = 0.3
/** Share of the visible height the expanded composer takes. */
export const COMPOSER_EXPANDED_SHARE = 0.5
/** Never shrink the auto-grow cap below ~3 lines. */
export const COMPOSER_MIN_MAX_PX = 72

/**
 * Pixel height limits of the composer textarea for a visible height (the
 * visual viewport, i.e. above the soft keyboard). `fallback` (innerHeight) is
 * used only before the first viewport reading.
 */
export function composerHeights(
  viewportHeight: number | null | undefined,
  fallback: number,
): { max: number; expanded: number } {
  const h = viewportHeight && viewportHeight > 0 ? viewportHeight : fallback
  return {
    max: Math.max(COMPOSER_MIN_MAX_PX, Math.round(h * COMPOSER_MAX_SHARE)),
    expanded: Math.max(COMPOSER_MIN_MAX_PX, Math.round(h * COMPOSER_EXPANDED_SHARE)),
  }
}

/** The soft keyboard shrinks the visual viewport well below the layout one. */
export const KEYBOARD_MIN_PX = 120

export function isKeyboardOpen(layoutHeight: number, viewportHeight: number | null | undefined): boolean {
  if (!viewportHeight || viewportHeight <= 0 || layoutHeight <= 0) return false
  return layoutHeight - viewportHeight > KEYBOARD_MIN_PX
}

/** How long a first tap on a destructive action stays armed. */
export const TAP_CONFIRM_MS = 3000

/** Shorter armed window for the phone Stop button (single visible button — fewer misfire risk). */
export const PHONE_STOP_CONFIRM_MS = 2500

export interface TapConfirmTimers {
  setTimeout: (fn: () => void, ms: number) => unknown
  clearTimeout: (handle: unknown) => void
}

/**
 * Tap-twice confirmation ("Stop run" → "Tap again to stop"): the first tap
 * arms, a second tap within `ms` confirms, otherwise it disarms by itself.
 * `onChange` reports the armed state so the UI can relabel the button.
 */
export function createTapConfirm(opts: {
  onConfirm: () => void
  onChange?: (armed: boolean) => void
  ms?: number
  timers?: TapConfirmTimers
}) {
  const ms = opts.ms ?? TAP_CONFIRM_MS
  const timers: TapConfirmTimers = opts.timers ?? {
    setTimeout: (fn, delay) => globalThis.setTimeout(fn, delay),
    clearTimeout: (h) => globalThis.clearTimeout(h as ReturnType<typeof setTimeout>),
  }
  let handle: unknown = null

  function set(armed: boolean): void {
    if (handle !== null) timers.clearTimeout(handle)
    handle = armed ? timers.setTimeout(() => set(false), ms) : null
    opts.onChange?.(armed)
  }

  return {
    /** Returns what this tap did. */
    tap(): 'armed' | 'confirmed' {
      if (handle === null) {
        set(true)
        return 'armed'
      }
      set(false)
      opts.onConfirm()
      return 'confirmed'
    },
    reset(): void {
      if (handle !== null) set(false)
    },
    get armed(): boolean {
      return handle !== null
    },
  }
}

/** A command this long (or this many lines) does not fit the collapsed sheet. */
export const LONG_COMMAND_CHARS = 120
export const LONG_COMMAND_LINES = 3

/** The permission sheet opens expanded when what it asks about needs room. */
export function permissionStartsExpanded(req: { hasDiff: boolean; command: string }): boolean {
  if (req.hasDiff) return true
  const cmd = req.command
  return cmd.length > LONG_COMMAND_CHARS || cmd.split('\n').length > LONG_COMMAND_LINES
}

/**
 * File name and its directory (relative to `cwd` when inside it), so the
 * sheet can lead with the name and dim the folder.
 */
export function splitFilePath(path: string, cwd = ''): { name: string; dir: string } {
  let p = path
  const base = cwd.replace(/\/+$/, '')
  if (base && p.startsWith(`${base}/`)) p = p.slice(base.length + 1)
  const slash = p.lastIndexOf('/')
  if (slash < 0) return { name: p, dir: '' }
  return { name: p.slice(slash + 1), dir: p.slice(0, slash + 1) }
}

/**
 * What the folded status chip reports (the strip's own alerts). A lost or
 * failing connection is not one: the reconnect bar under the header stays
 * visible while typing and already says so.
 */
export type FoldedStatusTone = 'warning'

/** The status strip's alert state, if any. */
export function foldedStatusTone(s: {
  notice: string | null
  pendingElsewhere: number
  decodeErrors: number
}): FoldedStatusTone | null {
  if (s.notice || s.pendingElsewhere > 0 || s.decodeErrors > 0) return 'warning'
  return null
}

/** One chip of the folded row shown above the focused composer. */
export type FoldedChip =
  | { kind: 'attention'; count: number }
  | { kind: 'status'; tone: FoldedStatusTone }
  | { kind: 'files'; count: number }

/**
 * Chips that stand in for the status strip, attention banner and changed-files
 * chip while the keyboard is up — only for the ones that have something to say.
 * The conductor's workers chip is rendered separately (its own slot).
 */
export function foldedChips(s: {
  attentionCount: number
  statusTone: FoldedStatusTone | null
  changedFiles: number
}): FoldedChip[] {
  const out: FoldedChip[] = []
  if (s.attentionCount > 0) out.push({ kind: 'attention', count: s.attentionCount })
  if (s.statusTone) out.push({ kind: 'status', tone: s.statusTone })
  if (s.changedFiles > 0) out.push({ kind: 'files', count: s.changedFiles })
  return out
}

/** Editing an old message over an unsent draft must ask first. */
export function editNeedsConfirm(draft: string, incoming: string): boolean {
  const d = draft.trim()
  return d.length > 0 && d !== incoming.trim()
}

/**
 * Swallows the click that ends a long-press on the Send button (the press
 * already opened the menu), and only that one: a press that was cancelled,
 * a tap on the "⋯" button, or a click long after the release is a real tap.
 */
export interface LongPressGuard {
  /** The long-press fired (the menu opened). */
  fired: () => void
  /** The pointer went up or left the button at `now` (ms). */
  released: (now: number) => void
  /** Forget it: a new press, a cancelled one, the other button pressed. */
  reset: () => void
  /** A click at `now`: true when it is the long-press's own release. */
  takeClick: (now: number) => boolean
}

/** How long after the release the long-press's own click may still arrive. */
export const LONG_PRESS_CLICK_MS = 700

export function createLongPressGuard(windowMs = LONG_PRESS_CLICK_MS): LongPressGuard {
  let pressed = false
  let releasedAt: number | null = null
  return {
    fired() {
      pressed = true
      releasedAt = null
    },
    released(now) {
      if (pressed) releasedAt = now
    },
    reset() {
      pressed = false
      releasedAt = null
    },
    takeClick(now) {
      if (!pressed) return false
      pressed = false
      const at = releasedAt
      releasedAt = null
      return at === null || now - at <= windowMs
    },
  }
}
