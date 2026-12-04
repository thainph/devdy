// Project administration on the Remote Control wire (host feature
// `project_admin`, src-tauri/src/remote/projects_admin.rs): the desktop's Add /
// Remove Project and the project settings beyond the per-project switches —
// Overview (name, repositories, worktrees), GitHub board, skill / rule groups,
// sync conflicts, instruction warnings and tool permissions.
//
// Pure logic only — no Vue / Tauri imports — so it is unit-tested directly
// (src/lib/__tests__/remoteProjectAdmin.test.mjs).
import type { CmdPayload } from '../../controller/protocol.ts'
import type { InstructionWarning } from '@/stores/projects'
import type { GroupColor } from '@/stores/groups'

export type RepoProvider = 'github' | 'gitlab'

/** A repository linked to a project. */
export interface RepoWire {
  id: string
  name: string
  provider: RepoProvider
  github_owner: string | null
  github_repo: string | null
  gitlab_project_path: string | null
}

/** A repo `project_detect` found in the typed folder or a direct subfolder. */
export interface DetectedRepoWire {
  name: string
  path: string
  provider: RepoProvider
  github_owner: string | null
  github_repo: string | null
  gitlab_project_path: string | null
}

export interface WorktreeWire {
  id: string
  path: string
  branch: string
  base_ref: string
  created_at: string
}

/** A GitHub Project (V2) board, under the GitHub account it is configured on. */
export interface BoardWire {
  id: string
  title: string
  url: string
  account_id: string
  account_label: string
  account_username: string | null
}

/** A skill / rule group as seen from the project (desktop `ProjectGroupState`). */
export interface GroupWire {
  group_id: string
  name: string
  description: string
  color: GroupColor | null
  member_count: number
  applied_count: number
  linked: boolean
  state: 'on' | 'mixed' | 'off'
}

export interface ConflictWire {
  id: string
  kind: 'skill' | 'rule'
  name: string
  engine: string
  detected_at: string
}

export interface ToolPermsWire {
  allow: string[]
  deny: string[]
}

export interface ProjectSettingsKind {
  kind: 'project_settings'
  project_id: string
  name: string
  path: string
  repos: RepoWire[]
  worktree_base_branch: string | null
  worktree_setup_cmd: string | null
  worktrees: WorktreeWire[]
  boards: BoardWire[]
  board_id: string | null
  skill_groups: GroupWire[]
  rule_groups: GroupWire[]
  conflicts: ConflictWire[]
  instruction_warnings: InstructionWarning[]
  /** null when the desktop window did not answer. */
  tool_perms: ToolPermsWire | null
}

export interface ProjectDetectedKind {
  kind: 'project_detected'
  path: string
  name: string
  repos: DetectedRepoWire[]
}

type Obj = Record<string, unknown>

const isObj = (v: unknown): v is Obj => !!v && typeof v === 'object' && !Array.isArray(v)
const str = (v: unknown): string | null => (typeof v === 'string' && v !== '' ? v : null)
const list = (v: unknown): Obj[] => (Array.isArray(v) ? v.filter(isObj) : [])
const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((s): s is string => typeof s === 'string') : [])
const provider = (v: unknown): RepoProvider => (v === 'gitlab' ? 'gitlab' : 'github')
const num = (v: unknown): number => (typeof v === 'number' && Number.isFinite(v) ? v : 0)

function coords(o: Obj) {
  return {
    provider: provider(o.provider),
    github_owner: str(o.github_owner),
    github_repo: str(o.github_repo),
    gitlab_project_path: str(o.gitlab_project_path),
  }
}

function group(o: Obj): GroupWire | null {
  if (typeof o.group_id !== 'string' || typeof o.name !== 'string') return null
  const state = o.state === 'on' || o.state === 'mixed' ? o.state : 'off'
  return {
    group_id: o.group_id,
    name: o.name,
    description: typeof o.description === 'string' ? o.description : '',
    color: str(o.color) as GroupColor | null,
    member_count: num(o.member_count),
    applied_count: num(o.applied_count),
    linked: o.linked === true,
    state,
  }
}

/** Narrow a `project_settings` frame; null when it names no project. */
export function parseProjectSettings(o: Obj): ProjectSettingsKind | null {
  if (typeof o.project_id !== 'string' || typeof o.name !== 'string' || typeof o.path !== 'string') return null
  const tp = isObj(o.tool_perms) ? o.tool_perms : null
  return {
    kind: 'project_settings',
    project_id: o.project_id,
    name: o.name,
    path: o.path,
    repos: list(o.repos)
      .filter((r) => typeof r.id === 'string' && typeof r.name === 'string')
      .map((r) => ({ id: r.id as string, name: r.name as string, ...coords(r) })),
    worktree_base_branch: str(o.worktree_base_branch),
    worktree_setup_cmd: str(o.worktree_setup_cmd),
    worktrees: list(o.worktrees)
      .filter((w) => typeof w.id === 'string' && typeof w.branch === 'string')
      .map((w) => ({
        id: w.id as string,
        path: typeof w.path === 'string' ? w.path : '',
        branch: w.branch as string,
        base_ref: typeof w.base_ref === 'string' ? w.base_ref : '',
        created_at: typeof w.created_at === 'string' ? w.created_at : '',
      })),
    boards: list(o.boards)
      .filter((b) => typeof b.id === 'string' && typeof b.url === 'string' && typeof b.account_id === 'string')
      .map((b) => ({
        id: b.id as string,
        title: typeof b.title === 'string' ? b.title : '',
        url: b.url as string,
        account_id: b.account_id as string,
        account_label: typeof b.account_label === 'string' ? b.account_label : '',
        account_username: str(b.account_username),
      })),
    board_id: str(o.board_id),
    skill_groups: list(o.skill_groups).map(group).filter((g): g is GroupWire => !!g),
    rule_groups: list(o.rule_groups).map(group).filter((g): g is GroupWire => !!g),
    conflicts: list(o.conflicts)
      .filter((c) => typeof c.id === 'string' && (c.kind === 'skill' || c.kind === 'rule'))
      .map((c) => ({
        id: c.id as string,
        kind: c.kind as 'skill' | 'rule',
        name: typeof c.name === 'string' ? c.name : '',
        engine: typeof c.engine === 'string' ? c.engine : '',
        detected_at: typeof c.detected_at === 'string' ? c.detected_at : '',
      })),
    instruction_warnings: list(o.instruction_warnings).filter(
      (w) => typeof w.code === 'string',
    ) as unknown as InstructionWarning[],
    tool_perms: tp ? { allow: strings(tp.allow), deny: strings(tp.deny) } : null,
  }
}

