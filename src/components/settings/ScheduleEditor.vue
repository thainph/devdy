<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Plus, Trash2 } from 'lucide-vue-next'
import { Button, AppSelect } from '@/components/ui'
import {
  parseSchedule, serializeSchedule, activeSlot,
} from '@/lib/appearanceSchedule'
import {
  TAHOE_TONES, SOFTNESS_STEPS, DEFAULT_SCHEDULE,
  type ScheduleSlot, type TahoeTone, type Softness,
} from '@/lib/appearanceContract'

const model = defineModel<string>({ required: true })
const { t } = useI18n()

const slots = ref<ScheduleSlot[]>(parseSchedule(JSON.parse(model.value || 'null')))

// Keep model in sync when it changes externally (e.g. reset)
watch(model, (v) => {
  const parsed = parseSchedule(JSON.parse(v || 'null'))
  // Only reset if actually different (avoid loop)
  if (serializeSchedule(parsed) !== serializeSchedule(slots.value)) {
    slots.value = parsed
  }
})

function emit() {
  model.value = serializeSchedule(slots.value)
}

function sortSlots() {
  slots.value.sort((a, b) => a.start.localeCompare(b.start))
}

function updateSlot<K extends keyof ScheduleSlot>(idx: number, key: K, value: ScheduleSlot[K]) {
  const s = slots.value[idx]
  if (!s) return
  slots.value[idx] = { ...s, [key]: value }
  if (key === 'start') sortSlots()
  emit()
}

function addSlot() {
  if (slots.value.length >= 6) return
  slots.value.push({ start: '00:00', mode: 'light', tone: 'neutral', softness: 0 })
  sortSlots()
  emit()
}

function removeSlot(idx: number) {
  if (slots.value.length <= 1) return
  slots.value.splice(idx, 1)
  emit()
}

function resetSchedule() {
  slots.value = DEFAULT_SCHEDULE.map((s: ScheduleSlot) => ({ ...s }))
  emit()
}

const active = computed(() => activeSlot(slots.value, new Date()))

const TONE_LABEL_KEYS: Record<TahoeTone, string> = {
  cool:    'settings.general.toneCool',
  neutral: 'settings.general.toneNeutral',
  paper:   'settings.general.tonePaper',
}

const toneOptions = computed(() =>
  TAHOE_TONES.map((v) => ({ value: v, label: t(TONE_LABEL_KEYS[v]) })),
)

const SOFTNESS_LABEL_KEYS: Record<number, string> = {
  '-2': 'softnessCrispest', '-1': 'softnessCrisper',
  '0': 'softnessDefault', '1': 'softnessSofter', '2': 'softnessSoftest',
}

const softnessOptions = computed(() =>
  SOFTNESS_STEPS.map((v) => ({
    value: String(v),
    label: t(`settings.general.${SOFTNESS_LABEL_KEYS[v]}`),
  })),
)

const modeOptions = computed(() => [
  { value: 'light', label: t('settings.general.themeLight') },
  { value: 'dark',  label: t('settings.general.themeDark') },
])

function activeToneLabel(tone: TahoeTone): string {
  return t(TONE_LABEL_KEYS[tone])
}
function activeModeLabel(mode: 'light' | 'dark'): string {
  return mode === 'light' ? t('settings.general.themeLight') : t('settings.general.themeDark')
}
</script>

<template>
  <div class="space-y-2">
    <!-- Active slot indicator -->
    <p class="text-meta text-muted-foreground">
      {{ t('settings.general.scheduleActiveSlot', {
        time: active.start,
        mode: activeModeLabel(active.mode),
        tone: activeToneLabel(active.tone),
      }) }}
    </p>

    <!-- Slot rows -->
    <div class="space-y-1.5">
      <div
        v-for="(slot, idx) in slots"
        :key="idx"
        class="flex items-center gap-1.5 rounded-md border border-border bg-card px-2 py-1.5"
      >
        <!-- Time -->
        <input
          type="time"
          :value="slot.start"
          class="h-8 w-24 shrink-0 rounded-md border border-input-border bg-background px-2 text-xs text-foreground focus:outline-none focus:ring-2 focus:ring-primary"
          :aria-label="t('settings.general.scheduleSlotTime')"
          @change="updateSlot(idx, 'start', ($event.target as HTMLInputElement).value)"
        />

        <!-- Mode -->
        <AppSelect
          size="xs"
          class="w-20 shrink-0"
          :model-value="slot.mode"
          :options="modeOptions"
          :aria-label="t('settings.general.scheduleSlotMode')"
          @update:model-value="updateSlot(idx, 'mode', $event as 'light' | 'dark')"
        />

        <!-- Tone -->
        <AppSelect
          size="xs"
          class="flex-1 min-w-0"
          :model-value="slot.tone"
          :options="toneOptions"
          :aria-label="t('settings.general.scheduleSlotTone')"
          @update:model-value="updateSlot(idx, 'tone', $event as TahoeTone)"
        />

        <!-- Softness -->
        <AppSelect
          size="xs"
          class="w-24 shrink-0"
          :model-value="String(slot.softness)"
          :options="softnessOptions"
          :aria-label="t('settings.general.scheduleSlotSoftness')"
          @update:model-value="updateSlot(idx, 'softness', Number($event) as Softness)"
        />

        <!-- Remove -->
        <Button
          variant="destructive-ghost"
          size="icon-sm"
          :disabled="slots.length <= 1"
          :title="t('settings.general.scheduleRemoveSlot')"
          :aria-label="t('settings.general.scheduleRemoveSlot')"
          @click="removeSlot(idx)"
        >
          <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
        </Button>
      </div>
    </div>

    <!-- Add / Reset actions -->
    <div class="flex items-center gap-2 flex-wrap">
      <Button
        variant="outline"
        size="xs"
        :disabled="slots.length >= 6"
        @click="addSlot"
      >
        <Plus class="h-3 w-3" :stroke-width="2" />
        {{ t('settings.general.scheduleAddSlot') }}
      </Button>
      <Button variant="ghost" size="xs" @click="resetSchedule">
        {{ t('settings.general.scheduleReset') }}
      </Button>
      <span v-if="slots.length >= 6" class="text-meta text-muted-foreground">
        {{ t('settings.general.scheduleMaxHint') }}
      </span>
    </div>
  </div>
</template>
