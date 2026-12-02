/**
 * On-device transcript cache for the Controller (host feature `history_paging`).
 *
 * Two layers:
 *
 * 1. A pure **history window** model: the contiguous slice of a run log the
 *    Controller holds (`lines`, slimmed by the Host), the byte cursors it spans
 *    (`start`/`end`, always record boundaries) and the page `segments` it was
 *    built from. Segments are what let a window be trimmed exactly: the Host's
 *    lines are slimmed, so their byte offsets cannot be recomputed here, but a
 *    page's `start` is known — dropping whole oldest pages keeps `start` true.
 *
 * 2. An IndexedDB store of recently viewed runs' windows (LRU, capped by run
 *    count and total size). Windows are sealed with AES-GCM under a
 *    NON-EXTRACTABLE WebCrypto key kept in the same database. The session key
 *    material (`sessionTokenStore`) is not used: it sits in localStorage as
 *    plain hex and is replaced on every OTP pairing, so a key derived from it
 *    would be no harder to steal and would orphan the cache on each re-pair. A
 *    non-extractable key can be used by this origin but never read out — a
 *    copied database file alone does not decrypt. The index (run ids, cursors,
 *    sizes, last use) is stored in the clear; transcript lines never are.
 *
 * Every storage call is wrapped: a private window, a full quota or a browser
 * without IndexedDB / WebCrypto simply has no cache, and the Controller falls
 * back to fetching the tail as before.
 */

import type { HistoryPageKind } from './protocol'

/** A contiguous run-log slice the Controller holds. */
export interface HistoryWindow {
  /** Slimmed log lines, oldest first. */
  lines: string[]
  /** Where each page that built the window starts, and how many lines it
   * holds (oldest first; lengths sum to `lines.length`). */
  segments: { start: number; count: number }[]
  /** Byte offset of the first line. */
  start: number
  /** Byte offset just past the last line. */
  end: number
  hasOlder: boolean
  logId: string
  /** The run's `system.init` record, for a window that starts past it. */
  preamble: string | null
}

/** What the index keeps per cached run (never transcript content). */
export interface CacheIndexEntry {
  runId: string
  /** Approximate size (UTF-16 code units of the lines). */
  bytes: number
  usedAt: number
  start: number
  end: number
  logId: string
}

export interface CacheLimits {
  maxRuns: number
  maxBytes: number
  /** A single run's window is trimmed (oldest pages first) to this. */
  maxRunBytes: number
}

export const DEFAULT_LIMITS: CacheLimits = {
  maxRuns: 20,
  maxBytes: 20 * 1024 * 1024,
  maxRunBytes: 6 * 1024 * 1024,
}

/** Approximate size of a set of lines. */
export function linesSize(lines: readonly string[]): number {
  let n = 0
  for (const l of lines) n += l.length + 1
  return n
}

/** A window from a `tail` page (or a reset). */
export function windowFromTail(page: Pick<HistoryPageKind, 'start' | 'end' | 'has_older' | 'log_id' | 'preamble'>, lines: string[]): HistoryWindow {
  return {
    lines: [...lines],
    segments: lines.length ? [{ start: page.start, count: lines.length }] : [],
    start: page.start,
    end: page.end,
    hasOlder: page.has_older,
    logId: page.log_id,
    preamble: page.preamble ?? null,
  }
}

/** An empty window sitting at `at` — the base for a catch-up page whose
 * cached lines could not be read: what arrives is shown, older loads on demand. */
export function emptyWindowAt(at: number, logId: string, preamble: string | null = null): HistoryWindow {
  return { lines: [], segments: [], start: at, end: at, hasOlder: at > 0, logId, preamble }
}

/** Prepend an older page. `null` when it does not end exactly where the window
 * starts (a stale answer, or one for a different log). */
export function prependPage(
  win: HistoryWindow,
  page: Pick<HistoryPageKind, 'start' | 'end' | 'has_older' | 'log_id'>,
  lines: string[],
): HistoryWindow | null {
  if (page.end !== win.start || page.log_id !== win.logId) return null
  return {
    ...win,
    lines: lines.concat(win.lines),
    segments: lines.length ? [{ start: page.start, count: lines.length }, ...win.segments] : win.segments,
    start: page.start,
    hasOlder: page.has_older,
  }
}

