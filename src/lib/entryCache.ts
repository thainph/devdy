// Helpers for derivations over a run's `StreamEntry[]` that would otherwise
// walk (and re-derive) the whole log on every streamed flush.
//
// Entries are never mutated in place — a delta or a tool result replaces the
// entry object — so a value derived from one entry object stays valid for as
// long as that object is in the list.

/** Memoize `fn` per item object: each entry is derived once, not per flush. */
export function memoByEntry<T extends object, R>(fn: (item: T) => R): (item: T) => R {
  const cache = new WeakMap<T, R>()
  return (item) => {
    if (cache.has(item)) return cache.get(item) as R
    const value = fn(item)
    cache.set(item, value)
    return value
  }
}

/**
 * Indices of the not-yet-seen items at the two ends of `list`: the leading run
 * (front to back) then the trailing run (back to front), each stopping at the
 * first item `seen` accepts. Entries only ever arrive at the ends — streamed in
 * at the tail, older history prepended — so this visits what is new instead of
 * the whole list. A list where nothing is seen yet is visited once, fully.
 */
export function unseenAtEnds<T>(list: readonly T[], seen: (item: T) => boolean): number[] {
  const out: number[] = []
  let head = 0
  while (head < list.length && !seen(list[head])) out.push(head++)
  for (let i = list.length - 1; i >= head && !seen(list[i]); i--) out.push(i)
  return out
}
