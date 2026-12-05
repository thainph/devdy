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

/** Join two adjacent windows of the same log (`upper` ends exactly where
 * `lower` starts) — a window opened mid-log that paged down to the one
 * holding the tail. `null` when they do not meet. */
export function joinWindows(upper: HistoryWindow, lower: HistoryWindow): HistoryWindow | null {
  if (upper.end !== lower.start || upper.logId !== lower.logId) return null
  return {
    lines: upper.lines.concat(lower.lines),
    segments: [...upper.segments, ...lower.segments],
    start: upper.start,
    end: lower.end,
    hasOlder: upper.hasOlder,
    logId: lower.logId,
    preamble: lower.preamble ?? upper.preamble,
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

/**
 * How long any cache call may take before the Controller stops waiting and
 * fetches from the Host instead. IndexedDB answers in milliseconds — unless
 * another tab of the Controller holds the database while a delete is pending,
 * which queues every open in every tab until that tab lets go.
 */
export const CACHE_TIMEOUT_MS = 1500

/** `work`, or `fallback` if it rejects or has not settled within `ms`. A value
 * that only arrives after the deadline goes to `onLate` (e.g. to close a
 * database connection nobody will use). */
export function withTimeout<T>(
  work: Promise<T>,
  ms: number,
  fallback: T,
  onLate?: (value: T) => void,
): Promise<T> {
  return new Promise((resolve) => {
    let settled = false
    const timer = setTimeout(() => {
      settled = true
      resolve(fallback)
    }, ms)
    work.then(
      (value) => {
        if (settled) return onLate?.(value)
        settled = true
        clearTimeout(timer)
        resolve(value)
      },
      () => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        resolve(fallback)
      },
    )
  })
}

/**
 * What a catch-up (`after`) cursor sent with `open_run` can land on once the
 * cache answers: the cached window it was computed from (`cache`), or nothing
 * (`refetch`) — the read failed, timed out, or another tab evicted or replaced
 * that window — so the run needs a fresh tail rather than only the lines after
 * a window it does not have.
 */
export function hydrateOutcome(
  cached: Pick<HistoryWindow, 'end' | 'logId'> | null,
  cursor: { after?: number; log_id?: string },
): 'cache' | 'refetch' {
  return cached && cached.end === cursor.after && cached.logId === cursor.log_id ? 'cache' : 'refetch'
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

/**
 * Open the database, or null within `ms`. Another tab never waits on this
 * one: the connection closes itself on `versionchange` (that tab is deleting
 * or upgrading) and `onVersionChange` drops it. An upgrade blocked by another
 * tab is not waited for, and a connection that only opens after we gave up is
 * closed so it cannot hold up a delete.
 */
function openDb(ms: number, onVersionChange: (db: IDBDatabase) => void): Promise<IDBDatabase | null> {
  return new Promise((resolve) => {
    let given = false
    const finish = (db: IDBDatabase | null): void => {
      if (given) {
        db?.close()
        return
      }
      given = true
      clearTimeout(timer)
      resolve(db)
    }
    const timer = setTimeout(() => finish(null), ms)
    let r: IDBOpenDBRequest
    try {
      r = indexedDB.open(DB_NAME, DB_VERSION)
    } catch {
      finish(null)
      return
    }
    r.onupgradeneeded = () => {
      const db = r.result
      if (!db.objectStoreNames.contains(META)) db.createObjectStore(META)
      if (!db.objectStoreNames.contains(INDEX)) db.createObjectStore(INDEX, { keyPath: 'runId' })
      if (!db.objectStoreNames.contains(RUNS)) db.createObjectStore(RUNS)
    }
    r.onsuccess = () => {
      const db = r.result
      db.onversionchange = () => {
        db.close()
        onVersionChange(db)
      }
      finish(db)
    }
    r.onerror = () => finish(null)
    r.onblocked = () => finish(null)
  })
}

/** Delete the database without waiting on other tabs: a blocked delete stays
 * queued in the browser and completes once they close (which they do on
 * `versionchange`). Resolves on success, failure, blocked or after `ms`. */
function deleteDb(ms: number): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ms)
    const finish = (): void => {
      clearTimeout(timer)
      resolve()
    }
    try {
      const r = indexedDB.deleteDatabase(DB_NAME)
      r.onsuccess = finish
      r.onerror = finish
      r.onblocked = finish
    } catch {
      finish()
    }
  })
}

/** The run id doubles as AES-GCM additional data, so a sealed window cannot be
 * swapped under another run's key. */
function aad(runId: string): Uint8Array {
  return new TextEncoder().encode(`devdy-history:${runId}`)
}

/**
 * The persistent cache. Every method resolves (never rejects) and within
 * {@link CACHE_TIMEOUT_MS}: a failure or a cache that does not answer reads as
 * "not cached", so it can never hold up opening or rendering a session.
 * Nothing is read or written until {@link bindHost} has tied the cache to the
 * Host. Writes are coalesced per run.
 */
export class HistoryCache {
  limits: CacheLimits
  private readonly timeoutMs: number
  private db: Promise<IDBDatabase | null> | null = null
  /** The open connection, once `db` resolved to one. */
  private conn: IDBDatabase | null = null
  private key: Promise<CryptoKey | null> | null = null
  private idx = new Map<string, CacheIndexEntry>()
  private idxLoaded: Promise<void> | null = null
  private pending = new Map<string, HistoryWindow>()
  private timer: ReturnType<typeof setTimeout> | null = null
  /** Bumped by `clear()` so writes queued before it are dropped. */
  private epoch = 0
  /** The Host the stored transcripts are known to belong to (null: unbound). */
  private bound: string | null = null

