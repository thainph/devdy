/* Devdy Remote — service worker for the phone controller (controller.html).
 *
 * Served from the relay web root (scope "/") and registered only by
 * src/controller/main.ts; the desktop app never registers it.
 *
 * It deliberately caches NOTHING and has no fetch handler: every request goes
 * to the network as if there were no worker, so a redeploy of the relay is
 * picked up on the next load. Its only jobs are Web Push:
 *   - `push`: a run payload carries counts only ({pending, done, failed});
 *     the text is composed here in the phone's language, so nothing about a
 *     run (tool, command, project, title) ever leaves the Host. A Focus
 *     reminder (`t: "focus"`) is the desktop notification itself: {title,
 *     body, todo_id?}, worded by the Host in the app language. A quota alert
 *     (`t: "quota"`) carries only {account, pct, window, event} and is worded
 *     here too.
 *   - `notificationclick`: focus the open controller (or open one) on the
 *     Inbox — or, for a Focus reminder, on the Todo tab with that todo open;
 *     a quota alert just brings the app up (its header shows quota).
 *   - `pushsubscriptionchange`: re-subscribe with the same Host key and tell any
 *     open controller, which hands the new endpoint to the Host (the worker
 *     cannot reach the Host itself: that channel is end-to-end encrypted).
 */

const TAG = 'devdy'
const FOCUS_TAG = 'devdy-focus'
const QUOTA_TAG = 'devdy-quota'
const APP_URL = '/controller.html'
/** Longest Focus text shown (the Host bounds it too). */
const MAX_TITLE = 80
const MAX_BODY = 600

const TEXT = {
  en: {
    title: 'Devdy',
    pending: (n) => (n === 1 ? '1 request waiting for you' : `${n} requests waiting for you`),
    done: (n) => (n === 1 ? '1 run finished' : `${n} runs finished`),
    failed: (n) => (n === 1 ? '1 run failed' : `${n} runs failed`),
    test: 'Test notification — notifications are working.',
    generic: 'Something needs your attention.',
    window: { '5h': '5h', week: 'week' },
    quota: {
      warning: (a, p, w) => [`Quota: ${a} at ${p}% (${w})`, 'Getting close to the limit.'],
      over: (a, p, w) => [`Quota: ${a} is out (${w})`, `Runs using ${a} are blocked until it resets.`],
      reset: (a, p, w) => [`Quota: ${a} has reset (${w})`, 'The window is open again.'],
    },
  },
  vi: {
    title: 'Devdy',
    pending: (n) => `${n} việc cần duyệt`,
    done: (n) => `${n} phiên đã xong`,
    failed: (n) => `${n} phiên bị lỗi`,
    test: 'Thông báo thử — thông báo đã hoạt động.',
    generic: 'Có việc cần bạn xem.',
    window: { '5h': '5 giờ', week: 'tuần' },
    quota: {
      warning: (a, p, w) => [`Quota: ${a} ${p}% (${w})`, 'Sắp chạm giới hạn.'],
      over: (a, p, w) => [`Quota: ${a} đã hết (${w})`, `Run dùng ${a} sẽ bị chặn tới khi reset.`],
      reset: (a, p, w) => [`Quota: ${a} đã reset (${w})`, 'Cửa sổ đã mở lại.'],
    },
  },
}

function pickLang(language) {
  return typeof language === 'string' && language.toLowerCase().startsWith('vi') ? 'vi' : 'en'
}

function count(v) {
  return typeof v === 'number' && Number.isFinite(v) && v > 0 ? Math.floor(v) : 0
}

function text(v, max) {
  return typeof v === 'string' ? v.trim().slice(0, max) : ''
}

/** Where a tapped Focus reminder lands when no controller window is open
 * (mirrors `focusOpenUrl` in src/lib/remotePush.ts). */
function focusUrl(todoId) {
  return todoId ? `${APP_URL}?open=todo&todo=${encodeURIComponent(todoId)}` : `${APP_URL}?open=todo`
}

/** The notification for a Host payload: `{ title, body, badge }` (`badge`
 * null = leave the app badge alone), plus `focus: { todoId }` for a Focus
 * reminder or `quota: { tag }` for a quota alert. Exposed on `self` so the
 * unit test can call it without a browser. */
