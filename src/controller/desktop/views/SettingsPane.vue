<script setup lang="ts">
/**
 * Settings (web): what belongs to this browser or the Remote Control protocol
 * serves — the look (Appearance), the language, push notifications, the Host's
 * working hours & reminders (a Focus Host), the desktop's AI & Models, Usage &
 * Budget and Prompt Templates sections (an `app_settings` Host), and this
 * device's connection (Disconnect) with the devices that get notifications.
 * The phone's Setting screens, in a desktop-styled settings surface. Engine
 * paths, accounts and secrets stay on the desktop.
 */
import { computed, inject, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Bell, FileText, Gauge, Languages, Layout, LogOut, Palette, Plug, Settings, Sparkles, Target, type LucideIcon } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { useConfirm } from '@/composables/useConfirm'
import { relayHost, shortFingerprint } from '@/lib/controllerConnectionInfo'
import FocusSettingsView from '../../components/FocusSettingsView.vue'
import LanguageSettingsView from '../../components/LanguageSettingsView.vue'
import PushSettingsView from '../../components/PushSettingsView.vue'
import ThemeSettingsView from '../../components/ThemeSettingsView.vue'
import { LAYOUT_CHOICE_KEY, type LayoutChoice } from '../../layoutPreference'
import { hostHas } from '../../protocol'
import { useControllerSession } from '../../session'
import type { PaneEmits, PaneProps } from '../panes'
import { createAppSettingsSource } from '../sources/appSettings'
import WebAiSettings from './settings/WebAiSettings.vue'
import WebDevicesList from './settings/WebDevicesList.vue'
import WebPromptSettings from './settings/WebPromptSettings.vue'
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

type Section = 'appearance' | 'language' | 'push' | 'focus' | 'ai' | 'usage' | 'prompts' | 'layout' | 'device'

const app = createAppSettingsSource()
onMounted(() => app.load())
// A deep link may land before the session token (and its features) arrived.
watch(app.available, (on) => {
  if (on && !app.settings.value) app.load()
})
const hasApp = computed(() => app.available.value && !!app.settings.value)

const hasPush = computed(() => hostHas(session.hostFeatures.value, 'push'))
const hasFocus = computed(
  () => hostHas(session.hostFeatures.value, 'focus') && hostHas(session.hostFeatures.value, 'data'),
)

const sections = computed(() => {
  const out: { id: Section; label: string; icon: LucideIcon }[] = [
    { id: 'appearance', label: t('controller.theme.title'), icon: Palette },
    { id: 'language', label: t('settings.language'), icon: Languages },
  ]
  if (hasPush.value) out.push({ id: 'push', label: t('controller.push.title'), icon: Bell })
  if (hasFocus.value) out.push({ id: 'focus', label: t('controller.focus.settings.title'), icon: Target })
  if (hasApp.value) {
    out.push({ id: 'ai', label: t('settings.sections.ai'), icon: Sparkles })
    out.push({ id: 'usage', label: t('settings.sections.usage'), icon: Gauge })
  }
  out.push({ id: 'layout', label: t('remoteDesktop.settings.layout'), icon: Layout })
  out.push({ id: 'device', label: t('remoteDesktop.settings.device'), icon: Plug })
  if (hasApp.value) out.push({ id: 'prompts', label: t('settings.sections.prompts'), icon: FileText })
  return out
})

const LAYOUT_OPTIONS: { value: LayoutChoice; labelKey: string; descKey: string }[] = [
  { value: 'auto', labelKey: 'remoteDesktop.settings.layoutAuto', descKey: 'remoteDesktop.settings.layoutAutoDesc' },
  { value: 'phone', labelKey: 'remoteDesktop.settings.layoutPhone', descKey: 'remoteDesktop.settings.layoutPhoneDesc' },
  { value: 'desktop', labelKey: 'remoteDesktop.settings.layoutDesktop', descKey: 'remoteDesktop.settings.layoutDesktopDesc' },
]

const picked = ref<Section>('appearance')
/** The picked section, while this Host has it. */
const section = computed<Section>(() =>
  sections.value.some((s) => s.id === picked.value) ? picked.value : 'appearance',
)

const dataBusy = computed(() => dataStore.state.pending > 0)

const link = computed(() => session.state.link.value)
const fingerprint = computed(() => session.conn.value?.state.hostFingerprint.value ?? link.value?.host_fingerprint ?? '')

async function disconnect(): Promise<void> {
  const ok = await confirm({
    title: t('controller.confirm.disconnect'),
    message: t('controller.confirm.disconnectBody'),
    confirmLabel: t('controller.session.disconnect'),
  })
  if (ok) session.disconnect()
}
</script>

<template>
  <section class="flex h-full min-h-0 flex-col text-foreground" data-pane-key="settings">
    <header class="flex h-[52px] shrink-0 items-center gap-2 border-b border-border/50 px-6">
      <Settings class="h-4 w-4 text-primary" :stroke-width="1.75" />
      <h2 class="text-[15px] font-semibold">{{ t('nav.settings') }}</h2>
      <span class="ml-auto text-meta text-muted-foreground">{{ t('remoteDesktop.settings.thisBrowser') }}</span>
    </header>

    <div class="flex min-h-0 flex-1">
      <nav class="flex w-[220px] shrink-0 flex-col gap-0.5 overflow-y-auto border-r border-border/50 p-2" :aria-label="t('nav.settings')">
        <button
          v-for="s in sections"
          :key="s.id"
          type="button"
          class="flex w-full cursor-pointer items-center gap-2.5 rounded-lg px-3 py-[7px] text-left text-sm"
          :class="section === s.id ? 'bg-primary/15 font-medium text-foreground' : 'text-muted-foreground hover:bg-accent/50 hover:text-foreground'"
          :aria-current="section === s.id ? 'page' : undefined"
          :data-settings-section="s.id"
          @click="picked = s.id"
        >
          <component :is="s.icon" class="h-4 w-4 shrink-0" :stroke-width="1.75" />
          <span class="truncate">{{ s.label }}</span>
        </button>
      </nav>

      <div class="min-w-0 flex-1 overflow-auto">
        <div class="mx-auto flex h-full w-full max-w-2xl flex-col">
          <ThemeSettingsView v-if="section === 'appearance'" />
          <LanguageSettingsView v-else-if="section === 'language'" />
          <PushSettingsView v-else-if="section === 'push'" :push="pushStore" />
          <FocusSettingsView
            v-else-if="section === 'focus'"
            class="h-full"
            :settings="dataStore.state.settings"
            :failed="dataStore.state.failed.settings"
            :busy="dataBusy"
            :error="dataStore.state.error"
            :save="dataStore.saveSettings"
            @load="dataStore.loadSettings()"
            @back="picked = 'appearance'"
            @clear-error="dataStore.clearError()"
          />
          <div v-else-if="section === 'ai'" class="px-3 py-3"><WebAiSettings :source="app" /></div>
          <div v-else-if="section === 'usage'" class="px-3 py-3"><WebUsageSettings :source="app" /></div>
          <div v-else-if="section === 'prompts'" class="px-3 py-3"><WebPromptSettings :source="app" /></div>
          <div v-else-if="section === 'layout'" class="flex flex-col gap-3 px-3 py-3">
            <fieldset class="divide-y divide-border/60 overflow-hidden rounded-xl border border-border bg-card text-sm">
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
          <div v-else class="flex flex-col gap-4 px-3 py-3">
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
            <WebDevicesList v-if="app.available.value" class="!px-0" :source="app" />
          </div>
        </div>
      </div>
    </div>
  </section>
</template>
