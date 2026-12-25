/**
 * The transcript of a run on screen: ONE model for a finished run and a live
 * one. It holds a window of the run's log (paged older / newer, or re-read at
 * a jumped-to prompt) and, while the run is live and the window reaches the
 * end, the run's live events spliced on top of it through the attach
 * handshake (see `transcriptAttach.ts`).
 *
 * No Tauri, no stores: the backend calls and the event subscription come in
 * as `TranscriptDeps` (the composable `useRunTranscript` wires the real ones;
 * tests pass fakes), so every state transition here can be tested.
 */
import { reactive, ref, shallowReactive, shallowRef, type ShallowRef } from 'vue'
import {
  applyLogLines,
  modelFromPreamble,
  newLogCursor,
  parseStreamLogWindow,
  settlePartials,
  type ImageAttachment,
  type LogReadCursor,
  type StreamEntry,
  type StreamState,
} from './streamEvents'
import {
  LiveGate,
  applyLiveItem,
  attachWithRetry,
  emptyMeta,
  foldEventMeta,
  liveEventsItem,
  liveOutputItem,
  metaFromEntries,
  prependEntries,
  removeEntry,
  type LiveItem,
  type TranscriptMeta,
} from './transcriptAttach'
import type { RunAttach, RunLogPage, RunLogRevision } from '../stores/runs'

/** Records read when a run opens (and on "latest"). */
export const TRANSCRIPT_PAGE_INITIAL = 80
/** Records per "show earlier / later" page. */
export const TRANSCRIPT_PAGE_STEP = 120
/** Forward pages a catch-up reads before it re-reads the tail instead. */
const CATCH_UP_PAGES = 8
/** How long a transcript no view holds is kept for one that comes back. */
export const RELEASE_GRACE_MS = 3000

/** The backend reads a transcript makes. */
export interface TranscriptApi {
  attachRunLog(runId: string, limit?: number): Promise<RunAttach>
  getRunLogPage(runId: string, before?: number, limit?: number): Promise<RunLogPage>
  getRunLogForward(runId: string, after: number, limit?: number, until?: number): Promise<RunLogPage>
  getRunLog(runId: string): Promise<string>
  getRunLogRevision(runId: string): Promise<RunLogRevision>
}

export interface OutputPayload {
  line: string
  is_stderr: boolean
  level?: string
  seq?: number
}

/** Handlers for a run's transcript events (`run:events` / `run:output` / `run:done`). */
export interface TranscriptListener {
  events(payload: unknown): void
  output(payload: OutputPayload): void
  done(payload: { log_end?: number | null }): void
}

export interface TranscriptDeps {
  api: TranscriptApi
  /** Subscribe to the run's transcript events; resolves to an unsubscribe. */
  listen(runId: string, on: TranscriptListener): Promise<() => void>
  /** Don't read this run's log from disk (a never-started run: its row may
   *  point at the issue / PR input, which isn't a log). */
  skipDisk?(runId: string): boolean
  /** The run advertised its slash commands. */
  onSlashCommands?(runId: string, cmds: string[]): void
  /** Run `fn` at the next frame (live items are applied once per frame). */
  schedule?(fn: () => void): void
  /** Attach retry delays (ms) and the sleep between them. */
  retry?: { open?: number[]; catchUp?: number[]; sleep?: (ms: number) => Promise<void> }
}

/** Default frame scheduler: one rAF, with a timer for a hidden window (no frames). */
function scheduleFrame(fn: () => void): void {
  let done = false
  const run = () => {
    if (done) return
    done = true
    fn()
  }
  if (typeof document !== 'undefined' && document.hidden) {
    setTimeout(run, 48)
    return
  }
  if (typeof requestAnimationFrame === 'function') requestAnimationFrame(run)
  setTimeout(run, 250)
}

/** The same file as before: same path, and the same identity when both are known. */
function sameFile(a: RunLogRevision, b: RunLogRevision): boolean {
  if (a.path !== b.path) return false
  return a.file_id == null || b.file_id == null || a.file_id === b.file_id
}

