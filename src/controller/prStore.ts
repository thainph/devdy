/**
 * PR tab state for the Controller ({@link FEATURE_PR}): the Host's PR inbox
 * (the desktop PR Inbox) and the reviews this phone starts from it.
 *
 * The list arrives as `pr_inbox` frames: once per `pr_inbox_list` /
 * `pr_inbox_refresh`, then after every fetch on the Host (its poller, the
 * desktop, this phone) and every review linked to a PR — so a started review
 * shows up without a re-fetch. Review actions resolve to the run they started
 * or resumed, so the screen can open it.
 */
import { reactive } from 'vue'
import type { CommandAckHandler } from './connection'
import {
  prInboxListCmd,
  prInboxRefreshCmd,
  prInboxSetPollCmd,
  prPromptGetCmd,
  prPromptSetCmd,
  prReviewAgainCmd,
  prReviewStartCmd,
  type CmdPayload,
  type GithubAccountInfo,
  type InboxPromptChoice,
  type PrInboxInfo,
  type StreamPayload,
} from './protocol.ts'

/** `ControllerConnection.sendCommand`; false when the room is not live. */
export type SendCommand = (cmd: CmdPayload, onAck?: CommandAckHandler) => boolean

export interface PrState {
  /** null until the first `pr_inbox` arrives. */
  items: PrInboxInfo[] | null
  /** PRs already reviewed with another account — kept out of `items`, shown
   * only by the web desktop layout on request (host feature
   * `pr_reviewed_elsewhere`). */
  reviewedElsewhere: PrInboxInfo[]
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
  /** PR keys with a start / re-review in flight from this phone. */
  busy: Record<string, true>
  /** The last refused action, already human-readable. */
  error: string | null
  /** The last refused review action's raw code (`connection_lost` …); null
   * once one is accepted. Lets a batch tell a dropped link from a refusal. */
  lastCode: string | null
  /** The configured GitHub accounts, oldest first (host feature
   * `inbox_settings`; empty from older Hosts). */
  accounts: GithubAccountInfo[]
  /** The background check interval (minutes, 0 = off); null until known. */
  pollMinutes: number | null
  /** The review prompts as their editor shows them, once asked for. */
  prompts: Partial<Record<PrPromptName, PromptConfigInfo>>
}

export type PrPromptName = 'review' | 'rereview'

/** A configurable prompt as its editor shows it. */
export interface PromptConfigInfo {
  saved_prompt_id: string | null
  prompt: string
}

/**
 * Send `cmd` and settle with its ack: resolves once accepted, rejects with
 * the refusal in words (frames the Host sends before its ack have already
 * been applied by then).
 */
export function ackPromise(
  send: SendCommand,
  cmd: CmdPayload,
  describeError: (reason: string | null) => string,
): Promise<void> {
  return new Promise((resolve, reject) => {
    const sent = send(cmd, (accepted, reason) => {
      if (accepted) resolve()
      else reject(new Error(describeError(reason ?? null)))
    })
    if (!sent) reject(new Error(describeError('not_connected')))
  })
}

export function createPrStore(send: SendCommand, describeError: (reason: string | null) => string) {
  const state = reactive<PrState>({
    items: null,
    reviewedElsewhere: [],
    fetchedAt: null,
    refreshing: false,
    failedAccounts: [],
    fetchError: null,
    loadFailed: false,
    busy: {},
    error: null,
    lastCode: null,
    accounts: [],
    pollMinutes: null,
    prompts: {},
  })

  function apply(p: StreamPayload): void {
    if (p.kind === 'inbox_prompt') {
      if (p.prompt_kind !== 'check') {
        state.prompts[p.prompt_kind] = { saved_prompt_id: p.saved_prompt_id, prompt: p.prompt }
      }
      return
    }
    if (p.kind !== 'pr_inbox') return
    state.items = p.items
    state.reviewedElsewhere = p.reviewed_elsewhere
    state.fetchedAt = p.fetched_at
    state.refreshing = p.refreshing
    state.failedAccounts = p.failed_accounts
    state.fetchError = p.error
    state.loadFailed = false
    state.accounts = p.accounts
    state.pollMinutes = p.poll_minutes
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

  /** The cached list (the Host re-fetches it behind when it is stale). */
  function load(): void {
    read(prInboxListCmd())
  }

  /** Fetch from GitHub now. */
  function refresh(): void {
    state.refreshing = true
    read(prInboxRefreshCmd())
  }

  /** Send a review action; resolves to its run id, or null when refused. */
  function act(key: string, cmd: CmdPayload): Promise<string | null> {
    if (state.busy[key]) return Promise.resolve(null)
    state.error = null
    return new Promise((resolve) => {
      const sent = send(cmd, (accepted, reason, runId) => {
        delete state.busy[key]
        state.lastCode = accepted ? null : (reason ?? 'failed')
        if (!accepted) state.error = describeError(reason ?? null)
        resolve(accepted ? (runId ?? null) : null)
      })
      if (sent) {
        state.busy[key] = true
      } else {
        state.lastCode = 'not_connected'
        state.error = describeError('not_connected')
        resolve(null)
      }
    })
  }

  /** Review the PR in a new session (or get the one it already has). */
  function review(key: string): Promise<string | null> {
    return act(key, prReviewStartCmd(key))
  }

  /** Continue the PR's finished review with the re-review prompt. */
  function reviewAgain(key: string): Promise<string | null> {
    return act(key, prReviewAgainCmd(key))
  }

  /** Change the background check interval; rejects with the refusal in words. */
  async function setPollMinutes(minutes: number): Promise<void> {
    const prev = state.pollMinutes
    state.pollMinutes = minutes
    try {
      await ackPromise(send, prInboxSetPollCmd(minutes), describeError)
    } catch (e) {
      state.pollMinutes = prev
      throw e
    }
  }

  /** A review prompt as its editor shows it (asked of the Host each time:
   * the desktop or another device may have changed it). */
  async function loadPrompt(kind: PrPromptName): Promise<PromptConfigInfo> {
    await ackPromise(send, prPromptGetCmd(kind), describeError)
    const config = state.prompts[kind]
    if (!config) throw new Error(describeError(null))
    return config
  }

  /** Save a review prompt: a saved prompt's id, or custom text (blank = the default). */
  function savePrompt(kind: PrPromptName, choice: InboxPromptChoice): Promise<void> {
    return ackPromise(send, prPromptSetCmd(kind, choice), describeError)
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
    state.reviewedElsewhere = []
    state.fetchedAt = null
    state.refreshing = false
    state.failedAccounts = []
    state.fetchError = null
    state.loadFailed = false
    state.busy = {}
    state.error = null
    state.lastCode = null
    state.accounts = []
    state.pollMinutes = null
    state.prompts = {}
  }

  return {
    state, apply, load, refresh, review, reviewAgain, reload, clearError, reset, setPollMinutes, loadPrompt, savePrompt,
  }
}

export type PrStore = ReturnType<typeof createPrStore>
