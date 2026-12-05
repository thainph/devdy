/**
 * The web desktop layout's session-menu actions over the remote protocol, as
 * promises: each sends its command and settles on the Host's ack (refusal =
 * rejected with the ack's reason). Actions with a reply frame (`run_log`,
 * `run_history_page`, `runs_marked_seen`) resolve with that frame: the command
 * carries its own `command_id`, which the Host echoes on the frame it sends
 * just before the ack.
 *
 * Shared by the session rail, the Dashboard History and the Worker panel
 * (`WebSessionMenu.vue`), so every place acts the same way.
 */
import { computed } from 'vue'
import type { HistoryRun } from '@/lib/runHistory'
import {
  FEATURE_RUN_ACTIONS,
  FEATURE_RUN_FETCH,
  FEATURE_RUN_MENU,
  hostHas,
  cancelRunCmd,
  runDeleteCmd,
  runFetchCmd,
  runFetchReposCmd,
  runHistoryListCmd,
  runLogReadCmd,
  runMarkUnreadCmd,
  runRefetchCmd,
  runRenameCmd,
  runSeenCmd,
  runSetPinnedCmd,
  runSetProtectedCmd,
  runsClearAllCmd,
  runsMarkAllSeenCmd,
  runsMarkUnreadCmd,
  type CmdPayload,
  type FetchRepo,
  type FetchReposKind,
  type RunHistoryPageKind,
  type RunLogKind,
  type RunsMarkedSeenKind,
} from '../protocol'
import type { ControllerSession } from '../session'

/** A refused or undeliverable command: `reason` is the ack's code. */
export class RunMenuError extends Error {
  constructor(readonly reason: string) {
    super(reason)
  }
}

export interface AckResult {
  count: number | null
  /** The run the command created (`run_fetch`). */
  runId: string | null
}

interface Replies {
  run_log: RunLogKind
  run_history_page: RunHistoryPageKind
  runs_marked_seen: RunsMarkedSeenKind
  fetch_repos: FetchReposKind
}
type ReplyKind = keyof Replies
type ReplyOf<K extends ReplyKind> = Replies[K]

let idSeq = 0
function newCommandId(): string {
  idSeq += 1
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `menu-${Date.now()}-${idSeq}`
}

export function createRunMenuApi(session: Pick<ControllerSession, 'send' | 'onFrame' | 'hostFeatures'>) {
  /** The Host takes run actions at all (rename, pin, delete, mark unread). */
  const canAct = computed(() => hostHas(session.hostFeatures.value, FEATURE_RUN_ACTIONS))
  /** …and the session menu's other ones (protect, refetch, log, History, Clear all). */
  const hasMenu = computed(() => canAct.value && hostHas(session.hostFeatures.value, FEATURE_RUN_MENU))
  /** …and "Fetch Issue / PR" of the rail's split button. */
  const canFetch = computed(() => canAct.value && hostHas(session.hostFeatures.value, FEATURE_RUN_FETCH))

  function call(cmd: CmdPayload): Promise<AckResult> {
    return new Promise((resolve, reject) => {
      const sent = session.send(cmd, (accepted, reason, runId, _itemId, count) => {
        if (accepted) resolve({ count: count ?? null, runId: runId ?? null })
        else reject(new RunMenuError(reason ?? 'rejected'))
      })
      if (!sent) reject(new RunMenuError('connection_lost'))
    })
  }

  /** For the commands the Host does not ack (`run_seen`, `cancel_run`): sent = done. */
  function fire(cmd: CmdPayload): Promise<AckResult> {
    return session.send(cmd) ? Promise.resolve({ count: null, runId: null }) : Promise.reject(new RunMenuError('connection_lost'))
  }

  /** Send `cmd` and resolve with its reply frame (null if none came). */
  function request<K extends ReplyKind>(cmd: CmdPayload, kind: K): Promise<ReplyOf<K> | null> {
    const id = newCommandId()
    let reply: ReplyOf<K> | null = null
    const off = session.onFrame(kind, ((f: ReplyOf<K>) => {
      // A Host echoes our id; a frame without one can only be ours (the fake
      // Host of the e2e harness does not echo).
      if (f.command_id === id || f.command_id == null) reply = f
    }) as never)
    return call({ ...cmd, command_id: id })
      .then(() => reply)
      .finally(off)
  }

  return {
    canAct,
    hasMenu,
    canFetch,
    rename: (runId: string, title: string) => call(runRenameCmd(runId, title)),
    setPinned: (runId: string, on: boolean) => call(runSetPinnedCmd(runId, on)),
    setProtected: (runId: string, on: boolean) => call(runSetProtectedCmd(runId, on)),
    markRead: (runId: string) => fire(runSeenCmd(runId)),
    markUnread: (runId: string) => call(runMarkUnreadCmd(runId)),
    stop: (runId: string) => fire(cancelRunCmd(runId)),
    remove: (runId: string) => call(runDeleteCmd(runId)),
    refetch: (runId: string) => call(runRefetchCmd(runId)),
    readLog: (runId: string): Promise<RunLogKind | null> => request(runLogReadCmd(runId), 'run_log'),
    historyPage: async (opts: Parameters<typeof runHistoryListCmd>[0]): Promise<HistoryRun[]> =>
      (await request(runHistoryListCmd(opts), 'run_history_page'))?.rows ?? [],
    markAllSeen: async (query?: string | null): Promise<string[]> =>
      (await request(runsMarkAllSeenCmd(query), 'runs_marked_seen'))?.run_ids ?? [],
    markManyUnread: (runIds: string[]) => call(runsMarkUnreadCmd(runIds)),
    clearAll: async (projectId: string): Promise<number> => (await call(runsClearAllCmd(projectId))).count ?? 0,
    fetchRepos: async (projectId: string): Promise<FetchRepo[]> =>
      (await request(runFetchReposCmd(projectId), 'fetch_repos'))?.repos ?? [],
    /** Fetch the issue / PR `url` names; resolves with the new run's id. */
    fetchRef: async (projectId: string, url: string, clientMsgId: string, linkedIssue?: number | null): Promise<string | null> =>
      (await call(runFetchCmd(projectId, url, clientMsgId, linkedIssue))).runId,
  }
}

export type RunMenuApi = ReturnType<typeof createRunMenuApi>

/** Where to anchor a menu: the pointer, or (the Menu key / Shift+F10 fire at
 * 0,0) under the row — as the desktop's `menuPoint`. */
export function menuPoint(e: MouseEvent): { x: number; y: number } {
  if (e.clientX || e.clientY || !(e.currentTarget instanceof HTMLElement)) return { x: e.clientX, y: e.clientY }
  const box = e.currentTarget.getBoundingClientRect()
  return { x: box.left + 24, y: box.bottom }
}
