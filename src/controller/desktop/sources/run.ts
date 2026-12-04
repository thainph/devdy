/**
 * The web RunPane's data source (src/lib/ports/run.ts) over the Controller
 * session: the controller run store for the transcript, status, prompts and
 * selection, the relay commands for everything it does. Mirrors what the phone
 * layout does for its one open run (App.vue), per run, so two panes can show
 * two sessions side by side.
 *
 * Opening a run: the pane asks the Host to stream it (`open_run`, history from
 * the device cache's cursor), marks it seen, and keeps its transcript while it
 * is on screen even when the other pane's run is the store's active one.
 */
import { computed, ref, watch, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { mergeContextModel } from '@/lib/contextLimits'
import { isUnread } from '@/lib/remoteInbox'
import { webAllowAlways, wireDecision } from '@/lib/remoteDesktop/runComposer'
import type { PermissionRequest } from '@/lib/viewTypes'
import type {
  PermissionAnswers,
  PermissionDecision,
  RunAccountChoice,
  RunSelection,
  RunSource,
  RunTurn,
  RunTurnInput,
} from '@/lib/ports/run'
import type { StreamEntry } from '@/lib/streamEvents'
import {
  cancelRunCmd,
  hostHas,
  listProjectFilesCmd,
  newSessionCmd,
  requestHistoryCmd,
  respondPermissionCmd,
  runSeenCmd,
  sendTurnCmd,
  setRunMetaCmd,
} from '../../protocol'
import type { ControllerSession } from '../../session'
import { pageVisible } from '../runPanes'

export interface RunSourceOptions {
  /** The run the pane shows (null: a project with no session open). */
  runId: Readonly<Ref<string | null>>
  /** The project the pane is in (a new session starts there). */
  projectId: Readonly<Ref<string | null>>
  /** The pane is the one the user works in: its run is the store's active one. */
  active: Readonly<Ref<boolean>>
  /** A new session started (the Host made `runId`): show it. */
  onStarted: (runId: string) => void
  /** The pane moved off `runId` (stop streaming it unless shown elsewhere). */
  onLeft?: (runId: string) => void
}

const NO_ENTRIES: StreamEntry[] = []
const NO_PROMPTS: PermissionRequest[] = []

export function createRunSource(
  session: ControllerSession,
  opts: RunSourceOptions,
): RunSource & { markSeen: () => void; dispose: () => void } {
  const { t } = useI18n()
  const store = session.runStore
  const st = store.state
  const has = (f: Parameters<typeof hostHas>[1]) => hostHas(session.hostFeatures.value, f)

  const runId = computed(() => opts.runId.value)
  const view = computed(() => (runId.value ? (st.runs[runId.value] ?? null) : null))
  const info = computed(() => (runId.value ? (st.runList.find((r) => r.id === runId.value) ?? null) : null))

  function notice(msg: string): void {
    st.notice = msg
  }
  function noticeFor(reason: string | null | undefined): void {
    notice(
      reason === 'connection_lost' || reason === 'disconnected'
        ? t('controller.app.connectionLost')
        : reason
          ? session.friendlyNotice(reason)
          : t('controller.app.hostRejected'),
    )
  }

  // ── open / follow the run ──────────────────────────────────────────────────
  const offRetain = store.retainRuns(() => (runId.value ? [runId.value] : []))

  /** Stream `id` (history from the cache's cursor) — on show and on every
   * reconnect the session re-opens what the layout lists. */
  function open(id: string): void {
    store.clearAttention(id)
    session.conn.value?.openRun(id, store.historyQuery(id))
  }

  watch(
    [runId, opts.active] as const,
    ([id, active], prev) => {
      const [prevId] = prev ?? [null, false]
      // The pane the user works in binds the store (quota, file viewer, the
      // Host's composer meta); the other one keeps its transcript (retained).
      if (id && (active || !st.activeRunId) && st.activeRunId !== id) store.setActiveRun(id)
      if (id && id !== prevId) open(id)
      if (prevId && prevId !== id) opts.onLeft?.(prevId)
    },
    { immediate: true },
  )

  // A finished run on screen is seen (the Host keeps it for every device) —
  // also one that finished while the tab was hidden, once it is back.
  function markSeen(): void {
    const row = info.value
    if (!row || !has('seen') || !pageVisible.value) return
    if (isUnread(row, true)) session.send(runSeenCmd(row.id))
  }
  watch(() => [info.value, pageVisible.value] as const, markSeen)

  // ── selection (engine / model / permission / account) ──────────────────────
  // What the user picked here, over what the Host last reported for the run.
  const local = ref<Partial<RunSelection>>({})
  watch(runId, () => {
    local.value = {}
  })
  const selection = computed<RunSelection>(() => {
    const id = runId.value
    const host = id ? (st.metaByRun[id] ?? (st.activeRunId === id ? st.runMeta : {})) : {}
    return {
      engine: local.value.engine ?? host.engine ?? info.value?.engine ?? '',
      model: local.value.model ?? host.model ?? '',
      permissionMode: local.value.permissionMode ?? host.permissionMode ?? '',
      claudeAccountId: host.claudeAccountId ?? local.value.claudeAccountId ?? '',
    }
  })

  function select(patch: Partial<RunSelection>): void {
    const id = runId.value
    if ('claudeAccountId' in patch) {
      // Switching account is real work on the Host (transcript mirroring): send
      // it and let its `run_meta` decide what landed, as the phone does.
      if (id) session.send(setRunMetaCmd(id, { claudeAccountId: patch.claudeAccountId ?? '' }))
      else local.value = { ...local.value, claudeAccountId: patch.claudeAccountId }
    }
    const { claudeAccountId: _account, ...rest } = patch
    if (!Object.keys(rest).length) return
    local.value = { ...local.value, ...rest }
    if (id) {
      const s = selection.value
      session.send(setRunMetaCmd(id, { engine: s.engine, model: s.model, permissionMode: s.permissionMode }))
    }
  }

  // ── sending ─────────────────────────────────────────────────────────────────
  const sending = ref(false)
  const status = computed(() => view.value?.status ?? info.value?.status ?? null)
  const running = computed(() => status.value === 'running')

  function sendTurn(turn: RunTurnInput): Promise<boolean> {
    const id = runId.value
    const s = selection.value
    const input = {
      text: turn.text,
      engine: s.engine || undefined,
      model: s.model || undefined,
      permissionMode: s.permissionMode || undefined,
      mentions: turn.mentions,
      attachments: turn.attachments,
      overrideBudget: turn.overrideBudget,
    }
    const images = turn.attachments
      .filter((a) => a.mime.startsWith('image/'))
      .map((a) => ({ media_type: a.mime, data: a.data_base64 }))
    return new Promise((resolve) => {
      if (!id) {
        const projectId = opts.projectId.value
        if (!projectId) return resolve(false)
        const sent = session.send(newSessionCmd(projectId, input), (accepted, reason, newRunId) => {
          sending.value = false
          if (!accepted || !newRunId) {
            noticeFor(reason)
            return resolve(false)
          }
          store.setActiveRun(newRunId)
          store.pushUser(newRunId, turn.text, images)
          session.refreshRuns()
          opts.onStarted(newRunId)
          resolve(true)
        })
        sending.value = sent
        if (!sent) {
          notice(t('controller.app.notConnected'))
          resolve(false)
        }
        return
      }
      // Offline: the session's outbox sends it on reconnect.
      if (!session.conn.value?.isActive) {
        session.outbox.enqueue({ runId: id, text: turn.text, mentions: turn.mentions, attachments: turn.attachments })
        return resolve(true)
      }
      const sent = session.send(sendTurnCmd(id, input, running.value), (accepted, reason) => {
        sending.value = false
        if (!accepted) {
          noticeFor(reason)
          return resolve(false)
        }
        // Echo only once the Host took it (a reconnect race must not show a
        // turn it never saw).
        store.pushUser(id, turn.text, images)
        resolve(true)
      })
      sending.value = sent
      if (!sent) {
        notice(t('controller.app.notConnected'))
        resolve(false)
      }
    })
  }

  // ── history paging ──────────────────────────────────────────────────────────
  function loadOlder(): void {
    const id = runId.value
    const cursor = id ? store.requestOlder(id) : null
    if (!id || !cursor) return
    if (!session.send(requestHistoryCmd(id, cursor))) store.olderFailed(id)
  }

  const entries = computed<StreamEntry[]>(() => view.value?.entries ?? NO_ENTRIES)
  const projectFiles = computed<string[]>(() => {
    const id = runId.value
    if (!id) return []
    return st.filesByRun[id] ?? (st.activeRunId === id ? st.projectFiles : [])
  })

  const accountChoices = computed<RunAccountChoice[]>(() =>
    st.claudeAccountChoices.map((a) => ({ id: a.id, label: a.label, email: a.email ?? null, isDefault: !!a.is_default })),
  )

  return {
    runId,
    projectId: computed(() => opts.projectId.value),
    title: computed(() => info.value?.title?.trim() || null),
    entries,
    status,
    running,
    sending,
    permissionQueue: computed(() => (runId.value ? (st.pendingQueues[runId.value] ?? NO_PROMPTS) : NO_PROMPTS)),
    historyLoading: computed(() => !!runId.value && !view.value?.historyDone && !entries.value.length),
    hasOlder: computed(() => !!view.value?.hasOlder),
    loadingOlder: computed(() => !!view.value?.loadingOlder),
    loadOlder,
    contextTokens: computed(() => view.value?.contextTokens ?? 0),
    contextModel: computed(() => mergeContextModel(view.value?.model ?? null, selection.value.model)),
    rateLimit: computed(() => view.value?.rateLimit ?? null),
    attention: computed(() => (runId.value ? (st.attentionByRun[runId.value] ?? []) : [])),
    slashCommands: computed(() => st.slashCommands.map((c) => c.name)),
    projectFiles,
    requestFiles() {
      const id = runId.value
      if (id) session.send(listProjectFilesCmd(id))
    },
    selection,
    select,
    accountChoices,
    allowAlways: (req) => webAllowAlways(req, has('remember')),
    send: (turn: RunTurn) => sendTurn({ ...turn, attachments: [] }),
    sendTurn,
    cancel() {
      const id = runId.value
      if (id && !session.send(cancelRunCmd(id))) notice(t('controller.app.notConnected'))
    },
    respond(req: PermissionRequest, decision: PermissionDecision, answers?: PermissionAnswers) {
      if (!session.send(respondPermissionCmd(req.run_id, req.request_id, decision, answers))) {
        notice(t('controller.app.notConnected'))
      }
    },
    markSeen,
    dispose() {
      offRetain()
      if (runId.value) opts.onLeft?.(runId.value)
    },
  }
}

/** A PermissionPrompt answer through a source. */
export function answerPrompt(
  source: Pick<RunSource, 'respond'>,
  req: PermissionRequest,
  decision: 'allow' | 'deny',
  remember: boolean,
): void {
  source.respond(req, wireDecision(decision, remember))
}
