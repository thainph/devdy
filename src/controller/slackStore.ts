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
  })

  function apply(p: StreamPayload): void {
    if (p.kind === 'slack_thread_list') {
      state.threads = p.threads
      state.loadFailed = false
    } else if (p.kind === 'slack_thread_detail') {
      state.detail = p.thread
      state.detailFailed = p.thread === null
    }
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

  function get(id: string): void {
    state.detailId = id
    state.detail = null
    state.detailFailed = false
    const sent = send(slackThreadGetCmd(id), (accepted) => {
      if (!accepted) state.detailFailed = true
    })
    if (!sent) state.detailFailed = true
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

  /** Re-fetch a thread's messages. */
  function refresh(id: string): void {
    send(slackThreadRefreshCmd(id))
  }

  /** Close the detail pane and go back to the thread list. */
  function back(): void {
    state.detailId = null
    state.detail = null
    state.detailFailed = false
  }

  /** After a reconnect: re-fetch if the tab has been opened. */
  function reload(): void {
    if (state.threads !== null || state.loadFailed) load()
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
  }

  return { state, apply, load, get, reply, refresh, back, reload, clearError, reset }
}

export type SlackStore = ReturnType<typeof createSlackStore>
