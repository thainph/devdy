// The Settings menu: which sections, in which group and order. Shared by the
// desktop (views/SettingsView.vue) and the web desktop layout
// (controller/desktop/views/SettingsPane.vue) so the two cannot drift apart.
// Icons are in components/settings/settingsSectionIcons.ts.

const GROUPS = [
  { id: 'app', sections: ['general', 'focus', 'devices', 'backup', 'storage', 'layout'] },
  { id: 'ai', sections: ['claude', 'codex', 'ai', 'engine', 'browser', 'prompts', 'usage'] },
  { id: 'code', sections: ['github', 'gitlab', 'aws', 'azure', 'cloudflare'] },
  { id: 'chat', sections: ['slack', 'discord', 'slackCustomers', 'google', 'inbox'] },
] as const

export type SettingsGroupId = (typeof GROUPS)[number]['id']
export type SettingsSectionId = (typeof GROUPS)[number]['sections'][number]

export interface SettingsGroup {
  id: SettingsGroupId
  labelKey: string
  sections: { id: SettingsSectionId; labelKey: string }[]
}

/** Opened when no section is asked for. */
export const DEFAULT_SETTINGS_SECTION: SettingsSectionId = 'general'

/** Not on the desktop: `layout` is the web's own, `slackCustomers` a part of Slack. */
const WEB_ONLY: SettingsSectionId[] = ['layout', 'slackCustomers']
/** Not on the web: the shared browser runs on (and is driven from) the desktop only; deleting
 *  files on the Host (Storage) is not a remote action. */
const DESKTOP_ONLY: SettingsSectionId[] = ['browser', 'storage']
/** On the web, only with a Host that has the `slack_accounts` feature. */
const NEEDS_SLACK_ACCOUNTS: SettingsSectionId[] = ['slack', 'discord']

function build(shown: (id: SettingsSectionId) => boolean): SettingsGroup[] {
  return GROUPS.map((g) => ({
    id: g.id,
    labelKey: `settings.groups.${g.id}`,
    sections: g.sections.filter(shown).map((id) => ({
      id,
      labelKey: id === 'layout' ? 'remoteDesktop.settings.layout' : `settings.sections.${id}`,
    })),
  }))
}

export function desktopSettingsGroups(): SettingsGroup[] {
  return build((id) => !WEB_ONLY.includes(id))
}

/** An older Host, without `slack_accounts`, shows Slack customers as their own section. */
export function webSettingsGroups(slackAccounts: boolean): SettingsGroup[] {
  return build((id) => {
    if (DESKTOP_ONLY.includes(id)) return false
    if (NEEDS_SLACK_ACCOUNTS.includes(id)) return slackAccounts
    return id !== 'slackCustomers' || !slackAccounts
  })
}

/** Old section ids still linked from elsewhere (`remote` lives in `devices`, Sync became `backup`). */
const ALIASES = new Map<string, SettingsSectionId>([['remote', 'devices'], ['sync', 'backup'], ['slackCustomers', 'slack']])

/** The desktop section a `?section=` value opens; undefined when it names none. */
export function desktopSectionFromQuery(value: unknown): SettingsSectionId | undefined {
  if (typeof value !== 'string') return undefined
  const id = ALIASES.get(value) ?? value
  return desktopSettingsGroups().flatMap((g) => g.sections).find((s) => s.id === id)?.id
}
