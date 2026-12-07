// Fixed-size chunks of a transcript, for StreamLog's chunked rendering.
//
// Every streamed flush re-renders StreamLog, and walking all N entries (each
// with its own `v-memo` dependency list) made that cost grow with the length
// of the run. The entries are instead grouped into chunks that keep their
// identity while their entries do, so the template memoizes a whole settled
// chunk at once and a flush only re-renders the chunk(s) that changed —
// normally just the last, live one.
//
// Entries only arrive at the ends (streamed in at the tail, older history
// prepended), and an entry is replaced — never mutated — when it changes, so
// a chunk is reused exactly when the same objects still sit at its place.
// Pure and Vue-free so it can be tested with `node --test`.

export interface EntryChunk<T> {
  /** Stable render key: kept when the chunk is rebuilt in place. */
  key: number
  /** Index of the chunk's first entry in the whole list. */
  start: number
  /** The chunk's entries; the same array for as long as the chunk is reused. */
  items: readonly T[]
}

let nextChunkKey = 1

function same<T>(list: readonly T[], at: number, items: readonly T[]): boolean {
  if (at + items.length > list.length) return false
  for (let i = 0; i < items.length; i++) if (list[at + i] !== items[i]) return false
  return true
}

/**
 * Split `list` into chunks of `size`, reusing `prev` (the previous result for
 * the same log) wherever it still matches:
 * - entries prepended in front of the old first one form new chunks that end
 *   exactly where the old ones begin, so those keep their boundaries;
 * - an old chunk whose entries are all still in place is returned as is (a
 *   copy with the new `start` when a prepend shifted it);
 * - an old chunk whose entries changed is rebuilt over the same span and key;
 * - the old last chunk, while not full, absorbs what was appended after it,
 *   and new chunks follow.
 * A list that doesn't continue `prev` (another run, a reload) is chunked anew.
 */
export function chunkEntries<T>(list: readonly T[], prev: readonly EntryChunk<T>[], size: number): EntryChunk<T>[] {
  const out: EntryChunk<T>[] = []
  const push = (start: number, end: number, key?: number) => {
    out.push({ key: key ?? nextChunkKey++, start, items: list.slice(start, end) })
  }
  // Where the old first chunk now starts. Looked up by its first few entries,
  // so a replaced first entry (a tool result landing) doesn't start over.
  let offset = -1
  const firstItems = prev[0]?.items ?? []
  for (let t = 0; t < Math.min(firstItems.length, 3) && offset < 0; t++) {
    const at = list.indexOf(firstItems[t])
    if (at >= t) offset = at - t
  }
  let pos = 0
  // The old chunk the tail starts in (its key is kept), if any.
  let tailKey: number | undefined
  if (offset >= 0) {
    // New entries in front: chunk them back from the old first entry.
    const head = offset % size
    if (head) push(0, head)
    for (let s = head; s < offset; s += size) push(s, s + size)
    pos = offset
    for (let c = 0; c < prev.length; c++) {
      const chunk = prev[c]
      const len = chunk.items.length
      const isLast = c === prev.length - 1
      // The open tail chunk is rebuilt below, together with what follows it.
      if ((isLast && len < size) || pos + len > list.length) {
        tailKey = chunk.key
        break
      }
      if (same(list, pos, chunk.items)) out.push(chunk.start === pos ? chunk : { ...chunk, start: pos })
      else push(pos, pos + len, chunk.key)
      pos += len
    }
  }
  // The tail: the old open chunk's span (keeping its key) and anything new.
  for (let s = pos, k = tailKey; s < list.length; s += size, k = undefined) push(s, Math.min(s + size, list.length), k)
  return out
}
