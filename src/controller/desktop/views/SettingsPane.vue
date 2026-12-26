<script setup lang="ts">
/**
 * Settings (web desktop): the desktop's Settings screen (src/views/
 * SettingsView.vue) — same page header, the same menu
 * (lib/settingsSections.ts, SettingsNav.vue) and panel classes, and each section as the
 * desktop's card. Values come from the Host (`app_settings`, `settings_mirror`,
 * focus settings, push); controls that decide what the Host executes or that
 * handle secrets are read-only notes here. "Layout" is the only web-only
 * section (this browser's phone / desktop layout).
 */
import { computed, inject, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  FileText, Gauge, Inbox, Layout, Slack, Sparkles, Terminal, UserCheck, UserCircle,
} from 'lucide-vue-next'
import { Card, PageHeader } from '@/components/ui'
import FocusSettingsCard from '@/components/settings/FocusSettingsCard.vue'
import SettingsNav from '@/components/settings/SettingsNav.vue'
import { SETTINGS_SECTION_ICONS } from '@/components/settings/settingsSectionIcons'
import { useConfirm } from '@/composables/useConfirm'
import { DEFAULT_SETTINGS_SECTION, webSettingsGroups, type SettingsSectionId } from '@/lib/settingsSections'
import { relayHost, shortFingerprint } from '@/lib/controllerConnectionInfo'
import type { FocusSettings } from '@/lib/focus'
import { LAYOUT_CHOICE_KEY, type LayoutChoice } from '../../layoutPreference'
import { FEATURE_CODEX_ACCOUNTS, FEATURE_DEVICE_SYNC, FEATURE_SLACK_ACCOUNTS, hostHas } from '../../protocol'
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
import WebDeviceSyncCard from './settings/WebDeviceSyncCard.vue'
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

/** Sections that require `settings_mirror` for meaningful content. */
const MIRROR_SECTIONS: SettingsSectionId[] = [
  'github', 'gitlab', 'aws', 'azure', 'cloudflare', 'claude', 'codex', 'google', 'slack', 'inbox', 'slackCustomers',
]

const hasSlackAccounts = computed(() => hostHas(session.hostFeatures.value, FEATURE_SLACK_ACCOUNTS))
/** Device sync from the browser (Settings → Devices card), only on a Host that serves it. */
const hasDeviceSync = computed(() => hostHas(session.hostFeatures.value, FEATURE_DEVICE_SYNC))
const groups = computed(() => webSettingsGroups(hasSlackAccounts.value))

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

const picked = ref<SettingsSectionId>(DEFAULT_SETTINGS_SECTION)
const section = computed<SettingsSectionId>(() =>
  groups.value.some((g) => g.sections.some((s) => s.id === picked.value)) ? picked.value : DEFAULT_SETTINGS_SECTION,
)

const link = computed(() => session.state.link.value)
const relay = computed(() => (link.value ? relayHost(link.value.relay_url) : ''))
const fingerprint = computed(
  () => session.conn.value?.state.hostFingerprint.value ?? link.value?.host_fingerprint ?? '',
)
const fingerprintShort = computed(() => (fingerprint.value ? shortFingerprint(fingerprint.value) : ''))

/** The accounts sections, keyed like the snapshot's lists. */
const ACCOUNT_SECTIONS: AccountProvider[] = ['github', 'gitlab', 'aws', 'azure', 'cloudflare', 'google']
function isAccountSection(s: SettingsSectionId): s is AccountProvider {
  return (ACCOUNT_SECTIONS as string[]).includes(s)
}
function accountsOf(p: AccountProvider) {
  return mirror.snapshot.value?.[`${p}_accounts`] ?? []
}
/** The desktop nav shows how many accounts GitHub / GitLab / AWS / Azure / Cloudflare hold. */
const navCounts = computed(() =>
  hasMirror.value
    ? Object.fromEntries((['github', 'gitlab', 'aws', 'azure', 'cloudflare'] as const).map((p) => [p, accountsOf(p).length]))
    : {},
)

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
      <!-- Older Host without settings_mirror: those sections are desktop-only notes -->
      <SettingsNav
        :groups="groups"
        :active="section"
        :counts="navCounts"
        :locked="mirror.available.value ? [] : MIRROR_SECTIONS"
        @pick="picked = $event"
      />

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
          <WebDesktopOnlyCard v-else :icon="SETTINGS_SECTION_ICONS[section]" :title-key="`settings.${section}.title`" />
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

        <div v-else-if="section === 'devices'" class="max-w-3xl space-y-4">
          <WebDevicesSection
            :relay="relay"
            :fingerprint="fingerprintShort"
            :push="hasPush ? pushStore : null"
            :source="app.available.value ? app : null"
            @disconnect="disconnect"
          />
          <WebDeviceSyncCard v-if="hasDeviceSync" />
        </div>

        <div v-else-if="section === 'backup'" class="max-w-3xl">
          <WebBackupSection />
        </div>

        <div v-else-if="section === 'inbox'" class="max-w-lg">
          <WebInboxSection v-if="hasMirror" :source="mirror" />
          <WebDesktopOnlyCard v-else :icon="Inbox" title-key="settings.inboxApi.title" />
        </div>

        <div v-else-if="section === 'slackCustomers'" class="max-w-lg">
          <WebSlackCustomersSection v-if="hasMirror" :source="mirror" />
          <WebDesktopOnlyCard v-else :icon="UserCheck" title-key="settings.slackCustomers.title" />
        </div>

        <div v-else-if="section === 'slack'" class="max-w-lg">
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