function sameRevision(a: RunLogRevision, b: RunLogRevision): boolean {
  return (
    sameFile(a, b) &&
    a.source === b.source &&
    a.size === b.size &&
    a.mtime_ns === b.mtime_ns &&
    a.transcript_size === b.transcript_size &&
    a.transcript_mtime_ns === b.transcript_mtime_ns
  )
}

const emptyState = (): StreamState => ({ entries: [], toolIndex: new Map(), contextTokens: 0, model: null })

type ForwardResult = 'end' | 'more' | 'rewritten' | 'stale'

export class RunTranscript {
  readonly runId: string
  /** Shallow-reactive: replace an entry, never mutate one. */
  readonly entries: ShallowRef<StreamEntry[]> = shallowRef(shallowReactive([]))
  /** The window holds stream-json entries (else `legacyText`, a pre-stream log). */
  readonly hasStream = ref(false)
  readonly legacyText = ref('')
  /** Reading the log for a fresh window (a spinner, not the transcript). */
  readonly loading = ref(false)
  readonly loadingMore = ref(false)
  readonly hasOlder = ref(false)
  /** Newer records are on disk below the window (after a jump, or a change
   *  made outside Devdy). */
  readonly hasNewer = ref(false)
  /** Session-prompt index of the window's first turn while it sits mid-log. */
  readonly firstLoadedSeq = ref(0)
  /** Spliced with the run's live events. */
  readonly live = ref(false)
  readonly meta = reactive<TranscriptMeta>(emptyMeta())
  /** Tool calls that came in live, in order (the whole-run scans predate them). */
  readonly liveToolIds = shallowRef<string[]>([])
  /** Bumped when a turn of the run ends (`run:done`). */
  readonly turnsEnded = ref(0)
  readonly error = ref<string | null>(null)
  /** Resolves once the first window is on screen. */
  readonly ready: Promise<void>

  private resolveReady!: () => void
  private readonly deps: TranscriptDeps
  private state: StreamState = { entries: this.entries.value, toolIndex: new Map(), contextTokens: 0, model: null }
  private logCursor: LogReadCursor = newLogCursor()
  /** Byte offset where the window's top record starts (null: unknown). Lets the
   *  viewer place the window in the whole-session prompt scan by offset. */
  readonly windowTop = ref<number | null>(null)
  private get cursor(): number | null {
    return this.windowTop.value
  }
  private set cursor(v: number | null) {
    this.windowTop.value = v
  }
  /** Byte offset just past what the window covers, while not following live
   *  (null: unknown, the next catch-up re-reads the tail). */
  private bottom: number | null = null
  private revision: RunLogRevision | null = null
  private preambleModel: string | null = null
  private readonly gate = new LiveGate()
  private unlisten: (() => void) | null = null
  private listening: Promise<void> | null = null
  // Bumped whenever the window is replaced or the transcript let go: async
  // reads started before must not land.
  private gen = 0
  private disposed = false
  private catchingUp = false
  // Reads that append to the window (catch-up, read-on, newer) run one at a
  // time: two would append the same records.
  private chain: Promise<unknown> = Promise.resolve()
  /** `run:done` arrived while a sync was under way: its log end. Only ever
   *  set while the gate is buffering; cleared whenever buffering is left. */
  private ended: { logEnd: number | null } | null = null
  private echo: StreamEntry | null = null
  private frame: LiveItem[] = []
  private frameQueued = false

  constructor(runId: string, deps: TranscriptDeps) {
    this.runId = runId
    this.deps = deps
    this.ready = new Promise((r) => (this.resolveReady = r))
  }

  /** Where the live gate stands (tests / diagnostics). */
  get gateState() {
    return this.gate.state
  }

  // ── Lifecycle ───────────────────────────────────────────────────────────