/** Append a newer (`after`) page. `null` when it does not start exactly where
 * the window ends. */
export function appendPage(
  win: HistoryWindow,
  page: Pick<HistoryPageKind, 'start' | 'end' | 'log_id'>,
  lines: string[],
): HistoryWindow | null {
  if (page.start !== win.end || page.log_id !== win.logId) return null
  return {
    ...win,
    lines: lines.length ? win.lines.concat(lines) : win.lines,
    segments: lines.length ? [...win.segments, { start: page.start, count: lines.length }] : win.segments,
    end: page.end,
  }
}

/** Drop the oldest pages until the window fits `maxBytes` (the newest page is
 * always kept). `start` moves to the first kept page, so paging older from the
 * trimmed window resumes exactly where it was cut. */
export function trimWindow(win: HistoryWindow, maxBytes: number): HistoryWindow {
  let size = linesSize(win.lines)
  if (size <= maxBytes || win.segments.length < 2) return win
  let drop = 0
  let seg = 0
  while (seg < win.segments.length - 1 && size > maxBytes) {
    const n = win.segments[seg].count
    size -= linesSize(win.lines.slice(drop, drop + n))
    drop += n
    seg += 1
  }
  const segments = win.segments.slice(seg)
  return { ...win, lines: win.lines.slice(drop), segments, start: segments[0].start, hasOlder: true }
}

/** Which cached runs to evict, least recently used first, so the cache fits
 * `limits`. `protect` (the run just written) is never chosen. */
export function planEviction(index: readonly CacheIndexEntry[], limits: CacheLimits, protect?: string): string[] {
  let runs = index.length
  let bytes = index.reduce((n, e) => n + e.bytes, 0)
  const out: string[] = []
  for (const e of [...index].sort((a, b) => a.usedAt - b.usedAt)) {
    if (runs <= limits.maxRuns && bytes <= limits.maxBytes) break
    if (e.runId === protect) continue
    out.push(e.runId)
    runs -= 1
    bytes -= e.bytes
  }
  return out
}

/** Whether a decoded value is a usable window. */
export function isWindow(v: unknown): v is HistoryWindow {
  if (!v || typeof v !== 'object') return false
  const o = v as Record<string, unknown>
  if (
    !Array.isArray(o.lines) ||
    !Array.isArray(o.segments) ||
    typeof o.start !== 'number' ||
    typeof o.end !== 'number' ||
    typeof o.hasOlder !== 'boolean' ||
    typeof o.logId !== 'string'
  ) {
    return false
  }
  const counted = (o.segments as { count?: unknown }[]).reduce(
    (n, s) => n + (typeof s?.count === 'number' ? s.count : NaN),
    0,
  )
  return counted === o.lines.length && (o.lines as unknown[]).every((l) => typeof l === 'string')
}

/** Whether a cache recorded for `stored` (a host fingerprint, or nothing yet)
 * belongs to another Host than `fp` — and must be wiped before use. */
export function cacheHostMismatch(stored: unknown, fp: string): boolean {
  return typeof stored === 'string' && stored !== fp
}

// ── IndexedDB + WebCrypto ────────────────────────────────────────────────

const DB_NAME = 'devdy-controller-history'
const DB_VERSION = 1
const META = 'meta'
const INDEX = 'index'
const RUNS = 'runs'
const KEY_ID = 'aes-key'
const HOST_ID = 'host-fingerprint'

interface SealedRun {
  iv: Uint8Array
  data: ArrayBuffer
}

function req<T>(r: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    r.onsuccess = () => resolve(r.result)
    r.onerror = () => reject(r.error)
  })
}

function done(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve()
    tx.onerror = () => reject(tx.error)
    tx.onabort = () => reject(tx.error)
  })
}

function openDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const r = indexedDB.open(DB_NAME, DB_VERSION)
    r.onupgradeneeded = () => {
      const db = r.result
      if (!db.objectStoreNames.contains(META)) db.createObjectStore(META)
      if (!db.objectStoreNames.contains(INDEX)) db.createObjectStore(INDEX, { keyPath: 'runId' })
      if (!db.objectStoreNames.contains(RUNS)) db.createObjectStore(RUNS)
    }
    r.onsuccess = () => resolve(r.result)
    r.onerror = () => reject(r.error)
    r.onblocked = () => reject(new Error('blocked'))
  })
}

