/**
 * A run's transcript as a view shows it: a window read from the run's log,
 * continued by the run's live events once the two are spliced together.
 *
 * The backend stamps every transcript emit (`run:events` / `run:output`) with
 * a `seq` and answers `attach_run_log` with a sync point `{ seq, end }`: what
 * was stamped `seq` or lower is in the log before byte `end`, nothing stamped
 * higher is. So a viewer listens first, buffers what arrives, reads the log up
 * to `end`, and then applies only what was stamped after `seq` (`LiveGate`).
 *
 * Pure logic, no Vue / Tauri: the composable (`useRunTranscript`) owns the
 * listeners and the reads.
 */
import {
  applyStreamEvent,
  extractContextTokens,
  extractTurnTotalTokens,
  isCompactBoundary,
  pushLogLine,
  type StreamEntry,
} from './streamEvents'

/** One live transcript emit of a run, as received. */
export type LiveItem =
  | { seq: number; kind: 'events'; events: unknown[] }
  | { seq: number; kind: 'output'; line: string; isStderr: boolean; level?: string }

/** Stamp of an emit from a backend that sent none: newer than anything. */
const UNSTAMPED = Number.MAX_SAFE_INTEGER

/** A `run:events` payload (`{ seq, events }`, or a bare array from an older backend). */
export function liveEventsItem(payload: unknown): LiveItem | null {
  if (Array.isArray(payload)) return payload.length ? { seq: UNSTAMPED, kind: 'events', events: payload } : null
  const p = payload as { seq?: unknown; events?: unknown } | null
  if (!p || !Array.isArray(p.events) || !p.events.length) return null
  return { seq: typeof p.seq === 'number' ? p.seq : UNSTAMPED, kind: 'events', events: p.events }
}

/** A `run:output` payload. */
export function liveOutputItem(payload: {
  line: string
  is_stderr: boolean
  level?: string
  seq?: number
}): LiveItem {
  return {
    seq: typeof payload.seq === 'number' ? payload.seq : UNSTAMPED,
    kind: 'output',
    line: payload.line,
    isStderr: payload.is_stderr,
    ...(payload.level ? { level: payload.level } : {}),
  }
}

/**
 * - `idle`: not following (the run isn't live, or nothing was synced yet). An
 *   item arriving means the run went live: it is kept and the view catches up.
 * - `buffering`: a sync is under way; items wait for its point.
 * - `open`: spliced — items apply as they come.
 * - `detached`: the view shows an older part of the log (a jump); live items
 *   are dropped and the view catches up once it is back at the end.
 */
export type GateState = 'idle' | 'buffering' | 'open' | 'detached'

/** Decides which live items a view applies, and when. */
export class LiveGate {
  state: GateState = 'idle'
  private buffer: LiveItem[] = []
  // Content blocks started since the gate opened, per thread: a delta of a
  // block whose start came before is an orphan (the log has no deltas, so the
  // block's beginning is nowhere) and is dropped; the whole message follows.
  private blocks = new Set<string>()

  /**
   * An item arrived. Returns what to apply now, and `wake` when the view
   * should catch up with a run that just went live (state was `idle`).
   */
  push(item: LiveItem): { apply: LiveItem[]; wake: boolean } {
    switch (this.state) {
      case 'open': {
        const kept = this.dropOrphans(item)
        return { apply: kept ? [kept] : [], wake: false }
      }
      case 'buffering':
        this.buffer.push(item)
        return { apply: [], wake: false }
      case 'idle':
        this.buffer.push(item)
        return { apply: [], wake: true }
      case 'detached':
        return { apply: [], wake: false }
    }
  }

  /** A sync is starting: keep what arrives (and what arrived while idle). */
  hold(): void {
    this.state = 'buffering'
  }

  /** The sync point is in: the items to apply on top of the log, in order. */
  open(seq: number): LiveItem[] {
    const pending = this.buffer
    this.buffer = []
    this.blocks.clear()
    this.state = 'open'
    const out: LiveItem[] = []
    for (const item of pending) {
      if (item.seq <= seq) continue
      const kept = this.dropOrphans(item)
      if (kept) out.push(kept)
    }
    return out
  }

  /** Stop following: the run ended (`idle`) or the view left the end (`detached`). */
  close(state: 'idle' | 'detached'): void {
    this.state = state
    this.buffer = []
    this.blocks.clear()
  }

  /** Items kept while not open (tests / diagnostics). */
  get buffered(): number {
    return this.buffer.length
  }

