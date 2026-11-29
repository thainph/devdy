// What an error boundary (components/ErrorBoundary.vue) takes over for.
//
// Vue hands `onErrorCaptured` an `info` naming where the error was thrown: a
// readable label in dev ("render function"), an error-reference URL ending in
// the code in production (".../#runtime-1"). Only errors that leave a screen
// unable to render swap it for the fallback; one from a click handler, a watcher
// or an async hook leaves the screen usable and goes on to the app's
// errorHandler instead.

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
