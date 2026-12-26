/**
 * The Controller session: the ONE relay connection, the stores fed by it and the
 * pairing flow (link → OTP / stored token → session). `Root.vue` creates it once
 * and provides it; the phone layout (`App.vue`) and the desktop-browser layout
 * (`desktop/DesktopApp.vue`) both consume it, so switching layouts across the
 * 1024px breakpoint keeps the connection, the stores and pending acks.
 *
 * Screen state (open tab, editors, history layers…) stays in each layout. A
 * layout that keeps such state resets it through {@link ControllerSession.onReset};
 * a layout that needs frames beyond what the stores keep subscribes with
 * {@link ControllerSession.onFrame} rather than editing the fan-out here.
 *
 * What does not depend on the layout lives here too: the re-pull after every
 * accepted gate, the stream-gap backfill, push visibility and service-worker
 * taps, the offline outbox and the `?run=` / `?open=todo` boot links. Where such
 * behaviour has to SHOW something (a run, the inbox, a todo) it asks the layout
 * on screen through {@link SessionLayout} ({@link ControllerSession.setLayout}).
 */
import {
  computed,
  inject,
  ref,
  shallowRef,
  watch,
  type ComputedRef,
  type InjectionKey,
  type Ref,
  type ShallowRef,
} from 'vue'
import { useI18n } from 'vue-i18n'
import { hostErrorKey } from '@/lib/controllerHostErrors'
import type { ThreadProvider } from '@/lib/providerOf'
import { isRunning as runIsRunning } from '@/lib/remoteDashboard'
import {
  focusOpenFromMessage,
  focusOpenFromSearch,
  quotaOpenFromMessage,
  quotaOpenFromSearch,
  runOpenFromMessage,
  runOpenFromSearch,
  withoutFocusOpen,
  withoutRunOpen,
  type FocusOpen,
} from '@/lib/remotePush'
import { createConductorStore } from './conductorStore'
import type { SecretSource } from './connection'
import { createConnection, type ControllerConnectionLike } from './connectionFactory'
import { createDataStore, type SendCommand } from './dataStore'
import { createFileStore } from './fileStore'
import { isGoneRun, markGoneRun, unmarkGoneRuns } from './goneRuns'
import { useControllerErrors } from './focusErrors'
import type { LoginGrant } from './login'
import { createMentionsStore } from './mentionsStore'
import { createOutbox, type OutboxEntry } from './outbox'
import { createMyPrStore } from './myPrStore'
import { createPrStore } from './prStore'
import {
  hostHas,
  listPendingCmd,
  listProjectsCmd,
  listRunsCmd,
  parseSessionLink,
  requestHistoryCmd,
  sendTurnCmd,
  type SessionLinkPayload,
  type StreamPayload,
} from './protocol'
import { createPushStore } from './pushStore'
import { createQuotaContext } from './quotaContext'
import { createRunStore } from './runStore'
import * as tokenStore from './sessionTokenStore'
import { createSlackStore } from './slackStore'
import { setAppearance } from './appearance'

/** Which screen the pairing flow is on. `session` = paired (or re-attaching). */
export type ControllerPhase = 'link' | 'otp' | 'session'

export type StreamKind = StreamPayload['kind']
export type FrameOf<K extends StreamKind> = Extract<StreamPayload, { kind: K }>

/** Why a layout's screen state should be dropped: a new connection is being
 * built (`connect`) or the device forgot its pairing (`disconnect`). */
export type ResetReason = 'connect' | 'disconnect'

export interface ControllerSessionState {
  phase: Ref<ControllerPhase>
  /** The link being paired / re-attached; null on link entry. */
  link: Ref<SessionLinkPayload | null>
}

/** How a run is to be shown (see {@link SessionLayout.showRun}). */
export type ShowRunReason =
  /** The first landing after pairing on the link's run (no navigation step). */
  | 'land'
  /** A `?run=<id>` notification window, on its first gate (as a tap in a list). */
  | 'boot'
  /** A notification tapped while the app is open (the run may already show). */
  | 'tap'

/** The composer state of a run on screen, for an outbox send. */
export interface ComposerState {
  engine?: string
  model?: string
  permissionMode: string
  /** The run is executing (a turn goes in as a chat message). */
  running: boolean
}

/** What the layout on screen tells the session (registered with
 * {@link ControllerSession.setLayout}). */
