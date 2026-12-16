/**
 * Slack Threads tab state for the Controller ({@link FEATURE_SLACK}):
 * the thread list and per-thread detail + reply actions.
 */
import { reactive } from 'vue'
import type { CommandAckHandler } from './connection'
import {
  slackThreadsListCmd,
  slackThreadGetCmd,
  slackThreadReplyCmd,
  slackThreadRefreshCmd,
  slackThreadRetranslateCmd,
  slackTranslateThreadCmd,
  slackThreadRenameCmd,
  slackThreadSetProjectCmd,
  slackThreadAddCmd,
  slackThreadStartSessionCmd,
  slackThreadDeleteCmd,
  slackReplyTranslateCmd,
  slackCustomersListCmd,
  slackCustomerCmd,
  slackTokenStatusCmd,
  slackFileGetCmd,
  type CmdPayload,
  type SlackProgressInfo,
  type SlackThreadSummaryInfo,
  type SlackThreadDetailInfo,
  type StreamPayload,
} from './protocol.ts'
import type { ThreadProvider } from '../lib/providerOf.ts'
import { nextSlackSources } from '../lib/slackListView.ts'
import { checkLinkWithProvider } from '../lib/slackThreadUtils.ts'

/** A thread action's answer: accepted, or the Host's refusal code. */
export interface SlackOutcome {
  ok: boolean
  reason: string | null
}

/** Which tokens the desktop has; null = the Host did not say. */
export interface ThreadTokens {
  slack: 'ok' | 'none' | 'multiple' | null
  discord: boolean | null
}

/** How long the web waits for a reply translation (the Host's own limit is 90 s). */
const TRANSLATE_TIMEOUT_MS = 120_000
/** Images of a thread fetched at once (each is its own request). */
const FILE_FETCH_PARALLEL = 2
const NO_TOKENS: ThreadTokens = { slack: null, discord: null }

/** `ControllerConnection.sendCommand`; false when the room is not live. */
export type SendCommand = (cmd: CmdPayload, onAck?: CommandAckHandler) => boolean

export interface SlackState {
  /** null until the first `slack_thread_list` arrives. */
  threads: SlackThreadSummaryInfo[] | null
  /** The list request was refused / never answered. */
  loadFailed: boolean
  /** Thread ids with an action in flight. */
  busy: Record<string, true>
  /** The last refused action, already human-readable. */
  error: string | null
  /** The currently open thread detail, or null. */
  detail: SlackThreadDetailInfo | null
  /** The id of the thread being fetched for detail. */
  detailId: string | null
  /** The detail request failed. */
  detailFailed: boolean
  /** A refresh of the open thread is in flight. */
  detailRefreshing: boolean
  // ---- Web desktop layout (host features `slack_parity` / `slack_files`) ----
  /** The search the list was last asked for ('' = all). */
  query: string
  /** The search the shown list answers (null = all, or an older Host). */
  listQuery: string | null
  /** The providers that have threads, whatever the search. */
  sources: ThreadProvider[]
  /** A list request is in flight (the ⋯ menu's Reload spinner). */
  listLoading: boolean
  /** Re-reading the open thread was refused: why, worded (its last good copy stays). */
  detailError: string | null
  /** The open thread's refusal code behind {@link detailError}. */
  detailErrorCode: string | null
  /** Job progress per thread (client feature `slack_live`). */
  progress: Record<string, SlackProgressInfo>
  /** `team/user` keys of the marked customers; null until listed. */
  customers: string[] | null
  /** Fetched images: file id → `blob:` URL (`'failed'` when refused). */
  files: Record<string, string>
}

