/**
 * The transcript of the run a view shows: ONE model for a finished run and a
 * live one. It holds a window of the run's log (paged older / newer, or
 * re-read at a jumped-to prompt) and, while the run is live and the window
 * reaches the end, the run's live events spliced on top of it through the
 * attach handshake (see `lib/transcriptAttach.ts`).
 *
 * Only runs on screen get one, so only they listen to `run:events:<id>` /
 * `run:output:<id>` — Tauri sends those to a webview only while it listens.
 * Transcripts are shared per webview and run: two panes showing one run
 * attach once. One that no view holds any more is let go after a short grace
 * (a pane rebuilt by a layout change picks it up again, scroll and all).
 */
import { onActivated, onBeforeUnmount, onDeactivated, reactive, ref, shallowReactive, shallowRef, watch, type Ref, type ShallowRef } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import {
  applyLogLines,
  modelFromPreamble,
  parseStreamLogWindow,
  newLogCursor,
  settlePartials,
  type ImageAttachment,
  type LogReadCursor,
  type StreamEntry,
  type StreamState,
} from '@/lib/streamEvents'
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
} from '@/lib/transcriptAttach'
import { useRunsStore, type RunLogPage, type RunLogRevision } from '@/stores/runs'
import { useLiveRunsStore } from '@/stores/liveRuns'

/** Records read when a run opens (and on "latest"). */
export const TRANSCRIPT_PAGE_INITIAL = 80
/** Records per "show earlier / later" page. */
export const TRANSCRIPT_PAGE_STEP = 120
/** Forward pages a catch-up reads before it re-reads the tail instead. */
const CATCH_UP_PAGES = 8
/** How long a transcript no view holds is kept for one that comes back. */
const RELEASE_GRACE_MS = 3000

