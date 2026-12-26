// State-machine tests for lib/runTranscript.ts: a run's transcript following
// its log and its live events, against a fake backend that keeps a real log
// (byte offsets), stamps emits, and answers attach / page / forward reads the
// way the Rust commands do.
// Run: node --test src/lib/__tests__/runTranscript.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { register } from 'node:module'

// The lib imports siblings without an extension (Vite style); resolve those to
// `.ts` so Node's type stripping can load the module graph.
register(
  'data:text/javascript,' +
    encodeURIComponent(`
      export async function resolve(spec, ctx, next) {
        try { return await next(spec, ctx) } catch (e) {
          if (spec.startsWith('.') && !/\\.[cm]?[jt]s$/.test(spec)) return next(spec + '.ts', ctx)
          throw e
        }
      }`),
)
const { RunTranscript, TranscriptRegistry } = await import('../runTranscript.ts')
const { parseStreamLogWindow } = await import('../streamEvents.ts')

const TS = '2026-12-11T01:00:00.000Z'
const user = (text) => ({ type: 'user', message: { role: 'user', content: text }, timestamp: TS })
const said = (text) => ({ type: 'assistant', message: { content: [{ type: 'text', text }] }, timestamp: TS })
const result = () => ({ type: 'result', subtype: 'success', duration_ms: 10, num_turns: 1, timestamp: TS })
const blockStart = () => ({ type: 'stream_event', event: { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } } })
const delta = (text) => ({ type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text } } })

/** A run as the backend sees it: its log file and its emits. */
class FakeRun {
  constructor(id = 'r1') {
    this.id = id
    this.records = [] // the log file, one record per line (ASCII: length = bytes)
    this.unflushed = [] // logged but not on disk yet
    this.live = false
    this.seq = 0
    this.fileId = 1
    this.listeners = new Set()
    this.listens = 0
    this.busy = 0 // attach answers this many times with an error
    this.onPage = null // runs once, inside the next tail-page read
    // eslint-disable-next-line @typescript-eslint/no-this-alias -- the fake api's methods need the fake's state
    const self = this
    this.api = {
      async attachRunLog(_id, limit = 80) {
        if (self.busy > 0) {
          self.busy--
          throw new Error('run is busy; try again')
        }
        if (!self.live) return { live: false, seq: null, end: null, page: null }
        self.flush()
        const end = self.size()
        return { live: true, seq: self.seq, end, page: self.pageBefore(end, limit) }
      },
      async getRunLogPage(_id, before, limit = 80) {
        const page = self.pageBefore(before ?? self.size(), limit)
        const hook = self.onPage
        self.onPage = null
        hook?.()
        return page
      },
      async getRunLogForward(_id, after, limit = 120, until) {
        return self.forward(after, limit, until)
      },
      async getRunLog() {
        return self.records.join('\n')
      },
      async getRunLogRevision() {
        return self.revision()
      },
    }
  }
  size() {
    return this.records.reduce((n, r) => n + r.length + 1, 0)
  }
  offsetOf(i) {
    let n = 0
    for (let j = 0; j < i; j++) n += this.records[j].length + 1
    return n
  }
  revision() {
    return {
      source: 'conventional', path: `/p/.devdy/runs/${this.id}.log`, size: this.size(), mtime_ns: this.size(),
      transcript_size: null, transcript_mtime_ns: null, file_id: this.fileId,
    }
  }
  pageBefore(before, limit) {
    let n = 0
    while (n < this.records.length && this.offsetOf(n + 1) <= before) n++
    const from = Math.max(0, n - limit)
    const cursor = this.offsetOf(from)
    return { records: this.records.slice(from, n), cursor, has_more: cursor > 0, preamble: null, revision: this.revision() }
  }
  forward(after, limit, until) {
    const stop = Math.min(until ?? this.size(), this.size())
    const out = []
    let i = 0
    while (i < this.records.length && this.offsetOf(i) < after) i++
    let at = this.offsetOf(i)
    while (i < this.records.length && out.length < limit && this.offsetOf(i + 1) <= stop) {
      out.push(this.records[i])
      i++
      at = this.offsetOf(i)
    }
    return { records: out, cursor: Math.max(at, after), has_more: at < stop, preamble: null, revision: this.revision() }
  }
  flush() {
    this.records.push(...this.unflushed)
    this.unflushed = []
  }
  /** The drain: log the record (unless a partial delta), then emit it stamped. */
  emit(rec, { logged = rec.type !== 'stream_event' } = {}) {
    if (logged) this.unflushed.push(JSON.stringify(rec))
    const seq = ++this.seq
    for (const l of this.listeners) l.events({ seq, events: [rec] })
  }
  /** A `run:output` line, logged like the drain does: `[stderr]` / `[log:<level>]` per line. */
  output(line, { isStderr = false, level } = {}) {
    const tag = level && level !== 'error' ? `[log:${level}]` : isStderr ? '[stderr]' : null
    if (tag) for (const l of line.split('\n')) this.unflushed.push(`${tag} ${l}`)
    const seq = ++this.seq
    for (const l of this.listeners) l.output({ line, is_stderr: isStderr, ...(level ? { level } : {}), seq })
  }
  /** A line only the log gets (the resume marker). */
  logOnly(line) {
    this.unflushed.push(line)
  }
  /** The turn ends: last flush, then run:done with where the log ends. */
  done({ logEnd } = {}) {
    this.live = false
    this.flush()
    const log_end = logEnd === undefined ? this.size() : logEnd
    for (const l of this.listeners) l.done({ log_end })
  }
  /** A fresh start elsewhere replaces the log with a new file. */
  rewrite() {
    this.records = []
    this.unflushed = []
    this.fileId++
  }
  deps(extra = {}) {
    return {
      api: this.api,
      listen: async (_id, on) => {
        this.listens++
        this.listeners.add(on)
        return () => this.listeners.delete(on)
      },
      schedule: (fn) => fn(),
      retry: { open: [0], catchUp: [0, 0], sleep: async () => {} },
      ...extra,
    }
  }
  /** The transcript the whole log reads as. */
  expected() {
    return comparable(parseStreamLogWindow([...this.records, ...this.unflushed]).entries)
  }
}

