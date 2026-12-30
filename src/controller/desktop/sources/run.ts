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
import { computed, onScopeDispose, ref, watch, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { remoteContextModel } from '@/lib/remoteContextModel'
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
  FEATURE_PRE_START_ENGINE,
  FEATURE_SETTINGS_DRIVEN_RUNS,
  hostHas,
  listProjectFilesCmd,
  newSessionCmd,
  prewarmRunCmd,
  releasePrewarmCmd,
  requestHistoryCmd,
  respondPermissionCmd,
  runPromptIndexCmd,
  runSeenCmd,
  sendTurnCmd,
  setRunEngineCmd,
  setRunMetaCmd,
  setRunModelPinCmd,
} from '../../protocol'
import type { PromptIndexKind } from '../../protocol'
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

/** What the web pane has on top of the shared port: the whole-session
 * prompt index and a window opened in the middle of the log. */
export interface WebRunExtras {
  hasNewer: Readonly<Ref<boolean>>
  loadingNewer: Readonly<Ref<boolean>>
  loadNewer(): void
  /** A mid-log window is shown instead of the latest. */
  jumped: Readonly<Ref<boolean>>
  jumping: Readonly<Ref<boolean>>
  jumpTo(offset: number): Promise<boolean>
  leaveJump(): void
  /** The latest window's entries (side panels keep reading these). */
  latestEntries: Readonly<Ref<StreamEntry[]>>
  shownStart: Readonly<Ref<number | null>>
  latestStart: Readonly<Ref<number | null>>
  promptIndex: Readonly<Ref<PromptIndexKind | null>>
}

const NO_ENTRIES: StreamEntry[] = []
const NO_PROMPTS: PermissionRequest[] = []

