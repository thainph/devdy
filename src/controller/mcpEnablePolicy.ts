/**
 * Which MCP servers the web may turn ON. Mirrors the Host's rule
 * (`src-tauri/src/remote/mcp_admin.rs`: `web_may_enable` / `remote_url_allowed`):
 * only an http / sse server whose URL is `https://` to a public host. stdio,
 * plain http, localhost, private / link-local / CGNAT / documentation IPs,
 * `.local`-style suffixes and dot-less names are desktop-only (the Host refuses
 * them with `desktop_only`). Turning a server OFF is always allowed.
 */

const LOCAL_SUFFIXES = ['.localhost', '.local', '.lan', '.internal', '.home.arpa', '.localdomain']

function publicV4(o: number[]): boolean {
  const [a, b, c] = o
  if (a === 0 || a === 127 || a === 10) return false // unspecified / this-net, loopback, private
  if (a === 172 && b >= 16 && b <= 31) return false // private
  if (a === 192 && b === 168) return false // private
  if (a === 169 && b === 254) return false // link-local
  if (a === 100 && b >= 64 && b < 128) return false // CGNAT
  if (a >= 224) return false // multicast (224/4), reserved + broadcast
  if (a === 192 && b === 0 && c === 2) return false // documentation
  if (a === 198 && b === 51 && c === 100) return false
  if (a === 203 && b === 0 && c === 113) return false
  return true
}

function parseV4(host: string): number[] | null {
  const parts = host.split('.')
  if (parts.length !== 4 || !parts.every((p) => /^\d{1,3}$/.test(p))) return null
  const o = parts.map(Number)
  return o.every((n) => n <= 255) ? o : null
}

/** Eight 16-bit groups of a (URL-normalized) IPv6 literal, or null. */
function parseV6(host: string): number[] | null {
  let h = host
  // An embedded dotted quad (not produced by URL normalization, but harmless).
  const quad = /(\d{1,3}(?:\.\d{1,3}){3})$/.exec(h)
  let tail: number[] = []
  if (quad) {
    const v4 = parseV4(quad[1])
    if (!v4) return null
    tail = [(v4[0] << 8) | v4[1], (v4[2] << 8) | v4[3]]
    h = h.slice(0, -quad[1].length)
    if (h.endsWith(':') && !h.endsWith('::')) h = h.slice(0, -1)
  }
  const halves = h.split('::')
  if (halves.length > 2) return null
  const groups = (s: string) => (s ? s.split(':') : [])
  const head = groups(halves[0])
  const rest = halves.length === 2 ? groups(halves[1]) : []
  if (![...head, ...rest].every((g) => /^[0-9a-f]{1,4}$/i.test(g))) return null
  const known = head.length + rest.length + tail.length
  if (halves.length === 1 && known !== 8) return null
  if (halves.length === 2 && known > 7) return null
  const fill = new Array(8 - known).fill(0)
  return [...head.map((g) => parseInt(g, 16)), ...fill, ...rest.map((g) => parseInt(g, 16)), ...tail]
}

function publicV6(s: number[]): boolean {
  // IPv4-mapped (::ffff:a.b.c.d): judged as that IPv4 address.
  if (s.slice(0, 5).every((g) => g === 0) && s[5] === 0xffff) {
    return publicV4([s[6] >> 8, s[6] & 0xff, s[7] >> 8, s[7] & 0xff])
  }
  if (s.every((g) => g === 0)) return false // unspecified
  if (s.slice(0, 7).every((g) => g === 0) && s[7] === 1) return false // loopback
  const first = s[0]
  if ((first & 0xff00) === 0xff00) return false // multicast
  if ((first & 0xfe00) === 0xfc00) return false // unique local
  if ((first & 0xffc0) === 0xfe80) return false // link-local
  return true
}

function publicDomain(host: string): boolean {
  const d = host.replace(/\.+$/, '').toLowerCase()
  if (!d.includes('.')) return false
  return !LOCAL_SUFFIXES.some((s) => d.endsWith(s))
}

/** The web may turn on a server with this URL: `https://` to a public host. */
export function webMayEnableUrl(url: string | null | undefined): boolean {
  if (!url) return false
  let u: URL
  try {
    u = new URL(url.trim())
  } catch {
    return false
  }
  if (u.protocol !== 'https:' || !u.hostname) return false
  const host = u.hostname
  if (host.startsWith('[') && host.endsWith(']')) {
    const v6 = parseV6(host.slice(1, -1))
    return v6 !== null && publicV6(v6)
  }
  const v4 = parseV4(host)
  if (v4) return publicV4(v4)
  return publicDomain(host)
}

/** The web may turn this server on (http / sse to a public `https://` URL). */
export function webMayEnableServer(s: { transport: string; url: string | null | undefined }): boolean {
  return (s.transport === 'http' || s.transport === 'sse') && webMayEnableUrl(s.url)
}