function composeNotification(data, language) {
  const t = TEXT[pickLang(language)]
  if (data && data.t === 'test') return { title: t.title, body: t.test, badge: 0 }
  if (data && data.t === 'quota') {
    const account = text(data.account, 64) || 'Claude'
    const win = data.window === '5h' || data.window === 'week' ? data.window : 'week'
    const word = t.quota[data.event] || t.quota.warning
    const pct = typeof data.pct === 'number' && Number.isFinite(data.pct) ? Math.max(0, Math.round(data.pct)) : 0
    const [title, body] = word(account, pct, t.window[win])
    // One slot per account window: a newer alert replaces the older one.
    return { title, body, badge: null, quota: { tag: `${QUOTA_TAG}:${account}:${win}` } }
  }
  if (data && data.t === 'focus') {
    const todoId = text(data.todo_id, 128) || null
    return {
      title: text(data.title, MAX_TITLE) || 'Focus',
      body: text(data.body, MAX_BODY) || t.generic,
      badge: null,
      focus: { todoId },
    }
  }
  const pending = count(data && data.pending)
  const done = count(data && data.done)
  const failed = count(data && data.failed)
  const parts = []
  if (pending) parts.push(t.pending(pending))
  if (failed) parts.push(t.failed(failed))
  if (done) parts.push(t.done(done))
  return { title: t.title, body: parts.length ? parts.join(' · ') : t.generic, badge: pending }
}

self.composeNotification = composeNotification

self.addEventListener('install', () => {
  self.skipWaiting()
})

self.addEventListener('activate', (event) => {
  event.waitUntil(self.clients.claim())
})

self.addEventListener('push', (event) => {
  let data = null
  try {
    data = event.data ? event.data.json() : null
  } catch {
    data = null
  }
  // Every push must show a notification (iOS revokes a subscription whose
  // pushes stay silent), so a payload we cannot read still gets a generic one.
  const n = composeNotification(data, self.navigator && self.navigator.language)
  const runId = !n.focus && !n.quota && data && typeof data.run_id === 'string' ? data.run_id : null
  const shown = self.registration.showNotification(n.title, {
    body: n.body,
    // Run summaries replace each other; each todo's reminder has its own slot.
    tag: n.focus ? `${FOCUS_TAG}:${n.focus.todoId || ''}` : n.quota ? n.quota.tag : TAG,
    renotify: true,
    icon: '/pwa-icon-192.png',
    badge: '/pwa-icon-192.png',
    data: n.focus
      ? { url: focusUrl(n.focus.todoId), focus: n.focus }
      : n.quota
        ? { url: APP_URL, quota: true }
        : { url: APP_URL, run_id: runId },
  })
  const nav = self.navigator
  // The app badge counts waiting prompts; a reminder leaves it alone.
  const badge = !nav || n.badge === null
    ? Promise.resolve()
    : n.badge && typeof nav.setAppBadge === 'function'
      ? nav.setAppBadge(n.badge).catch(() => {})
      : !n.badge && typeof nav.clearAppBadge === 'function'
        ? nav.clearAppBadge().catch(() => {})
        : Promise.resolve()
  event.waitUntil(Promise.all([shown, badge]))
})

self.addEventListener('notificationclick', (event) => {
  event.notification.close()
  const data = event.notification.data
  const focus = data && data.focus ? data.focus : null
  const quota = !!(data && data.quota)
  const runId = !focus && data && typeof data.run_id === 'string' ? data.run_id : null
  const newWindowUrl = focus
    ? focusUrl(focus.todoId)
    : runId
      ? `${APP_URL}?run=${encodeURIComponent(runId)}`
      : APP_URL
  event.waitUntil(
    self.clients.matchAll({ type: 'window', includeUncontrolled: true }).then((list) => {
      const open = list.find((c) => new URL(c.url).pathname === APP_URL)
      if (open) {
        if (focus) open.postMessage({ type: 'devdy:open-todo', todo_id: focus.todoId })
        else if (quota) {
          // The header shows quota on every screen: just bring the app up.
        } else if (runId) open.postMessage({ type: 'devdy:open-run', run_id: runId })
        else open.postMessage({ type: 'devdy:open-inbox' })
        return open.focus()
      }
      return self.clients.openWindow(newWindowUrl)
    }),
  )
})

self.addEventListener('pushsubscriptionchange', (event) => {
  const old = event.oldSubscription
  const resubscribe =
    old && old.options && old.options.applicationServerKey
      ? self.registration.pushManager
          .subscribe({ userVisibleOnly: true, applicationServerKey: old.options.applicationServerKey })
          .catch(() => null)
      : Promise.resolve(null)
  event.waitUntil(
    resubscribe
      .then(() => self.clients.matchAll({ type: 'window', includeUncontrolled: true }))
      .then((list) => list.forEach((c) => c.postMessage({ type: 'devdy:subscription-changed' }))),
  )
})