/** Let every pending promise / timer callback run. */
async function settle() {
  for (let i = 0; i < 20; i++) await new Promise((r) => setTimeout(r, 0))
}

function comparable(entries) {
  return JSON.parse(JSON.stringify(entries, (k, v) => (k === 'ts' ? undefined : v)))
}

function open(run, extra) {
  const t = new RunTranscript(run.id, run.deps(extra))
  t.start()
  return t
}

test('attached around a turn end, then a follow-up: every line once', async () => {
  const run = new FakeRun()
  run.live = true
  run.emit(user('one'))
  run.emit(said('first answer'))
  run.flush()
  // The turn is ending: unregistered (attach says not live), its last record
  // not on disk yet, and run:done lands while the tail is being read.
  run.live = false
  run.emit(result())
  run.onPage = () => run.done()
  const t = open(run)
  await settle()
  assert.equal(t.gateState, 'idle')
  assert.deepEqual(comparable(t.entries.value), run.expected())

  // Follow-up: echo, resume (marker logged only), the message, the answer.
  t.echoUser('two')
  run.live = true
  run.logOnly('[stderr] --- resumed session s1 ---')
  run.emit(user('two'))
  await settle()
  assert.equal(t.gateState, 'open')
  run.emit(said('second answer'))
  run.emit(result())
  run.done()
  await settle()
  assert.equal(t.gateState, 'idle')
  assert.deepEqual(comparable(t.entries.value), run.expected())
  assert.equal(t.entries.value.filter((e) => e.kind === 'user' && e.text === 'two').length, 1)
})

test('run:done while not following reads the turn from disk', async () => {
  const run = new FakeRun()
  run.emit(user('one'))
  run.emit(said('done before'))
  run.flush()
  const t = open(run, { retry: { open: [0], catchUp: [], sleep: async () => {} } })
  await settle()
  // A turn starts but every attach is refused: the view never follows it.
  run.live = true
  run.busy = 1000
  run.emit(user('two'))
  run.emit(said('unseen live'))
  await settle()
  assert.equal(t.gateState, 'idle')
  run.done()
  await settle()
  assert.deepEqual(comparable(t.entries.value), run.expected())
})

test('a run that fails before anything streams shows the line written for it', async () => {
  const run = new FakeRun()
  const t = open(run)
  await settle()
  assert.equal(t.hasStream.value, false)
  run.records.push('[stderr] Error: could not start')
  t.logAppended()
  await settle()
  assert.deepEqual(comparable(t.entries.value), [{ kind: 'error', text: 'Error: could not start' }])
})

