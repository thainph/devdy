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
import { createConductorStore } from './conductorStore'
import type { SecretSource } from './connection'
import { createConnection, type ControllerConnectionLike } from './connectionFactory'
import { createDataStore, type SendCommand } from './dataStore'
import { createFileStore } from './fileStore'
import { useControllerErrors } from './focusErrors'
import type { LoginGrant } from './login'
import { createMentionsStore } from './mentionsStore'
import { createPrStore } from './prStore'
import { hostHas, parseSessionLink, requestHistoryCmd, type SessionLinkPayload, type StreamPayload } from './protocol'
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
   * scanned) rather than wherever the device was. The layout handling the gate
   * reads it and clears it. */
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
  function describeSlackError(reason: string | null): string {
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
    conn.value = c
    // Never show a transcript cached from another Host: check the cache's Host
    // before the first history request goes out.
    const fp = link.value.host_fingerprint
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
  }

  return session
}
