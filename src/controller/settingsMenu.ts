/**
 * The Controller's settings menus; each entry opens its own screen.
 * A project's Setting (Project tab → a card's Setting) lists its switch screens,
 * each a {@link ToggleGroup} in the desktop project settings' order; the Setting
 * tab's {@link SettingsPage}s are `focus` (the Host's Focus settings) and this
 * phone's look, language and notifications.
 */
import type { ProjectTogglesKind, ToggleItem, ToggleKind } from './protocol'

export type ToggleGroup = 'skill' | 'rule' | 'mcp' | 'server' | 'github' | 'gitlab' | 'aws' | 'azure' | 'cloudflare' | 'claude'

/** The switch kinds each project screen shows, in the desktop's section order. */
export const TOGGLE_GROUPS: Record<ToggleGroup, readonly ToggleKind[]> = {
  skill: ['skill'],
  rule: ['rule'],
  mcp: ['mcp', 'builtin_mcp', 'builtin_mcp_google'],
  server: ['server'],
  github: ['github_account'],
  gitlab: ['gitlab_account'],
  aws: ['aws_account'],
  azure: ['azure_account'],
  cloudflare: ['cloudflare_account'],
  claude: ['claude_account'],
}

/** Each screen's title, as the desktop project settings name its section. */
export function toggleGroupTitle(group: ToggleGroup): string {
  return `controller.projects.sections.${group}`
}

/** One switch on a project screen. `builtin` rows are the app-wide servers
 * (devdy, google) heading the MCP screen; `isDefault` marks the project's
 * default git / cloud account, or the app-wide Claude account. */
export interface ToggleRow {
  kind: ToggleKind
  id: string | null
  name: string
  enabled: boolean
  isDefault: boolean
  builtin?: { global: boolean }
}

/** A project screen's switches, as the desktop lists them. */
export function toggleRows(tg: ProjectTogglesKind, group: ToggleGroup): ToggleRow[] {
  const defaults = tg.default_account_ids ?? {}
  const rows = (kind: ToggleKind, items: ToggleItem[], defaultId?: string): ToggleRow[] =>
    items.map((i) => ({ kind, id: i.id, name: i.name, enabled: i.enabled, isDefault: !!defaultId && i.id === defaultId }))
  switch (group) {
    case 'skill': return rows('skill', tg.skills)
    case 'rule': return rows('rule', tg.rules)
    case 'mcp': {
      const out: ToggleRow[] = [
        { kind: 'builtin_mcp', id: null, name: 'devdy', enabled: tg.builtin_devdy.enabled, isDefault: false, builtin: { global: tg.builtin_devdy.global } },
      ]
      if (tg.builtin_google) {
        out.push({ kind: 'builtin_mcp_google', id: null, name: 'google', enabled: tg.builtin_google.enabled, isDefault: false, builtin: { global: tg.builtin_google.global } })
      }
      return [...out, ...rows('mcp', tg.mcp_servers)]
    }
    case 'server': return rows('server', tg.servers)
    case 'github': return rows('github_account', tg.github_accounts, defaults.github)
    case 'gitlab': return rows('gitlab_account', tg.gitlab_accounts, defaults.gitlab)
    case 'aws': return rows('aws_account', tg.aws_accounts, defaults.aws)
    case 'azure': return rows('azure_account', tg.azure_accounts, defaults.azure)
    case 'cloudflare': return rows('cloudflare_account', tg.cloudflare_accounts ?? [], defaults.cloudflare)
    case 'claude':
      return tg.claude_accounts.map((a) => ({ kind: 'claude_account', id: a.id, name: a.name, enabled: a.enabled, isDefault: a.is_default }))
  }
}

/** `sync`: pull from another online Devdy desktop (host feature `device_sync`). */
export type SettingsPage = 'theme' | 'language' | 'push' | 'focus' | 'sync'
