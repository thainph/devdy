// Which links the Remote Control web layout lets the browser follow on its own
// (a middle-click, "Open link in new tab"): https and mailto, and relative
// links (same origin). Any other scheme — http:, javascript:, data:, file:,
// app schemes like vscode: or ms-*: — is never handed to the browser.
// Pure so node:test runs it: src/lib/__tests__/linkGuard.test.mjs.

/** Whether the browser may follow `href` by itself. */
export function browserMayFollow(href: string | null | undefined): boolean {
  const h = (href ?? '').trim()
  if (!h) return true
  // A scheme: letters, digits, + - . before the first ':' (and before any / ? #).
  const m = /^([a-z][a-z0-9+.-]*):/i.exec(h)
  if (!m) return !h.startsWith('//') // protocol-relative goes off-site over whatever scheme
  const scheme = m[1].toLowerCase()
  return scheme === 'https' || scheme === 'mailto'
}

/** Whether the app may open `url` in a new tab / the mail client (openExternal). */
export function isOpenableExternal(url: string | null | undefined): url is string {
  return !!url && /^(https:\/\/|mailto:)/i.test(url.trim())
}