export function createRunSource(
  session: ControllerSession,
  opts: RunSourceOptions,
): RunSource & WebRunExtras & { markSeen: () => void; dispose: () => void; hasSettingsDriven: Readonly<Ref<boolean>> } {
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
    requestPromptIndex(id)
  }

  // ── the whole session's prompts (host feature `prompt_index`) ──────────────
  function requestPromptIndex(id: string | null = runId.value): void {
    if (id && has('prompt_index')) session.send(runPromptIndexCmd(id))
  }
  // A prompt that arrived live (typed here or on the desktop) is not in the
  // index yet: ask again once the turn settled in the log. Reconnects re-open
  // the run, which asks again too.
  let indexTimer: ReturnType<typeof setTimeout> | null = null
  watch(
    () => view.value?.entries.length ?? 0,
    (len, prev) => {
      const v = view.value
      if (!v || !has('prompt_index') || len <= (prev ?? 0) || !v.historyDone) return
      // Only what arrived live: a (re)loaded window is what the index read.
      if (!v.entries.slice(Math.max(prev ?? 0, v.historyEntries)).some((e) => e.kind === 'user')) return
      if (indexTimer) clearTimeout(indexTimer)
      indexTimer = setTimeout(() => {
        indexTimer = null
        requestPromptIndex()
      }, 1500)
    },
  )
  onScopeDispose(() => {
    if (indexTimer) clearTimeout(indexTimer)
  })

  watch(
    [runId, opts.active] as const,
    ([id, active], prev) => {
      const [prevId] = prev ?? [null, false]
      // The pane the user works in binds the store (quota, file viewer, the
      // Host's composer meta); the other one keeps its transcript (retained).
      if (id && (active || !st.activeRunId) && st.activeRunId !== id) store.setActiveRun(id)
      if (id && id !== prevId) open(id)
      if (prevId && prevId !== id) {
        // Coming back to a session lands on its latest, as on the desktop.
        store.leaveJump(prevId)
        opts.onLeft?.(prevId)
      }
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

  // ── selection (permission mode; engine/model/account are settings-driven) ──
  const hasSettingsDriven = computed(() => has(FEATURE_SETTINGS_DRIVEN_RUNS))

  const local = ref<Partial<RunSelection>>({})
  watch(runId, () => {
    local.value = {}
  })
  const modelPin = computed<string | null>(() => {
    const id = runId.value
    const host = id ? (st.metaByRun[id] ?? (st.activeRunId === id ? st.runMeta : {})) : {}
    return host.modelPin ?? null
  })
  const defaultEngine = computed<string | null>(() => {
    const id = runId.value
    const host = id ? (st.metaByRun[id] ?? (st.activeRunId === id ? st.runMeta : {})) : {}
    return host.defaultEngine ?? null
  })
  const defaultModel = computed<string | null>(() => {
    const id = runId.value
    const host = id ? (st.metaByRun[id] ?? (st.activeRunId === id ? st.runMeta : {})) : {}
    return host.defaultModel ?? null
  })
  const allowedTools = computed<string[] | null>(() => {
    const id = runId.value
    const host = id ? (st.metaByRun[id] ?? (st.activeRunId === id ? st.runMeta : {})) : {}
    return host.allowedTools ?? null
  })
  const selection = computed<RunSelection>(() => {
    const id = runId.value
    const host = id ? (st.metaByRun[id] ?? (st.activeRunId === id ? st.runMeta : {})) : {}
    return {
      engine: host.engine ?? info.value?.engine ?? '',
      model: host.model ?? '',
      permissionMode: local.value.permissionMode ?? host.permissionMode ?? '',
      claudeAccountId: host.claudeAccountId ?? '',
    }
  })

  function select(patch: Partial<RunSelection>): void {
    const id = runId.value
    // Only permissionMode is writable from the web; engine/model/account follow
    // desktop Settings (or are ignored by older hosts anyway).
    if ('permissionMode' in patch && patch.permissionMode !== undefined) {
      local.value = { ...local.value, permissionMode: patch.permissionMode }
      if (id) session.send(setRunMetaCmd(id, { permissionMode: patch.permissionMode }))
    }
  }

  function selectModelPin(model: string | null): void {
    const id = runId.value
    if (!id) return
    session.send(setRunModelPinCmd(id, model), (accepted, reason) => {
      if (!accepted) {
        st.notice = reason
          ? session.friendlyNotice(reason)
          : t('controller.app.hostRejected')
      }
    })
  }

  function selectEngine(engine: string | null): void {
    const id = runId.value
    if (!id || !has(FEATURE_PRE_START_ENGINE)) return
    session.send(setRunEngineCmd(id, engine), (accepted, reason) => {
      if (!accepted) {
        st.notice = reason
          ? session.friendlyNotice(reason)
          : t('controller.app.hostRejected')
      }
    })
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
      // A turn goes out from the latest: leave a window opened mid-log.
      store.leaveJump(id)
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
  function loadNewer(): void {
    const id = runId.value
    const cursor = id ? store.requestNewer(id) : null
    if (!id || !cursor) return
    if (!session.send(requestHistoryCmd(id, cursor))) store.newerFailed(id)
  }
  /** Open a window at a prompt's record (`offset`, from the prompt index).
   * Resolves once it landed (true) or was given up (false). */
  function jumpTo(offset: number): Promise<boolean> {
    const id = runId.value
    const cursor = id && has('prompt_index') ? store.requestJump(id, offset) : null
    if (!id || !cursor) return Promise.resolve(false)
    if (!session.send(requestHistoryCmd(id, cursor))) {
      store.jumpFailed(id)
      return Promise.resolve(false)
    }
    return new Promise((resolve) => {
      const stop = watch(
        () => st.runs[id]?.jumpPending,
        (pending) => {
          if (pending === offset) return
          stop()
          resolve(pending === null || pending === undefined)
        },
      )
    })
  }

  const jump = computed(() => view.value?.jump ?? null)
  /** What the transcript shows: the mid-log window, else the latest. */
  const entries = computed<StreamEntry[]>(() => jump.value?.entries ?? view.value?.entries ?? NO_ENTRIES)
  const latestEntries = computed<StreamEntry[]>(() => view.value?.entries ?? NO_ENTRIES)
  const projectFiles = computed<string[]>(() => {
    const id = runId.value
    if (!id) return []
    return st.filesByRun[id] ?? (st.activeRunId === id ? st.projectFiles : [])
  })

  const projectDirs = computed<string[]>(() => {
    const id = runId.value
    if (!id) return []
    return st.dirsByRun[id] ?? []
  })

  const fileStatuses = computed<Record<string, string>>(() => {
    const id = runId.value
    if (!id) return {}
    return st.fileStatusByRun[id] ?? {}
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
    hasOlder: computed(() => (jump.value ? jump.value.window.hasOlder : !!view.value?.hasOlder)),
    loadingOlder: computed(() => (jump.value ? jump.value.loadingOlder : !!view.value?.loadingOlder)),
    loadOlder,
    hasNewer: computed(() => !!jump.value?.hasNewer),
    loadingNewer: computed(() => !!jump.value?.loadingNewer),
    loadNewer,
    jumped: computed(() => !!jump.value),
    jumping: computed(() => view.value?.jumpPending != null),
    jumpTo,
    leaveJump() {
      if (runId.value) store.leaveJump(runId.value)
    },
    latestEntries,
    /** Where the shown window starts in the log (null: not paged). */
    shownStart: computed(() => jump.value?.window.start ?? view.value?.window?.start ?? null),
    latestStart: computed(() => view.value?.window?.start ?? null),
    promptIndex: computed(() => (has('prompt_index') ? (view.value?.promptIndex ?? null) : null)),
    contextTokens: computed(() => view.value?.contextTokens ?? 0),
    contextModel: computed(() =>
      remoteContextModel(view.value?.model ?? null, running.value, info.value?.model, modelPin.value, selection.value.model),
    ),
    rateLimit: computed(() => view.value?.rateLimit ?? null),
    attention: computed(() => (runId.value ? (st.attentionByRun[runId.value] ?? []) : [])),
    slashCommands: computed(() => st.slashCommands.map((c) => c.name)),
    projectFiles,
    projectDirs,
    fileStatuses,
    requestFiles() {
      const id = runId.value
      if (id) session.send(listProjectFilesCmd(id))
    },
    selection,
    select,
    modelPin,
    selectModelPin,
    selectEngine,
    defaultEngine,
    defaultModel,
    allowedTools,
    hasSettingsDriven,
    accountChoices,
    allowAlways: (req) => webAllowAlways(req, has('remember')),
    send: (turn: RunTurn) => sendTurn({ ...turn, attachments: [] }),
    sendTurn,
    prewarm(id: string) {
      if (has('prewarm')) session.send(prewarmRunCmd(id, selection.value.permissionMode || null))
    },
    releasePrewarm(id: string) {
      if (has('prewarm')) session.send(releasePrewarmCmd(id))
    },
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
      if (runId.value) {
        store.leaveJump(runId.value)
        opts.onLeft?.(runId.value)
      }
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
