<script setup lang="ts">
/**
 * Settings (web desktop): all 16 desktop sections in the same order and with
 * the same names as src/views/SettingsView.vue. Sections with mirrored data
 * show real read-only content (account lists, engine settings) when the Host
 * advertises `settings_mirror`; engine/model/claude-account/auto-balance are
 * web-editable. Without `settings_mirror` a lock note is shown instead.
 */
import { computed, inject, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ArchiveRestore, Cloud, CloudCog, Cpu, FileText, Gauge, Github, Gitlab,
  HardDrive, Inbox, Layout, Lock, LogOut, Palette, Radio, Settings, Sparkles,
  Target, UserCheck, UserCircle, type LucideIcon,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { useConfirm } from '@/composables/useConfirm'
import { relayHost, shortFingerprint } from '@/lib/controllerConnectionInfo'
import PushSettingsView from '../../components/PushSettingsView.vue'
import { LAYOUT_CHOICE_KEY, type LayoutChoice } from '../../layoutPreference'
import { hostHas } from '../../protocol'
import { useControllerSession } from '../../session'
import type { PaneEmits, PaneProps } from '../panes'
import { createAppSettingsSource } from '../sources/appSettings'
import { createSettingsSnapshotSource } from '../sources/settingsSnapshot'
import WebAccountsSection from './settings/WebAccountsSection.vue'
import WebAiSettings from './settings/WebAiSettings.vue'
import WebBackupSection from './settings/WebBackupSection.vue'
import WebClaudeAccountsSection from './settings/WebClaudeAccountsSection.vue'
import WebDevicesList from './settings/WebDevicesList.vue'
import WebEngineSection from './settings/WebEngineSection.vue'
import WebFocusSection from './settings/WebFocusSection.vue'
import WebGeneralSettings from './settings/WebGeneralSettings.vue'
import WebInboxSection from './settings/WebInboxSection.vue'
import WebPromptSettings from './settings/WebPromptSettings.vue'
import WebSlackCustomersSection from './settings/WebSlackCustomersSection.vue'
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
  | 'general' | 'focus' | 'github' | 'gitlab' | 'aws' | 'azure' | 'claude' | 'engine'
  | 'ai' | 'google' | 'usage' | 'devices' | 'backup' | 'inbox' | 'slackCustomers' | 'prompts'
  | 'layout'

interface SectionDef {
  id: Section
  labelKey: string
  icon: LucideIcon
  /** Sections that require `settings_mirror` for meaningful content. */
  mirrorSection?: true
}

/** Same order and icons as src/views/SettingsView.vue SECTIONS. */
const SECTIONS: SectionDef[] = [
  { id: 'general',         labelKey: 'settings.sections.general',         icon: Palette },
  { id: 'focus',           labelKey: 'settings.sections.focus',           icon: Target },
  { id: 'github',          labelKey: 'settings.sections.github',          icon: Github,       mirrorSection: true },
  { id: 'gitlab',          labelKey: 'settings.sections.gitlab',          icon: Gitlab,       mirrorSection: true },
  { id: 'aws',             labelKey: 'settings.sections.aws',             icon: Cloud,        mirrorSection: true },
  { id: 'azure',           labelKey: 'settings.sections.azure',           icon: CloudCog,     mirrorSection: true },
  { id: 'claude',          labelKey: 'settings.sections.claude',          icon: UserCircle,   mirrorSection: true },
  { id: 'engine',          labelKey: 'settings.sections.engine',          icon: Cpu,          mirrorSection: true },
  { id: 'ai',              labelKey: 'settings.sections.ai',              icon: Sparkles },
  { id: 'google',          labelKey: 'settings.sections.google',          icon: HardDrive,    mirrorSection: true },
  { id: 'usage',           labelKey: 'settings.sections.usage',           icon: Gauge },
  { id: 'devices',         labelKey: 'settings.sections.devices',         icon: Radio },
  { id: 'backup',          labelKey: 'settings.sections.backup',          icon: ArchiveRestore, mirrorSection: true },
  { id: 'inbox',           labelKey: 'settings.sections.inbox',           icon: Inbox,        mirrorSection: true },
  { id: 'slackCustomers',  labelKey: 'settings.sections.slackCustomers',  icon: UserCheck,    mirrorSection: true },
  { id: 'prompts',         labelKey: 'settings.sections.prompts',         icon: FileText },
  { id: 'layout',          labelKey: 'remoteDesktop.settings.layout',     icon: Layout },
]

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

const picked = ref<Section>('general')
const section = computed<Section>(() =>
  SECTIONS.some((s) => s.id === picked.value) ? picked.value : 'general',
)

const dataBusy = computed(() => dataStore.state.pending > 0)

const link = computed(() => session.state.link.value)
const fingerprint = computed(
  () => session.conn.value?.state.hostFingerprint.value ?? link.value?.host_fingerprint ?? '',
)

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
  <section class="flex h-full min-h-0 flex-col text-foreground" data-pane-key="settings">
    <header class="flex h-[52px] shrink-0 items-center gap-2 border-b border-border/50 px-6">
      <Settings class="h-4 w-4 text-primary" :stroke-width="1.75" />
      <h2 class="text-[15px] font-semibold">{{ t('nav.settings') }}</h2>
      <span class="ml-auto text-meta text-muted-foreground">{{ t('remoteDesktop.settings.thisBrowser') }}</span>
    </header>

    <div class="flex min-h-0 flex-1">
      <!-- Section nav: same style as desktop (w-48, bg-accent active, h-3.5 icon, px-2.5 py-2 rows) -->
      <nav
        class="flex w-48 shrink-0 flex-col overflow-y-auto border-r border-border/60 p-3"
        :aria-label="t('nav.settings')"
      >
        <button
          v-for="s in SECTIONS"
          :key="s.id"
          type="button"
          class="mb-0.5 flex w-full cursor-pointer items-center gap-2.5 rounded-md px-2.5 py-2 text-left text-xs transition-colors"
          :class="
            section === s.id
              ? 'bg-accent font-medium text-foreground'
              : 'text-muted-foreground hover:bg-accent/50 hover:text-foreground'
          "
          :title="t(s.labelKey)"
          :aria-label="t(s.labelKey)"
          :aria-current="section === s.id ? 'page' : undefined"
          :data-settings-section="s.id"
          @click="picked = s.id"
        >
          <component :is="s.icon" class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          <span class="min-w-0 flex-1 truncate">{{ t(s.labelKey) }}</span>
          <!-- Lock shown only when settings_mirror is unavailable for sections that need it -->
          <Lock v-if="s.mirrorSection && !mirror.available.value" class="h-2.5 w-2.5 shrink-0 opacity-40" :stroke-width="1.75" />
        </button>
      </nav>

      <!-- Active section panel: @container/panel for child @[size]/panel: queries;
           content left-aligned in max-w-* (no mx-auto), matching the desktop. -->
      <div class="@container/panel min-w-0 flex-1 overflow-auto">

        <!-- General: appearance mode + language -->
        <div v-if="section === 'general'" class="p-6">
          <div class="max-w-lg">
            <WebGeneralSettings />
          </div>
        </div>

        <!-- Focus / Working hours & reminders — card layout matching the desktop -->
        <div v-else-if="section === 'focus'" class="p-6">
          <div class="max-w-lg">
            <WebFocusSection
              :settings="dataStore.state.settings"
              :failed="dataStore.state.failed.settings"
              :busy="dataBusy"
              :error="dataStore.state.error"
              :save="dataStore.saveSettings"
              @load="dataStore.loadSettings()"
              @clear-error="dataStore.clearError()"
            />
          </div>
        </div>

        <!-- Mirror sections: account lists + engine settings -->
        <!-- GitHub accounts -->
        <div v-else-if="section === 'github'" class="p-6">
          <div class="max-w-lg">
            <WebAccountsSection
              v-if="hasMirror"
              :icon="Github"
              title-key="settings.sections.github"
              :accounts="mirror.snapshot.value!.github_accounts"
              card-attr="github"
            />
            <div v-else class="flex items-start gap-3 rounded-xl border border-border bg-card p-4 text-sm">
              <Lock class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.5" />
              <p class="leading-relaxed text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
            </div>
          </div>
        </div>

        <!-- GitLab accounts -->
        <div v-else-if="section === 'gitlab'" class="p-6">
          <div class="max-w-lg">
            <WebAccountsSection
              v-if="hasMirror"
              :icon="Gitlab"
              title-key="settings.sections.gitlab"
              :accounts="mirror.snapshot.value!.gitlab_accounts"
              card-attr="gitlab"
            />
            <div v-else class="flex items-start gap-3 rounded-xl border border-border bg-card p-4 text-sm">
              <Lock class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.5" />
              <p class="leading-relaxed text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
            </div>
          </div>
        </div>

        <!-- AWS accounts -->
        <div v-else-if="section === 'aws'" class="p-6">
          <div class="max-w-lg">
            <WebAccountsSection
              v-if="hasMirror"
              :icon="Cloud"
              title-key="settings.sections.aws"
              :accounts="mirror.snapshot.value!.aws_accounts"
              card-attr="aws"
            />
            <div v-else class="flex items-start gap-3 rounded-xl border border-border bg-card p-4 text-sm">
              <Lock class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.5" />
              <p class="leading-relaxed text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
            </div>
          </div>
        </div>

        <!-- Azure accounts -->
        <div v-else-if="section === 'azure'" class="p-6">
          <div class="max-w-lg">
            <WebAccountsSection
              v-if="hasMirror"
              :icon="CloudCog"
              title-key="settings.sections.azure"
              :accounts="mirror.snapshot.value!.azure_accounts"
              card-attr="azure"
            />
            <div v-else class="flex items-start gap-3 rounded-xl border border-border bg-card p-4 text-sm">
              <Lock class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.5" />
              <p class="leading-relaxed text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
            </div>
          </div>
        </div>

        <!-- Claude accounts + auto-balance -->
        <div v-else-if="section === 'claude'" class="p-6">
          <div class="max-w-lg">
            <WebClaudeAccountsSection v-if="hasMirror" :source="mirror" />
            <div v-else class="flex items-start gap-3 rounded-xl border border-border bg-card p-4 text-sm">
              <Lock class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.5" />
              <p class="leading-relaxed text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
            </div>
          </div>
        </div>

        <!-- Engine: defaults editable on web; CLI paths desktop-only -->
        <div v-else-if="section === 'engine'" class="p-6">
          <div class="max-w-lg">
            <WebEngineSection v-if="hasMirror" :source="mirror" />
            <div v-else class="flex items-start gap-3 rounded-xl border border-border bg-card p-4 text-sm">
              <Lock class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.5" />
              <p class="leading-relaxed text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
            </div>
          </div>
        </div>

        <!-- AI & Models -->
        <div v-else-if="section === 'ai'" class="p-6">
          <div class="max-w-lg">
            <WebAiSettings v-if="hasApp" :source="app" />
            <p v-else class="text-meta text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
          </div>
        </div>

        <!-- Google accounts -->
        <div v-else-if="section === 'google'" class="p-6">
          <div class="max-w-lg">
            <WebAccountsSection
              v-if="hasMirror"
              :icon="HardDrive"
              title-key="settings.sections.google"
              :accounts="mirror.snapshot.value!.google_accounts"
              card-attr="google"
            />
            <div v-else class="flex items-start gap-3 rounded-xl border border-border bg-card p-4 text-sm">
              <Lock class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.5" />
              <p class="leading-relaxed text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
            </div>
          </div>
        </div>

        <!-- Usage & Budget -->
        <div v-else-if="section === 'usage'" class="p-6">
          <div class="max-w-lg">
            <WebUsageSettings v-if="hasApp" :source="app" />
            <p v-else class="text-meta text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
          </div>
        </div>

        <!-- Devices: relay info, disconnect, push notifications, registered devices
             (max-w-3xl matches the desktop DevicesSettings width) -->
        <div v-else-if="section === 'devices'" class="p-6">
          <div class="max-w-3xl space-y-4">
            <dl class="divide-y divide-border/60 overflow-hidden rounded-xl border border-border bg-card text-sm">
              <div class="flex items-center gap-3 px-3 py-2.5">
                <dt class="flex-1 text-muted-foreground">{{ t('remoteDesktop.settings.relay') }}</dt>
                <dd class="font-mono text-meta">{{ link ? relayHost(link.relay_url) : '—' }}</dd>
              </div>
              <div class="flex items-center gap-3 px-3 py-2.5">
                <dt class="flex-1 text-muted-foreground">{{ t('remoteDesktop.settings.host') }}</dt>
                <dd class="font-mono text-meta">{{ fingerprint ? shortFingerprint(fingerprint) : '—' }}</dd>
              </div>
            </dl>
            <Button variant="outline" class="self-start text-destructive" data-disconnect @click="disconnect">
              <LogOut class="h-4 w-4" :stroke-width="1.75" />
              {{ t('controller.session.disconnect') }}
            </Button>
            <!-- Push notifications for this browser -->
            <PushSettingsView v-if="hasPush" :push="pushStore" />
            <!-- Registered push devices (read-only list) -->
            <WebDevicesList v-if="app.available.value" class="!px-0" :source="app" />
          </div>
        </div>

        <!-- Backup: a desktop file export / import — nothing mirrored, just a note
             (max-w-3xl matches the desktop SettingsBackup width) -->
        <div v-else-if="section === 'backup'" class="p-6">
          <div class="max-w-3xl">
            <WebBackupSection />
          </div>
        </div>

        <!-- Inbox summary -->
        <div v-else-if="section === 'inbox'" class="p-6">
          <div class="max-w-lg">
            <WebInboxSection v-if="hasMirror" :source="mirror" />
            <div v-else class="flex items-start gap-3 rounded-xl border border-border bg-card p-4 text-sm">
              <Lock class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.5" />
              <p class="leading-relaxed text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
            </div>
          </div>
        </div>

        <!-- Slack customers summary
             (max-w-2xl matches the desktop SlackCustomersSettings width) -->
        <div v-else-if="section === 'slackCustomers'" class="p-6">
          <div class="max-w-2xl">
            <WebSlackCustomersSection v-if="hasMirror" :source="mirror" />
            <div v-else class="flex items-start gap-3 rounded-xl border border-border bg-card p-4 text-sm">
              <Lock class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" :stroke-width="1.5" />
              <p class="leading-relaxed text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
            </div>
          </div>
        </div>

        <!-- Prompt Templates -->
        <div v-else-if="section === 'prompts'" class="p-6">
          <div class="max-w-lg">
            <WebPromptSettings v-if="hasApp" :source="app" />
            <p v-else class="text-meta text-muted-foreground">{{ t('remoteDesktop.settings.sectionOnDesktop') }}</p>
          </div>
        </div>

        <!-- Layout picker (web-only section) -->
        <div v-else-if="section === 'layout'" class="p-6">
          <div class="max-w-lg">
            <fieldset
              class="divide-y divide-border/60 overflow-hidden rounded-xl border border-border bg-card text-sm"
            >
              <label
                v-for="opt in LAYOUT_OPTIONS"
                :key="opt.value"
                class="flex cursor-pointer items-start gap-3 px-3 py-2.5 hover:bg-accent/40"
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
                <span class="flex flex-col gap-0.5">
                  <span class="font-medium text-foreground">{{ t(opt.labelKey) }}</span>
                  <span class="text-xs text-muted-foreground">{{ t(opt.descKey) }}</span>
                </span>
              </label>
            </fieldset>
          </div>
        </div>

      </div>
    </div>
  </section>
</template>
