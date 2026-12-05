// Entry point for the standalone Controller web client (U4). This bundle is
// deployed statically on the VPS next to the relay and runs in a plain browser
// (phone / other PC) — it MUST NOT import any `@tauri-apps/*` API.
import { createApp } from 'vue'
import { createPinia } from 'pinia'
import './controller.css'
import './skin.css'
import { i18n } from '@/i18n/controller'
import Root from './Root.vue'
import { restoreAppearance } from './appearance'
import { applyLanguage } from './language'
import { registerControllerServiceWorker } from './pushStore'

// Start in the desktop's last-seen colors (the Host re-sends them on pairing).
restoreAppearance()
// Start in this device's language (or the desktop's last-seen one).
applyLanguage()

// Framework-independent error surface (requirement: never fail silently). If
// anything throws — including a failed dynamic import / chunk 404, or a bug that
// crashes Vue — show a persistent banner instead of a blank/frozen screen.
function showFatal(msg: string): void {
  let el = document.getElementById('fatal-error')
  if (!el) {
    el = document.createElement('div')
    el.id = 'fatal-error'
    el.style.cssText =
      'position:fixed;left:0;right:0;bottom:0;z-index:99999;background:#7f1d1d;color:#fff;' +
      'font:12px/1.4 system-ui,-apple-system,sans-serif;padding:8px 12px;text-align:center'
    document.body.appendChild(el)
  }
  el.textContent = msg
}

window.addEventListener('error', (e) => {
  showFatal(`Lỗi: ${e.message || 'unknown'} — thử tải lại trang.`)
})
window.addEventListener('unhandledrejection', (e) => {
  const reason = e.reason as { message?: string } | string | undefined
  const msg = (typeof reason === 'string' ? reason : reason?.message) || 'unknown'
  showFatal(`Lỗi tải tài nguyên: ${msg} — thử tải lại trang.`)
})

// A redeploy replaces the hashed chunks, so a page opened before it can ask for
// a chunk that is gone. Reload once to pick up the new build (a timestamp in
// sessionStorage stops a reload loop when the chunk is really missing).
const CHUNK_RELOAD_KEY = 'devdy.chunkReloadAt'
window.addEventListener('vite:preloadError', (e) => {
  let last = 0
  try { last = Number(sessionStorage.getItem(CHUNK_RELOAD_KEY)) || 0 } catch { /* storage blocked */ }
  if (Date.now() - last < 30_000) return
  try { sessionStorage.setItem(CHUNK_RELOAD_KEY, String(Date.now())) } catch { /* storage blocked */ }
  e.preventDefault()
  location.reload()
})

const app = createApp(Root)
// The desktop layout reuses the desktop's Tauri-free Pinia stores (workspace
// tabs, split layout, chat drafts); the phone layout does not use Pinia.
app.use(createPinia())
app.use(i18n)
app.config.errorHandler = (err) => {
  const msg = err instanceof Error ? err.message : String(err)
  showFatal(`Lỗi ứng dụng: ${msg}`)
  console.error(err)
}
app.mount('#app')

// Installed-app (PWA) support + Web Push. The worker caches nothing, so a
// relay redeploy is live on the next load.
registerControllerServiceWorker()
