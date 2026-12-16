<script setup lang="ts">
/**
 * Settings (web desktop): the desktop's Settings screen (src/views/
 * SettingsView.vue) — same page header, the same sections in the same
 * order with the same icons, nav and panel classes, and each section as the
 * desktop's card. Values come from the Host (`app_settings`, `settings_mirror`,
 * focus settings, push); controls that decide what the Host executes or that
 * handle secrets are read-only notes here. "Layout" is the only web-only
 * section (this browser's phone / desktop layout).
 */
import { computed, inject, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ArchiveRestore, Cloud, CloudCog, Cpu, FileText, Gauge, Github, Gitlab,
  HardDrive, Inbox, Layout, Lock, MessageSquare, Palette, Radio, Slack, Sparkles,
  Target, Terminal, UserCheck, UserCircle, type LucideIcon,
} from 'lucide-vue-next'
import { Card, PageHeader } from '@/components/ui'
import FocusSettingsCard from '@/components/settings/FocusSettingsCard.vue'
import { useConfirm } from '@/composables/useConfirm'
import { relayHost, shortFingerprint } from '@/lib/controllerConnectionInfo'
import type { FocusSettings } from '@/lib/focus'
import { LAYOUT_CHOICE_KEY, type LayoutChoice } from '../../layoutPreference'
import { FEATURE_CODEX_ACCOUNTS, FEATURE_SLACK_ACCOUNTS, hostHas } from '../../protocol'
import { useControllerSession } from '../../session'
import type { PaneEmits, PaneProps } from '../panes'
import { createAppSettingsSource } from '../sources/appSettings'
import { createSettingsSnapshotSource } from '../sources/settingsSnapshot'
import WebAccountsSection, { type AccountProvider } from './settings/WebAccountsSection.vue'
import WebAiSettings from './settings/WebAiSettings.vue'
import WebBackupSection from './settings/WebBackupSection.vue'
import WebClaudeAccountsSection from './settings/WebClaudeAccountsSection.vue'
import WebCodexAccountsSection from './settings/WebCodexAccountsSection.vue'
import WebDesktopOnlyCard from './settings/WebDesktopOnlyCard.vue'
import WebDiscordSection from './settings/WebDiscordSection.vue'
import WebDevicesSection from './settings/WebDevicesSection.vue'
import WebEngineSection from './settings/WebEngineSection.vue'
import WebGeneralSettings from './settings/WebGeneralSettings.vue'
import WebInboxSection from './settings/WebInboxSection.vue'
import WebPromptSettings from './settings/WebPromptSettings.vue'
import WebSlackCustomersSection from './settings/WebSlackCustomersSection.vue'
import WebSlackSection from './settings/WebSlackSection.vue'
import WebUsageSettings from './settings/WebUsageSettings.vue'

defineProps<PaneProps>()
defineEmits<PaneEmits>()

const { t } = useI18n()
const session = useControllerSession()
const { dataStore, pushStore } = session
const { confirm } = useConfirm()

const layoutChoice = inject(LAYOUT_CHOICE_KEY)
function setLayout(c: LayoutChoice): void {
  if (layoutChoice) layoutChoice.value = c
}

type Section =
  | 'general' | 'focus' | 'github' | 'gitlab' | 'aws' | 'azure' | 'claude' | 'codex' | 'engine'
  | 'ai' | 'google' | 'usage' | 'devices' | 'backup' | 'inbox' | 'slackCustomers' | 'slack' | 'discord' | 'prompts'
  | 'layout'

interface SectionDef {
  id: Section
  labelKey: string
  icon: LucideIcon
  /** Sections that require `settings_mirror` for meaningful content. */
  mirrorSection?: true
  /** Only on a Host with (true) / without (false) the `slack_accounts` feature. */
  slackAccounts?: boolean
}

