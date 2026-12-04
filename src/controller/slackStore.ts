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
  slackThreadRenameCmd,
  slackThreadSetProjectCmd,
  slackThreadAddCmd,
  slackThreadStartSessionCmd,
  type CmdPayload,
  type SlackThreadSummaryInfo,
  type SlackThreadDetailInfo,
  type StreamPayload,
} from './protocol.ts'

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
}

export function createSlackStore(send: SendCommand, describeError: (reason: string | null) => string) {
  const state = reactive<SlackState>({
    threads: null,
    loadFailed: false,
    busy: {},
    error: null,
    detail: null,
    detailId: null,
    detailFailed: false,
    detailRefreshing: false,
  })

  function apply(p: StreamPayload): void {
    if (p.kind === 'slack_thread_list') {
      state.threads = p.threads
      state.loadFailed = false
    } else if (p.kind === 'slack_thread_detail') {
      // A late answer for a thread the user has since left is dropped.
      if (p.thread !== null && p.thread.id !== state.detailId) return
      if (p.thread === null && state.detailId === null) return
      state.detail = p.thread
      state.detailFailed = p.thread === null
      // Opening a thread marks it seen on the Host: clear its list badge now
      // (the detail keeps its count for the "New" divider).
      const row = p.thread && state.threads?.find((t) => t.id === p.thread!.id)
      if (row) row.new_count = 0
    }
  }

  /** Send `cmd` once; resolves with the Host's answer (never rejects). Sets
   * `busy[key]` meanwhile and `error` on a refusal. */
  function act(
    cmd: CmdPayload,
    key: string,
  ): Promise<{ accepted: boolean; runId: string | null; itemId: string | null; reason: string | null }> {
    if (state.busy[key]) return Promise.resolve({ accepted: false, runId: null, itemId: null, reason: 'busy' })
    state.error = null
    return new Promise((resolve) => {
      const sent = send(cmd, (accepted, reason, runId, itemId) => {
        delete state.busy[key]
        if (!accepted) state.error = describeError(reason ?? null)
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

  function load(): void {
    state.loadFailed = false
    const sent = send(slackThreadsListCmd(), (accepted, reason) => {
      if (accepted) return
      if (state.threads === null) state.loadFailed = true
      state.error = describeError(reason === 'host_ack_timeout' ? 'load_timeout' : (reason ?? null))
    })
    if (!sent) {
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
    const sent = send(slackThreadGetCmd(id), (accepted) => {
      if (!accepted && state.detailId === id && !reload) state.detailFailed = true
    })
    if (!sent && !reload) state.detailFailed = true
  }

  /** Post a reply to a thread; resolves true once the Host accepted it (also
   * when it had already posted this `clientMsgId`). */
  function reply(id: string, text: string, clientMsgId?: string): Promise<boolean> {
    if (state.busy[id]) return Promise.resolve(false)
    state.error = null
    return new Promise((resolve) => {
      const sent = send(slackThreadReplyCmd(id, text, clientMsgId), (accepted, reason) => {
        delete state.busy[id]
        if (!accepted) state.error = describeError(reason ?? null)
        resolve(accepted)
      })
      if (sent) {
        state.busy[id] = true
      } else {
        state.error = describeError('not_connected')
        resolve(false)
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
        state.error = describeError(reason ?? null)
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

  /** Rename a thread in Devdy (the Host pushes the new list). */
  async function rename(id: string, title: string): Promise<boolean> {
    const { accepted } = await act(slackThreadRenameCmd(id, title), id)
    if (accepted) reloadIfOpen(id)
    return accepted
  }

  /** Assign a project (null clears it). */
  async function setProject(id: string, projectId: string | null): Promise<boolean> {
    const { accepted } = await act(slackThreadSetProjectCmd(id, projectId), id)
    if (accepted) reloadIfOpen(id)
    return accepted
  }

  /** Add a thread by its Slack link; resolves with its id (null when refused). */
  async function add(link: string, projectId: string | null, clientMsgId?: string): Promise<string | null> {
    return (await addThread(link, projectId, clientMsgId)).id
  }

  /** {@link add}, with the Host's refusal code (null when accepted). */
  async function addThread(
    link: string,
    projectId: string | null,
    clientMsgId?: string,
  ): Promise<{ id: string | null; reason: string | null }> {
    const { accepted, itemId, reason } = await act(slackThreadAddCmd(link, projectId, clientMsgId), 'add')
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
  }

  return {
    state,
    apply,
    load,
    get,
    reloadIfOpen,
    reply,
    refresh,
    retranslate,
    rename,
    setProject,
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