export interface SessionLayout {
  /** The runs on screen whose stream must keep flowing: re-opened after a
   * reconnect, backfilled after a stream gap, waited on by the outbox. Read
   * reactively. */
  openRunIds(): readonly string[]
  /** Show a run. */
  showRun(runId: string, reason: ShowRunReason): void
  /** A notification asked for the Inbox (the phone's first tab). */
  showInbox(): void
  /** A reminder / `?open=todo` link: the todo list, then `todoId` if given.
   * Called once the Host is ready and serves data. */
  showTodo(todoId: string | null): void
  /** Composer state of `runId` if it is on screen (null otherwise). */
  composerFor?(runId: string): ComposerState | null
  /** An outbox turn was accepted for `runId` (on screen: it now runs). */
  onOutboxStarted?(runId: string): void
  /** The page came back on screen, before the session's catch-up. */
  onVisible?(): void
  /** The Host does not have `runId` (deleted): close it and show the run list
   * instead. Nothing is sent for it (the Host would refuse that too). */
  closeRun?(runId: string): void
}

/** The offline message queue (B6): turns typed while disconnected, sent in
 * order per run once the connection and a fresh run list are back. */
export interface SessionOutbox {
  entries: Readonly<Ref<OutboxEntry[]>>
  enqueue: (entry: Omit<OutboxEntry, 'id' | 'queuedAt' | 'status'>) => void
  cancel: (id: string) => void
}

export interface ControllerSession {
  /** The live connection (null before a link, after Disconnect). */
  conn: ShallowRef<ControllerConnectionLike | null>
  state: ControllerSessionState
  /** `conn.sendCommand`, false while not connected. */
  send: SendCommand
  /** What the Host advertised; null until the session token arrives. */
  hostFeatures: ComputedRef<string[] | null>
  runStore: ReturnType<typeof createRunStore>
  dataStore: ReturnType<typeof createDataStore>
  pushStore: ReturnType<typeof createPushStore>
  prStore: ReturnType<typeof createPrStore>
  myPrStore: ReturnType<typeof createMyPrStore>
  conductorStore: ReturnType<typeof createConductorStore>
  fileStore: ReturnType<typeof createFileStore>
  mentionsStore: ReturnType<typeof createMentionsStore>
  slackStore: ReturnType<typeof createSlackStore>
  quotaCtx: ReturnType<typeof createQuotaContext>
  errors: ReturnType<typeof useControllerErrors>
  /** The engine the quota surfaces mark as in use (the open run's, else null).
   * The phone points it at its composer selection. */
  quotaEngine: ShallowRef<() => string | null>
  /** Whether the next accepted gate should land on the link's run (a link just
   * scanned) rather than wherever the device was. The session reads and clears
   * it on the gate ({@link SessionLayout.showRun} with `land`). */
  landOnLinkRun: boolean
  /** Pairing screen helpers, derived from the connection. */
  pairing: {
    shortFingerprint: ComputedRef<string>
    connecting: ComputedRef<boolean>
    error: ComputedRef<string | null>
  }
  /** Re-attach with a stored token on first mount (idempotent: a layout
   * mounted again after a breakpoint switch does not re-dial). */
  boot: () => void
  /** A link parsed (hash / paste): connect now so the desktop shows its OTP. */
  onLink: (payload: SessionLinkPayload) => void
  /** Password login succeeded. */
  onGranted: (grant: LoginGrant) => void
  /** The user submitted an OTP (safe to retry). */
  submitOtp: (otp: string) => void
  /** The OTP screen's "Use another link". */
  useOtherLink: () => void
  /** Forget this device's pairing and go back to link entry. */
  disconnect: () => void
  /** Close the connection for good (the app is going away). */
  close: () => void
  /** Subscribe to frames of one kind (`'*'`: every frame), after the stores
   * applied them. Returns the unsubscribe function. */
  onFrame: {
    <K extends StreamKind>(kind: K, cb: (payload: FrameOf<K>) => void): () => void
    (kind: '*', cb: (payload: StreamPayload) => void): () => void
  }
  /** Register a layout's screen-state reset. Returns the unregister function. */
  onReset: (cb: (reason: ResetReason) => void) => () => void
  /** Point the quota surfaces at `fn`. The disposer restores the previous engine
   * only if `fn` is still the current one. */
  setQuotaEngine: (fn: () => string | null) => () => void
  /** Register the layout on screen. Requests made while none was registered are
   * delivered to it. The disposer unregisters it only if it is still current. */
  setLayout: (layout: SessionLayout) => () => void
  /** Re-pull the run and project lists. */
  refreshRuns: () => void
  /** Re-pull the run list and every open permission prompt. */
  syncInbox: () => void
  /** Re-pull the lists behind the badges (todos, PRs, mentions) the Host serves. */
  loadBadges: () => void
  /** A raw Host error code in words. */
  friendlyNotice: (raw: string) => string
  outbox: SessionOutbox
}

