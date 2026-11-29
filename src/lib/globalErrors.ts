// App-wide error logging for a desktop entry point (main.ts, mascot/main.ts).
//
// Without it an error thrown in a component (outside an ErrorBoundary) or a
// promise nobody awaited vanishes in production builds. Everything lands in
// the webview console with the window it came from; nothing is shown to the
// user here (screens have ErrorBoundary for that).
import type { App } from 'vue'
import type { Router } from 'vue-router'

export function installGlobalErrorLogging(app: App, windowLabel: string, router?: Router): void {
  const tag = `[${windowLabel}]`
  app.config.errorHandler = (err, instance, info) => {
    const component = instance?.$options?.name ?? instance?.$options?.__name ?? 'anonymous'
    console.error(`${tag} unhandled error in <${component}> (${info})`, err)
  }
  router?.onError((err, to) => {
    console.error(`${tag} navigation to ${to.fullPath} failed`, err)
  })
  window.addEventListener('unhandledrejection', (e) => {
    console.error(`${tag} unhandled promise rejection`, e.reason)
  })
  window.addEventListener('error', (e) => {
    console.error(`${tag} uncaught error`, e.error ?? e.message)
  })
}
