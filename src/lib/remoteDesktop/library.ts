// The Skills & Rules library on the Remote Control wire (host feature
// `skills_rules`, src-tauri/src/remote/library.rs): the desktop's Skills and
// Rules screens — items, a skill's extra files, import / export and the
// skill / rule groups.
//
// Pure logic only — no Vue / Tauri imports — so it is unit-tested directly
// (src/lib/__tests__/remoteLibrary.test.mjs).
import type { CmdPayload } from '../../controller/protocol.ts'

export type LibraryKind = 'skill' | 'rule'
export type LibraryTarget = 'claude' | 'codex' | 'both'
export type LibraryGroupColor = 'primary' | 'info' | 'success' | 'warning' | 'neutral'

/** A skill or rule as listed (no folder: the Host keeps it). */
export interface LibraryItemWire {
  id: string
  name: string
  description: string
  target: LibraryTarget
  updated_at: string
}

/** A skill / rule group (the desktop's `Group`). */
export interface LibraryGroupWire {
  id: string
  name: string
  description: string
  color: LibraryGroupColor | null
  position: number
  member_count: number
  updated_at: string
}

export interface LibraryKindFrame {
  kind: 'library'
  item_kind: LibraryKind
  items: LibraryItemWire[]
  groups: LibraryGroupWire[]
  /** `[item id, group id]` pairs. */
  item_groups: [string, string][]
}

export interface LibraryItemKind {
  kind: 'library_item'
  item_kind: LibraryKind
  item: LibraryItemWire
  content: string
  /** A skill's extra files (relative paths, SKILL.md left out). */
  files: { path: string; size: number }[]
}

export interface LibraryOutcomeKind {
  kind: 'library_outcome'
  command_id: string
  applied: number
  /** Projects (or, for a member change, items) it failed for. */
  failed: string[]
  saved_without_folder: string[]
}

export type SkillFileIssue = 'too_large' | 'binary' | 'unreadable'

export interface SkillFileKind {
  kind: 'skill_file'
  item_id: string
  path: string
  text: string | null
  issue: SkillFileIssue | null
}

export interface LibraryExportKind {
  kind: 'library_export'
  command_id: string
  file_name: string
  data_base64: string
}

export interface LibraryGroupMembersKind {
  kind: 'library_group_members'
  item_kind: LibraryKind
  group_id: string
  item_ids: string[]
}

type Obj = Record<string, unknown>

const isObj = (v: unknown): v is Obj => !!v && typeof v === 'object' && !Array.isArray(v)
const list = (v: unknown): Obj[] => (Array.isArray(v) ? v.filter(isObj) : [])
const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((s): s is string => typeof s === 'string') : [])
const text = (v: unknown): string => (typeof v === 'string' ? v : '')
const num = (v: unknown): number => (typeof v === 'number' && Number.isFinite(v) ? v : 0)
const libKind = (v: unknown): LibraryKind | null => (v === 'skill' || v === 'rule' ? v : null)
const target = (v: unknown): LibraryTarget => (v === 'claude' || v === 'codex' ? v : 'both')
const COLORS: readonly string[] = ['primary', 'info', 'success', 'warning', 'neutral']

function item(o: Obj): LibraryItemWire | null {
  if (typeof o.id !== 'string' || typeof o.name !== 'string') return null
  return { id: o.id, name: o.name, description: text(o.description), target: target(o.target), updated_at: text(o.updated_at) }
}

function group(o: Obj): LibraryGroupWire | null {
  if (typeof o.id !== 'string' || typeof o.name !== 'string') return null
  return {
    id: o.id,
    name: o.name,
    description: text(o.description),
    color: typeof o.color === 'string' && COLORS.includes(o.color) ? (o.color as LibraryGroupColor) : null,
    position: num(o.position),
    member_count: num(o.member_count),
    updated_at: text(o.updated_at),
  }
}