export interface TranscriptOptions {
  /** Don't read this run's log from disk (a never-started run: its row may
   *  point at the issue / PR input, which isn't a log). */
  skipDisk?: (runId: string) => boolean
}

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
  private readonly opts: TranscriptOptions
  private state: StreamState = { entries: this.entries.value, toolIndex: new Map(), contextTokens: 0, model: null }
  private logCursor: LogReadCursor = newLogCursor()
  /** Byte offset where the window's top record starts. */
  private cursor: number | null = null
  /** Byte offset just past what the window covers, while not following live
   *  (null: unknown, the next catch-up re-reads the tail). */
  private bottom: number | null = null
  private revision: RunLogRevision | null = null
  private preambleModel: string | null = null
  private readonly gate = new LiveGate()
  private unlisten: UnlistenFn[] = []
  private listening: Promise<void> | null = null
  private offAppended: (() => void) | null = null
  // Bumped whenever the window is replaced or the transcript let go: async
  // reads started before must not land.
  private gen = 0
  private disposed = false
  private catchingUp = false
  /** `run:done` arrived while a catch-up was syncing: its log end. */
  private endedWhileSyncing: { logEnd: number | null } | null = null
  private echo: StreamEntry | null = null
  private frame: LiveItem[] = []
  private frameQueued = false

  constructor(runId: string, opts: TranscriptOptions) {
    this.runId = runId
    this.opts = opts
    this.ready = new Promise((r) => (this.resolveReady = r))
  }

  // ── Lifecycle ───────────────────────────────────────────────────────────

  start(): void {
    this.listening = this.listen()
    this.offAppended = useLiveRunsStore().onLogAppended((id) => {
      if (id === this.runId) void this.readOnFromDisk()
    })
    void this.openLatest().finally(() => this.resolveReady())
  }

  dispose(): void {
    this.disposed = true
    this.gen++
    this.gate.close('idle')
    this.frame = []
    this.offAppended?.()
    this.offAppended = null
    const fns = this.unlisten
    this.unlisten = []
    fns.forEach((f) => f())
    // A listen() still pending registers after this: drop it when it does.
    void this.listening?.then(() => {
      const late = this.unlisten
      this.unlisten = []
      late.forEach((f) => f())
    })
  }

  private async listen(): Promise<void> {
    const id = this.runId
    const add = (f: UnlistenFn) => {
      if (this.disposed) f()
      else this.unlisten.push(f)
    }
    add(await listen<unknown>(`run:events:${id}`, (e) => {
      const item = liveEventsItem(e.payload)
      if (item) this.onItem(item)
    }))
    add(await listen<{ line: string; is_stderr: boolean; level?: string; seq?: number }>(`run:output:${id}`, (e) => {
      this.onItem(liveOutputItem(e.payload))
    }))
    add(await listen<{ status: string; log_end?: number | null }>(`run:done:${id}`, (e) => {
      this.onDone(e.payload.log_end ?? null)
    }))
  }

  // ── Live items ──────────────────────────────────────────────────────────

  private onItem(item: LiveItem): void {
    if (this.disposed) return
    const { apply, wake } = this.gate.push(item)
    if (apply.length) this.queue(apply)
    if (wake) {
      if (this.hasNewer.value) this.gate.close('detached')
      else void this.catchUp()
    }
  }

  // Items arrive in bursts (a tool storm, a released permission): apply them
  // once per frame. A hidden window gets no frames, so a timer covers it.
  private queue(items: LiveItem[]): void {
    this.frame.push(...items)
    if (this.frameQueued) return
    this.frameQueued = true
    const run = () => {
      if (this.frameQueued) this.flushFrame()
    }
    if (typeof document !== 'undefined' && document.hidden) {
      setTimeout(run, 48)
      return
    }
    requestAnimationFrame(run)
    setTimeout(run, 250)
  }

  private flushFrame(): void {
    this.frameQueued = false
    const items = this.frame
    this.frame = []
    if (!items.length || this.disposed) return
    this.applyItems(items)
  }

  private applyItems(items: LiveItem[]): void {
    const entries = this.state.entries
    const before = entries.length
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
      useLiveRunsStore().cacheSlashCommands(this.engine(), this.meta.slashCommands)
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
    if (user && this.echo) {
      removeEntry(this.state, this.echo)
      this.echo = null
    }
  }

  private onDone(logEnd: number | null): void {
    if (this.disposed) return
    this.flushFrame()
    settlePartials(this.state.entries)
    this.turnsEnded.value++
    if (this.gate.state === 'buffering') {
      this.endedWhileSyncing = { logEnd }
      return
    }
    if (this.gate.state === 'open') {
      this.gate.close('idle')
      this.live.value = false
      this.bottom = logEnd
    }
  }

  private engine(): string | undefined {
    const runs = useRunsStore()
    return runs.runs.find((r) => r.id === this.runId)?.engine ?? runs.runMeta.get(this.runId)?.engine
  }

  // ── Windows ─────────────────────────────────────────────────────────────

  private replaceWindow(
    parsed: StreamState,
    cursor: LogReadCursor,
    at: { top: number | null; hasOlder: boolean; bottom: number | null; revision: RunLogRevision | null },
  ): void {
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

  private parsePage(page: RunLogPage, seedModel: string | null) {
    const cursor = newLogCursor()
    const parsed = parseStreamLogWindow(page.records, { seedModel, cursor })
    return { parsed, cursor }
  }

  /**
   * Show the newest part of the run: synced with its live events when it is
   * live, else its log's tail. The first window, and "latest" after a jump.
   */
  async openLatest(opts: { quiet?: boolean } = {}): Promise<void> {
    await this.listening
    if (this.disposed) return
    const gen = ++this.gen
    const stale = () => this.disposed || gen !== this.gen
    this.gate.hold()
    this.live.value = false
    if (!opts.quiet) this.loading.value = true
    try {
      const runs = useRunsStore()
      // A few quick tries only: the log on disk is shown meanwhile, and a live
      // run's next event catches up (with the full retries).
      const r = await attachWithRetry(() => runs.attachRunLog(this.runId, TRANSCRIPT_PAGE_INITIAL), {
        cancelled: stale,
        delays: [250, 500],
      })
      if (r === null) return
      if (r.ok && r.value.live) {
        const a = r.value
        const seed = modelFromPreamble(a.page.preamble)
        const { parsed, cursor } = this.parsePage(a.page, seed)
        this.preambleModel = seed
        this.legacyText.value = ''
        this.replaceWindow(parsed, cursor, { top: a.page.cursor, hasOlder: a.page.has_more, bottom: a.end, revision: a.page.revision })
        this.hasStream.value = true
        this.goLive(a.seq)
        return
      }
      // Couldn't tell (a busy drain answers with an error): live, most likely.
      const unsure = !r.ok
      if (!r.ok) this.error.value = String(r.error)
      await this.readTail(stale)
      if (stale()) return
      // The run went live while the log was read, or may be live: catch up.
      if (unsure || this.gate.buffered > 0) void this.catchUp()
      else this.gate.close('idle')
    } catch (e) {
      if (!stale()) {
        this.error.value = String(e)
        this.gate.close('idle')
      }
    } finally {
      if (!stale() || this.disposed) this.loading.value = false
    }
  }

  /** The log's tail, for a run that isn't live. */
  private async readTail(stale: () => boolean): Promise<void> {
    const runs = useRunsStore()
    if (this.opts.skipDisk?.(this.runId)) {
      this.legacyText.value = ''
      this.hasStream.value = false
      this.replaceWindow({ entries: [], toolIndex: new Map(), contextTokens: 0, model: null }, newLogCursor(), {
        top: 0, hasOlder: false, bottom: 0, revision: null,
      })
      return
    }
    const page = await runs.getRunLogPage(this.runId, undefined, TRANSCRIPT_PAGE_INITIAL)
    if (stale()) return
    const seed = modelFromPreamble(page.preamble)
    const { parsed, cursor } = this.parsePage(page, seed)
    this.preambleModel = seed
    if (parsed.entries.length || !page.records.length) {
      this.legacyText.value = ''
      this.hasStream.value = parsed.entries.length > 0
      this.replaceWindow(parsed, cursor, {
        top: page.cursor, hasOlder: page.has_more, bottom: page.revision.size, revision: page.revision,
      })
      return
    }
    // Records, but none in the stream format: a legacy / plain-Markdown log —
    // the only case that still needs the whole file.
    const content = await runs.getRunLog(this.runId)
    if (stale()) return
    this.replaceWindow({ entries: [], toolIndex: new Map(), contextTokens: 0, model: null }, newLogCursor(), {
      top: 0, hasOlder: false, bottom: null, revision: page.revision,
    })
    this.hasStream.value = false
    this.legacyText.value = content
  }

  private goLive(seq: number): void {
    const items = this.gate.open(seq)
    this.live.value = true
    if (items.length) this.applyItems(items)
    const ended = this.endedWhileSyncing
    this.endedWhileSyncing = null
    if (ended) {
      this.gate.close('idle')
      this.live.value = false
      this.bottom = ended.logEnd
    }
  }

  /**
   * The window reaches the end of what was read and the run is (or may be)
   * live: read on to the run's sync point and follow its events from there.
   */
  private async catchUp(): Promise<void> {
    if (this.catchingUp || this.disposed) return
    this.catchingUp = true
    const gen = this.gen
    const stale = () => this.disposed || gen !== this.gen
    this.gate.hold()
    try {
      const runs = useRunsStore()
      const r = await attachWithRetry(() => runs.attachRunLog(this.runId, TRANSCRIPT_PAGE_INITIAL), { cancelled: stale })
      if (r === null) return
      if (!r.ok) {
        // Can't tell yet: not following; the next event tries again.
        this.error.value = String(r.error)
        this.gate.close('idle')
        return
      }
      const a = r.value
      if (!a.live) {
        // It ended meanwhile: what it wrote is all on disk.
        this.gate.close('idle')
        await this.readOnFromDisk()
        return
      }
      const sameLog = !this.revision || this.revision.path === a.page.revision.path
      let reached = false
      if (this.bottom !== null && sameLog && a.end >= this.bottom) {
        reached = await this.readForward(this.bottom, a.end, CATCH_UP_PAGES, stale)
        if (stale()) return
      }
      if (!reached) {
        // Too far behind (or no known offset): the tail at the sync point.
        // Reads of the window it replaces must not land on it.
        this.gen++
        const seed = modelFromPreamble(a.page.preamble)
        const { parsed, cursor } = this.parsePage(a.page, seed)
        this.preambleModel = seed
        this.replaceWindow(parsed, cursor, { top: a.page.cursor, hasOlder: a.page.has_more, bottom: a.end, revision: a.page.revision })
      }
      this.legacyText.value = ''
      this.hasStream.value = true
      this.goLive(a.seq)
    } catch (e) {
      if (!stale()) {
        this.error.value = String(e)
        this.gate.close('idle')
      }
    } finally {
      this.catchingUp = false
    }
  }

  /**
   * Append the log's records from `from` (up to `until`, else the end) to the
   * window, at most `maxPages` reads. True when it got there.
   */
  private async readForward(from: number, until: number | undefined, maxPages: number, stale: () => boolean): Promise<boolean> {
    const runs = useRunsStore()
    let at = from
    for (let i = 0; i < maxPages; i++) {
      const page = await runs.getRunLogForward(this.runId, at, TRANSCRIPT_PAGE_STEP, until)
      if (stale()) return false
      this.appendRecords(page.records)
      at = page.cursor
      this.bottom = at
      this.revision = page.revision
      if (!page.has_more) return true
      if (!page.records.length) return false
    }
    return false
  }

  private appendRecords(records: string[]): void {
    if (!records.length) return
    const before = this.state.entries.length
    applyLogLines(this.state, records, this.logCursor, (rec) => foldEventMeta(this.meta, rec))
    if (this.state.entries.length > before) this.hasStream.value = true
    this.noteAppended(before)
  }

  /** Not live and at the end: pick up lines written to the log since. */
  private async readOnFromDisk(): Promise<void> {
    if (this.gate.state !== 'idle' || this.hasNewer.value || this.bottom === null || !this.hasStream.value) return
    const gen = this.gen
    await this.readForward(this.bottom, undefined, CATCH_UP_PAGES, () => this.disposed || gen !== this.gen)
  }

  /** "Show earlier": the window just older than the loaded one. */
  async loadOlder(): Promise<void> {
    if (!this.hasOlder.value || this.loadingMore.value || this.cursor === null) return
    const gen = this.gen
    this.loadingMore.value = true
    try {
      const page = await useRunsStore().getRunLogPage(this.runId, this.cursor, TRANSCRIPT_PAGE_STEP)
      if (this.disposed || gen !== this.gen) return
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
      await this.openLatest({ quiet: true })
      return
    }
    const gen = this.gen
    this.loadingMore.value = true
    try {
      const reached = await this.readForward(this.bottom, undefined, 1, () => this.disposed || gen !== this.gen)
      if (this.disposed || gen !== this.gen) return
      if (reached) {
        this.hasNewer.value = false
        // Back at the end: follow the run again if it is live.
        this.gate.close('idle')
        void this.catchUp()
      }
    } catch {
      /* leave what's already loaded on screen */
    } finally {
      this.loadingMore.value = false
    }
  }

  /** Replace the window with one starting at a prompt's byte offset. */
  async jumpTo(offset: number, seq: number): Promise<void> {
    const gen = ++this.gen
    this.loadingMore.value = true
    try {
      const page = await useRunsStore().getRunLogForward(this.runId, offset, TRANSCRIPT_PAGE_STEP)
      if (this.disposed || gen !== this.gen) return
      const cursor = newLogCursor()
      const parsed = parseStreamLogWindow(page.records, { seedModel: this.preambleModel, cursor })
      // Off the end: live events no longer continue this window.
      this.gate.close('detached')
      this.live.value = false
      this.replaceWindow(parsed, cursor, { top: offset, hasOlder: offset > 0, bottom: page.cursor, revision: page.revision })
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
      if (!this.hasStream.value) await this.openLatest({ quiet: true })
      return
    }
    try {
      const rev = await useRunsStore().getRunLogRevision(this.runId)
      if (this.disposed || this.gate.state !== 'idle') return
      if (sameRevision(rev, prev)) return
      if (!this.hasStream.value) {
        await this.openLatest({ quiet: true })
        return
      }
      const appended = rev.source === prev.source && rev.path === prev.path && rev.size >= prev.size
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
    if (this.echo) removeEntry(this.state, this.echo)
    const entry: StreamEntry = { kind: 'user', text, ...(images?.length ? { images } : {}), ts: Date.now() }
    this.state.entries.push(entry)
    this.echo = entry
    this.hasStream.value = true
  }

  /** A fresh start rewrites the run's log: drop the window and begin at 0. */
  restart(): void {
    this.gen++
    this.loading.value = false
    this.gate.close('idle')
    this.live.value = false
    this.legacyText.value = ''
    this.hasStream.value = false
    this.replaceWindow({ entries: [], toolIndex: new Map(), contextTokens: 0, model: null }, newLogCursor(), {
      top: 0, hasOlder: false, bottom: 0, revision: null,
    })
  }
}

function sameRevision(a: RunLogRevision, b: RunLogRevision): boolean {
  return (
    a.source === b.source &&
    a.path === b.path &&
    a.size === b.size &&
    a.mtime_ns === b.mtime_ns &&
    a.transcript_size === b.transcript_size &&
    a.transcript_mtime_ns === b.transcript_mtime_ns
  )
}

// ── Per-webview registry ────────────────────────────────────────────────────

const held = new Map<string, { t: RunTranscript; refs: number; timer: ReturnType<typeof setTimeout> | null }>()

function acquire(runId: string, opts: TranscriptOptions): RunTranscript {
  let h = held.get(runId)
  if (h) {
    if (h.timer) clearTimeout(h.timer)
    h.timer = null
    h.refs++
    return h.t
  }
  const t = new RunTranscript(runId, opts)
  h = { t, refs: 1, timer: null }
  held.set(runId, h)
  t.start()
  return t
}

function release(runId: string): void {
  const h = held.get(runId)
  if (!h) return
  h.refs = Math.max(0, h.refs - 1)
  if (h.refs > 0 || h.timer) return
  h.timer = setTimeout(() => {
    if (h.refs > 0) return
    h.t.dispose()
    held.delete(runId)
  }, RELEASE_GRACE_MS)
}

/** Runs this webview holds a transcript of (tests / diagnostics). */
export function heldTranscripts(): string[] {
  return [...held.keys()]
}

/**
 * The transcript of the run `runId` names, while the calling view is on
 * screen: a view kept alive in a background tab (deactivated) holds none —
 * it isn't shown, so it doesn't follow the stream.
 */
export function useRunTranscript(
  runId: Ref<string | null>,
  opts: TranscriptOptions = {},
): ShallowRef<RunTranscript | null> {
  const live = useLiveRunsStore()
  const token = Symbol('runTranscript')
  const current = shallowRef<RunTranscript | null>(null)
  let holding: string | null = null
  let active = true
  function sync() {
    const want = active ? runId.value : null
    if (want === holding) return
    if (holding) release(holding)
    holding = want
    current.value = want ? acquire(want, opts) : null
    live.setShown(token, want)
  }
  // Sync: a caller that just set the run id reads the transcript right away.
  watch(runId, sync, { immediate: true, flush: 'sync' })
  onActivated(() => {
    active = true
    sync()
  })
  onDeactivated(() => {
    active = false
    sync()
  })
  onBeforeUnmount(() => {
    active = false
    sync()
  })
  return current
}
