// DOM side of the streaming fade (StreamText, pacing in ./streamReveal.ts).
//
// A streaming message's HTML is replaced on every reveal, so the fade can't be
// a CSS animation (it would restart on every swap). Instead, after each swap
// (and on each frame while something is fading) the still-fading text ranges
// are wrapped in opacity spans, and freshly appeared blocks get an inline
// opacity. Only the tail of the message is ever touched: a chunk lives ~300 ms,
// after which its text is plain text again — settled text never carries spans.

const FADE_ATTR = 'data-stream-fade'

/** The block elements that fade in on their own when they first appear. */
export const FADE_BLOCKS = ':scope > *, li, tr'

/** Unwrap every fade span under `root`, merging the text back together. */
export function clearTextFade(root: Element): void {
  const spans = root.querySelectorAll(`span[${FADE_ATTR}]`)
  if (!spans.length) return
  const parents = new Set<Node>()
  spans.forEach((span) => {
    const parent = span.parentNode
    if (!parent) return
    while (span.firstChild) parent.insertBefore(span.firstChild, span)
    parent.removeChild(span)
    parents.add(parent)
  })
  parents.forEach((p) => p.normalize())
}

function wrap(node: Text, opacity: number): void {
  const parent = node.parentNode
  if (!parent) return
  const span = document.createElement('span')
  span.setAttribute(FADE_ATTR, '')
  span.style.opacity = opacity.toFixed(3)
  parent.insertBefore(span, node)
  span.appendChild(node)
}

/**
 * Draw `segments` (rendered-text offsets, sorted, non-overlapping) under
 * `root` at their opacity, replacing whatever fade spans were there.
 * Whitespace-only text nodes (between blocks, table rows) are left alone.
 */
export function applyTextFade(root: Element, segments: readonly { start: number; end: number; opacity: number }[]): void {
  clearTextFade(root)
  if (!segments.length) return
  const from = segments[0].start
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT)
  const nodes: { node: Text; start: number }[] = []
  let off = 0
  for (let n = walker.nextNode() as Text | null; n; n = walker.nextNode() as Text | null) {
    const len = n.data.length
    if (off + len > from) nodes.push({ node: n, start: off })
    off += len
  }
  // Last to first: splitting a node never moves the offsets of earlier ones.
  for (let i = nodes.length - 1; i >= 0; i--) {
    const { node, start } = nodes[i]
    if (!node.data.trim()) continue
    const end = start + node.data.length
    for (let j = segments.length - 1; j >= 0; j--) {
      const s = segments[j]
      const lo = Math.max(s.start, start)
      const hi = Math.min(s.end, end)
      if (hi <= lo) continue
      // `node` keeps [start, …): cut its tail at `hi`, then take [lo, hi).
      if (hi - start < node.data.length) node.splitText(hi - start)
      const target = lo > start ? node.splitText(lo - start) : node
      wrap(target, s.opacity)
      if (target === node) break
    }
  }
}
