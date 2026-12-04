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
  mentionMarkReadCmd,
  mentionMuteCmd,
  mentionMutesListCmd,
  mentionSetCategoryCmd,
  mentionUnmuteCmd,
  mentionPromptGetCmd,
  mentionPromptSetCmd,
  mentionsSetAiTriageCmd,
  mentionsSetLookbackCmd,
  type AccountErrorInfo,
  type CmdPayload,
  type InboxPromptChoice,
  type MentionInfo,
  type MentionMuteInfo,
  type StreamPayload,
} from './protocol.ts'
import { ackPromise, type PromptConfigInfo } from './prStore.ts'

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
  /** Muted threads / repos, newest first; null until `mention_mutes_list`
   * answers (host feature `mention_actions`). */
  mutes: MentionMuteInfo[] | null
  /** Why each failed account failed, as codes (host feature `inbox_settings`). */
  accountErrors: AccountErrorInfo[]
  /** How many days back mentions are looked at; null from older Hosts. */
  lookbackDays: number | null
  /** Background AI sorting; null from older Hosts. */
  aiTriage: boolean | null
  /** The "Check with AI" prompt as its editor shows it, once asked for. */
  prompt: PromptConfigInfo | null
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
    mutes: null,
    accountErrors: [],
    lookbackDays: null,
    aiTriage: null,
    prompt: null,
  })

  function apply(p: StreamPayload): void {
    if (p.kind === 'inbox_prompt') {
      if (p.prompt_kind === 'check') state.prompt = { saved_prompt_id: p.saved_prompt_id, prompt: p.prompt }
      return
    }
    if (p.kind === 'mention_mutes') {
      state.mutes = p.mutes
      return
    }
    if (p.kind !== 'mentions') return
    state.items = p.items
    state.fetchedAt = p.fetched_at
    state.refreshing = p.refreshing
    state.failedAccounts = p.failed_accounts
    state.fetchError = p.error
    state.loadFailed = false
    state.accountErrors = p.account_errors
    state.lookbackDays = p.lookback_days
    state.aiTriage = p.ai_triage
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

  /** Dismiss a mention. Resolves true once the Host accepted it. */
  function dismiss(key: string): Promise<boolean> {
    return write(key, mentionDismissCmd(key))
  }

  /** Send a card-menu write for one mention (busy while it is in flight);
   * resolves true once the Host accepted it. */
  function write(key: string, cmd: CmdPayload): Promise<boolean> {
    // Another action on this mention (e.g. a Check with AI start) is still
    // waiting for the Host: say so instead of failing silently.
    if (state.busy[key]) {
      state.error = describeError('in_flight')
      return Promise.resolve(false)
    }
    state.error = null
    return new Promise((resolve) => {
      const sent = send(cmd, (accepted, reason) => {
        delete state.busy[key]
        if (!accepted) state.error = describeError(reason ?? null)
        resolve(accepted)
      })
      if (sent) {
        state.busy[key] = true
      } else {
        state.error = describeError('not_connected')
        resolve(false)
      }
    })
  }

  /** Clear a mention's unread dot (on GitHub too). */
  function markRead(key: string): Promise<boolean> {
    return write(key, mentionMarkReadCmd(key))
  }

  /** Move a mention to a tab by hand; null lets Devdy sort it again. */
  function setCategory(key: string, category: 'reply' | 'fyi' | 'done' | null): Promise<boolean> {
    return write(key, mentionSetCategoryCmd(key, category))
  }

  /** Never list this thread / its repo again (the new muted list is pushed). */
  function mute(key: string, scope: 'thread' | 'repo'): Promise<boolean> {
    return write(key, mentionMuteCmd(key, scope))
  }

  /** Unmute; the Host fetches again so the thread / repo comes back. */
  function unmute(m: MentionMuteInfo): Promise<boolean> {
    return write(`mute:${m.scope}:${m.target}`, mentionUnmuteCmd(m.scope, m.target))
  }

  /** Ask for the muted list (a `mention_mutes` frame answers). */
  function loadMutes(): void {
    send(mentionMutesListCmd())
  }

  /** Change how many days back to look (the Host re-fetches); rejects with
   * the refusal in words. */
  async function setLookbackDays(days: number): Promise<void> {
    const prev = state.lookbackDays
    state.lookbackDays = days
    try {
      await ackPromise(send, mentionsSetLookbackCmd(days), describeError)
    } catch (e) {
      state.lookbackDays = prev
      throw e
    }
  }

  /** Turn the background AI sorting on / off. */
  async function setAiTriage(enabled: boolean): Promise<void> {
    const prev = state.aiTriage
    state.aiTriage = enabled
    try {
      await ackPromise(send, mentionsSetAiTriageCmd(enabled), describeError)
    } catch (e) {
      state.aiTriage = prev
      throw e
    }
  }

  /** The check prompt as its editor shows it. */
  async function loadPrompt(): Promise<PromptConfigInfo> {
    await ackPromise(send, mentionPromptGetCmd(), describeError)
    if (!state.prompt) throw new Error(describeError(null))
    return state.prompt
  }

  /** Save the check prompt: a saved prompt's id, or custom text (blank = the default). */
  function savePrompt(choice: InboxPromptChoice): Promise<void> {
    return ackPromise(send, mentionPromptSetCmd(choice), describeError)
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
    state.mutes = null
    state.accountErrors = []
    state.lookbackDays = null
    state.aiTriage = null
    state.prompt = null
  }

  return {
    state, apply, load, refresh, checkStart, dismiss, markRead, setCategory, mute, unmute, loadMutes,
    reload, clearError, reset, setLookbackDays, setAiTriage, loadPrompt, savePrompt,
  }
}

export type MentionsStore = ReturnType<typeof createMentionsStore>