/** Same order and icons as src/views/SettingsView.vue SECTIONS. */
const ALL_SECTIONS: SectionDef[] = [
  { id: 'general',         labelKey: 'settings.sections.general',         icon: Palette },
  { id: 'focus',           labelKey: 'settings.sections.focus',           icon: Target },
  { id: 'github',          labelKey: 'settings.sections.github',          icon: Github,       mirrorSection: true },
  { id: 'gitlab',          labelKey: 'settings.sections.gitlab',          icon: Gitlab,       mirrorSection: true },
  { id: 'aws',             labelKey: 'settings.sections.aws',             icon: Cloud,        mirrorSection: true },
  { id: 'azure',           labelKey: 'settings.sections.azure',           icon: CloudCog,     mirrorSection: true },
  { id: 'claude',          labelKey: 'settings.sections.claude',          icon: UserCircle,   mirrorSection: true },
  { id: 'codex',           labelKey: 'settings.sections.codex',           icon: Terminal,     mirrorSection: true },
  { id: 'engine',          labelKey: 'settings.sections.engine',          icon: Cpu },
  { id: 'ai',              labelKey: 'settings.sections.ai',              icon: Sparkles },
  { id: 'google',          labelKey: 'settings.sections.google',          icon: HardDrive,    mirrorSection: true },
  { id: 'slack',           labelKey: 'settings.sections.slack',           icon: Slack,        mirrorSection: true, slackAccounts: true },
  { id: 'discord',         labelKey: 'settings.sections.discord',         icon: MessageSquare, slackAccounts: true },
  { id: 'usage',           labelKey: 'settings.sections.usage',           icon: Gauge },
  { id: 'devices',         labelKey: 'settings.sections.devices',         icon: Radio },
  { id: 'backup',          labelKey: 'settings.sections.backup',          icon: ArchiveRestore },
  { id: 'inbox',           labelKey: 'settings.sections.inbox',           icon: Inbox,        mirrorSection: true },
  { id: 'slackCustomers',  labelKey: 'settings.sections.slackCustomers',  icon: UserCheck,    mirrorSection: true, slackAccounts: false },
  { id: 'prompts',         labelKey: 'settings.sections.prompts',         icon: FileText },
  { id: 'layout',          labelKey: 'remoteDesktop.settings.layout',     icon: Layout },
]

const hasSlackAccounts = computed(() => hostHas(session.hostFeatures.value, FEATURE_SLACK_ACCOUNTS))
const SECTIONS = computed(() =>
  ALL_SECTIONS.filter((s) => s.slackAccounts === undefined || s.slackAccounts === hasSlackAccounts.value),
)

// App settings source (engine defaults, models, prompts, devices)
const app = createAppSettingsSource()
onMounted(() => app.load())
// A deep link may land before the session token (and its features) arrived.
watch(app.available, (on) => {
  if (on && !app.settings.value) app.load()
})
const hasApp = computed(() => app.available.value && !!app.settings.value)

// Settings mirror source (account lists, engine/model, claude account, etc.)
const mirror = createSettingsSnapshotSource()
onMounted(() => mirror.load())
watch(mirror.available, (on) => {
  if (on && !mirror.snapshot.value) mirror.load()
})
const hasMirror = computed(() => mirror.available.value && !!mirror.snapshot.value)

const hasPush = computed(() => hostHas(session.hostFeatures.value, 'push'))
const hasCodexAccounts = computed(() => hostHas(session.hostFeatures.value, FEATURE_CODEX_ACCOUNTS))

const picked = ref<Section>('general')
const section = computed<Section>(() =>
  SECTIONS.value.some((s) => s.id === picked.value) ? picked.value : 'general',
)

const link = computed(() => session.state.link.value)
const relay = computed(() => (link.value ? relayHost(link.value.relay_url) : ''))
const fingerprint = computed(
  () => session.conn.value?.state.hostFingerprint.value ?? link.value?.host_fingerprint ?? '',
)
const fingerprintShort = computed(() => (fingerprint.value ? shortFingerprint(fingerprint.value) : ''))

/** The accounts sections, keyed like the snapshot's lists. */
const ACCOUNT_SECTIONS: AccountProvider[] = ['github', 'gitlab', 'aws', 'azure', 'google']
function isAccountSection(s: Section): s is AccountProvider {
  return (ACCOUNT_SECTIONS as string[]).includes(s)
}
function accountsOf(p: AccountProvider) {
  return mirror.snapshot.value?.[`${p}_accounts`] ?? []
}
/** The desktop nav shows how many accounts GitHub / GitLab / AWS / Azure hold. */
function navCount(s: Section): number {
  return hasMirror.value && isAccountSection(s) && s !== 'google' ? accountsOf(s).length : 0
}

