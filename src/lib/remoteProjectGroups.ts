// The phone Controller's lists grouped by project (PR, Mentions, Todo, Notes,
// Slack, Radar), like the desktop's group-by-project mode. PRs and mentions use
// the desktop's own grouping (prInboxGrouping, mentionGroups) fixed to the
// project mode; the rest group in the Host's project order with the items of no
// project last.
//
// Pure logic only — no Vue / Tauri imports — so it is unit-tested directly
// (src/lib/__tests__/remoteProjectGroups.test.mjs).
import type { PrInboxItem } from '@/stores/prInbox'
import { groupPrInbox, type PrGroupKind } from './prInboxGrouping.ts'
import { groupMentions, type MentionItem } from './mentionGroups.ts'

/**
 * - `project`:  one Devdy project
 * - `none`:     items without a project (Todo, Notes, Slack)
 * - `unmapped`: PRs / mentions of repos no Devdy project tracks
 */
export type ProjectGroupKind = 'project' | 'none' | 'unmapped'

export interface ProjectGroup<T> {
  /** Stable — also the collapsed state's key. */
  key: string
  kind: ProjectGroupKind
  projectId: string | null
  /** The project's name; empty for the special kinds (the view names them). */
  label: string
  items: T[]
}

export const NO_PROJECT_GROUP_KEY = 'project:__none__'

interface NamedProject {
  id: string
  name: string
}

/**
 * Items grouped by `projectOf`, in the Host's project order; a project the
 * list lacks (an older Host) follows in the order its first item appears,
 * named by `nameOf` (else its id). Items keep their order inside a group; the
 * items of no project come last.
 */
export function groupByProject<T>(
  items: readonly T[],
  projectOf: (item: T) => string | null | undefined,
  projects: readonly NamedProject[],
  nameOf?: (item: T) => string | null | undefined,
): ProjectGroup<T>[] {
  const byId = new Map<string, ProjectGroup<T>>()
  for (const p of projects) {
    byId.set(p.id, { key: `project:${p.id}`, kind: 'project', projectId: p.id, label: p.name, items: [] })
  }
  const none: ProjectGroup<T> = { key: NO_PROJECT_GROUP_KEY, kind: 'none', projectId: null, label: '', items: [] }
  for (const item of items) {
    const id = projectOf(item)
    if (!id) {
      none.items.push(item)
      continue
    }
    let group = byId.get(id)
    if (!group) {
      group = { key: `project:${id}`, kind: 'project', projectId: id, label: nameOf?.(item)?.trim() || id, items: [] }
      byId.set(id, group)
    }
    group.items.push(item)
  }
  const out = [...byId.values()].filter((g) => g.items.length)
  return none.items.length ? [...out, none] : out
}

/** What the desktop's project grouping reads of a PR: the phone's `PrInboxInfo` has it too. */
export type PrProjectFields = Pick<
  PrInboxItem,
  'updated_at' | 'author_is_bot' | 'mapped' | 'project_id' | 'project_name' | 'existing_run_id'
>

export interface PrProjectGroup<T> extends ProjectGroup<T> {
  /** Mapped PRs without a review session — the "to do" pill. */
  unreviewedCount: number
}

const PR_KINDS: Record<Exclude<PrGroupKind, 'bots'>, ProjectGroupKind> = { all: 'project', normal: 'project', unmapped: 'unmapped' }

/** A bot-authored PR: the phone never shows nor counts one (list, groups, tab badge). */
export function isBotPr(pr: Pick<PrInboxItem, 'author_is_bot'>): boolean {
  return pr.author_is_bot
}

/**
 * PRs by project with the desktop's grouping (groupPrInbox, project mode):
 * newest group first, repos not in Devdy last; bot PRs ({@link isBotPr}) are
 * left out. The project mode reads only {@link PrProjectFields}, which the
 * phone's PR rows carry as well.
 */
export function groupPrsByProject<T extends PrProjectFields>(items: readonly T[]): PrProjectGroup<T>[] {
  const grouped = groupPrInbox(items as unknown as PrInboxItem[], { groupBy: 'project', hideBots: true, isBot: isBotPr })
  return grouped.groups.flatMap((g) => {
    if (g.kind === 'bots') return []
    const first = g.items[0] as unknown as T | undefined
    return {
      key: g.key,
      kind: PR_KINDS[g.kind],
      projectId: g.kind === 'normal' ? (first?.project_id ?? null) : null,
      label: g.label,
      items: g.items as unknown as T[],
      unreviewedCount: g.unreviewedCount,
    }
  })
}

/** What the desktop's mention grouping reads in project mode. */
export type MentionProjectFields = Pick<MentionItem, 'project_id' | 'project_name'>

/** Mentions by project (groupMentions, project mode): repos not in Devdy last. */
export function groupMentionsByProject<T extends MentionProjectFields>(items: readonly T[]): ProjectGroup<T>[] {
  return groupMentions(items as unknown as MentionItem[], 'project').map((g) => {
    const first = g.items[0] as unknown as T | undefined
    return {
      key: g.unmapped ? 'project:__unmapped__' : g.key,
      kind: g.unmapped ? 'unmapped' : 'project',
      projectId: g.unmapped ? null : (first?.project_id ?? null),
      label: g.label,
      items: g.items as unknown as T[],
    }
  })
}
