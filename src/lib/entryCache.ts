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

function sameItems(a: readonly unknown[], b: readonly unknown[]): boolean {
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false
  return true
}

/**
 * Memoize a derivation that only reads a log's TOOL entries (changed files,
 * Bash history, session diffs): `fn` re-runs only when a tool entry was added,
 * replaced (its result landed) or removed, or an extra argument changed — not
 * on every streamed text delta. Between those the previous result is returned
 * as is, so its identity stays stable for watchers and computed consumers.
 */
export function memoOnTools<E extends { kind: string }, A extends unknown[], R>(
  fn: (entries: readonly E[], ...args: A) => R,
): (entries: readonly E[], ...args: A) => R {
  let tools: E[] | null = null
  let lastArgs: A | null = null
  let value: R
  return (entries, ...args) => {
    const next: E[] = []
    for (const e of entries) if (e.kind === 'tool') next.push(e)
    if (tools && lastArgs && sameItems(next, tools) && sameItems(args, lastArgs)) return value
    tools = next
    lastArgs = args
    value = fn(entries, ...args)
    return value
  }
}

/**
 * `next` unless it holds the same items as `prev` (by `same`), then `prev`: a
 * list rebuilt on every flush keeps its identity while nothing in it changed.
 */
export function stableList<T>(
  prev: readonly T[] | undefined,
  next: T[],
  same: (a: T, b: T) => boolean = Object.is,
): T[] {
  if (!prev || prev.length !== next.length) return next
  for (let i = 0; i < next.length; i++) if (!same(prev[i], next[i])) return next
  return prev as T[]
}
