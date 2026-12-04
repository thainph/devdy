/**
 * The web Projects pane's project administration (host feature
 * `project_admin`, see src/lib/remoteDesktop/projectAdmin.ts): Add Project
 * (`project_detect` on a typed folder, then `project_add`), Remove, and the
 * project settings beyond the switches. The Host answers every settings write
 * with the fresh `project_settings`, so nothing is re-fetched by hand; each
 * write resolves to its outcome so the screen can toast like the desktop.
 */
import { computed, reactive } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  projectAddCmd,
  projectBoardSetCmd,
  projectConflictResolveCmd,
  projectDetectCmd,
  projectGroupSetCmd,
  projectRemoveCmd,
  projectRenameCmd,
  projectRepoAddCmd,
  projectRepoRemoveCmd,
  projectSettingsGetCmd,
  projectToolPermSetCmd,
  projectWorktreeRemoveCmd,
  projectWorktreeSetCmd,
  type ProjectDetectedKind,
  type ProjectSettingsKind,
  type RepoInputWire,
} from '@/lib/remoteDesktop/projectAdmin'
import { hostHas, type CmdPayload } from '../../protocol'
import type { ControllerSession } from '../../session'

export interface AdminOutcome {
  ok: boolean
  /** The refusal, already a sentence; null when accepted. */
  error: string | null
  /** What an add created (the new project's id). */
  itemId: string | null
}

let seq = 0
/** A stable id for one Add, so a re-send after a lost ack adds the project once. */
function newClientMsgId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `project-add-${Date.now()}-${seq++}`
}

export function createProjectAdminSource(session: ControllerSession) {
  const { t, te } = useI18n()

  const state = reactive({
    /** The project whose settings were last asked for. */
    projectId: null as string | null,
    settings: null as ProjectSettingsKind | null,
    loadFailed: false,
    /** The folder last sent to `project_detect`, and its answer. */
    detectPath: null as string | null,
    detected: null as ProjectDetectedKind | null,
  })

  const available = computed(
    () => hostHas(session.hostFeatures.value, 'project_admin') && hostHas(session.hostFeatures.value, 'data'),
  )

  function describe(reason: string | null): string {
    if (reason && te(`remoteDesktop.projects.errors.${reason}`)) return t(`remoteDesktop.projects.errors.${reason}`)
    return session.errors.describe(reason)
  }

  const offSettings = session.onFrame('project_settings', (p) => {
    if (p.project_id === state.projectId) state.settings = p
  })
  const offDetected = session.onFrame('project_detected', (p) => {
    state.detected = p
  })
  const offReset = session.onReset(() => {
    state.settings = null
    state.detected = null
  })

  function send(cmd: CmdPayload): Promise<AdminOutcome> {
    return new Promise((resolve) => {
      const sent = session.send(cmd, (accepted, reason, _runId, itemId) =>
        resolve({ ok: accepted, error: accepted ? null : describe(reason ?? null), itemId: itemId ?? null }),
      )
      if (!sent) resolve({ ok: false, error: describe('not_connected'), itemId: null })
    })
  }

  function loadSettings(projectId: string): void {
    if (state.projectId !== projectId) state.settings = null
    state.projectId = projectId
    state.loadFailed = false
    void send(projectSettingsGetCmd(projectId)).then((r) => {
      if (!r.ok && state.projectId === projectId) state.loadFailed = true
    })
  }

  /** Detect what a typed folder holds; the answer lands in `state.detected`. */
  function detect(path: string): Promise<AdminOutcome> {
    state.detectPath = path
    state.detected = null
    return send(projectDetectCmd(path))
  }

  const pid = () => state.projectId ?? ''

  return {
    state,
    available,
    dispose(): void {
      offSettings()
      offDetected()
      offReset()
    },
    loadSettings,
    detect,
    clearDetected(): void {
      state.detectPath = null
      state.detected = null
    },
    add: (input: { path: string; name: string; repos: RepoInputWire[] }) =>
      send(projectAddCmd({ ...input, clientMsgId: newClientMsgId() })),
    remove: (projectId: string) => send(projectRemoveCmd(projectId)),
    rename: (name: string) => send(projectRenameCmd(pid(), name)),
    addRepo: (repo: RepoInputWire) => send(projectRepoAddCmd(pid(), repo)),
    removeRepo: (repoId: string) => send(projectRepoRemoveCmd(pid(), repoId)),
    saveWorktree: (s: { baseBranch: string | null; setupCmd: string | null }) => send(projectWorktreeSetCmd(pid(), s)),
    removeWorktree: (id: string) => send(projectWorktreeRemoveCmd(pid(), id)),
    setBoard: (boardId: string | null) => send(projectBoardSetCmd(pid(), boardId)),
    setGroup: (kind: 'skill' | 'rule', groupId: string, enabled: boolean) =>
      send(projectGroupSetCmd(pid(), kind, groupId, enabled)),
    resolveConflict: (kind: 'skill' | 'rule', id: string, overwrite: boolean) =>
      send(projectConflictResolveCmd(pid(), kind, id, overwrite)),
    setToolPerm: (op: 'allow' | 'deny' | 'reset' | 'reset_all', tool?: string) =>
      send(projectToolPermSetCmd(pid(), op, tool)),
  }
}

export type ProjectAdminSource = ReturnType<typeof createProjectAdminSource>