  start(): void {
    this.listening = this.deps
      .listen(this.runId, {
        events: (p) => {
          const item = liveEventsItem(p)
          if (item) this.onItem(item)
        },
        output: (p) => this.onItem(liveOutputItem(p)),
        done: (p) => this.onDone(p.log_end ?? null),
      })
      .then((off) => {
        if (this.disposed) off()
        else this.unlisten = off
      })
    void this.openLatest({ why: 'start' }).finally(() => this.resolveReady())
  }

  dispose(): void {
    this.disposed = true
    this.gen++
    this.gate.close('idle')
    this.ended = null
    this.frame = []
    this.unlisten?.()
    this.unlisten = null
  }

  /** A line was written to the run's log while it wasn't live. */
  logAppended(): void {
    void this.readOnFromDisk()
  }

  private exclusive<T>(fn: () => Promise<T>): Promise<T> {
    const p = this.chain.then(fn, fn)
    this.chain = p.catch(() => {})
    return p
  }

  // ── Live items ──────────────────────────────────────────────────────────

  private onItem(item: LiveItem): void {
    if (this.disposed) return
    const { apply, wake } = this.gate.push(item)
    if (apply.length) this.queue(apply)
    if (wake) {
      if (this.hasNewer.value) this.detach()
      else void this.catchUp()
    }
  }

  // Items arrive in bursts (a tool storm, a released permission): apply them
  // once per frame.
  private queue(items: LiveItem[]): void {
    this.frame.push(...items)
    if (this.frameQueued) return
    this.frameQueued = true
    ;(this.deps.schedule ?? scheduleFrame)(() => {
      if (this.frameQueued) this.flushFrame()
    })
  }

  private flushFrame(): void {
    this.frameQueued = false
    const items = this.frame
    this.frame = []
    if (!items.length || this.disposed) return
    this.applyItems(items)
  }

  private applyItems(items: LiveItem[]): void {
    const before = this.state.entries.length
    const slash = this.meta.slashCommands
    const now = Date.now()
    for (const item of items) {
      try {
        applyLiveItem(this.state, this.meta, item, now)
      } catch (e) {
        console.error('[transcript] could not apply a live item', e) // one bad event must not stall the rest
      }
    }
    this.hasStream.value = true
    this.noteAppended(before)
    if (this.meta.slashCommands !== slash && this.meta.slashCommands.length) {
      this.deps.onSlashCommands?.(this.runId, this.meta.slashCommands)
    }
  }

  /** After entries were appended from `before` on: track live tools, retire the echo. */
  private noteAppended(before: number): void {
    const entries = this.state.entries
    const tools: string[] = []
    let user = false
    for (let i = before; i < entries.length; i++) {
      const e = entries[i]
      if (e.kind === 'tool') tools.push(e.id)
      else if (e.kind === 'user' && e !== this.echo) user = true
    }
    if (tools.length) this.liveToolIds.value = [...this.liveToolIds.value, ...tools]
    // The message the echo stood for is in: the echo goes (one source).
    if (user) this.dropEcho()
  }

  private onDone(logEnd: number | null): void {
    if (this.disposed) return
    this.flushFrame()
    settlePartials(this.state.entries)
    this.turnsEnded.value++
    switch (this.gate.state) {
      case 'buffering':
        // A sync is under way: it settles this when it is done.
        this.ended = { logEnd }
        return
      case 'open':
        // Followed live to the end: everything up to `logEnd` is applied.
        this.gate.close('idle')
        this.live.value = false
        void this.settleBottom(logEnd)
        return
      case 'idle':
        // Not following (a catch-up gave up, or it never went live here):
        // what the turn wrote is on disk.
        if (!this.hasNewer.value) void this.readOnFromDisk(logEnd)
        return
      case 'detached':
        return
    }
  }

