<script setup lang="ts">
// Settings → General on the web: this browser's language and appearance mode,
// in the desktop's General card order (language select, then the segmented
// mode picker).
// Tone / softness / contrast / schedule are Host settings; they appear there only.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Palette } from 'lucide-vue-next'
import { AppSelect, Card, SegmentedControl } from '@/components/ui'
import { SUPPORTED_LOCALES } from '@/i18n/core'
import { FOLLOW_HOST, THEME_MODES, type AppearanceOverride } from '@/lib/controllerAppearance'
import { appearanceOverride, hostAppearance, setAppearanceOverride } from '../../../appearance'
import { hostLocale, languageChoice, setLanguageChoice, type LanguageChoice } from '../../../language'

const { t } = useI18n()

function modeLabel(mode: string): string {
  const key: Record<string, string> = {
    light: 'themeLight',
    dark: 'themeDark',
    system: 'themeSystem',
  }
  return key[mode] ? t(`settings.general.${key[mode]}`) : mode
}

const modeOptions = computed(() => [
  {
    value: FOLLOW_HOST,
    label: t('controller.theme.followHost'),
    title: hostAppearance.value?.theme
      ? t('controller.theme.followHostValue', { value: modeLabel(hostAppearance.value.theme) })
      : undefined,
  },
  ...THEME_MODES.map((m) => ({ value: m, label: modeLabel(m) })),
])

const currentMode = computed<string>(() => appearanceOverride.value.theme)
function setMode(v: string | number): void {
  setAppearanceOverride({ theme: v as AppearanceOverride['theme'] })
}

const languageOptions = computed(() => [
  {
    value: 'host' as LanguageChoice,
    label: hostLocale.value
      ? t('controller.language.followHostValue', {
          value: SUPPORTED_LOCALES.find((l) => l.value === hostLocale.value)?.label ?? hostLocale.value,
        })
      : t('controller.language.followHost'),
  },
  ...SUPPORTED_LOCALES.map((l) => ({ value: l.value as LanguageChoice, label: l.label })),
])
</script>

<template>
  <Card body-class="p-4 space-y-4" data-settings-card="general">
    <template #header>
      <Palette class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.sections.general') }}</span>
    </template>

    <!-- Language (this browser) — first, as on the desktop -->
    <div class="space-y-1.5">
      <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.language') }}</label>
      <AppSelect
        size="sm"
        :model-value="languageChoice"
        :options="languageOptions"
        data-setting="language"
        @update:model-value="(v: string) => setLanguageChoice(v as LanguageChoice)"
      />
      <p class="text-meta text-muted-foreground">{{ t('controller.language.hint') }}</p>
    </div>

    <!-- Appearance mode (this browser): the desktop's segmented mode picker -->
    <div class="space-y-1.5">
      <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.general.theme') }}</label>
      <SegmentedControl :model-value="currentMode" :options="modeOptions" data-setting="theme" @update:model-value="setMode" />
      <p class="text-meta text-muted-foreground">{{ t('controller.theme.hint') }}</p>
    </div>
  </Card>
</template>