test('a turn whose log end is unknown is continued, not re-read', async () => {
  const run = new FakeRun()
  run.live = true
  run.emit(user('one'))
  const t = open(run)
  await settle()
  assert.equal(t.gateState, 'open')
  run.emit(said('answer'))
  run.emit(result())
  run.done({ logEnd: null })
  await settle()
  const first = t.entries.value[0]
  run.live = true
  run.emit(user('two'))
  await settle()
  run.emit(said('more'))
  run.done()
  await settle()
  assert.equal(t.entries.value[0], first, 'the window was continued, not replaced')
  assert.deepEqual(comparable(t.entries.value), run.expected())
})

test('a log replaced by a fresh start elsewhere is read anew', async () => {
  const run = new FakeRun()
  run.emit(user('old run'))
  run.emit(said('old answer'))
  run.flush()
  const t = open(run)
  await settle()
  // Rerun from another surface: a new log file, longer than the old one.
  run.rewrite()
  run.live = true
  run.emit(user('a brand new prompt that is longer than the whole old log was'))
  run.emit(said('new answer'))
  await settle()
  run.done()
  await settle()
  assert.deepEqual(comparable(t.entries.value), run.expected())
  assert.ok(!t.entries.value.some((e) => e.kind === 'user' && e.text === 'old run'))
})

test('an attach error is retried; only live:false means not live', async () => {
  const run = new FakeRun()
  run.live = true
  run.emit(user('one'))
  run.busy = 2 // two errors, then an answer
  const t = open(run, { retry: { open: [0, 0, 0], catchUp: [0], sleep: async () => {} } })
  await settle()
  assert.equal(t.gateState, 'open')
  assert.equal(t.live.value, true)
  run.emit(said('streamed'))
  await settle()
  assert.deepEqual(comparable(t.entries.value), run.expected())

  // Errors past the quick tries on open: the log is shown, and the catch-up
  // keeps trying instead of calling the run finished.
  const run2 = new FakeRun('r2')
  run2.live = true
  run2.emit(user('one'))
  run2.flush()
  run2.busy = 2
  const t2 = open(run2, { retry: { open: [0], catchUp: [0, 0, 0], sleep: async () => {} } })
  await settle()
  assert.equal(t2.gateState, 'open')

  // Not live: disk only, nothing followed.
  const run3 = new FakeRun('r3')
  run3.emit(user('one'))
  run3.flush()
  const t3 = open(run3)
  await settle()
  assert.equal(t3.gateState, 'idle')
  assert.equal(t3.live.value, false)
  assert.deepEqual(comparable(t3.entries.value), run3.expected())
})

function fakeTimers() {
  const timers = new Map()
  let next = 1
  return {
    setTimeout: (fn) => {
      const id = next++
      timers.set(id, fn)
      return id
    },
    clearTimeout: (id) => timers.delete(id),
    fire() {
      const fns = [...timers.values()]
      timers.clear()
      fns.forEach((f) => f())
    },
    get pending() {
      return timers.size
    },
  }
}

test('two panes showing one run share one transcript, attached once', async () => {
  const run = new FakeRun()
  run.live = true
  run.emit(user('one'))
  const timers = fakeTimers()
  let created = 0
  const reg = new TranscriptRegistry((id) => {
    created++
    return new RunTranscript(id, run.deps())
  }, timers)
  const a = reg.acquire('r1')
  const b = reg.acquire('r1')
  assert.equal(a, b)
  assert.equal(created, 1)
  await settle()
  assert.equal(run.listens, 1)
  reg.release('r1')
  assert.equal(timers.pending, 0, 'still shown in the other pane')
  reg.release('r1')
  assert.equal(timers.pending, 1)
  // Shown again before the grace ran out: the same one, nothing re-read.
  assert.equal(reg.acquire('r1'), a)
  assert.equal(timers.pending, 0)
})

