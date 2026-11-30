<script setup lang="ts">
import { SOFTNESS_STEPS, type Softness } from '@/lib/appearanceContract'
import { useI18n } from 'vue-i18n'

defineProps<{ disabled?: boolean }>()
const model = defineModel<Softness>({ required: true })
const { t } = useI18n()

function move(dir: -1 | 1) {
  const idx = SOFTNESS_STEPS.indexOf(model.value)
  const next = SOFTNESS_STEPS[idx + dir]
  if (next !== undefined) model.value = next
}

function handleKeydown(e: KeyboardEvent) {
  if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') { move(-1); e.preventDefault() }
  else if (e.key === 'ArrowRight' || e.key === 'ArrowUp') { move(1); e.preventDefault() }
}

const STEP_LABEL: Record<number, string> = { '-2': 'softnessCrisp', '2': 'softnessSoftest' }
</script>

<template>
  <div class="space-y-1">
    <div
      class="ui-segmented flex overflow-x-auto rounded-md bg-muted p-0.5 text-meta font-medium [scrollbar-width:none]"
      role="group"
      :aria-label="t('settings.general.softness')"
      :aria-disabled="disabled || undefined"
    >
      <button
        v-for="step in SOFTNESS_STEPS"
        :key="step"
        type="button"
        class="flex-1 cursor-pointer whitespace-nowrap rounded px-2 py-1 transition-colors focus-visible:ring-2 focus-visible:ring-primary focus-visible:outline-none"
        :class="[
          model === step
            ? 'is-active bg-background text-foreground shadow-sm'
            : 'text-muted-foreground hover:text-foreground',
          disabled ? 'pointer-events-none opacity-50' : '',
        ]"
        :aria-pressed="model === step"
        :disabled="disabled"
        :title="step === 0 ? t('settings.general.softnessDefault') : undefined"
        @click="!disabled && (model = step)"
        @keydown="handleKeydown"
      >
        <!-- named labels at the ends, dots in between -->
        <span v-if="STEP_LABEL[step]" class="text-2xs">{{ t(`settings.general.${STEP_LABEL[step]}`) }}</span>
        <span v-else-if="step === 0" class="inline-block h-1.5 w-1.5 rounded-full bg-current opacity-70" :title="t('settings.general.softnessDefault')" />
        <span v-else class="inline-block h-1 w-1 rounded-full bg-current opacity-40" />
      </button>
    </div>
    <div class="flex justify-between px-0.5 text-meta text-muted-foreground">
      <span>{{ t('settings.general.softnessCrisp') }}</span>
      <span class="text-muted-foreground/60">{{ t('settings.general.softnessDefault') }}</span>
      <span>{{ t('settings.general.softnessSoftest') }}</span>
    </div>
  </div>
</template>
