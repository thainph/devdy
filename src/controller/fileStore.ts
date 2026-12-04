/**
 * The session file viewer's state (host feature `file_read`): which file sheet
 * is open, the "Changed files" sheet, and `read_project_file` requests matched
 * to their `project_file` answers by `request_id`.
 *
 * Created once in `App.vue` and handed down with `provide`, so the session
 * screen only mounts {@link SessionFiles} instead of threading new props.
 */
import { reactive, type InjectionKey } from 'vue'
import { splitLineRef } from '@/lib/sessionChanges'
import type { CommandAckHandler } from './connection'
import { listProjectFilesCmd, readItemFileCmd, readProjectFileCmd, type CmdPayload, type ProjectFileKind, type StreamPayload } from './protocol'

type Send = (cmd: CmdPayload, onAck?: CommandAckHandler) => boolean

/** A failed read: the Host's short code, or a transport one. */
export interface FileReadError {
  error: string
}
export type FileReadResult = ProjectFileKind | FileReadError

/** How long to wait for the file once the Host accepted the request. */
const READ_TIMEOUT_MS = 30_000

export interface FileViewTarget {
  path: string
  line: number | null
}

export function createFileStore(send: Send, runId: () => string | null, enabled: () => boolean) {
  const state = reactive({
    /** The file sheet on screen, if any. */
    viewer: null as FileViewTarget | null,
    /** The "Changed files" sheet is open. */
    changesOpen: false,
  })
  const pending = new Map<string, { resolve: (r: FileReadResult) => void; timer: ReturnType<typeof setTimeout> }>()
  let seq = 0

  function settle(id: string, r: FileReadResult): void {
    const p = pending.get(id)
    if (!p) return
    clearTimeout(p.timer)
    pending.delete(id)
    p.resolve(r)
  }

  /** Ask the Host for one file of `forRun`'s project (default: the run on screen). */
  function read(path: string, forRun?: string | null): Promise<FileReadResult> {
    const run = forRun || runId()
    if (!run) return Promise.resolve({ error: 'no_run' })
    return request((id) => readProjectFileCmd(run, path, id))
  }

  /** One file under a project's root, no run (a note / todo's relative link;
   * host feature `items_v2`). */
  function readInProject(projectId: string, path: string): Promise<FileReadResult> {
    return request((id) => readItemFileCmd(projectId, path, id))
  }

  function request(cmd: (requestId: string) => CmdPayload): Promise<FileReadResult> {
    const id =
      typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
        ? crypto.randomUUID()
        : `file-${Date.now()}-${++seq}`
    return new Promise((resolve) => {
      const timer = setTimeout(() => settle(id, { error: 'timeout' }), READ_TIMEOUT_MS)
      pending.set(id, { resolve, timer })
      const sent = send(cmd(id), (accepted, reason) => {
        if (!accepted) settle(id, { error: reason ?? 'rejected' })
      })
      if (!sent) settle(id, { error: 'offline' })
    })
  }

  function apply(p: StreamPayload): void {
    if (p.kind === 'project_file') settle(p.request_id, p)
  }

  /** Open the viewer on a path from the stream (`path`, `path:42`, `path#L42`). */
  function open(raw: string, line?: number | null): void {
    if (!enabled()) return
    const ref = splitLineRef(raw)
    state.viewer = { path: ref.path, line: line ?? ref.line }
  }

  function closeViewer(): void {
    state.viewer = null
  }

  /** Refresh the project file list that makes paths in the stream tappable. */
  function requestFiles(): void {
    const run = runId()
    if (run && enabled()) send(listProjectFilesCmd(run))
  }

  function reset(): void {
    for (const id of [...pending.keys()]) settle(id, { error: 'offline' })
    state.viewer = null
    state.changesOpen = false
  }

  return { state, enabled, read, readInProject, apply, open, closeViewer, requestFiles, reset }
}

export type FileStore = ReturnType<typeof createFileStore>

export const FILE_STORE_KEY: InjectionKey<FileStore> = Symbol('controller-file-store')