/** Narrow a `project_detected` frame. */
export function parseProjectDetected(o: Obj): ProjectDetectedKind | null {
  if (typeof o.path !== 'string' || typeof o.name !== 'string') return null
  return {
    kind: 'project_detected',
    path: o.path,
    name: o.name,
    repos: list(o.repos)
      .filter((r) => typeof r.name === 'string' && typeof r.path === 'string')
      .map((r) => ({ name: r.name as string, path: r.path as string, ...coords(r) })),
  }
}

/** The groups the board tab shows: one per GitHub account that has boards, in
 * the Host's order (as the desktop's `boardGroups`). */
export function boardGroups(boards: BoardWire[]): { accountId: string; label: string; username: string | null; boards: BoardWire[] }[] {
  const out: { accountId: string; label: string; username: string | null; boards: BoardWire[] }[] = []
  for (const b of boards) {
    let g = out.find((x) => x.accountId === b.account_id)
    if (!g) out.push((g = { accountId: b.account_id, label: b.account_label, username: b.account_username, boards: [] }))
    g.boards.push(b)
  }
  return out
}

// ---- Commands -------------------------------------------------------------

/** A repo to link: coordinates from a pasted URL, or a detected folder's. */
export interface RepoInputWire {
  name: string
  /** A detected repo's folder (inside the project folder); omit for a pasted URL. */
  path?: string
  provider: RepoProvider
  github_owner?: string | null
  github_repo?: string | null
  gitlab_project_path?: string | null
}

/** The `patch` object project admin commands carry. */
export type ProjectAdminPatchWire = Record<string, unknown>

const cmd = (action: CmdPayload['action'], rest: Partial<CmdPayload> = {}): CmdPayload => ({ kind: 'cmd', action, ...rest })

export const projectDetectCmd = (path: string): CmdPayload => cmd('project_detect', { path })

export function projectAddCmd(input: { path: string; name: string; repos: RepoInputWire[]; clientMsgId: string }): CmdPayload {
  return cmd('project_add', {
    path: input.path,
    client_msg_id: input.clientMsgId,
    patch: { name: input.name, repos: input.repos },
  })
}

export const projectRemoveCmd = (projectId: string): CmdPayload => cmd('project_remove', { project_id: projectId })
export const projectSettingsGetCmd = (projectId: string): CmdPayload =>
  cmd('project_settings_get', { project_id: projectId })
export const projectRenameCmd = (projectId: string, name: string): CmdPayload =>
  cmd('project_rename', { project_id: projectId, text: name })
export const projectRepoAddCmd = (projectId: string, repo: RepoInputWire): CmdPayload =>
  cmd('project_repo_add', { project_id: projectId, patch: { ...repo } })
export const projectRepoRemoveCmd = (projectId: string, repoId: string): CmdPayload =>
  cmd('project_repo_remove', { project_id: projectId, item_id: repoId })
export const projectWorktreeSetCmd = (
  projectId: string,
  settings: { baseBranch: string | null; setupCmd: string | null },
): CmdPayload =>
  cmd('project_worktree_set', {
    project_id: projectId,
    patch: { base_branch: settings.baseBranch, setup_cmd: settings.setupCmd },
  })
export const projectWorktreeRemoveCmd = (projectId: string, worktreeId: string): CmdPayload =>
  cmd('project_worktree_remove', { project_id: projectId, item_id: worktreeId })
/** `boardId` null switches the project's board off. */
export const projectBoardSetCmd = (projectId: string, boardId: string | null): CmdPayload =>
  cmd('project_board_set', boardId ? { project_id: projectId, item_id: boardId } : { project_id: projectId })
/** On (also the re-apply of a partly applied group) or off. */
export const projectGroupSetCmd = (projectId: string, kind: 'skill' | 'rule', groupId: string, enabled: boolean): CmdPayload =>
  cmd('project_group_set', { project_id: projectId, item_id: groupId, enabled, patch: { kind } })
export const projectConflictResolveCmd = (
  projectId: string,
  kind: 'skill' | 'rule',
  conflictId: string,
  overwrite: boolean,
): CmdPayload => cmd('project_conflict_resolve', { project_id: projectId, item_id: conflictId, patch: { kind, overwrite } })
export const projectToolPermSetCmd = (
  projectId: string,
  op: 'allow' | 'deny' | 'reset' | 'reset_all',
  tool?: string,
): CmdPayload => cmd('project_tool_perm_set', { project_id: projectId, patch: tool ? { op, tool } : { op } })
