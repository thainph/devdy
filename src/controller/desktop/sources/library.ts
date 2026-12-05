/**
 * The web Skills / Rules panes' data (host feature `skills_rules`, see
 * src/lib/remoteDesktop/library.ts): one kind's library — items, groups,
 * memberships — kept from the Host's `library` frames (every write answers
 * with a fresh one), and the ports the shared detail panes and group manager
 * read through (lib/ports/library). A request that the Host answers with a
 * frame (an item, a file, an outcome, an export) resolves with that frame,
 * which arrives before its ack.
 */
import { computed, reactive } from 'vue'
import { useI18n } from 'vue-i18n'
import type { GroupsSource, RuleDetailSource, SkillDetailSource, SkillFileRead } from '@/lib/ports/library'
import type { ApplyAllOutcome, Rule } from '@/stores/rules'
import type { Skill } from '@/stores/skills'
import type { Group, GroupApplyOutcome } from '@/stores/groups'
import {
  applyOutcome,
  itemGroupsMap,
  libraryApplyAllCmd,
  libraryCreateCmd,
  libraryDeleteCmd,
  libraryExportCmd,
  libraryGetCmd,
  libraryGroupApplyAllCmd,
  libraryGroupCreateCmd,
  libraryGroupDeleteCmd,
  libraryGroupMembersGetCmd,
  libraryGroupMembersSetCmd,
  libraryGroupReorderCmd,
  libraryGroupUpdateCmd,
  libraryImportCmd,
  libraryListCmd,
  libraryReapplyCmd,
  libraryUpdateCmd,
  skillFileIssueKey,
  skillFileReadCmd,
  type LibraryExportKind,
  type LibraryItemInput,
  type LibraryItemKind,
  type LibraryItemWire,
  type LibraryKind,
  type LibraryOutcomeKind,
} from '@/lib/remoteDesktop/library'
import { createRetryMsgId } from '@/lib/remoteDesktop/retryMsgId'
import { FEATURE_DATA, FEATURE_SKILLS_RULES, hostHas, type CmdPayload } from '../../protocol'
import type { ControllerSession, FrameOf, StreamKind } from '../../session'

/** A refused command, its reason already a sentence. */
export class LibraryError extends Error {}

let seq = 0
function newId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `library-${Date.now()}-${seq++}`
}

/** A listed item as the desktop's `Skill` / `Rule` row (no folder on the web). */
function row(i: LibraryItemWire): Skill & Rule {
  return { ...i, source_path: '' }
}

