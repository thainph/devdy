// Pacing and fade bookkeeping for a streaming assistant message (StreamText).
//
// Deltas land in bursts, so the text is revealed a little every animation frame
// instead of in jumps: each reveal shows a share of what is still hidden, so it
// never trails far behind. The share is frame-rate independent (a 120 Hz
// display reveals smaller steps, a coarse cadence bigger ones).
//
// Each reveal re-parses the whole message with markdown-it and swaps its HTML.
// That is cheap (≈1.4 ms parse at 25k chars), but very long messages still
// step at a coarser cadence so a long answer doesn't hold the main thread.
//
// Freshly revealed text fades in: each reveal opens a "chunk" (the rendered
// text offset it starts at, and when), drawn at a rising opacity until it has
// faded in, then merged back into plain text.
//
// Tests: src/lib/__tests__/streamReveal.test.mjs

/** Share of the hidden text revealed per 60 Hz frame. */
export const REVEAL_SHARE = 0.18
/** A fresh chunk fades from 0 to 1 over this long. */
export const TEXT_FADE_MS = 220
/** A chunk is dropped (merged into plain text) this long after it opened. */
export const CHUNK_LIFE_MS = 300
/** A new markdown block (paragraph, list item, code block…) fades in over this long. */
export const BLOCK_FADE_MS = 280

const FRAME_MS = 1000 / 60

/**
 * How many characters to reveal now, `elapsedMs` after the previous reveal,
 * with `hidden` characters still waiting. Always at least one while any wait.
 */
export function revealStep(hidden: number, elapsedMs: number): number {
  if (hidden <= 0) return 0
  // Clamp: a stalled tab (or the first frame) must not dump everything at once.
  const frames = Math.min(Math.max(elapsedMs, 1), 100) / FRAME_MS
  const share = 1 - Math.pow(1 - REVEAL_SHARE, frames)
  return Math.min(hidden, Math.max(1, Math.ceil(hidden * share)))
}

/**
 * Minimum time between two reveals for a message of `len` characters:
 * 0 (every frame) up to 10k chars, coarser beyond.
 */
export function revealCadenceMs(len: number): number {
  if (len <= 10_000) return 0
  if (len <= 30_000) return 50
  return 100
}

/**
 * How many of the `len` characters show after a frame at `now`, with `shown`
 * showing and the previous reveal at `lastReveal` (0: none since the text last
 * caught up — a new burst, revealed at once). Unchanged until the cadence for
 * `len` has passed, also under reduced motion (which then shows everything):
 * every reveal re-parses the whole message, so a long one must not re-parse
 * every frame either way.
 */
export function nextShown(shown: number, len: number, lastReveal: number, now: number, reduceMotion: boolean): number {
  const hidden = len - shown
  if (hidden <= 0) return shown
  if (lastReveal && now - lastReveal < revealCadenceMs(len)) return shown
  if (reduceMotion) return len
  const since = lastReveal ? now - lastReveal : FRAME_MS
  return Math.min(len, shown + revealStep(hidden, since))
}

export interface FadeChunk {
  /** Rendered-text offset the chunk starts at. */
  start: number
  /** When it was revealed (performance.now() clock). */
  t: number
}

export interface FadeSegment {
  start: number
  end: number
  opacity: number
}

/**
 * The rendered text grew from `prevLen` to `len` at `now`: open a chunk for the
 * new tail. A shrink (markdown re-read a marker as plain text) drops the chunks
 * past the new end instead.
 */
export function trackGrowth(chunks: readonly FadeChunk[], prevLen: number, len: number, now: number): FadeChunk[] {
  if (len < prevLen) return chunks.filter((c) => c.start < len)
  if (len === prevLen) return chunks as FadeChunk[]
  return [...chunks, { start: prevLen, t: now }]
}

/** The chunks still fading or about to merge at `now`. */
export function liveChunks(chunks: readonly FadeChunk[], now: number): FadeChunk[] {
  return chunks.filter((c) => now - c.t < CHUNK_LIFE_MS)
}

export function chunkOpacity(chunk: FadeChunk, now: number): number {
  return Math.min(1, Math.max(0, (now - chunk.t) / TEXT_FADE_MS))
}

/**
 * The text ranges still drawn below full opacity, for a rendered text of `len`
 * characters. A chunk covers from its start up to the next chunk's (or the end).
 */
export function fadeSegments(chunks: readonly FadeChunk[], len: number, now: number): FadeSegment[] {
  const sorted = [...chunks].sort((a, b) => a.start - b.start)
  const out: FadeSegment[] = []
  for (let i = 0; i < sorted.length; i++) {
    const start = Math.max(0, sorted[i].start)
    const end = Math.min(len, i + 1 < sorted.length ? sorted[i + 1].start : len)
    if (end <= start) continue
    const opacity = chunkOpacity(sorted[i], now)
    if (opacity < 1) out.push({ start, end, opacity })
  }
  return out
}

/** Opacity of a block born at `born`, or null once it is fully in. */
export function blockOpacity(born: number, now: number): number | null {
  const o = (now - born) / BLOCK_FADE_MS
  return o >= 1 ? null : Math.max(0, o)
}
