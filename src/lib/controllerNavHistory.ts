/**
 * Navigation layer stack for the Remote Controller web client.
 *
 * The controller is a single-page app. Android / browser "back" should close
 * the top-most layer (a run, an editor, a sheet) rather than leaving the page.
 * This module provides a pure, testable stack that App.vue maintains in a ref
 * and wires to `window.history.pushState` / `popstate`.
 *
 * Usage:
 *   // On open:
 *   navState.value = pushNav(navState.value, 'run')
 *   history.pushState({ navLayer: 'run' }, '')
 *
 *   // On popstate:
 *   const { state, layer } = popNav(navState.value)
 *   navState.value = state
 *   if (layer) handleClose(layer)
 */

export type NavLayer =
  | 'run'
  | 'note-detail'
  | 'note-editor'
  | 'todo-detail'
  | 'todo-editor'
  | 'settings-page'
  /** The Project tab's project screen (its Sessions or Setting), and a
   * Setting section over it. */
  | 'project-page'
  | 'project-section'
  | 'project-picker'
  | 'changed-files'
  | 'file-viewer'
  | 'slack-thread'
  /** Any other bottom sheet (ControllerSheet registers itself): one entry per
   * open sheet, tagged with that sheet's handle (see {@link sheetLayer}). */
  | `sheet:${number}`

export interface NavHistoryState {
  readonly stack: readonly NavLayer[]
}

export function emptyNav(): NavHistoryState {
  return { stack: [] }
}

/** Push a new layer onto the stack (returns a new state). */
export function pushNav(state: NavHistoryState, layer: NavLayer): NavHistoryState {
  return { stack: [...state.stack, layer] }
}

/** Pop the top layer. Returns the new state and the layer that was removed. */
export function popNav(state: NavHistoryState): { state: NavHistoryState; layer: NavLayer | null } {
  if (state.stack.length === 0) return { state, layer: null }
  const arr = [...state.stack]
  const layer = arr.pop()!
  return { state: { stack: arr }, layer }
}

/** The top-most open layer, or null when the stack is empty. */
export function topNav(state: NavHistoryState): NavLayer | null {
  return (state.stack[state.stack.length - 1] as NavLayer | undefined) ?? null
}

/** True when the given layer is currently on the stack. */
export function hasNavLayer(state: NavHistoryState, layer: NavLayer): boolean {
  return (state.stack as NavLayer[]).includes(layer)
}

/** Remove all occurrences of the given layer. Used when a layer is closed by
 * something other than the Back gesture (e.g. a UI dismiss button). */
export function removeNav(state: NavHistoryState, layer: NavLayer): NavHistoryState {
  return { stack: state.stack.filter((l) => l !== layer) }
}

/**
 * Drop the layers on top of the stack that are no longer open — closed by an
 * on-screen button (or a tab switch, a delete…) rather than by Back. The
 * caller consumes `popped` history entries (`history.go(-popped)`) so the next
 * hardware Back always closes something. Stops at the first open layer: a
 * stale entry under an open one is dropped once that one closes too.
 */
export function popClosed(
  state: NavHistoryState,
  isOpen: (layer: NavLayer) => boolean,
): { state: NavHistoryState; popped: number } {
  const arr = [...state.stack]
  let popped = 0
  while (arr.length && !isOpen(arr[arr.length - 1])) {
    arr.pop()
    popped++
  }
  return popped ? { state: { stack: arr }, popped } : { state, popped: 0 }
}

/**
 * Sequencing of the browser-history calls behind the stack. `history.go(-n)`
 * is asynchronous: a `pushState` made before its popstate lands would be
 * truncated by (or shift) the traversal, and a second `go` while one is in
 * flight is unreliable across browsers. So our own traversals run one at a
 * time, and pushes wait until the traversal in flight has landed.
 */
export interface NavDriver {
  /** One of our own `history.go(-n)` is in flight (its popstate is ours). */
  inFlight: boolean
  /** Entries still to go back over once the traversal in flight lands. */
  backlog: number
  /** Layers pushed meanwhile, whose `pushState` is still owed. */
  pending: NavLayer[]
}

/** What to do to `window.history` now. */
export interface NavActions {
  go?: number
  push?: NavLayer[]
}

export function createNavDriver(): NavDriver {
  return { inFlight: false, backlog: 0, pending: [] }
}

/** A layer was pushed on the stack: its history entry, now or once landed. */
export function driverPush(d: NavDriver, layer: NavLayer): NavActions {
  if (d.inFlight) {
    d.pending.push(layer)
    return {}
  }
  return { push: [layer] }
}

/** `n` closed layers' entries must be consumed. A layer whose entry is still
 * owed (pushed while a traversal was in flight) just loses that push. */
export function driverBack(d: NavDriver, n: number): NavActions {
  while (n > 0 && d.pending.length) {
    d.pending.pop()
    n--
  }
  if (n <= 0) return {}
  if (d.inFlight) {
    d.backlog += n
    return {}
  }
  d.inFlight = true
  return { go: -n }
}

/** A popstate arrived while one of ours was in flight: it was ours. Start the
 * next traversal, or settle the pushes that waited. */
export function driverLanded(d: NavDriver): NavActions {
  if (d.backlog > 0) {
    const n = d.backlog
    d.backlog = 0
    return { go: -n }
  }
  d.inFlight = false
  if (!d.pending.length) return {}
  return { push: d.pending.splice(0) }
}

/** The history layer of the sheet registered as `handle`. Each open sheet has
 * its own entry, so a sheet closed out of order (its owner navigated on in the
 * same tick) leaves a dead entry that can never be mistaken for another one. */
export function sheetLayer(handle: number): NavLayer {
  return `sheet:${handle}`
}

/** The sheet handle of a layer, or null when it is not a sheet's. */
export function sheetHandleOf(layer: NavLayer): number | null {
  if (!layer.startsWith('sheet:')) return null
  const n = Number(layer.slice(6))
  return Number.isInteger(n) ? n : null
}

/** The nearest layer under the top one that is still open (dead entries of
 * layers closed on screen are skipped), or null. */
export function openLayerBelowTop(state: NavHistoryState, isOpen: (layer: NavLayer) => boolean): NavLayer | null {
  for (let i = state.stack.length - 2; i >= 0; i--) {
    if (isOpen(state.stack[i])) return state.stack[i]
  }
  return null
}
