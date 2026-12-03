/**
 * What the Remote Control phone client shows about its relay connection: the
 * thin "Reconnecting… attempt N · Xs" bar under the header and the details in
 * the connection badge's popover.
 */

export type ConnectionStatus =
  | 'idle'
  | 'joining'
  | 'handshaking'
  | 'connected'
  | 'reconnecting'
  | 'disconnected'
  | 'error'

/** The bar shows whenever the Host can't be driven right now. */
export function showReconnectBar(status: ConnectionStatus, live: boolean): boolean {
  return !(status === 'connected' && live)
}

/** Whole seconds since `since` (ms), never negative; null when unknown. */
export function secondsSince(since: number | null, now: number): number | null {
  return since === null ? null : Math.max(0, Math.floor((now - since) / 1000))
}

/** The relay's host name from its WSS URL (the URL itself if it doesn't parse). */
export function relayHost(relayUrl: string): string {
  try {
    return new URL(relayUrl).host || relayUrl
  } catch {
    return relayUrl
  }
}

/** A Host fingerprint as three short groups (`9f3a·c21e·77b0`) — enough to compare by eye. */
export function shortFingerprint(hex: string, groups = 3): string {
  const clean = hex.replace(/[^0-9a-f]/gi, '').toLowerCase()
  const parts: string[] = []
  for (let i = 0; i < groups && i * 4 < clean.length; i++) parts.push(clean.slice(i * 4, i * 4 + 4))
  return parts.join('·')
}