test('let go after the grace, then shown again mid-turn: synced, no orphan deltas', async () => {
  const run = new FakeRun()
  run.live = true
  run.emit(user('one'))
  const timers = fakeTimers()
  const reg = new TranscriptRegistry((id) => new RunTranscript(id, run.deps()), timers)
  reg.acquire('r1')
  await settle()
  run.emit(blockStart())
  run.emit(delta('Hel'))
  reg.release('r1')
  timers.fire()
  assert.deepEqual(reg.runs(), [])
  assert.equal(run.listeners.size, 0, 'a run not shown is not listened to')
  // Streams on while nobody shows it.
  run.emit(delta('lo '))
  const t = reg.acquire('r1')
  await settle()
  assert.equal(t.gateState, 'open')
  // The block started before the attach: its deltas are dropped; the whole
  // message follows.
  run.emit(delta('world'))
  assert.ok(!t.entries.value.some((e) => e.kind === 'text' && e.streaming))
  run.emit(said('Hello world'))
  run.emit(result())
  run.done()
  await settle()
  assert.deepEqual(comparable(t.entries.value), run.expected())
})

test('a failed send takes its echo back', async () => {
  const run = new FakeRun()
  run.emit(user('one'))
  run.flush()
  const t = open(run)
  await settle()
  const n = t.entries.value.length
  t.echoUser('never sent')
  assert.equal(t.entries.value.length, n + 1)
  t.dropEcho()
  assert.equal(t.entries.value.length, n)
})

test('a jump detaches; reading down to the end follows the live run again', async () => {
  const run = new FakeRun()
  run.live = true
  for (let i = 0; i < 70; i++) {
    run.emit(user(`q${i}`))
    run.emit(said(`a${i}`))
  }
  const t = open(run)
  await settle()
  await t.jumpTo(0, 0)
  assert.equal(t.gateState, 'detached')
  assert.equal(t.hasNewer.value, true)
  run.emit(user('while away'))
  await settle()
  assert.equal(t.gateState, 'detached', 'live items do not continue a window mid-log')
  while (t.hasNewer.value) await t.loadNewer()
  await settle()
  assert.equal(t.gateState, 'open')
  run.emit(said('back'))
  run.done()
  await settle()
  assert.deepEqual(comparable(t.entries.value), run.expected())
})

test('output lines show once whether they came live or from the log', async () => {
  const run = new FakeRun()
  run.live = true
  run.emit(user('one'))
  run.output('trace a\ntrace b', { level: 'info' })
  run.output('warn: x\nwarn: y', { isStderr: true }) // a folded stderr flush
  run.flush()
  // Attached after those: they come from the log.
  const t = open(run)
  await settle()
  assert.equal(t.gateState, 'open')
  // These come live.
  run.output('sidecar: boom', { isStderr: true, level: 'error' })
  run.output('trace c', { level: 'info' })
  run.emit(said('answer'))
  run.output('⚠ Budget reached: 100% of the subscription plan limit.', { isStderr: true, level: 'error' })
  run.done()
  await settle()
  assert.deepEqual(comparable(t.entries.value), run.expected())
  assert.equal(t.entries.value.filter((e) => e.kind === 'error').length, 4)
})

test('a turn followed live, then its log changing on disk: nothing "newer", window kept', async () => {
  const run = new FakeRun()
  run.emit(user('one'))
  run.emit(said('first'))
  run.emit(result())
  run.flush()
  const t = open(run)
  await settle()
  // Follow-up streamed live to its end.
  run.live = true
  run.emit(user('two'))
  await settle()
  assert.equal(t.gateState, 'open')
  run.emit(said('second'))
  run.emit(result())
  run.done()
  await settle()
  const before = t.entries.value
  // The CLI's transcript changed (sessions:changed) for that same turn.
  await t.refreshFromDisk()
  assert.equal(t.hasNewer.value, false)
  assert.equal(t.entries.value, before)
  assert.deepEqual(comparable(t.entries.value), run.expected())
})

test('records written past the window after a turn are still offered below', async () => {
  const run = new FakeRun()
  run.emit(user('one'))
  run.emit(said('first'))
  run.emit(result())
  run.flush()
  const t = open(run)
  await settle()
  // Continued outside Devdy (the CLI), not streamed here.
  run.records.push(JSON.stringify(user('elsewhere')), JSON.stringify(said('reply')))
  await t.refreshFromDisk()
  assert.equal(t.hasNewer.value, true)
  const before = t.entries.value
  await t.loadNewer()
  assert.equal(t.entries.value, before) // appended in place, not re-read
  assert.deepEqual(comparable(t.entries.value), run.expected())
})