// Focus card: the Host's focus settings through the web data store, read
// each time the section opens (the desktop mounts its card only while shown).
watch(section, (s) => { if (s === 'focus') dataStore.loadSettings() }, { immediate: true })
async function saveFocus(next: FocusSettings): Promise<boolean> {
  return (await dataStore.saveSettings(next)).ok
}

async function disconnect(): Promise<void> {
  const ok = await confirm({
    title: t('controller.confirm.disconnect'),
    message: t('controller.confirm.disconnectBody'),
    confirmLabel: t('controller.session.disconnect'),
  })
  if (ok) session.disconnect()
}

const LAYOUT_OPTIONS: { value: LayoutChoice; labelKey: string; descKey: string }[] = [
  { value: 'auto',    labelKey: 'remoteDesktop.settings.layoutAuto',     descKey: 'remoteDesktop.settings.layoutAutoDesc' },
  { value: 'phone',   labelKey: 'remoteDesktop.settings.layoutPhone',    descKey: 'remoteDesktop.settings.layoutPhoneDesc' },
  { value: 'desktop', labelKey: 'remoteDesktop.settings.layoutDesktop',  descKey: 'remoteDesktop.settings.layoutDesktopDesc' },
]
</script>

<template>
  <section class="@container/screen flex h-full min-h-0 flex-col text-foreground" data-pane-key="settings">
    <!-- nav.settings: same text as the desktop's settings.title in every locale -->
    <PageHeader :title="t('nav.settings')" />

    <div class="flex min-h-0 flex-1">
      <!-- Section nav: the desktop's (w-48, p-3, accent row, counts) -->
      <nav class="w-48 shrink-0 overflow-auto border-r border-border/60 p-3" :aria-label="t('settings.title')">
        <button
          v-for="s in SECTIONS"
          :key="s.id"
          type="button"
          class="mb-0.5 flex w-full cursor-pointer items-center justify-start gap-2.5 rounded-md px-2.5 py-2 text-left text-xs transition-colors"
          :class="section === s.id
            ? 'bg-accent text-foreground font-medium'
            : 'text-muted-foreground hover:bg-accent/50 hover:text-foreground'"
          :title="t(s.labelKey)"
          :aria-label="t(s.labelKey)"
          :aria-current="section === s.id ? 'page' : undefined"
          :data-settings-section="s.id"
          @click="picked = s.id"
        >
          <component :is="s.icon" class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          <span class="truncate">{{ t(s.labelKey) }}</span>
          <span v-if="navCount(s.id)" class="ml-auto text-2xs tabular-nums text-muted-foreground">{{ navCount(s.id) }}</span>
          <!-- Older Host without settings_mirror: the section is a desktop-only note -->
          <Lock v-else-if="s.mirrorSection && !mirror.available.value" class="ml-auto h-2.5 w-2.5 shrink-0 opacity-40" :stroke-width="1.75" />
        </button>
      </nav>

      <!-- Active section panel: the desktop's (p-6, left-aligned max-w-*, @container/panel) -->
      <div class="@container/panel min-w-0 flex-1 overflow-auto p-6">
        <div v-if="section === 'general'" class="max-w-lg">
          <WebGeneralSettings />
        </div>

        <div v-else-if="section === 'focus'" class="max-w-lg">
          <FocusSettingsCard
            :settings="dataStore.state.settings"
            :save="saveFocus"
            :error="dataStore.state.failed.settings ? dataStore.state.error : null"
          />
        </div>

        <div v-else-if="isAccountSection(section)" class="max-w-lg">
          <WebAccountsSection v-if="hasMirror" :provider="section" :accounts="accountsOf(section)" />
          <WebDesktopOnlyCard v-else :icon="SECTIONS.find((x) => x.id === section)!.icon" :title-key="`settings.${section}.title`" />
        </div>

        <div v-else-if="section === 'claude'" class="max-w-lg">
          <WebClaudeAccountsSection v-if="hasMirror" :source="mirror" />
          <WebDesktopOnlyCard v-else :icon="UserCircle" title-key="settings.claude.title" />
        </div>

        <div v-else-if="section === 'codex'" class="max-w-lg">
          <WebCodexAccountsSection v-if="hasMirror && hasCodexAccounts" :source="mirror" />
          <WebDesktopOnlyCard v-else :icon="Terminal" title-key="settings.codex.title" />
        </div>

        <div v-else-if="section === 'engine'" class="max-w-lg">
          <WebEngineSection />
        </div>

        <div v-else-if="section === 'ai'" class="max-w-lg">
          <WebAiSettings v-if="hasApp" :source="app" />
          <WebDesktopOnlyCard v-else :icon="Sparkles" title-key="settings.ai.title" />
        </div>

        <div v-else-if="section === 'usage'" class="max-w-lg">
          <WebUsageSettings v-if="hasApp" :source="app" />
          <WebDesktopOnlyCard v-else :icon="Gauge" title-key="settings.usage.title" />
        </div>

        <div v-else-if="section === 'devices'" class="max-w-3xl">
          <WebDevicesSection
            :relay="relay"
            :fingerprint="fingerprintShort"
            :push="hasPush ? pushStore : null"
            :source="app.available.value ? app : null"
            @disconnect="disconnect"
          />
        </div>

        <div v-else-if="section === 'backup'" class="max-w-3xl">
          <WebBackupSection />
        </div>

        <div v-else-if="section === 'inbox'" class="max-w-lg">
          <WebInboxSection v-if="hasMirror" :source="mirror" />
          <WebDesktopOnlyCard v-else :icon="Inbox" title-key="settings.inboxApi.title" />
        </div>

        <div v-else-if="section === 'slackCustomers'" class="max-w-2xl">
          <WebSlackCustomersSection v-if="hasMirror" :source="mirror" />
          <WebDesktopOnlyCard v-else :icon="UserCheck" title-key="settings.slackCustomers.title" />
        </div>

        <div v-else-if="section === 'slack'" class="max-w-2xl">
          <WebSlackSection v-if="hasMirror" :source="mirror" :app="hasApp ? app : null" />
          <WebDesktopOnlyCard v-else :icon="Slack" title-key="slack.settings.title" />
        </div>

        <div v-else-if="section === 'discord'" class="max-w-lg">
          <WebDiscordSection :app="hasApp ? app : null" />
        </div>

        <div v-else-if="section === 'prompts'" class="max-w-lg">
          <WebPromptSettings v-if="hasApp" :source="app" />
          <WebDesktopOnlyCard v-else :icon="FileText" title-key="settings.prompts.title" />
        </div>

        <!-- Layout (web only): this browser's phone / desktop layout -->
        <div v-else-if="section === 'layout'" class="max-w-lg">
          <Card body-class="p-4 space-y-4" data-settings-card="layout">
            <template #header>
              <Layout class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
              <span class="text-xs font-semibold">{{ t('remoteDesktop.settings.layout') }}</span>
            </template>
            <div>
              <div class="divide-y divide-border/50 rounded-md border border-border/60" role="radiogroup" :aria-label="t('remoteDesktop.settings.layout')">
                <label
                  v-for="opt in LAYOUT_OPTIONS"
                  :key="opt.value"
                  class="flex cursor-pointer items-start gap-2.5 px-3 py-2 hover:bg-accent/40"
                  :data-layout-option="opt.value"
                >
                  <input
                    type="radio"
                    name="layout-choice"
                    :value="opt.value"
                    :checked="(layoutChoice ?? 'auto') === opt.value"
                    class="mt-0.5 shrink-0 accent-primary"
                    @change="setLayout(opt.value)"
                  />
                  <span class="min-w-0">
                    <span class="block text-xs font-medium text-foreground">{{ t(opt.labelKey) }}</span>
                    <span class="block text-meta text-muted-foreground">{{ t(opt.descKey) }}</span>
                  </span>
                </label>
              </div>
            </div>
          </Card>
        </div>
      </div>
    </div>
  </section>
</template>
