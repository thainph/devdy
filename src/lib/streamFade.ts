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
  // Walk the text nodes backwards from the end, only as far as the first
  // segment: the fading tail is short, the settled text before it may be long.
  // `textContent` is the concatenation of every text node, so its length is the
  // offset the last node ends at.
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT)
  let last: Node = root
  while (last.lastChild) last = last.lastChild
  walker.currentNode = last
  const nodes: { node: Text; start: number }[] = []
  let off = root.textContent?.length ?? 0
  let n = (last.nodeType === Node.TEXT_NODE ? last : walker.previousNode()) as Text | null
  for (; n && off > from; n = walker.previousNode() as Text | null) {
    off -= n.data.length
    nodes.push({ node: n, start: off })
  }
  // Last to first (the order collected): splitting a node never moves the
  // offsets of earlier ones.
  for (let i = 0; i < nodes.length; i++) {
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
