<script setup lang="ts">
// Settings → General: language, appearance, UI scale, terminal, quit policy and
// launch at login. The settings are SettingsView's form (useSettingsForm).
import { computed, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Palette, RotateCcw } from 'lucide-vue-next'
import { invoke } from '@/lib/tauri'
import { SUPPORTED_LOCALES } from '@/i18n'
import { Button, Card, AppSelect } from '@/components/ui'
import AppearanceSettings from '@/components/settings/AppearanceSettings.vue'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { APPEARANCE_DEFAULTS, READING_SIZES, UI_SCALE_STEPS } from '@/lib/uiScale'
import { useSettingsForm } from './settingsForm'

const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()
const { settings } = useSettingsForm()

// Launch at login lives in a macOS LaunchAgent, not in the settings table, so
// it is applied on change instead of going through the debounced auto-save.
type LaunchAtLogin = 'off' | 'on' | 'minimized'
const launchAtLogin = ref<LaunchAtLogin>('off')
const launchAtLoginOptions = computed(() => [
  { value: 'off', label: t('settings.general.launchAtLoginOff') },
  { value: 'on', label: t('settings.general.launchAtLoginOn') },
  { value: 'minimized', label: t('settings.general.launchAtLoginMinimized') },
])
type AutostartStatus = { enabled: boolean; minimized: boolean }
const autostartMode = (s: AutostartStatus): LaunchAtLogin =>
  !s.enabled ? 'off' : s.minimized ? 'minimized' : 'on'

async function loadLaunchAtLogin() {
  try {
    launchAtLogin.value = autostartMode(await invoke<AutostartStatus>('autostart_get'))
  } catch {
    // Unsupported platform — leave the select at "off".
  }
}

async function setLaunchAtLogin(mode: LaunchAtLogin) {
  const previous = launchAtLogin.value
  launchAtLogin.value = mode
  try {
    const status = await invoke<AutostartStatus>('autostart_set', {
      enabled: mode !== 'off',
      minimized: mode === 'minimized',
    })
    launchAtLogin.value = autostartMode(status)
    toast.success(t('settings.toast.saved'))
  } catch (e) {
    launchAtLogin.value = previous
    toast.error(String(e))
  }
}

onMounted(() => {
  loadLaunchAtLogin()
})

const uiScaleOptions = UI_SCALE_STEPS.map((s) => ({ value: String(s), label: `${s}%` }))
const readingSizeOptions = READING_SIZES.map((px) => ({ value: String(px), label: `${px}px` }))

async function resetAppearance() {
  if (!(await confirm({
    title: t('settings.general.resetAppearanceTitle'),
    message: t('settings.general.resetAppearanceMessage'),
    confirmLabel: t('settings.general.resetAppearance'),
  }))) return
  // The settings form's watchers apply each value; the auto-save persists them.
  Object.assign(settings.value, APPEARANCE_DEFAULTS)
}
</script>

<template>
  <Card body-class="p-4 space-y-4">
    <template #header>
      <Palette class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.sections.general') }}</span>
    </template>
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.language') }}</label>
        <AppSelect
          size="sm"
          v-model="settings.language"
          :options="SUPPORTED_LOCALES.map((l) => ({ value: l.value, label: l.label }))"
        />
      </div>
      <AppearanceSettings
        v-model:mode="settings.theme"
        v-model:tone="settings.tahoe_tone"
        v-model:softness="settings.tahoe_softness"
        v-model:contrast="settings.increase_contrast"
        v-model:schedule="settings.appearance_schedule"
      />
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.reduceTransparency') }}</label>
        <AppSelect
          size="sm"
          v-model="settings.reduce_transparency"
          :options="[
            { value: 'system', label: t('settings.general.reduceTransparencySystem') },
            { value: 'on', label: t('settings.general.on') },
            { value: 'off', label: t('settings.general.off') },
          ]"
        />
        <p class="text-meta text-muted-foreground">{{ t('settings.general.reduceTransparencyHint') }}</p>
      </div>
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.uiScale') }}</label>
        <AppSelect size="sm" v-model="settings.ui_scale" :options="uiScaleOptions" />
        <p class="text-meta text-muted-foreground">{{ t('settings.general.uiScaleHint') }}</p>
      </div>
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.readingTextSize') }}</label>
        <AppSelect size="sm" v-model="settings.reading_text_size" :options="readingSizeOptions" />
        <p class="text-meta text-muted-foreground">{{ t('settings.general.readingTextSizeHint') }}</p>
      </div>
      <Button variant="outline" size="sm" @click="resetAppearance">
        <RotateCcw class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ t('settings.general.resetAppearance') }}
      </Button>
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.terminalApp') }}</label>
        <AppSelect
          size="sm"
          v-model="settings.terminal_app"
          :options="[
            { value: 'terminal', label: t('settings.general.terminalDefault') },
            { value: 'iterm', label: t('settings.general.terminalIterm') },
          ]"
        />
      </div>
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.quitPolicy') }}</label>
        <AppSelect
          size="sm"
          v-model="settings.quit_background_policy"
          :options="[
            { value: 'ask', label: t('settings.general.quitPolicyAsk') },
            { value: 'stop_all', label: t('settings.general.quitPolicyStopAll') },
            { value: 'keep_leftovers', label: t('settings.general.quitPolicyKeep') },
          ]"
        />
        <p class="text-meta text-muted-foreground">{{ t('settings.general.quitPolicyHint') }}</p>
      </div>
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.launchAtLogin') }}</label>
        <AppSelect
          size="sm"
          :model-value="launchAtLogin"
          :options="launchAtLoginOptions"
          @update:model-value="(v) => setLaunchAtLogin(v as LaunchAtLogin)"
        />
        <p class="text-meta text-muted-foreground">{{ t('settings.general.launchAtLoginHint') }}</p>
      </div>
  </Card>
</template>