  /** The window ends where the turn's log ends; unknown → the file's size then. */
  private async settleBottom(logEnd: number | null): Promise<void> {
    if (logEnd !== null) {
      this.bottom = logEnd
      return
    }
    // The turn's last write failed: take the file as it is, rather than
    // re-reading the tail (and jumping) at the next catch-up.
    const gen = this.gen
    try {
      const rev = await this.deps.api.getRunLogRevision(this.runId)
      if (gen !== this.gen || this.disposed || this.gate.state !== 'idle') return
      if (this.revision && !sameFile(this.revision, rev)) {
        this.note('settle: file changed, bottom=null')
        this.bottom = null
      } else this.bottom = rev.size
    } catch {
      /* unknown: the next catch-up re-reads the tail */
    }
  }

  // ── Gate transitions ────────────────────────────────────────────────────

  /** A sync starts: buffer what arrives. A finish noted by an earlier sync
   *  that never went live is not this one's. */
  private holdGate(): void {
    this.ended = null
    this.gate.hold()
  }

  /** A sync ended without going live. A turn that finished during it: read
   *  on to where its log ends. */
  private settleIdle(): void {
    const ended = this.ended
    this.ended = null
    this.gate.close('idle')
    this.live.value = false
    if (ended) void this.readOnFromDisk(ended.logEnd)
  }

  /** The window left the end of the log: live events no longer continue it. */
  private detach(): void {
    this.ended = null
    this.gate.close('detached')
    this.live.value = false
  }

  /** The sync point is in and the window reaches it: follow the run. */
  private goLive(seq: number, end: number): void {
    const ended = this.ended
    this.ended = null
    const items = this.gate.open(seq)
    this.live.value = true
    if (items.length) this.applyItems(items)
    // The turn ended during the sync (its end is past the sync point, so
    // what was buffered covered it): not following any more.
    if (ended && (ended.logEnd === null || ended.logEnd >= end)) {
      this.gate.close('idle')
      this.live.value = false
      void this.settleBottom(ended.logEnd)
    }
  }

  // ── Windows ─────────────────────────────────────────────────────────────

  /**
   * Diagnostics (temporary, see `useScrollJumpDiag`): the last window
   * replacements and why — each one re-mounts the whole transcript.
   */
  readonly replaces: { at: number; why: string }[] = []

  private note(why: string): void {
    this.replaces.push({ at: Date.now(), why })
    if (this.replaces.length > 6) this.replaces.shift()
  }

  private replaceWindow(
    why: string,
    parsed: StreamState,
    cursor: LogReadCursor,
    at: { top: number | null; hasOlder: boolean; bottom: number | null; revision: RunLogRevision | null },
  ): void {
    this.note(`replace ${why} gate=${this.gate.state} n=${this.state.entries.length}->${parsed.entries.length}`)
    // Items waiting for a frame belong to the window being replaced; the new
    // one covers them (they arrived before its read).
    this.frame = []
    const entries = shallowReactive(parsed.entries)
    this.state = { entries, toolIndex: parsed.toolIndex, contextTokens: parsed.contextTokens, model: parsed.model }
    this.entries.value = entries
    this.logCursor = cursor
    this.cursor = at.top
    this.hasOlder.value = at.hasOlder
    this.bottom = at.bottom
    this.revision = at.revision
    this.hasNewer.value = false
    this.firstLoadedSeq.value = 0
    this.echo = null
    this.liveToolIds.value = []
    if (parsed.entries.length) this.hasStream.value = true
    // Run meta: as of the window, then live events fold in.
    Object.assign(this.meta, emptyMeta(), {
      contextTokens: parsed.contextTokens,
      model: parsed.model,
      sawAssistantUsage: cursor.sawAssistantUsage,
    })
    metaFromEntries(parsed.entries, this.meta)
  }

  private replaceWithAttachPage(why: string, a: Extract<RunAttach, { live: true }>): void {
    const seed = modelFromPreamble(a.page.preamble)
    const cursor = newLogCursor()
    const parsed = parseStreamLogWindow(a.page.records, { seedModel: seed, cursor })
    this.preambleModel = seed
    this.legacyText.value = ''
    this.replaceWindow(why, parsed, cursor, { top: a.page.cursor, hasOlder: a.page.has_more, bottom: a.end, revision: a.page.revision })
    this.hasStream.value = true
  }