export function parseLibrary(o: Obj): LibraryKindFrame | null {
  const k = libKind(o.item_kind)
  if (!k || !Array.isArray(o.items)) return null
  return {
    kind: 'library',
    item_kind: k,
    items: list(o.items).map(item).filter((i): i is LibraryItemWire => !!i),
    groups: list(o.groups).map(group).filter((g): g is LibraryGroupWire => !!g),
    item_groups: (Array.isArray(o.item_groups) ? o.item_groups : [])
      .filter((p): p is [string, string] => Array.isArray(p) && typeof p[0] === 'string' && typeof p[1] === 'string')
      .map((p) => [p[0], p[1]]),
  }
}

export function parseLibraryItem(o: Obj): LibraryItemKind | null {
  const k = libKind(o.item_kind)
  const it = isObj(o.item) ? item(o.item) : null
  if (!k || !it || typeof o.content !== 'string') return null
  return {
    kind: 'library_item',
    item_kind: k,
    item: it,
    content: o.content,
    files: list(o.files)
      .filter((f) => typeof f.path === 'string')
      .map((f) => ({ path: f.path as string, size: num(f.size) })),
  }
}

export function parseLibraryOutcome(o: Obj): LibraryOutcomeKind {
  return {
    kind: 'library_outcome',
    command_id: text(o.command_id),
    applied: num(o.applied),
    failed: strings(o.failed),
    saved_without_folder: strings(o.saved_without_folder),
  }
}

export function parseSkillFile(o: Obj): SkillFileKind | null {
  if (typeof o.item_id !== 'string' || typeof o.path !== 'string') return null
  const issue = o.issue === 'too_large' || o.issue === 'binary' || o.issue === 'unreadable' ? o.issue : null
  return {
    kind: 'skill_file',
    item_id: o.item_id,
    path: o.path,
    text: typeof o.text === 'string' ? o.text : null,
    issue: typeof o.text === 'string' ? null : (issue ?? 'unreadable'),
  }
}

export function parseLibraryExport(o: Obj): LibraryExportKind | null {
  if (typeof o.file_name !== 'string' || typeof o.data_base64 !== 'string') return null
  return { kind: 'library_export', command_id: text(o.command_id), file_name: o.file_name, data_base64: o.data_base64 }
}

export function parseLibraryGroupMembers(o: Obj): LibraryGroupMembersKind | null {
  const k = libKind(o.item_kind)
  if (!k || typeof o.group_id !== 'string') return null
  return { kind: 'library_group_members', item_kind: k, group_id: o.group_id, item_ids: strings(o.item_ids) }
}

/** The desktop's `skills.detail.file*` message for a file the Host would not show. */
export function skillFileIssueKey(issue: SkillFileIssue): string {
  return issue === 'too_large'
    ? 'skills.detail.fileTooLarge'
    : issue === 'binary'
      ? 'skills.detail.fileBinary'
      : 'skills.detail.fileUnreadable'
}

/** item id → group ids (the desktop groups store's `itemGroups`). */
export function itemGroupsMap(pairs: [string, string][]): Record<string, string[]> {
  const map: Record<string, string[]> = {}
  for (const [itemId, groupId] of pairs) (map[itemId] ??= []).push(groupId)
  return map
}

/** An outcome frame as the desktop's `ApplyAllOutcome` (failures name projects
 * only: the Host keeps the error text). */
export function applyOutcome(o: LibraryOutcomeKind | null): {
  applied: number
  failures: { project_id: string; project_name: string; error: string }[]
  saved_without_folder: { project_id: string; project_name: string }[]
} {
  return {
    applied: o?.applied ?? 0,
    failures: (o?.failed ?? []).map((name) => ({ project_id: name, project_name: name, error: '' })),
    saved_without_folder: (o?.saved_without_folder ?? []).map((name) => ({ project_id: name, project_name: name })),
  }
}

// ---- Commands -------------------------------------------------------------

/** Largest markdown / skill file the Host takes (MAX_FILE_BYTES). */
export const MAX_LIBRARY_FILE_BYTES = 256 * 1024
/** Largest skill archive the Host takes (MAX_IMPORT_BYTES). */
export const MAX_SKILL_ARCHIVE_BYTES = 2 * 1024 * 1024

