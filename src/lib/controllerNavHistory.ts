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