  /**
   * Show the newest part of the run: synced with its live events when it is
   * live, else its log's tail. The first window, and "latest" after a jump.
   */
  async openLatest(opts: { quiet?: boolean; why?: string } = {}): Promise<void> {
    const why = `openLatest(${opts.why ?? 'view'})`
    await this.listening
    if (this.disposed) return
    const gen = ++this.gen
    const stale = () => this.disposed || gen !== this.gen
    this.holdGate()
    this.live.value = false
    if (!opts.quiet) this.loading.value = true
    try {
      // A few quick tries only: the log on disk is shown meanwhile, and a live
      // run is caught up with afterwards (with the full retries).
      const r = await attachWithRetry(() => this.deps.api.attachRunLog(this.runId, TRANSCRIPT_PAGE_INITIAL), {
        cancelled: stale,
        delays: this.deps.retry?.open ?? [250, 500],
        sleep: this.deps.retry?.sleep,
      })
      if (r === null) return
      if (r.ok && r.value.live) {
        this.replaceWithAttachPage(why, r.value)
        this.goLive(r.value.seq, r.value.end)
        return
      }
      // Couldn't tell (a busy drain answers with an error): live, most likely.
      const unsure = !r.ok
      if (!r.ok) this.error.value = String(r.error)
      await this.readTail(stale, why)
      if (stale()) return
      // The run went live while the log was read, or may be live: catch up.
      if (unsure || this.gate.buffered > 0) void this.catchUp()
      else this.settleIdle()
    } catch (e) {
      if (!stale()) {
        this.error.value = String(e)
        this.settleIdle()
      }
    } finally {
      if (!stale() || this.disposed) this.loading.value = false
    }
  }

  /** The log's tail, for a run that isn't live. */
  private async readTail(stale: () => boolean, why: string): Promise<void> {
    if (this.deps.skipDisk?.(this.runId)) {
      this.legacyText.value = ''
      this.hasStream.value = false
      this.replaceWindow(`${why}/skipDisk`, emptyState(), newLogCursor(), { top: 0, hasOlder: false, bottom: 0, revision: null })
      return
    }
    const page = await this.deps.api.getRunLogPage(this.runId, undefined, TRANSCRIPT_PAGE_INITIAL)
    if (stale()) return
    const seed = modelFromPreamble(page.preamble)
    const cursor = newLogCursor()
    const parsed = parseStreamLogWindow(page.records, { seedModel: seed, cursor })
    this.preambleModel = seed
    if (parsed.entries.length || !page.records.length) {
      this.legacyText.value = ''
      this.hasStream.value = parsed.entries.length > 0
      this.replaceWindow(`${why}/tail`, parsed, cursor, {
        top: page.cursor, hasOlder: page.has_more, bottom: page.revision.size, revision: page.revision,
      })
      return
    }
    // Records, but none in the stream format: a legacy / plain-Markdown log —
    // the only case that still needs the whole file.
    const content = await this.deps.api.getRunLog(this.runId)
    if (stale()) return
    this.replaceWindow(`${why}/legacy`, emptyState(), newLogCursor(), { top: 0, hasOlder: false, bottom: null, revision: page.revision })
    this.hasStream.value = false
    this.legacyText.value = content
  }

  /**
   * The window reaches the end of what was read and the run is (or may be)
   * live: read on to the run's sync point and follow its events from there.
   */
  private async catchUp(): Promise<void> {
    if (this.catchingUp || this.disposed) return
    this.catchingUp = true
    // Hold right away: what arrives while an earlier read finishes is kept.
    this.holdGate()
    try {
      await this.exclusive(() => this.catchUpNow())
    } finally {
      this.catchingUp = false
    }
  }

