/**
 * The sessions linked to a Slack thread / note / todo in the web layout
 * (host feature `linked_sessions`): what the desktop's LinkedSessionsMenu
 * lists, unlinking one, and "New session from this …" — the Host creates the
 * session unstarted and linked; the pane prefills its composer and opens it,
 * as the desktop's main window does.
 *
 * One per Controller session (the panes share it), emptied when the session
 * resets. No Vue component imports, so it is unit-tested
 * (src/lib/__tests__/remoteLinks.test.mjs).
 */
import { reactive } from 'vue'
import {
  itemStartSessionCmd,
  linkedRunsListCmd,
  linkedRunUnlinkCmd,
  slackThreadDraftSessionCmd,
  type CmdPayload,
  type LinkKindWire,
  type LinkedRunsKind,
} from '../../protocol.ts'
import type { CommandAckHandler } from '../../connection.ts'
import { linkKey, toSessionLinks } from '../../../lib/remoteDesktop/linkedRuns.ts'
import type { SessionLink } from '@/lib/sessionLinks'
import type { ControllerSession } from '../../session.ts'

type SendCommand = (cmd: CmdPayload, onAck?: CommandAckHandler) => boolean

/** What a "New session from this …" came to. */
export type StartOutcome = { ok: true; runId: string } | { ok: false; reason: string | null }

export interface LinksSource {
  /** Linked sessions per `<kind>:<id>`; absent until the Host answered. */
  state: { byKey: Record<string, SessionLink[]> }
  /** The linked sessions of a target (empty until loaded). */
  linksOf: (kind: LinkKindWire, id: string) => SessionLink[]
  /** Ask the Host for a target's linked sessions. */
  load: (kind: LinkKindWire, id: string) => void
  /** A `linked_runs` frame from the Host. */
  apply: (p: LinkedRunsKind) => void
  /** The run list changed (a session started, finished, was renamed, linked
   * or deleted): re-read the targets on screen — the last one loaded per kind. */
  refreshShown: () => void
  /** Unlink a session (optimistic; restored on a refusal). Resolves with the
   * refusal code, or null when the Host took it. */
  unlink: (kind: LinkKindWire, id: string, runId: string) => Promise<string | null>
  /** A new, unstarted session in `projectId` linked to the target. One at a
   * time per target: a second click while the first is in flight is ignored. */
  startSession: (kind: LinkKindWire, id: string, projectId: string) => Promise<StartOutcome | null>
  reset: () => void
}

function newMsgId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random().toString(36).slice(2)}`
}

export function createLinksSource(send: SendCommand): LinksSource {
  const state = reactive<{ byKey: Record<string, SessionLink[]> }>({ byKey: {} })
  const starting = new Set<string>()
  const NONE: SessionLink[] = []
  /** The target each kind's pane shows (the last one loaded). */
  const shown = new Map<LinkKindWire, string>()

  function apply(p: LinkedRunsKind): void {
    state.byKey[linkKey(p.link_kind, p.item_id)] = toSessionLinks(p.runs)
  }

  function load(kind: LinkKindWire, id: string): void {
    shown.set(kind, id)
    send(linkedRunsListCmd(kind, id))
  }

  function refreshShown(): void {
    for (const [kind, id] of shown) send(linkedRunsListCmd(kind, id))
  }

  function unlink(kind: LinkKindWire, id: string, runId: string): Promise<string | null> {
    const key = linkKey(kind, id)
    const before = state.byKey[key]
    if (before) state.byKey[key] = before.filter((l) => l.runId !== runId)
    return new Promise((resolve) => {
      const sent = send(linkedRunUnlinkCmd(kind, id, runId), (accepted, reason) => {
        if (!accepted && before) state.byKey[key] = before
        resolve(accepted ? null : (reason ?? 'failed'))
      })
      if (!sent) {
        if (before) state.byKey[key] = before
        resolve('not_connected')
      }
    })
  }

  function startSession(kind: LinkKindWire, id: string, projectId: string): Promise<StartOutcome | null> {
    const key = linkKey(kind, id)
    if (starting.has(key)) return Promise.resolve(null)
    starting.add(key)
    const msgId = newMsgId()
    const cmd = kind === 'slack' ? slackThreadDraftSessionCmd(id, projectId, msgId) : itemStartSessionCmd(kind, id, projectId, msgId)
    return new Promise<StartOutcome>((resolve) => {
      const sent = send(cmd, (accepted, reason, runId) => {
        if (accepted && runId) resolve({ ok: true, runId })
        else resolve({ ok: false, reason: accepted ? 'failed' : (reason ?? null) })
      })
      if (!sent) resolve({ ok: false, reason: 'not_connected' })
    }).then((outcome) => {
      starting.delete(key)
      // The Host's list carries the new link; a thread's draft does not push it.
      if (outcome.ok) load(kind, id)
      return outcome
    })
  }

  return {
    state,
    linksOf: (kind, id) => state.byKey[linkKey(kind, id)] ?? NONE,
    load,
    apply,
    refreshShown,
    unlink,
    startSession,
    reset() {
      state.byKey = {}
      starting.clear()
      shown.clear()
    },
  }
}

/** The session's links source, made on first use; it follows the Host's
 * `linked_runs` frames, re-reads the targets on screen when the run list
 * changes (debounced: a burst of run updates is one re-read), and empties on
 * every session reset. */
const perSession = new WeakMap<object, LinksSource>()
const RUN_LIST_DEBOUNCE_MS = 300
export function linksSourceFor(session: Pick<ControllerSession, 'send' | 'onFrame' | 'onReset'>): LinksSource {
  let source = perSession.get(session)
  if (!source) {
    source = createLinksSource(session.send)
    perSession.set(session, source)
    const s = source
    session.onFrame('linked_runs', (p) => s.apply(p))
    let timer: ReturnType<typeof setTimeout> | null = null
    session.onFrame('run_list', () => {
      if (timer) clearTimeout(timer)
      timer = setTimeout(() => {
        timer = null
        s.refreshShown()
      }, RUN_LIST_DEBOUNCE_MS)
    })
    session.onReset(() => {
      if (timer) clearTimeout(timer)
      timer = null
      s.reset()
    })
  }
  return source
}
