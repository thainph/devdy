/**
 * The web client's platform services (see @/lib/platform), provided by the
 * desktop layout: links open in a new tab, host-local files cannot be shown,
 * a session opens in its project tab, and nothing pops out.
 */
import type { PlatformServices } from '@/lib/platform'
import { isSafeExternalUrl } from '@/lib/remoteRowTap'

export function createWebPlatform(openSession: (runId: string, projectId?: string) => void): PlatformServices {
  return {
    openExternal(url) {
      // Only open https:// URLs — guard against javascript: or data: injection.
      if (!isSafeExternalUrl(url)) return
      window.open(url, '_blank', 'noopener,noreferrer')
    },
    // No `resolveFileSrc`: a Host path is not reachable from the browser.
    openSession,
    canPopout: false,
    isRemote: true,
  }
}