/** The editor fields a create / update sends. */
export interface LibraryItemInput {
  name: string
  description: string
  target: LibraryTarget
  content: string
}

const cmd = (action: CmdPayload['action'], rest: Partial<CmdPayload> = {}): CmdPayload => ({ kind: 'cmd', action, ...rest })

export const libraryListCmd = (kind: LibraryKind): CmdPayload => cmd('library_list', { patch: { kind } })
export const libraryGetCmd = (kind: LibraryKind, id: string): CmdPayload =>
  cmd('library_get', { item_id: id, patch: { kind } })
export const libraryCreateCmd = (kind: LibraryKind, input: LibraryItemInput, clientMsgId: string): CmdPayload =>
  cmd('library_create', { client_msg_id: clientMsgId, patch: { kind, ...input } })
export const libraryUpdateCmd = (kind: LibraryKind, id: string, input: LibraryItemInput): CmdPayload =>
  cmd('library_update', { item_id: id, patch: { kind, ...input } })
export const libraryDeleteCmd = (kind: LibraryKind, id: string): CmdPayload =>
  cmd('library_delete', { item_id: id, patch: { kind } })
export const libraryApplyAllCmd = (kind: LibraryKind, id: string): CmdPayload =>
  cmd('library_apply_all', { item_id: id, patch: { kind } })
/** `id` omitted: every item of the kind. */
export const libraryReapplyCmd = (kind: LibraryKind, id?: string): CmdPayload =>
  cmd('library_reapply', id ? { item_id: id, patch: { kind } } : { patch: { kind } })
/** A skill archive (base64) or a rule's markdown. */
export function libraryImportCmd(
  kind: LibraryKind,
  file: { name: string; dataBase64?: string; text?: string },
  clientMsgId: string,
): CmdPayload {
  return cmd('library_import', {
    client_msg_id: clientMsgId,
    file_name: file.name,
    patch: { kind },
    ...(kind === 'skill' ? { data_base64: file.dataBase64 ?? '' } : { content: file.text ?? '' }),
  })
}
export const libraryExportCmd = (kind: LibraryKind, id: string): CmdPayload =>
  cmd('library_export', { item_id: id, patch: { kind } })
export const skillFileReadCmd = (id: string, path: string): CmdPayload => cmd('skill_file_read', { item_id: id, path })
export const skillFileWriteCmd = (id: string, path: string, content: string): CmdPayload =>
  cmd('skill_file_write', { item_id: id, path, content })
export const skillFileDeleteCmd = (id: string, path: string): CmdPayload => cmd('skill_file_delete', { item_id: id, path })

export interface LibraryGroupInput {
  name: string
  description: string
  color: LibraryGroupColor | null
}

export const libraryGroupCreateCmd = (kind: LibraryKind, input: LibraryGroupInput, clientMsgId: string): CmdPayload =>
  cmd('library_group_create', { client_msg_id: clientMsgId, patch: { kind, ...input } })
export const libraryGroupUpdateCmd = (kind: LibraryKind, id: string, input: LibraryGroupInput): CmdPayload =>
  cmd('library_group_update', { item_id: id, patch: { kind, ...input } })
export const libraryGroupDeleteCmd = (kind: LibraryKind, id: string): CmdPayload =>
  cmd('library_group_delete', { item_id: id, patch: { kind } })
export const libraryGroupReorderCmd = (kind: LibraryKind, ids: string[]): CmdPayload =>
  cmd('library_group_reorder', { item_ids: ids, patch: { kind } })
export const libraryGroupMembersGetCmd = (kind: LibraryKind, id: string): CmdPayload =>
  cmd('library_group_members_get', { item_id: id, patch: { kind } })
export const libraryGroupApplyAllCmd = (kind: LibraryKind, id: string): CmdPayload =>
  cmd('library_group_apply_all', { item_id: id, patch: { kind } })
export const libraryGroupMembersSetCmd = (kind: LibraryKind, id: string, itemIds: string[]): CmdPayload =>
  cmd('library_group_members_set', { item_id: id, item_ids: itemIds, patch: { kind } })
