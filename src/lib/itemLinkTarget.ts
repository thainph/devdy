// Where a link clicked in a note / todo body goes (the Remote Control web
// Notes / Todos pane; the desktop's composables/useMarkdownLinks): a URL opens
// outside, a relative path is a file of the item's project, opened in the file
// viewer. Pure, for node:test.

export type ItemLinkTarget = { kind: 'external'; url: string } | { kind: 'file'; path: string }

/**
 * The target of `href`, or null for nothing to open (blank, a bare `#anchor`,
 * another scheme). Like the desktop, the `#fragment` is dropped and
 * %-escapes are decoded; an absolute path stays as is (the Host confines it).
 */
export function itemLinkTarget(href: string | null | undefined): ItemLinkTarget | null {
  const raw = (href ?? '').trim()
  if (!raw) return null
  if (/^(https?:|mailto:)/i.test(raw)) return { kind: 'external', url: raw }
  // Any other scheme (javascript:, data:, file:, app schemes): never followed.
  if (/^[a-z][a-z0-9+.-]*:/i.test(raw)) return null
  let path = raw.replace(/#.*$/, '').replace(/\?.*$/, '')
  try {
    path = decodeURIComponent(path)
  } catch {
    /* keep raw on malformed escapes */
  }
  path = path.replace(/^\.\//, '')
  return path ? { kind: 'file', path } : null
}
