/**
 * "My PRs" tab state for the Controller ({@link FEATURE_MY_PRS}): the open PRs
 * the user authored, grouped by action / ready / waiting / draft.
 *
 * The list arrives as `my_prs` frames: once per `my_prs_list` / `my_prs_refresh`,
 * then after every fetch the Host runs (its poller shares the PR Inbox interval).
 *
 * "Seen" state (new-response dots) lives in this browser, one record per Host;
 * opening a PR's detail marks it as seen.
 */
import { reactive } from 'vue'
import { emptySeen, markSeen, mergeSeen, sanitizeSeen, seenStorage, type MyPrItem, type MyPrsSeen } from '../lib/myPrs.ts'
import type { CommandAckHandler } from './connection'
import {
  myPrsListCmd,
  myPrsRefreshCmd,
  type CmdPayload,
  type StreamPayload,
} from './protocol.ts'

/** `ControllerConnection.sendCommand`; false when the room is not live. */
type SendCommand = (cmd: CmdPayload, onAck?: CommandAckHandler) => boolean

const SEEN_KEY = 'devdy.controller.myPrs.seen'

export interface MyPrState {
  /** null until the first `my_prs` frame arrives. */
  items: MyPrItem[] | null
  /** When the Host last fetched from GitHub; null before its first fetch. */
  fetched_at: string | null
  refreshing: boolean
  failed_accounts: string[]
  /** The Host's last fetch failed (code). */
  fetchError: string | null
  /** The first list request was refused / never sent. */
  loadFailed: boolean
  /** The last refused request, already human-readable. */
  error: string | null
  seen: MyPrsSeen
}

export function createMyPrStore(send: SendCommand, describeError: (reason: string | null) => string) {
  const state = reactive<MyPrState>({
    items: null,
    fetched_at: null,
    refreshing: false,
    failed_accounts: [],
    fetchError: null,
    loadFailed: false,
    error: null,
    seen: emptySeen(new Date().toISOString()),
  })
  let seenKey: string | null = null
  let seenStore: ReturnType<typeof seenStorage> | null = null

  /** Use this Host's seen record (its start is saved at once). */
  function bindHost(fingerprint: string): void {
    seenKey = `${SEEN_KEY}.${fingerprint}`
    seenStore = seenStorage(seenKey, () => localStorage)
    state.seen = seenStore.load(new Date().toISOString())
  }

  /** Another tab of this browser marked something as seen. */
  function onSeenStored(key: string | null, value: string | null): void {
    if (!seenKey || key !== seenKey || !value) return
    try {
      state.seen = mergeSeen(state.seen, sanitizeSeen(JSON.parse(value), state.seen.since))
    } catch {
      // Not ours: keep what this tab knows.
    }
  }

  function apply(p: StreamPayload): void {
    if (p.kind !== 'my_prs') return
    // A restarted Host has no list until its first fetch: keep the one shown.
    if (p.items.length || p.fetched_at || state.items === null) {
      state.items = p.items
      state.fetched_at = p.fetched_at
    }
    state.refreshing = p.refreshing
    state.failed_accounts = p.failed_accounts
    state.fetchError = p.error
    state.loadFailed = false
    state.error = null
  }

  function fail(reason: string | null): void {
    state.refreshing = false
    if (state.items === null) state.loadFailed = true
    state.error = describeError(reason)
  }

  function read(cmd: CmdPayload): void {
    state.loadFailed = false
    state.error = null
    const sent = send(cmd, (accepted, reason) => {
      if (!accepted) fail(reason === 'host_ack_timeout' ? 'load_timeout' : (reason ?? null))
    })
    if (!sent) fail('not_connected')
  }

  /** The cached list (the Host re-fetches it behind when it is stale). */
  function load(): void {
    read(myPrsListCmd())
  }

  /** Fetch from GitHub now. */
  function refresh(): void {
    state.refreshing = true
    read(myPrsRefreshCmd())
  }

  function markItemSeen(key: string): void {
    const item = state.items?.find((i) => i.key === key)
    if (!item) return
    // A PR missing from a partial list may come back: keep its mark.
    const complete = !state.failed_accounts.length && !state.fetchError
    const mark = (seen: MyPrsSeen) => markSeen(seen, item, complete ? (state.items ?? []) : undefined)
    state.seen = seenStore ? seenStore.update(state.seen, mark) : mark(state.seen)
  }

  function clearError(): void {
    state.error = null
  }

  function reset(): void {
    state.items = null
    state.fetched_at = null
    state.refreshing = false
    state.failed_accounts = []
    state.fetchError = null
    state.loadFailed = false
    state.error = null
    state.seen = emptySeen(new Date().toISOString())
    seenKey = null
    seenStore = null
  }

  return { state, bindHost, onSeenStored, apply, load, refresh, markItemSeen, clearError, reset }
}

export type MyPrStore = ReturnType<typeof createMyPrStore>