  constructor(limits: CacheLimits = DEFAULT_LIMITS, opts: { timeoutMs?: number } = {}) {
    this.limits = limits
    this.timeoutMs = opts.timeoutMs ?? CACHE_TIMEOUT_MS
  }

  private getDb(): Promise<IDBDatabase | null> {
    if (!this.db) {
      if (typeof indexedDB === 'undefined' || typeof crypto === 'undefined' || !crypto.subtle) {
        this.db = Promise.resolve(null)
        return this.db
      }
      const opening: Promise<IDBDatabase | null> = openDb(this.timeoutMs, (db) => this.dropConnection(db)).then((db) => {
        // Not available now (another tab's delete is pending): try again next time.
        if (!db && this.db === opening) this.db = null
        if (db && this.db === opening) this.conn = db
        else db?.close()
        return db
      })
      this.db = opening
    }
    return this.db
  }

  /** Another tab is deleting / upgrading the database: this connection is
   * closed, and what was read through it (index, key) no longer holds. */
  private dropConnection(db: IDBDatabase): void {
    if (this.conn !== db) return
    this.conn = null
    this.db = null
    this.key = null
    this.idx.clear()
    this.idxLoaded = null
  }

  private getKey(): Promise<CryptoKey | null> {
    if (!this.key) {
      const making: Promise<CryptoKey | null> = (async () => {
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
      })().then((key) => {
        if (!key && this.key === making) this.key = null
        return key
      })
      this.key = making
    }
    return this.key
  }

  /** Load the index once. Callers that need it synchronously use `peek`, which
   * reads as "not cached" until this resolves. */
  ready(): Promise<void> {
    if (!this.idxLoaded) {
      // Dropped connection / clear() meanwhile: this read no longer counts.
      const epoch = this.epoch
      const conn = this.conn
      const loading = (async () => {
        const db = await this.getDb()
        if (!db) return
        try {
          const all = (await req(db.transaction(INDEX).objectStore(INDEX).getAll())) as CacheIndexEntry[]
          if (epoch !== this.epoch || (conn && conn !== this.conn)) return
          for (const e of all) if (e && typeof e.runId === 'string') this.idx.set(e.runId, e)
        } catch {
          // no index → nothing cached
        }
      })()
      this.idxLoaded = loading
      return withTimeout(loading, this.timeoutMs, undefined)
    }
    return withTimeout(this.idxLoaded, this.timeoutMs, undefined)
  }

  /** The cached cursors for `runId`, if the index is loaded and has it. */
  peek(runId: string): CacheIndexEntry | null {
    if (this.bound === null) return null
    const pending = this.pending.get(runId)
    if (pending) {
      return { runId, bytes: 0, usedAt: Date.now(), start: pending.start, end: pending.end, logId: pending.logId }
    }
    return this.idx.get(runId) ?? null
  }

  /** Read and decrypt a cached window (null: not cached, unreadable, or the
   * cache did not answer in time). A blob that fails to open is dropped. */
  load(runId: string): Promise<HistoryWindow | null> {
    if (this.bound === null) return Promise.resolve(null)
    const pending = this.pending.get(runId)
    if (pending) return Promise.resolve(pending)
    return withTimeout(this.read(runId), this.timeoutMs, null)
  }

  private async read(runId: string): Promise<HistoryWindow | null> {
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
    if (!win.lines.length || this.bound === null) return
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
      await withTimeout(this.write(runId, win, epoch), this.timeoutMs, undefined)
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

  private touch(runId: string): Promise<void> {
    return withTimeout(
      (async () => {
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
      })(),
      this.timeoutMs,
      undefined,
    )
  }

  /** Forget one run. */
  remove(runId: string): Promise<void> {
    this.idx.delete(runId)
    this.pending.delete(runId)
    return withTimeout(
      (async () => {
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
      })(),
      this.timeoutMs,
      undefined,
    )
  }

  /** Tie the cache to the Host it is filled from: transcripts recorded for
   * another Host (paired before, never Disconnected) are wiped first. Resolves
   * within the timeout either way; until the binding is confirmed the cache
   * stays off (nothing read or written), so a slow wipe can never show
   * another Host's transcripts. */
  bindHost(fp: string): Promise<void> {
    return withTimeout(this.bind(fp), this.timeoutMs, undefined)
  }

  private async bind(fp: string): Promise<void> {
    const db = await this.getDb()
    if (!db) return
    try {
      const stored = await req(db.transaction(META).objectStore(META).get(HOST_ID))
      if (stored === fp) {
        this.bound = fp
        return
      }
      if (cacheHostMismatch(stored, fp)) await this.clear()
      const fresh = await this.getDb()
      if (!fresh) return
      const tx = fresh.transaction(META, 'readwrite')
      tx.objectStore(META).put(fp, HOST_ID)
      await done(tx)
      this.bound = fp
    } catch {
      // Unreadable meta: start over rather than risk another Host's transcripts.
      await this.clear()
    }
  }

  /** Wipe everything, key included (Disconnect / pairing another Host). Never
   * waits on other tabs: they close their connections when asked. */
  async clear(): Promise<void> {
    this.epoch += 1
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
    this.pending.clear()
    this.idx.clear()
    this.bound = null
    const db = this.conn
    this.conn = null
    this.db = null
    this.key = null
    this.idxLoaded = null
    db?.close()
    if (typeof indexedDB !== 'undefined') await deleteDb(this.timeoutMs)
  }
}

let shared: HistoryCache | null = null

/** The Controller's one cache instance. */
export function historyCache(): HistoryCache {
  if (!shared) shared = new HistoryCache()
  return shared
}