  private dropOrphans(item: LiveItem): LiveItem | null {
    if (item.kind !== 'events') return item
    const events = item.events.filter((e) => this.keepEvent(e))
    if (!events.length) return null
    return events.length === item.events.length ? item : { ...item, events }
  }

  private keepEvent(e: unknown): boolean {
    const rec = e as { type?: unknown; event?: { type?: unknown; index?: unknown }; parent_tool_use_id?: unknown } | null
    if (rec?.type !== 'stream_event' || !rec.event) return true
    const thread = typeof rec.parent_tool_use_id === 'string' ? rec.parent_tool_use_id : ''
    const key = `${thread}:${String(rec.event.index)}`
    switch (rec.event.type) {
      case 'message_start':
        for (const k of [...this.blocks]) if (k.startsWith(`${thread}:`)) this.blocks.delete(k)
        return true
      case 'content_block_start':
        this.blocks.add(key)
        return true
      case 'content_block_delta':
        return this.blocks.has(key)
      case 'content_block_stop': {
        const seen = this.blocks.has(key)
        this.blocks.delete(key)
        return seen
      }
      default:
        return true
    }
  }
}

export type AttachOutcome<T> = { ok: true; value: T } | { ok: false; error: unknown } | null

/**
 * Call `attach` until it answers. An error is never "not live" — the backend
 * reports a busy drain as an error to retry — so it is retried with a bounded
 * backoff. Null when `cancelled()` (the view moved on); `{ ok: false }` once
 * the tries run out (the caller stays unattached and tries again later).
 */
export async function attachWithRetry<T>(
  attach: () => Promise<T>,
  opts: {
    cancelled: () => boolean
    delays?: number[]
    sleep?: (ms: number) => Promise<void>
  },
): Promise<AttachOutcome<T>> {
  const delays = opts.delays ?? [250, 500, 1000, 2000, 2000, 2000, 2000, 2000, 2000, 2000]
  const sleep = opts.sleep ?? ((ms: number) => new Promise<void>((r) => setTimeout(r, ms)))
  let error: unknown = null
  for (let i = 0; i <= delays.length; i++) {
    if (opts.cancelled()) return null
    try {
      const value = await attach()
      return opts.cancelled() ? null : { ok: true, value }
    } catch (e) {
      error = e
    }
    if (i === delays.length || opts.cancelled()) break
    await sleep(delays[i])
  }
  return opts.cancelled() ? null : { ok: false, error }
}

// ── Applying live items ──────────────────────────────────────────────────────

/** A single rate-limit window: percent used (0-100) and ISO reset time. */
export interface RateLimitWindow {
  utilization: number | null
  resetsAt: string | null
}
export interface RateLimitWindows {
  fiveHour?: RateLimitWindow
  sevenDay?: RateLimitWindow
}

/** What a transcript knows about its run beyond the entries. */
export interface TranscriptMeta {
  /** Estimated tokens occupying the context window after the latest turn. */
  contextTokens: number
  /** A per-message `assistant` usage set `contextTokens` (see `foldEventMeta`). */
  sawAssistantUsage: boolean
  /** Model id from the latest `system.init`. */
  model: string | null
  sessionId: string | null
  /** Slash commands advertised on the latest `system.init` (Claude). */
  slashCommands: string[]
  /** Real claude.ai subscription rate-limit windows, when reported (Claude). */
  rateLimit: RateLimitWindows | null
}

export function emptyMeta(): TranscriptMeta {
  return { contextTokens: 0, sawAssistantUsage: false, model: null, sessionId: null, slashCommands: [], rateLimit: null }
}

function toIso(v: unknown): string | null {
  if (typeof v === 'string') return v
  if (typeof v === 'number') return new Date(v > 1e12 ? v : v * 1000).toISOString()
  return null
}

/** Fold claude.ai rate-limit info from `system.init` or `rate_limit_event`. */
function foldRateLimit(meta: TranscriptMeta, p: Record<string, unknown>): void {
  if (p.type === 'system' && p.subtype === 'init' && p.rate_limits && typeof p.rate_limits === 'object') {
    const rl = p.rate_limits as Record<string, unknown>
    const win = (k: string): RateLimitWindow | undefined => {
      const w = rl[k] as Record<string, unknown> | null | undefined
      if (!w) return undefined
      return { utilization: typeof w.utilization === 'number' ? w.utilization : null, resetsAt: toIso(w.resets_at) }
    }
    meta.rateLimit = { fiveHour: win('five_hour'), sevenDay: win('seven_day') }
  } else if (p.type === 'rate_limit_event' && p.rate_limit_info && typeof p.rate_limit_info === 'object') {
    const info = p.rate_limit_info as Record<string, unknown>
    const win: RateLimitWindow = {
      utilization: typeof info.utilization === 'number' ? info.utilization : null,
      resetsAt: toIso(info.resetsAt),
    }
    const next: RateLimitWindows = { ...(meta.rateLimit ?? {}) }
    if (info.rateLimitType === 'five_hour') next.fiveHour = win
    else if (typeof info.rateLimitType === 'string' && info.rateLimitType.startsWith('seven_day')) next.sevenDay = win
    meta.rateLimit = next
  }
}