export function createSlackStore(send: SendCommand, describeError: (reason: string | null, provider?: ThreadProvider) => string) {
  const state = reactive<SlackState>({
    threads: null,
    loadFailed: false,
    busy: {},
    error: null,
    detail: null,
    detailId: null,
    detailFailed: false,
    detailRefreshing: false,
    query: '',
    listQuery: null,
    sources: [],
    listLoading: false,
    detailError: null,
    detailErrorCode: null,
    progress: {},
    customers: null,
    files: {},
  })

  /** Pending `slack_reply_translate`s by `client_msg_id`. */
  const translations = new Map<string, { resolve: (text: string) => void; reject: (e: Error) => void; timer: ReturnType<typeof setTimeout> }>()
  /** Pending `slack_token_status` answers. */
  let tokenWaiters: ((tokens: ThreadTokens) => void)[] = []
  /** Image fetches: queued ids and how many are in flight. */
  const fileQueue: string[] = []
  const fileInFlight = new Set<string>()

  /** Take the providers of the rows now listed (a search lists only some). */
  function noteSources(rows: SlackThreadSummaryInfo[]): void {
    state.sources = nextSlackSources(
      state.sources,
      rows.map((r) => ({ provider: r.provider, threadUrl: r.thread_url })),
      !state.listQuery,
    )
  }

  function dropRow(id: string): void {
    if (!state.threads) return
    state.threads = state.threads.filter((t) => t.id !== id)
    noteSources(state.threads)
  }

  function apply(p: StreamPayload): void {
    if (p.kind === 'slack_thread_list') {
      // An answer for a search the user has since changed is dropped (a Host
      // without `slack_parity` echoes none: its list is always all threads).
      if (p.query && p.query !== state.query.trim()) return
      state.threads = p.threads
      state.listQuery = p.query ?? null
      noteSources(p.threads)
      state.loadFailed = false
    } else if (p.kind === 'slack_thread_progress') {
      const pr = p.progress
      state.progress = { ...state.progress, [pr.id]: pr }
      const row = state.threads?.find((t) => t.id === pr.id)
      if (row && row.fetch_status !== pr.status) row.fetch_status = pr.status
      if (state.detail?.id === pr.id && state.detail.fetch_status !== pr.status) state.detail.fetch_status = pr.status
    } else if (p.kind === 'slack_thread_removed') {
      dropRow(p.id)
      const next = { ...state.progress }
      delete next[p.id]
      state.progress = next
      if (state.detailId === p.id) back()
    } else if (p.kind === 'slack_customers') {
      state.customers = p.customers.map((c) => `${c.team_id}/${c.user_id}`)
    } else if (p.kind === 'slack_token_status') {
      const waiters = tokenWaiters
      tokenWaiters = []
      waiters.forEach((w) => w({ slack: p.state, discord: p.discord_token }))
    } else if (p.kind === 'slack_reply_translation') {
      const pending = translations.get(p.client_msg_id)
      if (!pending) return
      translations.delete(p.client_msg_id)
      clearTimeout(pending.timer)
      if (p.text !== null) pending.resolve(p.text)
      else pending.reject(new Error(`${p.error_code ?? 'reply_translate_failed'}: `))
    } else if (p.kind === 'slack_file_data') {
      fileInFlight.delete(p.file_id)
      if (!state.files[p.file_id] || state.files[p.file_id] === 'failed') {
        const url = toBlobUrl(p.data, p.mime)
        state.files = { ...state.files, [p.file_id]: url ?? 'failed' }
      }
      pumpFiles()
    } else if (p.kind === 'slack_thread_detail') {
      // A late answer for a thread the user has since left is dropped.
      if (p.thread !== null && p.thread.id !== state.detailId) return
      if (p.thread === null && state.detailId === null) return
      state.detail = p.thread
      state.detailFailed = p.thread === null
      if (p.thread) {
        state.detailError = null
        state.detailErrorCode = null
      }
      // Opening a thread marks it seen on the Host: clear its list badge now
      // (the detail keeps its count for the "New" divider).
      const row = p.thread && state.threads?.find((t) => t.id === p.thread!.id)
      if (row) row.new_count = 0
    }
  }

  /** Where a thread lives, as far as the list or the open thread says. */
  function providerOfThread(id: string | null): ThreadProvider {
    if (!id) return 'slack'
    if (state.detail?.id === id) return state.detail.provider ?? 'slack'
    return state.threads?.find((t) => t.id === id)?.provider ?? 'slack'
  }

  /** Send `cmd` once; resolves with the Host's answer (never rejects). Sets
   * `busy[key]` meanwhile and `error` on a refusal. */
  function act(
    cmd: CmdPayload,
    key: string,
    provider: ThreadProvider = providerOfThread(cmd.item_id ?? null),
  ): Promise<{ accepted: boolean; runId: string | null; itemId: string | null; reason: string | null }> {
    if (state.busy[key]) return Promise.resolve({ accepted: false, runId: null, itemId: null, reason: 'busy' })
    state.error = null
    return new Promise((resolve) => {
      const sent = send(cmd, (accepted, reason, runId, itemId) => {
        delete state.busy[key]
        if (!accepted) state.error = describeError(reason ?? null, provider)
        resolve({ accepted, runId: runId ?? null, itemId: itemId ?? null, reason: reason ?? null })
      })
      if (sent) {
        state.busy[key] = true
      } else {
        state.error = describeError('not_connected')
        resolve({ accepted: false, runId: null, itemId: null, reason: 'not_connected' })
      }
    })
  }

  /** List the threads; `query` (a Host with `slack_parity`) searches them and
   * is remembered for the next loads (a reconnect, Reload). */
  function load(query?: string): void {
    if (query !== undefined) state.query = query
    state.loadFailed = false
    state.listLoading = true
    const sent = send(slackThreadsListCmd(state.query), (accepted, reason) => {
      state.listLoading = false
      if (accepted) return
      if (state.threads === null) state.loadFailed = true
      state.error = describeError(reason === 'host_ack_timeout' ? 'load_timeout' : (reason ?? null))
    })
    if (!sent) {
      state.listLoading = false
      if (state.threads === null) state.loadFailed = true
      state.error = describeError('not_connected')
    }
  }

  /** Open a thread, or re-read the open one: a reload keeps the messages on
   * screen until the new ones arrive (no spinner flash, no scroll jump). */
  function get(id: string): void {
    const reload = state.detailId === id && state.detail !== null
    state.detailId = id
    if (!reload) state.detail = null
    state.detailFailed = false
    const sent = send(slackThreadGetCmd(id), (accepted, reason) => {
      if (accepted || state.detailId !== id) return
      if (!reload) state.detailFailed = true
      else {
        // The last good copy stays on screen, with why it could not be re-read.
        state.detailErrorCode = reason ?? null
        state.detailError = describeError(reason ?? null, providerOfThread(id))
      }
    })
    if (!sent) {
      if (!reload) state.detailFailed = true
      else {
        state.detailErrorCode = 'not_connected'
        state.detailError = describeError('not_connected')
      }
    }
  }

  /** Post a reply to a thread; resolves true once the Host accepted it (also
   * when it had already posted this `clientMsgId`). */
  function reply(id: string, text: string, clientMsgId?: string): Promise<boolean> {
    return postReply(id, text, clientMsgId).then((r) => r.ok)
  }

  /** {@link reply} with the Host's refusal code. */
  function postReply(id: string, text: string, clientMsgId?: string): Promise<SlackOutcome> {
    if (state.busy[id]) return Promise.resolve({ ok: false, reason: 'busy' })
    state.error = null
    return new Promise((resolve) => {
      const sent = send(slackThreadReplyCmd(id, text, clientMsgId), (accepted, reason) => {
        delete state.busy[id]
        if (!accepted) state.error = describeError(reason ?? null, providerOfThread(id))
        resolve({ ok: accepted, reason: accepted ? null : (reason ?? null) })
      })
      if (sent) {
        state.busy[id] = true
      } else {
        state.error = describeError('not_connected')
        resolve({ ok: false, reason: 'not_connected' })
      }
    })
  }

  /** Re-read a thread only if it is still the open one: an answer that lands
   * after the user went Back (or opened another thread) must not reopen it. */
  function reloadIfOpen(id: string): void {
    if (state.detailId === id) get(id)
  }

  /** Re-fetch a thread's messages from Slack, then re-read it. */
  function refresh(id: string): void {
    if (state.detailRefreshing) return
    state.error = null
    const sent = send(slackThreadRefreshCmd(id), (accepted, reason) => {
      state.detailRefreshing = false
      if (!accepted) {
        state.error = describeError(reason ?? null, providerOfThread(id))
        return
      }
      reloadIfOpen(id)
    })
    if (sent) state.detailRefreshing = true
    else state.error = describeError('not_connected')
  }

  /** Translate every message again; the thread re-reads once queued. */
  async function retranslate(id: string): Promise<boolean> {
    const { accepted } = await act(slackThreadRetranslateCmd(id), id)
    if (accepted) reloadIfOpen(id)
    return accepted
  }

  /** Translate the messages without a translation (host feature `slack_accounts`). */
  async function translateThread(id: string): Promise<SlackOutcome> {
    const { accepted, reason } = await act(slackTranslateThreadCmd(id), id)
    if (accepted) reloadIfOpen(id)
    return { ok: accepted, reason }
  }

  /** Rename a thread in Devdy (the Host pushes the new list). */
  async function rename(id: string, title: string): Promise<boolean> {
    return (await renameThread(id, title)).ok
  }

  /** {@link rename} with the Host's refusal code. */
  async function renameThread(id: string, title: string): Promise<SlackOutcome> {
    const { accepted, reason } = await act(slackThreadRenameCmd(id, title), id)
    if (accepted) reloadIfOpen(id)
    return { ok: accepted, reason }
  }

  /** Assign a project (null clears it). */
  async function setProject(id: string, projectId: string | null): Promise<boolean> {
    return (await setThreadProject(id, projectId)).ok
  }

  /** {@link setProject} with the Host's refusal code. */
  async function setThreadProject(id: string, projectId: string | null): Promise<SlackOutcome> {
    const { accepted, reason } = await act(slackThreadSetProjectCmd(id, projectId), id)
    if (accepted) reloadIfOpen(id)
    return { ok: accepted, reason }
  }

  /** Delete a thread (host feature `slack_parity`); the Host pushes the list. */
  async function remove(id: string): Promise<SlackOutcome> {
    const { accepted, reason } = await act(slackThreadDeleteCmd(id), id)
    if (accepted) {
      dropRow(id)
      if (state.detailId === id) back()
    }
    return { ok: accepted, reason }
  }

  /** A reply draft into English (host feature `slack_parity`); rejects with
   * `"<code>: "` like the desktop's `translate_slack_reply`. */
  function translateReply(text: string, clientMsgId: string): Promise<string> {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        translations.delete(clientMsgId)
        reject(new Error('reply_translate_failed: timeout'))
      }, TRANSLATE_TIMEOUT_MS)
      translations.set(clientMsgId, { resolve, reject, timer })
      const sent = send(slackReplyTranslateCmd(text, clientMsgId), (accepted, reason) => {
        if (accepted) return
        const pending = translations.get(clientMsgId)
        if (!pending) return
        translations.delete(clientMsgId)
        clearTimeout(pending.timer)
        pending.reject(new Error(`${reason ?? 'reply_translate_failed'}: `))
      })
      if (!sent) {
        translations.delete(clientMsgId)
        clearTimeout(timer)
        reject(new Error('not_connected: '))
      }
    })
  }

  /** Ask for the customer keys (host feature `slack_parity`). */
  function loadCustomers(): void {
    send(slackCustomersListCmd())
  }

  /** Mark / unmark a thread's sender as a customer; the Host pushes the list. */
  async function setCustomer(threadId: string, userId: string, mark: boolean): Promise<SlackOutcome> {
    const { accepted, reason } = await act(slackCustomerCmd(mark, threadId, userId), `customer:${userId}`)
    return { ok: accepted, reason }
  }

  function isCustomer(teamId: string, userId: string): boolean {
    return !!state.customers?.includes(`${teamId}/${userId}`)
  }

  /** Which tokens are set up on the desktop. */
  function tokens(): Promise<ThreadTokens> {
    return new Promise((resolve) => {
      let done = false
      const finish = (v: ThreadTokens) => {
        if (done) return
        done = true
        resolve(v)
      }
      tokenWaiters.push(finish)
      const sent = send(slackTokenStatusCmd(), (accepted) => {
        if (!accepted) finish(NO_TOKENS)
      })
      if (!sent) finish(NO_TOKENS)
    })
  }

  /** Fetch images of the open thread (host feature `slack_files`), a few at a time. */
  function fetchFiles(ids: string[]): void {
    for (const id of ids) {
      if (state.files[id] || fileInFlight.has(id) || fileQueue.includes(id)) continue
      fileQueue.push(id)
    }
    pumpFiles()
  }

  function pumpFiles(): void {
    while (fileInFlight.size < FILE_FETCH_PARALLEL && fileQueue.length) {
      const id = fileQueue.shift()!
      fileInFlight.add(id)
      const sent = send(slackFileGetCmd(id), (accepted) => {
        if (accepted) return
        fileInFlight.delete(id)
        state.files = { ...state.files, [id]: 'failed' }
        pumpFiles()
      })
      if (!sent) {
        fileInFlight.delete(id)
        fileQueue.length = 0
        return
      }
    }
  }

  function revokeFiles(): void {
    for (const url of Object.values(state.files)) {
      if (url.startsWith('blob:')) {
        try {
          URL.revokeObjectURL(url)
        } catch {
          /* not in a browser */
        }
      }
    }
    state.files = {}
    fileQueue.length = 0
    fileInFlight.clear()
  }

  /** Add a thread by its Slack or Discord link; resolves with its id (null when refused). */
  async function add(link: string, projectId: string | null, clientMsgId?: string): Promise<string | null> {
    return (await addThread(link, projectId, clientMsgId)).id
  }

  /** {@link add}, with the Host's refusal code (null when accepted). */
  async function addThread(
    link: string,
    projectId: string | null,
    clientMsgId?: string,
  ): Promise<{ id: string | null; reason: string | null }> {
    const { accepted, itemId, reason } = await act(
      slackThreadAddCmd(link, projectId, clientMsgId),
      'add',
      checkLinkWithProvider(link).provider ?? 'slack',
    )
    return accepted ? { id: itemId, reason: null } : { id: null, reason: reason ?? 'failed' }
  }

  /** Start a session from a thread; resolves with the new run (null when refused). */
  async function startSession(
    id: string,
    projectId: string,
    prompt: string,
    clientMsgId?: string,
  ): Promise<string | null> {
    const { accepted, runId } = await act(slackThreadStartSessionCmd(id, projectId, prompt, clientMsgId), `start:${id}`)
    return accepted ? runId : null
  }

  /** Close the detail pane and go back to the thread list. */
  function back(): void {
    state.detailId = null
    state.detail = null
    state.detailFailed = false
    state.detailRefreshing = false
    state.detailError = null
    state.detailErrorCode = null
  }

  /** After a reconnect: re-fetch if the tab has been opened, and the open thread
   * (replies posted while the socket was down never arrived). */
  function reload(): void {
    if (state.threads !== null || state.loadFailed) load()
    if (state.detailId) get(state.detailId)
  }

  function clearError(): void {
    state.error = null
  }

  function reset(): void {
    state.threads = null
    state.loadFailed = false
    state.busy = {}
    state.error = null
    state.detail = null
    state.detailId = null
    state.detailFailed = false
    state.detailRefreshing = false
    state.query = ''
    state.listQuery = null
    state.sources = []
    state.listLoading = false
    state.detailError = null
    state.detailErrorCode = null
    state.progress = {}
    state.customers = null
    for (const p of translations.values()) {
      clearTimeout(p.timer)
      p.reject(new Error('not_connected: '))
    }
    translations.clear()
    const waiters = tokenWaiters
    tokenWaiters = []
    waiters.forEach((w) => w(NO_TOKENS))
    revokeFiles()
  }

  return {
    state,
    apply,
    load,
    get,
    reloadIfOpen,
    reply,
    postReply,
    refresh,
    retranslate,
    translateThread,
    rename,
    renameThread,
    setProject,
    setThreadProject,
    remove,
    translateReply,
    loadCustomers,
    setCustomer,
    isCustomer,
    providerOfThread,
    tokens,
    fetchFiles,
    add,
    addThread,
    startSession,
    back,
    reload,
    clearError,
    reset,
  }
}

export type SlackStore = ReturnType<typeof createSlackStore>

/** base64 image bytes as a `blob:` URL (null when not decodable). */
function toBlobUrl(data: string, mime: string): string | null {
  try {
    const bin = atob(data)
    const bytes = new Uint8Array(bin.length)
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
    return URL.createObjectURL(new Blob([bytes], { type: mime }))
  } catch {
    return null
  }
}