/** The run id doubles as AES-GCM additional data, so a sealed window cannot be
 * swapped under another run's key. */
function aad(runId: string): Uint8Array {
  return new TextEncoder().encode(`devdy-history:${runId}`)
}

/**
 * The persistent cache. Every method resolves (never rejects): a failure
 * reads as "not cached". Writes are coalesced per run.
 */
export class HistoryCache {
  limits: CacheLimits
  private db: Promise<IDBDatabase | null> | null = null
  private key: Promise<CryptoKey | null> | null = null
  private idx = new Map<string, CacheIndexEntry>()
  private idxLoaded: Promise<void> | null = null
  private pending = new Map<string, HistoryWindow>()
  private timer: ReturnType<typeof setTimeout> | null = null
  /** Bumped by `clear()` so writes queued before it are dropped. */
  private epoch = 0

  constructor(limits: CacheLimits = DEFAULT_LIMITS) {
    this.limits = limits
  }

  private getDb(): Promise<IDBDatabase | null> {
    if (!this.db) {
      this.db =
        typeof indexedDB === 'undefined' || typeof crypto === 'undefined' || !crypto.subtle
          ? Promise.resolve(null)
          : openDb().catch(() => null)
    }
    return this.db
  }

  private getKey(): Promise<CryptoKey | null> {
    if (!this.key) {
      this.key = (async () => {
        const db = await this.getDb()
        if (!db) return null
        try {
          const found = await req(db.transaction(META).objectStore(META).get(KEY_ID))
          if (found && typeof found === 'object' && (found as CryptoKey).type === 'secret') return found as CryptoKey
          const key = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt', 'decrypt'])
          const tx = db.transaction(META, 'readwrite')
          tx.objectStore(META).put(key, KEY_ID)
          await done(tx)
          return key
        } catch {
          return null
        }
      })()
    }
    return this.key
  }

  /** Load the index once. Callers that need it synchronously use `peek`, which
   * reads as "not cached" until this resolves. */
  ready(): Promise<void> {
    if (!this.idxLoaded) {
      this.idxLoaded = (async () => {
        const db = await this.getDb()
        if (!db) return
        try {
          const all = (await req(db.transaction(INDEX).objectStore(INDEX).getAll())) as CacheIndexEntry[]
          for (const e of all) if (e && typeof e.runId === 'string') this.idx.set(e.runId, e)
        } catch {
          // no index → nothing cached
        }
      })()
    }
    return this.idxLoaded
  }

  /** The cached cursors for `runId`, if the index is loaded and has it. */
  peek(runId: string): CacheIndexEntry | null {
    const pending = this.pending.get(runId)
    if (pending) {
      return { runId, bytes: 0, usedAt: Date.now(), start: pending.start, end: pending.end, logId: pending.logId }
    }
    return this.idx.get(runId) ?? null
  }

  /** Read and decrypt a cached window. A blob that fails to open is dropped. */
  async load(runId: string): Promise<HistoryWindow | null> {
    const pending = this.pending.get(runId)
    if (pending) return pending
    await this.ready()
    if (!this.idx.has(runId)) return null
    const db = await this.getDb()
    const key = await this.getKey()
    const epoch = this.epoch
    if (!db || !key) return null
    try {
      const sealed = (await req(db.transaction(RUNS).objectStore(RUNS).get(runId))) as SealedRun | undefined
      if (!sealed) throw new Error('missing')
      const plain = await crypto.subtle.decrypt(
        { name: 'AES-GCM', iv: sealed.iv, additionalData: aad(runId) },
        key,
        sealed.data,
      )
      const win: unknown = JSON.parse(new TextDecoder().decode(plain))
      if (!isWindow(win)) throw new Error('malformed')
      if (epoch === this.epoch) void this.touch(runId)
      return win
    } catch {
      if (epoch === this.epoch) void this.remove(runId)
      return null
    }
  }

  /** Queue `win` to be written (coalesced; the latest window per run wins). */
  save(runId: string, win: HistoryWindow): void {
    if (!win.lines.length) return
    this.pending.set(runId, win)
    if (this.timer === null) this.timer = setTimeout(() => void this.flush(), 800)
  }

