/**
 * GitHub Mentions tab state for the Controller ({@link FEATURE_MENTIONS}):
 * the Host's mention list and AI check sessions started from it.
 */
import { reactive } from 'vue'
import type { CommandAckHandler } from './connection'
import {
  mentionsListCmd,
  mentionsRefreshCmd,
  mentionCheckStartCmd,
  mentionDismissCmd,
  type CmdPayload,
  type MentionInfo,
  type StreamPayload,
} from './protocol.ts'

/** `ControllerConnection.sendCommand`; false when the room is not live. */
export type SendCommand = (cmd: CmdPayload, onAck?: CommandAckHandler) => boolean

export interface MentionState {
  /** null until the first `mentions` frame arrives. */
  items: MentionInfo[] | null
  /** When the Host last fetched from GitHub; null before its first fetch. */
  fetchedAt: string | null
  /** A fetch is running on the Host. */
  refreshing: boolean
  /** Accounts whose last fetch failed. */
  failedAccounts: string[]
  /** The last fetch failed (code). */
  fetchError: string | null
  /** The list request was refused / never answered. */
  loadFailed: boolean
  /** Mention keys with an action in flight from this phone. */
  busy: Record<string, true>
  /** The last refused action, already human-readable. */
  error: string | null
}

export function createMentionsStore(send: SendCommand, describeError: (reason: string | null) => string) {
  const state = reactive<MentionState>({
    items: null,
    fetchedAt: null,
    refreshing: false,
    failedAccounts: [],
    fetchError: null,
    loadFailed: false,
    busy: {},
    error: null,
  })

  function apply(p: StreamPayload): void {
    if (p.kind !== 'mentions') return
    state.items = p.items
    state.fetchedAt = p.fetched_at
    state.refreshing = p.refreshing
    state.failedAccounts = p.failed_accounts
    state.fetchError = p.error
    state.loadFailed = false
  }

  function read(cmd: CmdPayload): void {
    state.loadFailed = false
    const sent = send(cmd, (accepted, reason) => {
      if (accepted) return
      state.refreshing = false
      if (state.items === null) state.loadFailed = true
      state.error = describeError(reason === 'host_ack_timeout' ? 'load_timeout' : (reason ?? null))
    })
    if (!sent) {
      if (state.items === null) state.loadFailed = true
      state.error = describeError('not_connected')
    }
  }

  /** The cached list (the Host re-fetches it behind when stale). */
  function load(): void {
    read(mentionsListCmd())
  }

  /** Fetch from GitHub now. */
  function refresh(): void {
    state.refreshing = true
    read(mentionsRefreshCmd())
  }

  /** Start an AI check session for a mention; resolves to its run id, or null. */
  function checkStart(key: string): Promise<string | null> {
    if (state.busy[key]) return Promise.resolve(null)
    state.error = null
    return new Promise((resolve) => {
      const sent = send(mentionCheckStartCmd(key), (accepted, reason, runId) => {
        delete state.busy[key]
        if (!accepted) state.error = describeError(reason ?? null)
        resolve(accepted ? (runId ?? null) : null)
      })
      if (sent) {
        state.busy[key] = true
      } else {
        state.error = describeError('not_connected')
        resolve(null)
      }
    })
  }

  /** Dismiss a mention. */
  function dismiss(key: string): void {
    send(mentionDismissCmd(key))
  }

  /** After a reconnect: re-fetch if the tab has been opened. */
  function reload(): void {
    if (state.items !== null || state.loadFailed) load()
  }

  function clearError(): void {
    state.error = null
  }

  function reset(): void {
    state.items = null
    state.fetchedAt = null
    state.refreshing = false
    state.failedAccounts = []
    state.fetchError = null
    state.loadFailed = false
    state.busy = {}
    state.error = null
  }

  return { state, apply, load, refresh, checkStart, dismiss, reload, clearError, reset }
}

export type MentionsStore = ReturnType<typeof createMentionsStore>