/**
 * Fold one stream event into `meta`. Context-window occupancy follows the
 * LATEST per-message `assistant` usage (the newest message carries the whole
 * history as cache reads), resets on compaction, and falls back to a turn's
 * cumulative `result` total only for engines that never report per message.
 */
export function foldEventMeta(meta: TranscriptMeta, payload: unknown): void {
  const p = payload as Record<string, unknown> | null
  if (!p || typeof p !== 'object') return
  if (p.type === 'system' && p.subtype === 'init') {
    if (typeof p.model === 'string') meta.model = p.model
    if (typeof p.session_id === 'string') meta.sessionId = p.session_id
    if (Array.isArray(p.slash_commands)) meta.slashCommands = (p.slash_commands as unknown[]).map(String)
  }
  foldRateLimit(meta, p)
  if (isCompactBoundary(payload)) {
    meta.contextTokens = 0
    meta.sawAssistantUsage = false
    return
  }
  const ctx = extractContextTokens(payload)
  if (ctx !== null) {
    meta.contextTokens = ctx
    meta.sawAssistantUsage = true
  } else if (!meta.sawAssistantUsage) {
    const total = extractTurnTotalTokens(payload)
    if (total !== null) meta.contextTokens = total
  }
}

/** Entries + tool index a live item is applied to. */
export interface EntryTarget {
  entries: StreamEntry[]
  toolIndex: Map<string, number>
}

/**
 * Apply one `run:output` line the way its log record reads back: one record
 * per line; a leveled diagnostic folds like `[log:<level>]`, an error or raw
 * stderr line is an error entry like `[stderr]`, and a plain stdout line
 * (logged raw, not stream-json) shows nothing.
 */
export function applyOutputLine(entries: StreamEntry[], line: string, isStderr: boolean, level?: string): void {
  const leveled = !!level && level !== 'error'
  if (!leveled && !isStderr) return
  for (const raw of line.replace(/[\r\n]+$/, '').split('\n')) {
    const text = raw.replace(/\r$/, '')
    if (leveled) pushLogLine(entries, level!, text)
    else entries.push({ kind: 'error', text: text.trim() })
  }
}

/** Apply a live item to a transcript; `now` stamps entries without a timestamp. */
export function applyLiveItem(target: EntryTarget, meta: TranscriptMeta, item: LiveItem, now: number): void {
  if (item.kind === 'output') {
    applyOutputLine(target.entries, item.line, item.isStderr, item.level)
    return
  }
  for (const e of item.events) {
    applyStreamEvent(target, e, now)
    foldEventMeta(meta, e)
  }
}

/** Run meta recovered from a window parsed out of the log. */
export function metaFromEntries(entries: readonly StreamEntry[], meta: TranscriptMeta): void {
  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i]
    if (e.kind !== 'system') continue
    if (!meta.sessionId && e.sessionId) meta.sessionId = e.sessionId
    if (!meta.slashCommands.length && e.slashCommands?.length) meta.slashCommands = e.slashCommands
    if (!meta.model && e.model) meta.model = e.model
  }
}

/**
 * Drop `entry` (a local echo) from `target`, keeping the tool index pointing
 * at the right entries. False when it isn't there any more.
 */
export function removeEntry(target: EntryTarget, entry: StreamEntry): boolean {
  const i = target.entries.lastIndexOf(entry)
  if (i < 0) return false
  target.entries.splice(i, 1)
  for (const [id, at] of target.toolIndex) if (at > i) target.toolIndex.set(id, at - 1)
  return true
}

/**
 * Put `older` (parsed from the log) in front of `target`, shifting the tool
 * index so entries already there keep resolving.
 */
export function prependEntries(target: EntryTarget, older: { entries: StreamEntry[]; toolIndex: Map<string, number> }): void {
  const n = older.entries.length
  if (!n) return
  target.entries.unshift(...older.entries)
  for (const [id, at] of target.toolIndex) target.toolIndex.set(id, at + n)
  for (const [id, at] of older.toolIndex) if (!target.toolIndex.has(id)) target.toolIndex.set(id, at)
}
