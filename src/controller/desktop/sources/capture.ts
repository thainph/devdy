/**
 * What the web RunPane's composer and header read of Slack threads, notes and
 * todos (the desktop RunView's CapturePicker and linked-items menus):
 *  - the picker's rows: every thread (`slack_threads_list`, the Slack store's
 *    list), every note (`note_list` without a filter, kept here so the Notes
 *    screen's own filter is left alone) and every todo (`todo_list`), asked
 *    again each time the picker opens;
 *  - what the pane's run is linked to (`run_links_list`, host feature
 *    `run_links`), and linking a picked item to it (`linked_run_link`).
 * A kind the Host did not advertise (`slack_threads` / `data`) stays empty.
 */
import { computed, onScopeDispose, shallowRef, watch, type Ref } from 'vue'
import type { NoteSummary, RunLinksKind } from '../../protocol'
import { hostHas, linkedRunLinkCmd, noteListCmd, runLinksListCmd, type LinkKindWire } from '../../protocol'
import { toCaptureNote, toCaptureTodo, toDesktopThread, toRunLinkedItem } from '@/lib/remoteDesktop/captureRows'
import type { ControllerSession } from '../../session'

/** A `run_links_list` still unanswered after this long is assumed lost. */
const LINKS_IN_FLIGHT_MS = 5_000
/** A `run_links` answer this recent is reused instead of asking again. */
const LINKS_FRESH_MS = 1_500

/** `run_links_list` requests shared by every capture source of a session (the
 * phone screen and each desktop run pane make one, and each re-asks after
 * every run list): one request in flight per run, a fresh answer reused. */
interface RunLinksRequests {
  inFlight: Map<string, number>
  answered: Map<string, { at: number; frame: RunLinksKind }>
}
const runLinksRequests = new WeakMap<ControllerSession, RunLinksRequests>()

function runLinksRequestsOf(session: ControllerSession): RunLinksRequests {
  let reqs = runLinksRequests.get(session)
  if (!reqs) {
    const r: RunLinksRequests = { inFlight: new Map(), answered: new Map() }
    // Lives as long as the session (one listener per session, never per source).
    session.onFrame('run_links', (p) => {
      r.inFlight.delete(p.run_id)
      r.answered.set(p.run_id, { at: Date.now(), frame: p })
    })
    runLinksRequests.set(session, (reqs = r))
  }
  return reqs
}

export function createCaptureSource(session: ControllerSession, opts: { runId: Readonly<Ref<string | null>> }) {
  const has = (f: Parameters<typeof hostHas>[1]) => hostHas(session.hostFeatures.value, f)

  // ── the picker's rows ──────────────────────────────────────────────────────
  const notes = shallowRef<NoteSummary[]>([])
  const offNotes = session.onFrame('note_list', (p) => {
    if (!p.project_id && !p.query) notes.value = p.notes
  })
  const available = computed(() => has('data') || has('slack_threads'))
  function refresh(): void {
    if (has('data')) {
      session.dataStore.loadTodos()
      session.send(noteListCmd(null, ''))
    }
    if (has('slack_threads')) session.slackStore.load()
  }
  const threads = computed(() => (has('slack_threads') ? (session.slackStore.state.threads ?? []).map(toDesktopThread) : []))
  const noteRows = computed(() => (has('data') ? notes.value.map(toCaptureNote) : []))
  const todoRows = computed(() => (has('data') ? (session.dataStore.state.todos ?? []).map(toCaptureTodo) : []))

  // ── what the run is linked to ──────────────────────────────────────────────
  const linked = shallowRef<RunLinksKind | null>(null)
  const canLink = computed(() => has('run_links'))
  function loadLinks(): void {
    const id = opts.runId.value
    if (!id || !canLink.value) return
    const reqs = runLinksRequestsOf(session)
    const now = Date.now()
    const sentAt = reqs.inFlight.get(id)
    // Another source already asked: its answer reaches this one too.
    if (sentAt !== undefined && now - sentAt < LINKS_IN_FLIGHT_MS) return
    const fresh = reqs.answered.get(id)
    if (fresh && now - fresh.at < LINKS_FRESH_MS) {
      linked.value = fresh.frame
      return
    }
    if (session.send(runLinksListCmd(id))) reqs.inFlight.set(id, now)
  }
  watch([opts.runId, canLink], () => {
    linked.value = null
    loadLinks()
  }, { immediate: true })
  const offLinks = session.onFrame('run_links', (p) => {
    if (p.run_id === opts.runId.value) linked.value = p
  })
  // A link made elsewhere (a session started from a note, a capture filed
  // under the run) lands with a run list change.
  let timer: ReturnType<typeof setTimeout> | null = null
  const offRuns = session.onFrame('run_list', () => {
    if (timer) clearTimeout(timer)
    timer = setTimeout(loadLinks, 300)
  })
  const linkedThreads = computed(() => (linked.value?.threads ?? []).map(toDesktopThread))
  const linkedItems = computed(() => (linked.value?.items ?? []).map(toRunLinkedItem))

  /** Link an item to the run (best effort, as the desktop's `linkPicked`;
   * `captured` for one written from the session): resolves with the refusal
   * code, or null. */
  function link(kind: LinkKindWire, id: string, source: 'picker' | 'captured' = 'picker'): Promise<string | null> {
    const runId = opts.runId.value
    if (!runId || !canLink.value) return Promise.resolve(null)
    return new Promise((resolve) => {
      const sent = session.send(linkedRunLinkCmd(kind, id, runId, source), (ok, reason) => resolve(ok ? null : (reason ?? 'rejected')))
      if (!sent) resolve('not_connected')
    })
  }

  onScopeDispose(() => {
    if (timer) clearTimeout(timer)
    offNotes()
    offLinks()
    offRuns()
  })

  return {
    available,
    refresh,
    threads,
    notes: noteRows,
    todos: todoRows,
    canLink,
    linkedThreads,
    linkedNotes: computed(() => linkedItems.value.filter((i) => i.kind === 'note')),
    linkedTodos: computed(() => linkedItems.value.filter((i) => i.kind === 'todo')),
    loadLinks,
    link,
  }
}