  private async catchUpNow(): Promise<void> {
    const gen = this.gen
    const stale = () => this.disposed || gen !== this.gen
    if (stale() || this.gate.state !== 'buffering') return
    try {
      const r = await attachWithRetry(() => this.deps.api.attachRunLog(this.runId, TRANSCRIPT_PAGE_INITIAL), {
        cancelled: stale,
        delays: this.deps.retry?.catchUp,
        sleep: this.deps.retry?.sleep,
      })
      if (r === null) return
      if (!r.ok) {
        // Can't tell yet: not following; the next event tries again.
        this.error.value = String(r.error)
        this.settleIdle()
        return
      }
      const a = r.value
      if (!a.live) {
        // It ended meanwhile: what it wrote is all on disk.
        this.settleIdle()
        await this.readOn()
        return
      }
      const sameLog = !this.revision || sameFile(this.revision, a.page.revision)
      let reached = false
      if (this.bottom !== null && sameLog && a.end >= this.bottom && !this.legacyText.value) {
        const res = await this.readForward(this.bottom, a.end, CATCH_UP_PAGES, stale)
        if (res === 'stale') return
        reached = res === 'end'
      }
      if (!reached) {
        // Too far behind, no known offset, or the log was replaced (a fresh
        // start elsewhere): the tail at the sync point. Reads of the window it
        // replaces must not land on it.
        this.gen++
        this.replaceWithAttachPage(
          `catchUp(bottom=${this.bottom} end=${a.end} sameLog=${sameLog} legacy=${!!this.legacyText.value})`,
          a,
        )
      }
      this.legacyText.value = ''
      this.hasStream.value = true
      this.goLive(a.seq, a.end)
    } catch (e) {
      if (!stale()) {
        this.error.value = String(e)
        this.settleIdle()
      }
    }
  }

  /**
   * Append the log's records from `from` (up to `until`, else the end) to the
   * window, at most `maxPages` reads.
   */
  private async readForward(from: number, until: number | undefined, maxPages: number, stale: () => boolean): Promise<ForwardResult> {
    let at = from
    for (let i = 0; i < maxPages; i++) {
      const page = await this.deps.api.getRunLogForward(this.runId, at, TRANSCRIPT_PAGE_STEP, until)
      if (stale()) return 'stale'
      if (this.revision && !sameFile(this.revision, page.revision)) return 'rewritten'
      this.appendRecords(page.records)
      at = page.cursor
      this.bottom = at
      this.revision = page.revision
      if (!page.has_more) return 'end'
      if (!page.records.length) return 'more'
    }
    return 'more'
  }

  private appendRecords(records: string[]): void {
    if (!records.length) return
    const before = this.state.entries.length
    applyLogLines(this.state, records, this.logCursor, (rec) => foldEventMeta(this.meta, rec))
    if (this.state.entries.length > before) this.hasStream.value = true
    this.noteAppended(before)
  }

  /** Not following and at the end: pick up what was written to the log since
   *  (`hint`: where the window ends, when it isn't known). */
  readOnFromDisk(hint?: number | null): Promise<void> {
    return this.exclusive(() => this.readOn(hint))
  }

  private async readOn(hint?: number | null): Promise<void> {
    if (this.disposed || this.gate.state !== 'idle' || this.hasNewer.value || this.legacyText.value) return
    if (this.bottom === null) {
      if (hint == null) return
      this.bottom = hint
    }
    const gen = this.gen
    const res = await this.readForward(this.bottom, undefined, CATCH_UP_PAGES, () => this.disposed || gen !== this.gen)
    if (res === 'rewritten') void this.openLatest({ quiet: true, why: 'readOn:rewritten' })
  }

