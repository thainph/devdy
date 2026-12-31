// DOM side of the streaming fade (StreamText, pacing in ./streamReveal.ts).
//
// A streaming message's HTML is replaced on every reveal, so the fade can't be
// a CSS animation (it would restart on every swap). Instead, after each swap
// (and on each frame while something is fading) the still-fading text ranges
// are wrapped in opacity spans, and freshly appeared blocks get an inline
// opacity. Only the tail of the message is ever touched: a chunk lives ~300 ms,
// after which its text is plain text again — settled text never carries spans.
//
// Text nodes are only ever moved or swapped whole, never edited in place (no
// `splitText`, no `normalize`). In WebKit — the desktop app's engine — either
// edit inside a pinned-to-bottom transcript sends its scrollTop back up to an
// older position (a line for a split; up to hundreds of px with markdown) with
// no script writing it; the follow scroll writes the bottom back the next
// frame, so a streaming answer bounced up and down every frame (the "flicker"
// on long markdown answers). Swapping whole nodes doesn't trigger it.

const FADE_ATTR = 'data-stream-fade'

/** The block elements that fade in on their own when they first appear. */
export const FADE_BLOCKS = ':scope > *, li, tr'

/**
 * Unwrap every fade span under `root`. The text stays split into adjacent
 * nodes (it renders the same) until the next swap replaces the HTML — merging
 * them back with `normalize` is exactly the in-place edit WebKit mis-scrolls on.
 */
export function clearTextFade(root: Element): void {
  root.querySelectorAll(`span[${FADE_ATTR}]`).forEach((span) => span.replaceWith(...span.childNodes))
}

function fadeSpan(opacity: number, text?: string): HTMLSpanElement {
  const span = document.createElement('span')
  span.setAttribute(FADE_ATTR, '')
  span.style.opacity = opacity.toFixed(3)
  if (text !== undefined) span.textContent = text
  return span
}

function wrap(node: Text, opacity: number): void {
  const parent = node.parentNode
  if (!parent) return
  parent.insertBefore(fadeSpan(opacity), node).appendChild(node)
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
  for (const { node, start } of nodes) {
    if (!node.data.trim()) continue
    const pieces = fadePieces(node.data, start, segments)
    if (!pieces) continue
    if (pieces.length === 1 && pieces[0].opacity !== null) {
      wrap(node, pieces[0].opacity)
      continue
    }
    // Swap the node for its pieces in one replacement, never `splitText` (see
    // the top of the file).
    node.replaceWith(...pieces.map((p) => (p.opacity === null ? document.createTextNode(p.text) : fadeSpan(p.opacity, p.text))))
  }
}

/**
 * How the text node `data` (starting at rendered offset `start`) cuts into
 * plain and fading pieces, in order; null when no segment touches it.
 */
export function fadePieces(
  data: string,
  start: number,
  segments: readonly { start: number; end: number; opacity: number }[],
): { text: string; opacity: number | null }[] | null {
  const end = start + data.length
  const out: { text: string; opacity: number | null }[] = []
  let at = start
  for (const s of segments) {
    const lo = Math.max(s.start, at)
    const hi = Math.min(s.end, end)
    if (hi <= lo) continue
    if (lo > at) out.push({ text: data.slice(at - start, lo - start), opacity: null })
    out.push({ text: data.slice(lo - start, hi - start), opacity: s.opacity })
    at = hi
  }
  if (!out.length) return null
  if (at < end) out.push({ text: data.slice(at - start), opacity: null })
  return out
}
