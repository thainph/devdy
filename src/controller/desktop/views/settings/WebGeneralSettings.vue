<script setup lang="ts">
// Settings → General on the web: this browser's appearance mode and language,
// styled as a desktop Card to match the desktop's General section.
// Tone / softness / contrast / schedule are Host settings; they appear there only.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Check, Languages, Palette } from 'lucide-vue-next'
import { AppSelect, Card } from '@/components/ui'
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
    label: hostAppearance.value?.theme
      ? t('controller.theme.followHostValue', { value: modeLabel(hostAppearance.value.theme) })
      : t('controller.theme.followHost'),
  },
  ...THEME_MODES.map((m) => ({ value: m, label: modeLabel(m) })),
])

const currentMode = computed(() => appearanceOverride.value.theme)
function setMode(v: string): void {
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
  <Card body-class="p-4 space-y-5">
    <template #header>
      <Palette class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.sections.general') }}</span>
    </template>

    <!-- Appearance mode (browser-local) -->
    <div class="space-y-1.5">
      <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">
        {{ t('settings.general.theme') }}
      </label>
      <AppSelect
        size="sm"
        :model-value="currentMode"
        :options="modeOptions"
        @update:model-value="setMode"
      />
      <p class="text-meta text-muted-foreground">{{ t('controller.theme.hint') }}</p>
    </div>

    <div class="h-px bg-border" />

    <!-- Language: radio list keeps data-language-option for e2e tests -->
    <div class="space-y-2">
      <div class="flex items-center gap-1.5 text-muted-foreground">
        <Languages class="h-3 w-3" :stroke-width="1.75" />
        <span class="text-meta font-semibold uppercase tracking-wider">{{ t('settings.language') }}</span>
      </div>
      <div
        class="divide-y divide-border/60 overflow-hidden rounded-lg border border-border"
        role="radiogroup"
        :aria-label="t('settings.language')"
      >
        <button
          v-for="o in languageOptions"
          :key="o.value"
          type="button"
          role="radio"
          :aria-checked="languageChoice === o.value"
          :data-language-option="o.value"
          class="flex w-full cursor-pointer items-center gap-2.5 px-3 py-2 text-left text-xs"
          @click="setLanguageChoice(o.value)"
        >
          <span class="min-w-0 flex-1 truncate">{{ o.label }}</span>
          <Check
            v-if="languageChoice === o.value"
            class="h-3.5 w-3.5 shrink-0 text-primary"
            :stroke-width="2.5"
          />
        </button>
      </div>
      <p class="text-meta text-muted-foreground">{{ t('controller.language.hint') }}</p>
    </div>
  </Card>
</template>
