<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { AppSelect, SegmentedControl } from '@/components/ui'
import ToneSwatches from './ToneSwatches.vue'
import SoftnessSlider from './SoftnessSlider.vue'
import ScheduleEditor from './ScheduleEditor.vue'
import {
  normalizeTone, normalizeSoftness, normalizeContrast, normalizeAppearanceMode,
  DEFAULT_TONE, DEFAULT_SOFTNESS, DEFAULT_CONTRAST,
  type AppearanceMode, type TahoeTone, type Softness, type ContrastPref,
} from '@/lib/appearanceContract'

const { t } = useI18n()

// All 5 settings arrive as strings (matching the flat settings store).
const mode     = defineModel<string>('mode',     { required: true })
const tone     = defineModel<string>('tone',     { default: DEFAULT_TONE })
const softness = defineModel<string>('softness', { default: String(DEFAULT_SOFTNESS) })
const contrast = defineModel<string>('contrast', { default: DEFAULT_CONTRAST })
const schedule = defineModel<string>('schedule', { default: '[]' })

// Typed computed accessors so sub-components get proper types.
const modeTyped = computed<AppearanceMode>({
  get: () => normalizeAppearanceMode(mode.value),
  set: (v) => { mode.value = v },
})
const toneTyped = computed<TahoeTone>({
  get: () => normalizeTone(tone.value),
  set: (v) => { tone.value = v },
})
const softnessTyped = computed<Softness>({
  get: () => normalizeSoftness(softness.value),
  set: (v) => { softness.value = String(v) },
})
const contrastTyped = computed<ContrastPref>({
  get: () => normalizeContrast(contrast.value),
  set: (v) => { contrast.value = v },
})

const isSchedule = computed(() => modeTyped.value === 'schedule')

const modeOptions = computed(() => [
  { value: 'light',    label: t('settings.general.themeLight') },
  { value: 'dark',     label: t('settings.general.themeDark') },
  { value: 'system',   label: t('settings.general.themeSystem') },
  { value: 'schedule', label: t('settings.general.themeSchedule') },
])

const contrastOptions = computed(() => [
  { value: 'system', label: t('settings.general.increaseContrastSystem') },
  { value: 'on',     label: t('settings.general.on') },
  { value: 'off',    label: t('settings.general.off') },
])
</script>

<template>
  <!-- Mode -->
  <div class="space-y-1.5">
    <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">
      {{ t('settings.general.theme') }}
    </label>
    <SegmentedControl v-model="modeTyped" :options="modeOptions" />
  </div>

  <!-- Tone -->
  <div class="space-y-1.5">
    <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">
      {{ t('settings.general.tone') }}
    </label>
    <ToneSwatches v-model="toneTyped" :disabled="isSchedule" />
    <p v-if="isSchedule" class="text-meta text-muted-foreground">
      {{ t('settings.general.tonePerSlotHint') }}
    </p>
  </div>

  <!-- Softness -->
  <div class="space-y-1.5">
    <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">
      {{ t('settings.general.softness') }}
    </label>
    <SoftnessSlider v-model="softnessTyped" :disabled="isSchedule" />
    <p v-if="isSchedule" class="sr-only">{{ t('settings.general.tonePerSlotHint') }}</p>
  </div>

  <!-- Increase contrast -->
  <div class="space-y-1.5">
    <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">
      {{ t('settings.general.increaseContrast') }}
    </label>
    <AppSelect size="sm" v-model="contrastTyped" :options="contrastOptions" />
  </div>

  <!-- Schedule editor (only when mode = schedule) -->
  <div v-if="isSchedule" class="space-y-1.5">
    <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">
      {{ t('settings.general.scheduleTitle') }}
    </label>
    <ScheduleEditor v-model="schedule" />
  </div>
</template>
