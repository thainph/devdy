// What an error boundary (components/ErrorBoundary.vue) takes over for.
//
// Vue hands `onErrorCaptured` an `info` naming where the error was thrown: a
// readable label in dev ("render function"), an error-reference URL ending in
// the code in production (".../#runtime-1"). Only errors that leave a screen
// unable to render swap it for the fallback; one from a click handler, a watcher
// or an async hook leaves the screen usable and goes on to the app's
// errorHandler instead.
//
// And only for the screen itself (`isScreenLevel`): a component deeper inside
// it that fails to render is dropped by Vue on its own (one broken bubble of a
// conversation), the rest of the screen stays usable.

const FATAL = new Set([
  '0', 'setup function',
  '1', 'render function',
  '13', 'async component loader',
])

const PROD_PREFIX = 'https://vuejs.org/error-reference/#runtime-'

/** True for an error that breaks rendering (setup / render / a lazy chunk failing to load). */
export function isFatalRenderError(info: string): boolean {
  return FATAL.has(info.startsWith(PROD_PREFIX) ? info.slice(PROD_PREFIX.length) : info)
}

/** A short, single-line description of a thrown value. */
export function describeError(err: unknown): string {
  if (err instanceof Error) return err.message || err.name
  try {
    return typeof err === 'string' ? err : (JSON.stringify(err) ?? String(err))
  } catch {
    return String(err)
  }
}

/** The bits of a Vue component instance the screen check walks. */
export interface ComponentNode {
  type: object
  parent: ComponentNode | null
}

// Components between a boundary and its screen that render nothing of their own.
const TRANSPARENT = new Set(['RouterView', 'KeepAlive', 'PaneRouterView'])

function isWrapper(type: object): boolean {
  const t = type as { name?: string; __name?: string; __asyncLoader?: unknown; __isKeepAlive?: unknown }
  return !!t.__asyncLoader || !!t.__isKeepAlive || TRANSPARENT.has(t.name ?? t.__name ?? '')
}

/**
 * True when `node` is the boundary's screen: the component reached from
 * `boundary` through wrappers only (RouterView, KeepAlive, an async component,
 * the split pane's router), or one of those wrappers itself (a chunk that
 * failed to load).
 */
export function isScreenLevel(node: ComponentNode, boundary: ComponentNode): boolean {
  for (let cur = node.parent; cur; cur = cur.parent) {
    if (cur === boundary) return true
    if (!isWrapper(cur.type)) return false
  }
  return false
}