export function createLibrarySource(session: ControllerSession, kind: LibraryKind) {
  const { t, te } = useI18n()

  const state = reactive({
    items: [] as (Skill & Rule)[],
    groups: [] as Group[],
    itemGroups: {} as Record<string, string[]>,
    loading: false,
    error: null as string | null,
    /** A list has arrived since the screen opened. */
    loaded: false,
  })

  const available = computed(
    () => hostHas(session.hostFeatures.value, FEATURE_SKILLS_RULES) && hostHas(session.hostFeatures.value, FEATURE_DATA),
  )

  // A retry of the very same create after a lost ack is applied once (see retryMsgId).
  const createIds = createRetryMsgId(newId)
  const groupIds = createRetryMsgId(newId)
  const importIds = createRetryMsgId(newId)

  function describe(reason: string | null): string {
    if (reason && te(`remoteDesktop.library.errors.${reason}`)) return t(`remoteDesktop.library.errors.${reason}`)
    return session.errors.describe(reason)
  }

  const offList = session.onFrame('library', (p) => {
    if (p.item_kind !== kind) return
    state.items = p.items.map(row)
    state.groups = p.groups.map((g) => ({ ...g }))
    state.itemGroups = itemGroupsMap(p.item_groups)
    state.loading = false
    state.error = null
    state.loaded = true
  })

  /** Send `cmd`; resolve with the ack's item id, or throw the refusal. */
  function send(cmd: CmdPayload): Promise<string | null> {
    return new Promise((resolve, reject) => {
      const sent = session.send(cmd, (accepted, reason, _runId, itemId) =>
        accepted ? resolve(itemId ?? null) : reject(new LibraryError(describe(reason ?? null))),
      )
      if (!sent) reject(new LibraryError(describe('not_connected')))
    })
  }

  /** Send `cmd` and resolve with the `frame` it is answered with (the last
   * one `match` accepts before the ack). */
  async function request<K extends StreamKind>(
    cmd: CmdPayload,
    frame: K,
    match: (p: FrameOf<K>) => boolean = () => true,
  ): Promise<FrameOf<K> | null> {
    let got: FrameOf<K> | null = null
    const off = session.onFrame(frame, (p) => {
      if (match(p)) got = p
    })
    try {
      await send(cmd)
      return got
    } finally {
      off()
    }
  }

  function fetch(): void {
    state.loading = !state.loaded
    send(libraryListCmd(kind)).catch((e: Error) => {
      state.loading = false
      state.error = e.message
    })
  }

  const offReset = session.onReset(() => {
    state.loading = false
  })

  async function getItem(id: string): Promise<LibraryItemKind> {
    const p = await request(libraryGetCmd(kind, id), 'library_item', (f) => f.item_kind === kind && f.item.id === id)
    if (!p) throw new LibraryError(describe('not_found'))
    return p
  }

  /** The item the ack names, from the list frame that came with it. */
  function saved(id: string | null, input: LibraryItemInput): Skill & Rule {
    const listed = id ? state.items.find((i) => i.id === id) : undefined
    return listed ?? { id: id ?? '', ...input, updated_at: new Date().toISOString(), source_path: '' }
  }

  async function create(input: LibraryItemInput): Promise<Skill & Rule> {
    const id = await send(libraryCreateCmd(kind, input, createIds.idFor(input)))
    createIds.done()
    return saved(id, input)
  }

  async function update(id: string, input: LibraryItemInput): Promise<Skill & Rule> {
    await send(libraryUpdateCmd(kind, id, input))
    return saved(id, input)
  }

  /** A failure line's detail: the Host keeps the error text. */
  const detail = () => t('remoteDesktop.library.failedDetail')

  function asApplyAll(o: LibraryOutcomeKind | null): ApplyAllOutcome {
    const r = applyOutcome(o)
    return { ...r, failures: r.failures.map((f) => ({ ...f, error: detail() })) }
  }

  const outcomeOf = (cmd: CmdPayload) => request(cmd, 'library_outcome')

  const skillSource: SkillDetailSource = {
    async getSkill(id) {
      const p = await getItem(id)
      return { skill: row(p.item), content: p.content }
    },
    createSkill: (p) => create(p),
    updateSkill: ({ id, ...p }) => update(id, p),
    async listFiles(skill) {
      if (!skill.id) return []
      return (await getItem(skill.id)).files.map((f) => f.path)
    },
    async readFile(skill, path): Promise<SkillFileRead> {
      const p = await request(skillFileReadCmd(skill.id, path), 'skill_file', (f) => f.item_id === skill.id && f.path === path)
      if (!p) return { issue: 'skills.detail.fileUnreadable' }
      return p.text !== null ? { text: p.text } : { issue: skillFileIssueKey(p.issue ?? 'unreadable') }
    },
    openFolder: null,
  }

  const ruleSource: RuleDetailSource = {
    async getRule(id) {
      const p = await getItem(id)
      return { rule: row(p.item), content: p.content }
    },
    createRule: (p) => create(p),
    updateRule: ({ id, ...p }) => update(id, p),
    openRulesFolder: null,
  }

  const groupsSource: GroupsSource = reactive({
    get groups() {
      return state.groups
    },
    async fetchGroups() {
      await send(libraryListCmd(kind))
    },
    async createGroup(p) {
      const id = await send(libraryGroupCreateCmd(kind, p, groupIds.idFor(p)))
      groupIds.done()
      return state.groups.find((g) => g.id === id) ?? { id: id ?? '', ...p, position: 0, member_count: 0, updated_at: '' }
    },
    async updateGroup(p) {
      const { id, ...input } = p
      await send(libraryGroupUpdateCmd(kind, id, input))
      return state.groups.find((g) => g.id === id) ?? { ...p, position: 0, member_count: 0, updated_at: '' }
    },
    async deleteGroup(id) {
      await send(libraryGroupDeleteCmd(kind, id))
    },
    async reorderGroups(from, to) {
      const list = [...state.groups]
      const [moved] = list.splice(from, 1)
      if (!moved) return
      list.splice(to, 0, moved)
      state.groups = list
      try {
        await send(libraryGroupReorderCmd(kind, list.map((g) => g.id)))
      } catch (e) {
        fetch()
        throw e
      }
    },
    async getMembers(id) {
      const p = await request(libraryGroupMembersGetCmd(kind, id), 'library_group_members', (f) => f.group_id === id)
      return p?.item_ids ?? []
    },
    async setMembers(id, itemIds): Promise<GroupApplyOutcome> {
      const o = await outcomeOf(libraryGroupMembersSetCmd(kind, id, itemIds))
      return {
        applied: o?.applied ?? 0,
        failures: (o?.failed ?? []).map((name) => ({ item_id: name, item_name: name, error: detail() })),
      }
    },
    async applyGroupToAllProjects(id) {
      return asApplyAll(await outcomeOf(libraryGroupApplyAllCmd(kind, id)))
    },
  }) as GroupsSource

  return {
    state,
    available,
    fetch,
    skillSource,
    ruleSource,
    groupsSource,
    dispose(): void {
      offList()
      offReset()
    },
    remove: async (id: string) => {
      await send(libraryDeleteCmd(kind, id))
    },
    applyToAll: async (id: string) => asApplyAll(await outcomeOf(libraryApplyAllCmd(kind, id))),
    reapply: async (id?: string) => asApplyAll(await outcomeOf(libraryReapplyCmd(kind, id))),
    /** Import a picked file; resolves to the new item's id. */
    importFile: async (file: { name: string; dataBase64?: string; text?: string }) => {
      const id = await send(libraryImportCmd(kind, file, importIds.idFor(file)))
      importIds.done()
      return id
    },
    /** The item as a file to save (`.zip` for a skill, `.md` for a rule). */
    exportItem: async (id: string): Promise<LibraryExportKind> => {
      const p = await request(libraryExportCmd(kind, id), 'library_export')
      if (!p) throw new LibraryError(describe('failed'))
      return p
    },
  }
}

export type LibrarySource = ReturnType<typeof createLibrarySource>