  /** Write every queued window now. */
  async flush(): Promise<void> {
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
    const batch = [...this.pending]
    const epoch = this.epoch
    for (const [runId, win] of batch) {
      await this.write(runId, win, epoch)
      if (this.pending.get(runId) === win) this.pending.delete(runId)
    }
  }

  private async write(runId: string, full: HistoryWindow, epoch: number): Promise<void> {
    await this.ready()
    const db = await this.getDb()
    const key = await this.getKey()
    if (!db || !key || epoch !== this.epoch) return
    try {
      const win = trimWindow(full, this.limits.maxRunBytes)
      const iv = crypto.getRandomValues(new Uint8Array(12))
      const data = await crypto.subtle.encrypt(
        { name: 'AES-GCM', iv, additionalData: aad(runId) },
        key,
        new TextEncoder().encode(JSON.stringify(win)),
      )
      if (epoch !== this.epoch) return
      const entry: CacheIndexEntry = {
        runId,
        bytes: linesSize(win.lines),
        usedAt: Date.now(),
        start: win.start,
        end: win.end,
        logId: win.logId,
      }
      const evict = planEviction(
        [...[...this.idx.values()].filter((e) => e.runId !== runId), entry],
        this.limits,
        runId,
      )
      const tx = db.transaction([INDEX, RUNS], 'readwrite')
      tx.objectStore(RUNS).put({ iv, data } as SealedRun, runId)
      tx.objectStore(INDEX).put(entry)
      for (const id of evict) {
        tx.objectStore(RUNS).delete(id)
        tx.objectStore(INDEX).delete(id)
      }
      await done(tx)
      this.idx.set(runId, entry)
      for (const id of evict) this.idx.delete(id)
    } catch {
      // Quota / storage error: leave the previous state as it was.
    }
  }

  private async touch(runId: string): Promise<void> {
    const e = this.idx.get(runId)
    const db = await this.getDb()
    if (!e || !db) return
    try {
      const next = { ...e, usedAt: Date.now() }
      const tx = db.transaction(INDEX, 'readwrite')
      tx.objectStore(INDEX).put(next)
      await done(tx)
      this.idx.set(runId, next)
    } catch {
      // ignore
    }
  }

  /** Forget one run. */
  async remove(runId: string): Promise<void> {
    this.idx.delete(runId)
    this.pending.delete(runId)
    const db = await this.getDb()
    if (!db) return
    try {
      const tx = db.transaction([INDEX, RUNS], 'readwrite')
      tx.objectStore(RUNS).delete(runId)
      tx.objectStore(INDEX).delete(runId)
      await done(tx)
    } catch {
      // ignore
    }
  }

  /** Tie the cache to the Host it is filled from: transcripts recorded for
   * another Host (paired before, never Disconnected) are wiped first. Resolves
   * once the cache is safe to read for `fp`. */
  async bindHost(fp: string): Promise<void> {
    const db = await this.getDb()
    if (!db) return
    try {
      const stored = await req(db.transaction(META).objectStore(META).get(HOST_ID))
      if (stored === fp) return
      if (cacheHostMismatch(stored, fp)) await this.clear()
      const fresh = await this.getDb()
      if (!fresh) return
      const tx = fresh.transaction(META, 'readwrite')
      tx.objectStore(META).put(fp, HOST_ID)
      await done(tx)
    } catch {
      // Unreadable meta: start over rather than risk another Host's transcripts.
      await this.clear()
    }
  }

  /** Wipe everything, key included (Disconnect / pairing another Host). */
  async clear(): Promise<void> {
    this.epoch += 1
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
    this.pending.clear()
    this.idx.clear()
    const db = await this.getDb()
    this.db = null
    this.key = null
    this.idxLoaded = null
    try {
      db?.close()
      if (typeof indexedDB !== 'undefined') await req(indexedDB.deleteDatabase(DB_NAME))
    } catch {
      // A blocked / failed delete still leaves nothing in memory; the next open
      // finds whatever survived and the next clear tries again.
    }
  }
}

let shared: HistoryCache | null = null

/** The Controller's one cache instance. */
export function historyCache(): HistoryCache {
  if (!shared) shared = new HistoryCache()
  return shared
}