  /** "Show earlier": the window just older than the loaded one. */
  async loadOlder(): Promise<void> {
    if (!this.hasOlder.value || this.loadingMore.value || this.cursor === null) return
    const gen = this.gen
    this.loadingMore.value = true
    try {
      const page = await this.deps.api.getRunLogPage(this.runId, this.cursor, TRANSCRIPT_PAGE_STEP)
      if (this.disposed || gen !== this.gen) return
      if (this.revision && !sameFile(this.revision, page.revision)) {
        void this.openLatest({ quiet: true, why: 'loadOlder:rewritten' })
        return
      }
      const parsed = parseStreamLogWindow(page.records, { seedModel: this.preambleModel })
      this.cursor = page.cursor
      this.hasOlder.value = page.has_more
      if (parsed.entries.length) {
        prependEntries(this.state, parsed)
        // Older turns now sit before the window's first.
        const added = parsed.entries.reduce((n, e) => n + (e.kind === 'user' ? 1 : 0), 0)
        this.firstLoadedSeq.value = Math.max(0, this.firstLoadedSeq.value - added)
      }
    } catch {
      /* leave what's already loaded on screen */
    } finally {
      this.loadingMore.value = false
    }
  }

  /** "Show later": the records below a window that sits mid-log. */
  async loadNewer(): Promise<void> {
    if (!this.hasNewer.value || this.loadingMore.value) return
    if (this.bottom === null) {
      await this.openLatest({ quiet: true, why: 'loadNewer:noBottom' })
      return
    }
    this.loadingMore.value = true
    let reread = false
    try {
      await this.exclusive(async () => {
        const gen = this.gen
        if (this.bottom === null) return
        const res = await this.readForward(this.bottom, undefined, 1, () => this.disposed || gen !== this.gen)
        if (res === 'rewritten') reread = true
        else if (res === 'end') {
          this.hasNewer.value = false
          // Back at the end: follow the run again if it is live.
          this.gate.close('idle')
        }
      })
      if (reread) await this.openLatest({ quiet: true, why: 'loadNewer:rewritten' })
      else if (!this.hasNewer.value && this.gate.state === 'idle') void this.catchUp()
    } catch {
      /* leave what's already loaded on screen */
    } finally {
      this.loadingMore.value = false
    }
  }

  /** Replace the window with one starting at a prompt's byte offset (`seq`:
   *  that prompt's index in the session). */
  async jumpTo(offset: number, seq = 0): Promise<void> {
    const gen = ++this.gen
    this.loadingMore.value = true
    try {
      const page = await this.deps.api.getRunLogForward(this.runId, offset, TRANSCRIPT_PAGE_STEP)
      if (this.disposed || gen !== this.gen) return
      const cursor = newLogCursor()
      const parsed = parseStreamLogWindow(page.records, { seedModel: this.preambleModel, cursor })
      // Off the end: live events no longer continue this window.
      this.detach()
      this.replaceWindow('jumpTo', parsed, cursor, { top: offset, hasOlder: offset > 0, bottom: page.cursor, revision: page.revision })
      this.firstLoadedSeq.value = seq
      this.hasNewer.value = page.has_more
      if (!page.has_more) {
        this.gate.close('idle')
        void this.catchUp()
      }
    } catch {
      /* leave what's already loaded on screen */
    } finally {
      if (!this.disposed) this.loadingMore.value = false
    }
  }

  /**
   * The log may have changed outside Devdy (the CLI / IDE continued the
   * session). Never moves what's on screen: newer records are offered below.
   */
  async refreshFromDisk(): Promise<void> {
    if (this.gate.state !== 'idle' || this.loading.value) return
    const prev = this.revision
    if (!prev) {
      if (!this.hasStream.value) await this.openLatest({ quiet: true, why: 'refresh:noRevision' })
      return
    }
    try {
      const rev = await this.deps.api.getRunLogRevision(this.runId)
      if (this.disposed || this.gate.state !== 'idle') return
      if (sameRevision(rev, prev)) return
      if (!this.hasStream.value) {
        await this.openLatest({ quiet: true, why: 'refresh:noStream' })
        return
      }
      const appended = rev.source === prev.source && sameFile(rev, prev) && rev.size >= prev.size
      // Nothing past the window's end: what changed is the output this window
      // already holds (a turn it followed live just ended — the CLI's own
      // transcript changing fires this too). Offering "newer" here made the
      // view re-read and re-mount the whole window under the reader.
      if (appended && this.bottom !== null && rev.size <= this.bottom) {
        this.revision = rev
        return
      }
      this.note(
        `refresh: appended=${appended} bottom=${this.bottom} ` +
          `src ${prev.source}->${rev.source} size ${prev.size}->${rev.size} ` +
          `id ${prev.file_id}->${rev.file_id} samePath=${prev.path === rev.path}`,
      )
      // A rewritten file has no valid forward offset: only a full reload.
      if (!appended) this.bottom = null
      this.hasNewer.value = true
    } catch {
      /* keep what's on screen */
    }
  }