export const CONTROLLER_SESSION_KEY: InjectionKey<ControllerSession> = Symbol('controller-session')

/** The session `Root.vue` provides. */
export function useControllerSession(): ControllerSession {
  const session = inject(CONTROLLER_SESSION_KEY, null)
  if (!session) throw new Error('useControllerSession() outside the Controller root')
  return session
}

/** Parse a session link from the URL hash (mirrors LinkEntryView), or null. */
function parseHashLink(): SessionLinkPayload | null {
  const hash = window.location.hash.replace(/^#/, '')
  if (!hash) return null
  try {
    return parseSessionLink(hash.includes('=') || hash.startsWith('{') ? hash : decodeURIComponent(hash))
  } catch {
    return null
  }
}

/** Build the session. Call from a component's setup (it uses `useI18n` and
 * watchers that live as long as that component). */
export function createControllerSession(): ControllerSession {
  const { t, te } = useI18n()
  const errors = useControllerErrors()

  const conn = shallowRef<ControllerConnectionLike | null>(null)
  const send: SendCommand = (cmd, onAck) => conn.value?.sendCommand(cmd, onAck) ?? false
  const phase = ref<ControllerPhase>('link')
  const link = ref<SessionLinkPayload | null>(null)
  const hostFeatures = computed(() => conn.value?.state.hostFeatures.value ?? null)

  /** A PR action's refusal: the PR tab's own codes, else the shared wording. */
  function describePrError(reason: string | null): string {
    if (reason && te(`controller.prs.errors.${reason}`)) return t(`controller.prs.errors.${reason}`)
    return errors.describe(reason)
  }
  /** A mentions action's refusal. */
  function describeMentionsError(reason: string | null): string {
    if (reason && te(`controller.mentions.errors.${reason}`)) return t(`controller.mentions.errors.${reason}`)
    return errors.describe(reason)
  }
  /** A slack action's refusal. */
  function describeSlackError(reason: string | null, provider?: ThreadProvider): string {
    const discordKey = `controller.slack.discord.errors.${reason}`
    if (reason && provider === 'discord' && te(discordKey)) return t(discordKey)
    if (reason && te(`controller.slack.errors.${reason}`)) return t(`controller.slack.errors.${reason}`)
    const key = hostErrorKey(reason)
    if (key) return t(key)
    return errors.describe(reason)
  }

  // A catch-up whose cached window could not be read asks for a fresh tail.
  const store = createRunStore({
    refetch: (id, cursor) => send(requestHistoryCmd(id, cursor)),
  })
  // Todo / Note / project-switch screens (FEATURE_DATA).
  const data = createDataStore(send, errors.describe)
  // Web Push (host feature `push`): this device's notification switch.
  const push = createPushStore(send)
  // PR tab (host feature `pr`): the desktop PR Inbox and its review actions.
  const prs = createPrStore(send, describePrError)
  // My PRs tab (host feature `my_prs`): the user's own open PRs.
  const myPrs = createMyPrStore(send, errors.describe)
  // A conductor's workers (host feature `conductor_workers`).
  const conductors = createConductorStore(send)
  // B3: the session's file viewer / changed files.
  const files = createFileStore(
    send,
    () => store.state.activeRunId,
    () => hostHas(hostFeatures.value, 'file_read'),
  )
  const quotaEngine = shallowRef<() => string | null>(() =>
    store.state.activeRunId ? store.state.runMeta.engine || null : null,
  )
  // P17: quota for the pills, the cards and the quota sheet.
  const quota = createQuotaContext(store.state, () => quotaEngine.value(), send)
  // GitHub Mentions (host feature `mentions`).
  const mentions = createMentionsStore(send, describeMentionsError)
  // Slack Threads (host feature `slack_threads`).
  const slack = createSlackStore(send, describeSlackError)

  // ── frame and reset subscribers ─────────────────────────────────────────────
  const frameSubs = new Map<string, Set<(p: StreamPayload) => void>>()
  function onFrame(kind: string, cb: (p: never) => void): () => void {
    let subs = frameSubs.get(kind)
    if (!subs) frameSubs.set(kind, (subs = new Set()))
    const fn = cb as (p: StreamPayload) => void
    subs.add(fn)
    return () => subs.delete(fn)
  }
  function emitFrame(p: StreamPayload): void {
    for (const key of [p.kind, '*']) {
      for (const cb of frameSubs.get(key) ?? []) {
        try {
          cb(p)
        } catch (err) {
          console.error(err)
        }
      }
    }
  }
  const resetSubs = new Set<(reason: ResetReason) => void>()
  function onReset(cb: (reason: ResetReason) => void): () => void {
    resetSubs.add(cb)
    return () => resetSubs.delete(cb)
  }

  function resetStores(): void {
    store.reset()
    data.reset()
    prs.reset()
    myPrs.reset()
    conductors.reset()
    files.reset()
    mentions.reset()
    slack.reset()
  }

  /** Every frame from the Host, into every store, then to subscribers. */
  function applyFrame(p: StreamPayload): void {
    store.apply(p)
    data.apply(p)
    push.apply(p)
    prs.apply(p)
    myPrs.apply(p)
    conductors.apply(p)
    // Workers are not in the run list: their status comes with their conductor's.
    if (p.kind === 'conductor_workers') {
      for (const w of p.workers) {
        const view = store.state.runs[w.id]
        if (view && view.status !== w.run_status) view.status = w.run_status
      }
    }
    files.apply(p)
    mentions.apply(p)
    slack.apply(p)
    if (p.kind === 'appearance') setAppearance(p)
    emitFrame(p)
  }

  // ── layout hooks ─────────────────────────────────────────────────────────────
  const layout = shallowRef<SessionLayout | null>(null)
  /** Requests that need a layout, waiting for one to register. */
  let pendingForLayout: ((l: SessionLayout) => void)[] = []
  function withLayout(fn: (l: SessionLayout) => void): void {
    if (layout.value) fn(layout.value)
    else pendingForLayout.push(fn)
  }
  function setLayout(l: SessionLayout): () => void {
    layout.value = l
    const pending = pendingForLayout
    pendingForLayout = []
    for (const fn of pending) fn(l)
    return () => {
      if (layout.value === l) layout.value = null
    }
  }
  const openRunIds = (): readonly string[] => layout.value?.openRunIds() ?? []

  function setQuotaEngine(fn: () => string | null): () => void {
    const previous = quotaEngine.value
    quotaEngine.value = fn
    return () => {
      if (quotaEngine.value === fn) quotaEngine.value = previous
    }
  }

  const has = (feature: Parameters<typeof hostHas>[1]) => hostHas(hostFeatures.value, feature)
  const ready = (): boolean =>
    conn.value?.state.status.value === 'connected' && conn.value?.state.auth.value === 'authenticated'

  /** Map a raw host error code to a friendly translated message. */
  function friendlyNotice(raw: string): string {
    const key = hostErrorKey(raw)
    if (key) return t(key)
    if (te(`controller.errors.${raw}`)) return t(`controller.errors.${raw}`)
    // Unknown code: show generic message with the raw code as secondary text
    return `${t('controller.app.hostRejected')} (${raw})`
  }

  // ── re-pulls ────────────────────────────────────────────────────────────────
  function refreshRuns(): void {
    // The reply re-sends every active liveness notice.
    if (conn.value?.isActive) store.clearAttention()
    conn.value?.sendCommand(listRunsCmd())
    conn.value?.sendCommand(listProjectsCmd())
  }

  /** Re-pull every open prompt (live ones that fired while this device was away
   * went nowhere) plus the run list. */
  function syncInbox(): void {
    const c = conn.value
    if (!c) return
    refreshRuns()
    // An older Host has no `list_pending`: live prompts are all it can offer.
    if (!has('inbox')) return
    // One sync at a time; the one in flight covers this request too.
    const token = store.beginPendingSync()
    if (token === null) return
    const sent = c.sendCommand(listPendingCmd(), (accepted) => store.endPendingSync(token, accepted))
    if (!sent) store.endPendingSync(token, false)
  }

  function loadBadges(): void {
    if (has('data')) data.loadTodos()
    if (has('pr')) prs.load()
    if (has('my_prs')) myPrs.load()
    if (has('mentions')) mentions.load()
  }

  // ── boot links: `?run=<id>` / `?open=todo` (consumed once) ─────────────────
  // A tapped run-summary notification opened a new window with ?run=<id>: land
  // there on the first gate. A reload must not re-open it, so it leaves the URL.
  let bootRunId: string | null = runOpenFromSearch(window.location.search)
  if (bootRunId) history.replaceState(history.state, '', withoutRunOpen(window.location.href))
  // A tapped reminder: the worker posts `devdy:open-todo` to an open window, or
  // opens one on `?open=todo&todo=<id>`. Shown once the session is usable.
  const focusOpen = ref<FocusOpen | null>(focusOpenFromSearch(window.location.search))
  // A tapped quota alert (`?open=quota` / `devdy:open-quota`): the quota sheet.
  const quotaOpen = ref(quotaOpenFromSearch(window.location.search))
  if (focusOpen.value || quotaOpen.value) history.replaceState(history.state, '', withoutFocusOpen(window.location.href))
  watch(
    () => [focusOpen.value, ready(), hostFeatures.value] as const,
    ([target, isReady, features]) => {
      if (!target || !isReady || features === null) return
      focusOpen.value = null
      if (!has('data')) return
      withLayout((l) => l.showTodo(target.todoId))
    },
  )

  watch(
    () => [quotaOpen.value, ready()] as const,
    ([open, isReady]) => {
      if (!open || !isReady) return
      quotaOpen.value = false
      quota.sheetOpen.value = true
    },
  )

  // ── offline outbox (B6) ─────────────────────────────────────────────────────
  const outboxModule = createOutbox()
  const outboxEntries = ref<OutboxEntry[]>([])
  function syncOutbox(): void {
    outboxEntries.value = outboxModule.peek().map((e) => ({ ...e }))
  }
  // After a reconnect, wait for a fresh run list before judging which queued
  // runs still exist; a run that went away keeps its messages, never re-targeted.
  let outboxAwaitingRunList = true
  // How long to wait before re-asking about a message the Host still delivers.
  const OUTBOX_IN_FLIGHT_RETRY_MS = 1500
  // Runs whose send was refused this connection: retried after the next reconnect.
  const outboxPaused = new Set<string>()
  // Runs a queued turn already (re)started this connection: the rest of their
  // queue goes in as chat messages.
  const outboxStarted = new Set<string>()

  function outboxRunKnown(id: string): boolean {
    return store.state.runList.some((r) => r.id === id) || id in conductors.state.parentOf
  }

  /** Send what the outbox holds: per run, in order, one at a time — each waits
   * for the previous one's ack. A run on screen waits for its (B5) history
   * catch-up first so the echo lands after what the Host already has. */
  function pumpOutbox(): void {
    if (!conn.value?.isActive || outboxAwaitingRunList || outboxModule.size() === 0) return
    const orphaned = outboxModule.reconcile(outboxRunKnown)
    if (orphaned) store.state.notice = t('controller.composer.outboxOrphaned', orphaned)
    const onScreen = openRunIds()
    for (const id of outboxModule.runIds()) {
      if (outboxPaused.has(id)) continue
      if (onScreen.includes(id) && !store.state.runs[id]?.historyDone) continue
      const entry = outboxModule.next(id)
      if (entry) sendOutboxEntry(entry)
    }
    syncOutbox()
  }

  function sendOutboxEntry(entry: OutboxEntry): void {
    const id = entry.runId
    const composer = layout.value?.composerFor?.(id) ?? null
    const isRunning =
      outboxStarted.has(id) ||
      (composer ? composer.running : runIsRunning(store.state.runList.find((r) => r.id === id) ?? { status: '' }))
    const cmd = {
      ...sendTurnCmd(
        id,
        {
          text: entry.text,
          permissionMode: composer?.permissionMode,
          mentions: entry.mentions,
          attachments: entry.attachments,
        },
        isRunning,
      ),
      client_msg_id: entry.id,
    }
    outboxModule.markSending(entry.id)
    const sent = conn.value?.sendCommand(cmd, (accepted, reason) => {
      if (!accepted) {
        outboxModule.requeue(entry.id)
        if (reason === 'in_flight') {
          // An earlier send of it is still being delivered: ask again shortly
          // (it then acks as delivered, or runs if that one failed).
          setTimeout(pumpOutbox, OUTBOX_IN_FLIGHT_RETRY_MS)
        } else if (reason !== 'connection_lost' && reason !== 'disconnected') {
          outboxPaused.add(id)
          store.state.notice = reason ? friendlyNotice(reason) : t('controller.app.hostRejected')
        }
        syncOutbox()
        return
      }
      outboxStarted.add(id)
      // A duplicate was delivered before its ack got lost: the Host already has it
      // (and the history catch-up shows it), so no second echo.
      if (outboxModule.delivered(entry.id) && reason !== 'duplicate_request' && store.state.runs[id]) {
        store.pushUser(
          id,
          entry.text,
          entry.attachments.map((a) => ({ media_type: a.mime, data: a.data_base64 })),
        )
        layout.value?.onOutboxStarted?.(id)
      }
      pumpOutbox()
    })
    if (!sent) outboxModule.requeue(entry.id)
  }

  watch(
    () => store.state.runList,
    () => {
      outboxAwaitingRunList = false
      pumpOutbox()
    },
  )
  watch(
    () => [openRunIds().map((id) => store.state.runs[id]?.historyDone).join(), conductors.state.parentOf] as const,
    () => pumpOutbox(),
  )

  const outbox: SessionOutbox = {
    entries: outboxEntries,
    enqueue(entry) {
      outboxModule.enqueue(entry)
      syncOutbox()
    },
    cancel(id) {
      outboxModule.cancel(id)
      syncOutbox()
    },
  }

  // ── every accepted gate ─────────────────────────────────────────────────────
  // Each time the Host accepts the session (first pairing AND every reconnect —
  // `auth` stays `authenticated` across a re-dial, so it cannot be the trigger)
  // the connection bumps `authEpoch`. The Host has just reset its subscriptions
  // to the link's run, so:
  // - land on the link's run on the first pairing, or re-open the runs on screen
  //   (re-subscribe + history replay, rebuilt in place) so they keep streaming;
  // - re-pull everything the screens show: prompts that fired while the socket
  //   was down never arrived, and ones this device holds may have been answered
  //   at the desktop meanwhile.
  watch(
    () => [conn.value, conn.value?.state.authEpoch.value ?? 0] as const,
    ([c, epoch]) => {
      if (!c || !epoch || !link.value) return
      const linkRunId = link.value.run_id
      const onScreen = openRunIds()
      const land = session.landOnLinkRun
      session.landOnLinkRun = false
      const brid = bootRunId
      bootRunId = null
      if (brid) {
        withLayout((l) => l.showRun(brid, 'boot'))
      } else {
        if (!onScreen.length && land && !isGoneRun(linkRunId)) withLayout((l) => l.showRun(linkRunId, 'land'))
        for (const id of onScreen) {
          // The gate frame already replayed it.
          if (id === c.gateRunId) continue
          store.clearAttention(id)
          c.openRun(id, store.historyQuery(id))
        }
      }
      syncInbox()
      if (has('data')) data.reload()
      if (has('pr')) prs.reload()
      if (has('conductor_workers')) conductors.reload()
      if (has('slack_threads')) slack.reload()
      // The badges need their lists whichever screen is on.
      loadBadges()
      if (has('push')) {
        void push.refresh()
        // A "back on screen" sent while the socket was dying never arrived.
        if (document.visibilityState === 'visible') push.setVisible(true)
      }
      // B6: send what was queued while the connection was down, once the fresh
      // run list (asked for by syncInbox above) says which runs still exist.
      outboxAwaitingRunList = true
      outboxPaused.clear()
      outboxStarted.clear()
    },
  )

  // The Host dropped live events (bus lag): backfill the runs on screen. A run
  // not on screen is rebuilt from its log when it is opened anyway.
  watch(
    () => conn.value?.state.streamGaps.value ?? 0,
    (gaps) => {
      if (!gaps || !link.value) return
      for (const id of openRunIds()) {
        conn.value?.sendCommand(requestHistoryCmd(id, store.historyQuery(id)))
      }
    },
  )

  // ── runs the Host does not have ─────────────────────────────────────────────
  /** Which run the gate frame replays: the link's run when it is on screen or
   * about to be landed on (the Host re-subscribes this one on every gate; the
   * others on screen are re-opened above). Null: no history replay at all. */
  function gateRunFor(): string | null {
    const linkRunId = link.value?.run_id
    if (!linkRunId || isGoneRun(linkRunId)) return null
    const onScreen = openRunIds()
    if (onScreen.includes(linkRunId)) return linkRunId
    if (!onScreen.length && session.landOnLinkRun && !bootRunId) return linkRunId
    return null
  }

  /** The Host refused `runId` as unknown (`wrong_run`): it was deleted (or is
   * out of scope). Close it, stop landing on it, and remember it so no
   * reconnect asks for it again — retrying would only be refused again. */
  function onWrongRun(runId: string): void {
    markGoneRun(runId)
    if (bootRunId === runId) bootRunId = null
    if (link.value?.run_id === runId) session.landOnLinkRun = false
    store.clearAttention(runId)
    store.state.notice = friendlyNotice('wrong_run')
    if (openRunIds().includes(runId)) withLayout((l) => l.closeRun?.(runId))
  }
  // A run the Host lists again is not gone (a scope that widened, a restore).
  watch(
    () => store.state.runList,
    (list) => unmarkGoneRuns(list.map((r) => r.id)),
  )

  // ── page visibility and notification taps ───────────────────────────────────
  function onVisibility(): void {
    // Pushes are held back while the app is on screen; say when that changes
    // (the socket may still carry this before the OS suspends the page).
    if (has('push') && ready()) push.setVisible(document.visibilityState === 'visible')
    if (document.visibilityState === 'hidden') return
    layout.value?.onVisible?.()
    // The connection re-dials itself on wake; once live, catch up right away.
    if (ready()) syncInbox()
  }
  document.addEventListener('visibilitychange', onVisibility)
  const onStorage = (e: StorageEvent): void => myPrs.onSeenStored(e.key, e.newValue)
  window.addEventListener('storage', onStorage)

  // A tapped notification (service worker → open window): the Inbox, a todo or a run.
  function onWorkerMessage(e: MessageEvent): void {
    const msg = e.data as { type?: unknown } | null
    if (msg?.type === 'devdy:open-inbox' && phase.value === 'session') withLayout((l) => l.showInbox())
    // A reminder: its todo (handled once the session is usable).
    const open = focusOpenFromMessage(msg)
    if (open) focusOpen.value = open
    // A tapped run-summary push: open that run directly.
    if (quotaOpenFromMessage(msg)) quotaOpen.value = true
    const tapped = runOpenFromMessage(msg)
    if (tapped && phase.value === 'session') withLayout((l) => l.showRun(tapped, 'tap'))
    // The browser rotated the push subscription: re-sync it with the Host.
    if (msg?.type === 'devdy:subscription-changed' && has('push')) void push.refresh()
  }
  navigator.serviceWorker?.addEventListener('message', onWorkerMessage)

  // ── pairing flow ──────────────────────────────────────────────────────────
  const session: ControllerSession = {
    conn,
    state: { phase, link },
    send,
    hostFeatures,
    runStore: store,
    dataStore: data,
    pushStore: push,
    prStore: prs,
    myPrStore: myPrs,
    conductorStore: conductors,
    fileStore: files,
    mentionsStore: mentions,
    slackStore: slack,
    quotaCtx: quota,
    errors,
    quotaEngine,
    landOnLinkRun: true,
    pairing: {
      shortFingerprint: computed(() => (link.value ? link.value.host_fingerprint.slice(0, 12) : '')),
      // The OTP screen's inline error: only while auth actually failed (not a
      // transient transport error).
      error: computed(() =>
        conn.value?.state.auth.value === 'failed' ? (conn.value?.state.lastError.value ?? null) : null,
      ),
      connecting: computed(() => {
        const s = conn.value?.state
        const status = s?.status.value ?? 'idle'
        return (
          s?.auth.value === 'pending' ||
          status === 'joining' ||
          (status === 'handshaking' && !s?.hostFingerprint.value)
        )
      }),
    },
    boot,
    onLink,
    onGranted,
    submitOtp,
    useOtherLink,
    disconnect,
    close,
    onFrame: onFrame as ControllerSession['onFrame'],
    onReset,
    setQuotaEngine,
    setLayout,
    refreshRuns,
    syncInbox,
    loadBadges,
    friendlyNotice,
    outbox,
  }

  // The auth verdict drives the screen. Kept here (not in a layout) so it
  // survives a layout switch.
  watch(
    () => conn.value?.state.auth.value ?? null,
    (v) => {
      if (v === 'authenticated') phase.value = 'session'
      // On failure stay on the OTP screen so the user can retry (unless we are
      // reconnecting with a token — then fall back to OTP entry).
      else if (v === 'failed') phase.value = 'otp'
    },
    { immediate: true },
  )

  let booted = false
  function boot(): void {
    if (booted) return
    booted = true
    const token = tokenStore.load()
    const hashLink = parseHashLink()
    // A URL link for a DIFFERENT HOST is an explicit intent to connect THERE — it
    // must override a stale stored token, or we would auto-reattach to the old
    // host and fail with a confusing "fingerprint mismatch / MITM" error.
    //
    // A link for the same host but a different RUN is NOT a different session any
    // more: one paired device drives every run, so we keep the token and simply
    // open the run the link names.
    if (hashLink && token && hashLink.host_fingerprint !== token.host_fingerprint) {
      tokenStore.clear()
      void store.clearCache()
      onLink(hashLink)
      return
    }
    // Token reconnect: a still-fresh token (for the same host) skips the OTP. A
    // link for that same host still decides WHICH run we land on.
    if (token) {
      link.value = {
        relay_url: token.relay_url,
        host_fingerprint: token.host_fingerprint,
        rendezvous_code: token.rendezvous_code,
        run_id: hashLink?.run_id ?? token.run_id,
        link_secret: token.link_secret,
      }
      tokenStore.touch()
      session.landOnLinkRun = !!hashLink
      startConnection({ mode: 'session', token: token.token })
      phase.value = 'session'
    }
    // No token → stay on link entry (phase 'link'), which parses the hash itself.
  }

  /** Parsed a link (from hash or paste) — connect IMMEDIATELY (join + pubkey
   * handshake) so the desktop shows its OTP, then show the OTP entry screen. The
   * session key is derived later, once the user submits the OTP. */
  function onLink(payload: SessionLinkPayload): void {
    link.value = payload
    session.landOnLinkRun = true
    phase.value = 'otp'
    startConnection(null)
  }

  /** Password login succeeded: keep the granted link + token exactly like a
   * token from a link session, then continue on the normal session path. */
  function onGranted(grant: LoginGrant): void {
    tokenStore.save({ ...grant.link, token: grant.token })
    link.value = grant.link
    // A password login is "find my host", not "open this run".
    session.landOnLinkRun = false
    phase.value = 'session'
    startConnection({ mode: 'session', token: grant.token })
  }

  /** The user submitted an OTP — derive the key + fire the gate on the live
   * connection (safe to call again to retry a wrong code). */
  function submitOtp(otp: string): void {
    if (!link.value) return
    // A connection that stopped (e.g. the host signed out our stored token) is
    // closed for good; the code goes to a fresh one.
    if (!conn.value || conn.value.state.status.value === 'error') startConnection(null)
    conn.value?.submitOtp(otp)
  }

  /** Build a connection for the current link + secret source.
   * `secret` is null for a fresh OTP link (the OTP arrives later via submitOtp). */
  function startConnection(secret: SecretSource | null): void {
    if (!link.value) return
    conn.value?.close()
    resetStores()
    for (const cb of resetSubs) cb('connect')
    const c = createConnection(link.value, secret, applyFrame)
    c.historyCursorFor = (id) => store.historyQuery(id)
    c.gateRunFor = gateRunFor
    c.onWrongRun = onWrongRun
    conn.value = c
    // Never show a transcript cached from another Host: check the cache's Host
    // before the first history request goes out.
    const fp = link.value.host_fingerprint
    myPrs.bindHost(fp)
    void store
      .bindCacheHost(fp)
      .catch(() => {})
      .then(() => {
        if (conn.value === c) void c.connect()
      })
  }

  function disconnect(): void {
    tokenStore.clear()
    void store.clearCache()
    conn.value?.close()
    conn.value = null
    resetStores()
    for (const cb of resetSubs) cb('disconnect')
    link.value = null
    phase.value = 'link'
  }

  /** Drop the pending link — and the URL hash it came from, or the link screen
   * would pick it up again — and go back to link entry. */
  function useOtherLink(): void {
    conn.value?.close()
    conn.value = null
    link.value = null
    if (window.location.hash) {
      history.replaceState(history.state, '', window.location.pathname + window.location.search)
    }
    phase.value = 'link'
  }

  function close(): void {
    conn.value?.close()
    document.removeEventListener('visibilitychange', onVisibility)
    window.removeEventListener('storage', onStorage)
    navigator.serviceWorker?.removeEventListener('message', onWorkerMessage)
  }

  return session
}
