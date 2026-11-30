<script setup lang="ts">
import { tahoeTokens, tahoeBackgroundHex } from '@/lib/tahoePalette'
import { parseHsl } from '@/lib/themeContrast'
import { TAHOE_TONES, type TahoeTone } from '@/lib/appearanceContract'
import { useI18n } from 'vue-i18n'
import { Check } from 'lucide-vue-next'

defineProps<{ disabled?: boolean }>()
const model = defineModel<TahoeTone>({ required: true })
const { t } = useI18n()

function bg(tone: TahoeTone, dark: boolean): string {
  return tahoeBackgroundHex({ dark, tone, softness: 0, highContrast: false })
}

function primary(tone: TahoeTone): string {
  const tokens = tahoeTokens({ dark: false, tone, softness: 0, highContrast: false })
  const hsl = tokens['--tahoe-primary']
  if (!hsl) return '#0b65c6'
  try {
    const [r, g, b] = parseHsl(hsl)
    return `#${[r, g, b].map((v) => v.toString(16).padStart(2, '0')).join('')}`
  } catch {
    return '#0b65c6'
  }
}

const LABEL_KEYS: Record<TahoeTone, string> = {
  cool:    'settings.general.toneCool',
  neutral: 'settings.general.toneNeutral',
  paper:   'settings.general.tonePaper',
}
</script>

<template>
  <div
    class="grid grid-cols-3 gap-2"
    :class="{ 'opacity-50 pointer-events-none': disabled }"
    role="group"
    :aria-label="t('settings.general.tone')"
  >
    <button
      v-for="tone in TAHOE_TONES"
      :key="tone"
      type="button"
      :aria-pressed="model === tone"
      :disabled="disabled"
      class="flex flex-col gap-1.5 rounded-md border p-1.5 text-left transition-colors cursor-pointer focus-visible:ring-2 focus-visible:ring-primary focus-visible:outline-none"
      :class="model === tone
        ? 'border-primary ring-1 ring-primary'
        : 'border-border hover:border-muted-foreground/40'"
      @click="model = tone"
      @keydown.enter.prevent="model = tone"
      @keydown.space.prevent="model = tone"
    >
      <!-- Mini two-sided preview: light | dark -->
      <span class="flex h-8 w-full overflow-hidden rounded border border-border">
        <span class="flex flex-1 flex-col justify-center gap-0.5 px-1.5" :style="{ background: bg(tone, false) }">
          <span class="h-1 w-3/4 rounded-full bg-black/20" />
          <span class="h-1 w-1/2 rounded-full bg-black/10" />
          <span class="mt-0.5 h-2 w-2 rounded-full" :style="{ background: primary(tone) }" />
        </span>
        <span class="w-px shrink-0 bg-border" />
        <span class="flex flex-1 flex-col justify-center gap-0.5 px-1.5" :style="{ background: bg(tone, true) }">
          <span class="h-1 w-3/4 rounded-full bg-white/25" />
          <span class="h-1 w-1/2 rounded-full bg-white/12" />
          <span class="mt-0.5 h-2 w-2 rounded-full" :style="{ background: primary(tone) }" />
        </span>
      </span>
      <span class="flex items-center gap-1 px-0.5">
        <span class="min-w-0 flex-1 truncate text-meta">{{ t(LABEL_KEYS[tone]) }}</span>
        <Check v-if="model === tone" class="h-3 w-3 shrink-0 text-primary" :stroke-width="2.5" />
      </span>
    </button>
  </div>
</template>
