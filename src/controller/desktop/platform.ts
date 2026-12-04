/**
 * The web client's platform services (see @/lib/platform), provided by the
 * desktop layout: links open in a new tab, host-local files cannot be shown,
 * a session opens in its project tab, and nothing pops out. Links in the page
 * the browser would follow by itself (middle-click, the link context menu) are
 * held to the same schemes: see {@link guardBrowserLinks}.
 */
import type { PlatformServices } from '@/lib/platform'
import { browserMayFollow, isOpenableExternal } from '@/lib/remoteDesktop/linkGuard'

export function createWebPlatform(openSession: (runId: string, projectId?: string) => void): PlatformServices {
  return {
    openExternal(url) {
      // Only https:// (a new tab) and mailto: (the mail client) — guard against
      // javascript:, data: or app-scheme injection.
      if (!isOpenableExternal(url)) return
      if (/^mailto:/i.test(url.trim())) window.location.assign(url.trim())
      else window.open(url, '_blank', 'noopener,noreferrer')
    },
    // No `resolveFileSrc`: a Host path is not reachable from the browser.
    openSession,
    canPopout: false,
    isRemote: true,
  }
}

/**
 * Stop the browser following a link the app would not open: a middle-click
 * (`auxclick`) or the context menu ("Open link in new tab") on an `http:`,
 * `javascript:`, `vscode:` … link in rendered markdown. Plain clicks are the
 * views' own (they route https / files themselves). Returns the remover.
 */
export function guardBrowserLinks(target: Document = document): () => void {
  function onEvent(e: MouseEvent): void {
    if (e.type === 'auxclick' && e.button !== 1) return
    const anchor = (e.target as Element | null)?.closest?.('a[href]')
    if (anchor && !browserMayFollow(anchor.getAttribute('href'))) e.preventDefault()
  }
  target.addEventListener('auxclick', onEvent, true)
  target.addEventListener('contextmenu', onEvent, true)
  return () => {
    target.removeEventListener('auxclick', onEvent, true)
    target.removeEventListener('contextmenu', onEvent, true)
  }
}
