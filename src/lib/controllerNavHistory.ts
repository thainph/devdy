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
  | 'note-editor'
  | 'todo-editor'
  | 'settings-page'
  | 'more-sheet'
  | 'project-picker'
  | 'changed-files'
  | 'file-viewer'
  | 'slack-thread'
  /** Any other bottom sheet (ControllerSheet registers itself), one per sheet. */
  | 'sheet'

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
 * `isOpen` also gets the layer's index in the stack, for a layer that can be
 * on it more than once ('sheet').
 */
export function popClosed(
  state: NavHistoryState,
  isOpen: (layer: NavLayer, index: number) => boolean,
): { state: NavHistoryState; popped: number } {
  const arr = [...state.stack]
  let popped = 0
  while (arr.length && !isOpen(arr[arr.length - 1], arr.length - 1)) {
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

/** How many `layer` entries the stack holds up to and including `index`. */
export function navCountThrough(state: NavHistoryState, layer: NavLayer, index: number): number {
  let n = 0
  for (let i = 0; i <= index && i < state.stack.length; i++) if (state.stack[i] === layer) n++
  return n
}
