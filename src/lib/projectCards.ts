// The Projects page's cards, shared by the desktop (views/ProjectsView.vue) and
// the Remote Control web layout (controller/desktop/views/ProjectsPane.vue):
// the name search and the chips in a card's footer (default git / cloud
// accounts with "+N" more enabled, mapped VPS servers toned by status).
//
// Each app maps its own data into a `ProjectChipInput` (the desktop from its
// account / server stores, the web from the Host's `project_list.links`);
// the order, tones, overflow and fallbacks live here.
//
// Pure logic only — no Vue / Tauri imports — so it is unit-tested directly
// (src/lib/__tests__/projectCards.test.mjs).
import { foldText } from './controllerProjectScope.ts'

/** Mapped servers shown as chips; the rest collapse into one "+N". */
export const MAX_SERVER_CHIPS = 2

export type ProjectChipTone = 'info' | 'warning' | 'success' | 'error' | 'neutral' | 'primary'
export type ProjectChipKind = 'github' | 'gitlab' | 'server' | 'aws' | 'azure' | 'cloudflare'

export interface ProjectChip {
  key: string
  kind: ProjectChipKind
  tone: ProjectChipTone
  label: string
  /** "+N": other enabled accounts beside the default (0: none). */
  extra: number
  title?: string
}

/** The chip folding the servers past {@link MAX_SERVER_CHIPS}. */
export interface ProjectChipOverflow {
  key: string
  kind: 'server-overflow'
  tone: 'neutral'
  count: number
  title: string
}

export type ProjectCardChip = ProjectChip | ProjectChipOverflow

/** A default git account: its label (null: the account is gone) and how many
 * accounts the project enables. */
export interface GitAccountChipInput {
  label: string | null
  count: number
}

/** A default cloud account (only when it still exists) with its tooltip. */
export interface CloudAccountChipInput {
  label: string
  count: number
  title?: string
}

export interface ServerChipInput {
  key: string
  label: string
  /** `online` / `offline` / anything else (unknown). */
  status: string | null
  title?: string
}

export interface ProjectChipInput {
  github?: GitAccountChipInput | null
  gitlab?: GitAccountChipInput | null
  servers?: readonly ServerChipInput[]
  aws?: CloudAccountChipInput | null
  azure?: CloudAccountChipInput | null
  cloudflare?: CloudAccountChipInput | null
}

function serverTone(status: string | null): ProjectChipTone {
  return status === 'online' ? 'success' : status === 'offline' ? 'error' : 'neutral'
}

/** A card's footer chips, in the desktop's order: GitHub, GitLab, servers
 * (+N), AWS, Azure, Cloudflare. `unknownLabel` names a default account that is gone. */
export function buildProjectChips(input: ProjectChipInput, unknownLabel: string): ProjectCardChip[] {
  const out: ProjectCardChip[] = []
  const extra = (count: number) => Math.max(0, count - 1)
  if (input.github) {
    out.push({ key: 'github', kind: 'github', tone: 'info', label: input.github.label ?? unknownLabel, extra: extra(input.github.count) })
  }
  if (input.gitlab) {
    out.push({ key: 'gitlab', kind: 'gitlab', tone: 'warning', label: input.gitlab.label ?? unknownLabel, extra: extra(input.gitlab.count) })
  }
  const servers = input.servers ?? []
  for (const s of servers.slice(0, MAX_SERVER_CHIPS)) {
    out.push({ key: `server:${s.key}`, kind: 'server', tone: serverTone(s.status), label: s.label, extra: 0, title: s.title })
  }
  if (servers.length > MAX_SERVER_CHIPS) {
    const hidden = servers.slice(MAX_SERVER_CHIPS)
    out.push({
      key: 'servers-more',
      kind: 'server-overflow',
      tone: 'neutral',
      count: hidden.length,
      title: hidden.map((s) => s.label).join('\n'),
    })
  }
  if (input.aws) {
    out.push({ key: 'aws', kind: 'aws', tone: 'primary', label: input.aws.label, extra: extra(input.aws.count), title: input.aws.title })
  }
  if (input.azure) {
    out.push({ key: 'azure', kind: 'azure', tone: 'primary', label: input.azure.label, extra: extra(input.azure.count), title: input.azure.title })
  }
  if (input.cloudflare) {
    out.push({ key: 'cloudflare', kind: 'cloudflare', tone: 'primary', label: input.cloudflare.label, extra: extra(input.cloudflare.count), title: input.cloudflare.title })
  }
  return out
}

/** The tooltip of a server chip without the Host's address (the web layout
 * never receives host / login / port): `role · status`. */
export function serverChipTitle(role: string | null, status: string | null): string {
  return [role, status].filter((v): v is string => !!v).join(' · ')
}

/** Projects whose name matches `query` (accent- and case-insensitive), each
 * with its index in `projects` — reordering works on those. */
export function searchProjects<T extends { name: string }>(
  projects: readonly T[],
  query: string,
): { project: T; index: number }[] {
  const q = foldText(query.trim())
  return projects
    .map((project, index) => ({ project, index }))
    .filter(({ project }) => !q || foldText(project.name).includes(q))
}