  /** The tool calls that came in live, as they are now (results included). */
  liveTools(): StreamEntry[] {
    const ids = this.liveToolIds.value
    if (!ids.length) return []
    const out: StreamEntry[] = []
    const entries = this.entries.value
    for (const id of ids) {
      const i = this.state.toolIndex.get(id)
      const e = i === undefined ? undefined : entries[i]
      if (e?.kind === 'tool' && e.id === id) out.push(e)
    }
    return out
  }

  /**
   * Show the user's message at once, until the run's own record of it comes
   * in (live, or read from the log) — then that one shows instead.
   */
  echoUser(text: string, images?: ImageAttachment[]): void {
    this.dropEcho()
    const entry: StreamEntry = { kind: 'user', text, ...(images?.length ? { images } : {}), ts: Date.now() }
    this.state.entries.push(entry)
    this.echo = entry
    this.hasStream.value = true
  }

  /** Take the echo back (its send failed: the message was never sent). */
  dropEcho(): void {
    if (this.echo) removeEntry(this.state, this.echo)
    this.echo = null
  }

  /** A fresh start rewrites the run's log: drop the window and begin at 0. */
  restart(): void {
    this.gen++
    this.loading.value = false
    this.ended = null
    this.gate.close('idle')
    this.live.value = false
    this.legacyText.value = ''
    this.hasStream.value = false
    this.replaceWindow('restart', emptyState(), newLogCursor(), { top: 0, hasOlder: false, bottom: 0, revision: null })
  }
}

// ── Per-webview registry ────────────────────────────────────────────────────

/**
 * Transcripts held by the views of one webview, by run: two views showing one
 * run share one (it attaches once). One no view holds any more is let go
 * after a grace period, so a view rebuilt meanwhile picks it up again.
 */
export class TranscriptRegistry {
  private held = new Map<string, { t: RunTranscript; refs: number; timer: unknown }>()

  private readonly create: (runId: string) => RunTranscript
  private readonly timers: {
    graceMs?: number
    setTimeout?: (fn: () => void, ms: number) => unknown
    clearTimeout?: (t: unknown) => void
  }

  constructor(create: (runId: string) => RunTranscript, timers: TranscriptRegistry['timers'] = {}) {
    this.create = create
    this.timers = timers
  }

  acquire(runId: string): RunTranscript {
    let h = this.held.get(runId)
    if (h) {
      if (h.timer) (this.timers.clearTimeout ?? ((t: unknown) => clearTimeout(t as ReturnType<typeof setTimeout>)))(h.timer)
      h.timer = null
      h.refs++
      return h.t
    }
    const t = this.create(runId)
    h = { t, refs: 1, timer: null }
    this.held.set(runId, h)
    t.start()
    return t
  }

  release(runId: string): void {
    const h = this.held.get(runId)
    if (!h) return
    h.refs = Math.max(0, h.refs - 1)
    if (h.refs > 0 || h.timer) return
    h.timer = (this.timers.setTimeout ?? setTimeout)(() => {
      if (h.refs > 0) return
      h.t.dispose()
      this.held.delete(runId)
    }, this.timers.graceMs ?? RELEASE_GRACE_MS)
  }

  get(runId: string): RunTranscript | undefined {
    return this.held.get(runId)?.t
  }

  /** Runs held (tests / diagnostics). */
  runs(): string[] {
    return [...this.held.keys()]
  }
}
