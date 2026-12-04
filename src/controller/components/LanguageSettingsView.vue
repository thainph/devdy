<script setup lang="ts">
/**
 * Setting → Ngôn ngữ: this device's language — following the desktop or
 * picked here; one row per choice, like the Appearance screen. The choice is
 * stored on this device only (see ../language.ts) — nothing goes to the Host.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Check } from 'lucide-vue-next'
import { SUPPORTED_LOCALES } from '@/i18n/core'
import { hostLocale, languageChoice, setLanguageChoice, type LanguageChoice } from '../language'

const { t } = useI18n()

function localeLabel(locale: string): string {
  return SUPPORTED_LOCALES.find((l) => l.value === locale)?.label ?? locale
}

const options = computed((): { value: LanguageChoice; label: string }[] => [
  {
    value: 'host',
    label: hostLocale.value
      ? t('controller.language.followHostValue', { value: localeLabel(hostLocale.value) })
      : t('controller.language.followHost'),
  },
  ...SUPPORTED_LOCALES.map((l) => ({ value: l.value, label: l.label })),
])
</script>

<template>
  <main class="h-full min-h-0 overflow-auto px-3 py-3 text-foreground">
    <h2 class="mb-1.5 px-0.5 text-2xs font-medium uppercase tracking-wider text-muted-foreground">
      {{ t('settings.language') }}
    </h2>
    <div class="ui-card overflow-hidden rounded-xl border border-border bg-card" role="radiogroup">
      <button
        v-for="o in options"
        :key="o.value"
        type="button"
        role="radio"
        :aria-checked="languageChoice === o.value"
        :data-language-option="o.value"
        class="flex w-full cursor-pointer items-center gap-2.5 px-3 py-2.5 border-b border-border/60 last:border-b-0 text-left text-sm font-medium"
        @click="setLanguageChoice(o.value)"
      >
        <span class="min-w-0 flex-1 truncate">{{ o.label }}</span>
        <Check v-if="languageChoice === o.value" class="h-4 w-4 shrink-0 text-primary" :stroke-width="2.5" />
      </button>
    </div>
    <p class="mt-5 mb-2 text-center text-xs text-muted-foreground">{{ t('controller.language.hint') }}</p>
  </main>
</template>
