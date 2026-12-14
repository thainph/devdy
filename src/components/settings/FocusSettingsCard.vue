<script setup lang="ts">
// Settings → "Working hours & reminders" (docs/focus-board-spec.md §5.2):
// working hours (deadlines without a time fall due at the end of the working
// day, BR-03) and reminders (§3.4: master switch, per-kind switches, morning
// summary time). Changes auto-save, like the other Settings sections.
//
// Props-only view shared by the desktop (FocusSettings.vue, over the focus
// store) and the web Settings (over the Host's focus_settings_* actions): the
// caller hands in the stored settings and a save function.
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Bell, Target } from 'lucide-vue-next'
import { Card, Input, ToggleSwitch } from '@/components/ui'
import { DEFAULT_FOCUS_SETTINGS, NOTIFY_KINDS, notifyKindsOf, type FocusSettings } from '@/lib/focus'

const props = defineProps<{
  /** The stored settings; null while they load. */
  settings: FocusSettings | null
  /** Persists the form; resolves false when it was refused (the caller reports why). */
  save: (settings: FocusSettings) => Promise<boolean>
  /** A load / save error to show under the form. */
  error?: string | null
}>()

const { t } = useI18n()

const form = ref<FocusSettings>({ ...DEFAULT_FOCUS_SETTINGS })
const loading = computed(() => props.settings === null)

const DAYS = [1, 2, 3, 4, 5, 6, 7]

/** A detached copy with every reminder kind present. */
function normalised(s: FocusSettings): FocusSettings {
  return {
    ...s,
    work_days: [...s.work_days],
    notify_kinds: notifyKindsOf(s.notify_kinds),
  }
}

const dirty = computed(
  () => !!props.settings && JSON.stringify(normalised(props.settings)) !== JSON.stringify(normalised(form.value)),
)

// The stored copy arrives (or changes elsewhere): take it unless mid-edit.
watch(
  () => props.settings,
  (s, prev) => {
    if (!s) return
    if (!prev || JSON.stringify(normalised(prev)) === JSON.stringify(normalised(form.value))) {
      form.value = normalised(s)
    }
  },
  { immediate: true },
)

function toggleDay(d: number) {
  const days = new Set(form.value.work_days)
  if (days.has(d)) days.delete(d)
  else days.add(d)
  form.value.work_days = [...days].sort((a, b) => a - b)
}

const HM = /^\d{2}:\d{2}$/
const invalid = computed(() => {
  const { work_start: s, work_end: e, morning_time: m } = form.value
  if (!HM.test(s) || !HM.test(e) || e <= s) return t('focus.settings.invalidHours')
  if (form.value.work_days.length === 0) return t('focus.settings.noDays')
  if (!HM.test(m)) return t('focus.settings.reminders.invalidMorning')
  return null
})

// Auto-save like the other Settings sections: a valid change is persisted
// shortly after the last edit; an invalid one only shows its error.
const SAVE_DELAY_MS = 500
let timer: ReturnType<typeof setTimeout> | null = null
let saving = false

async function persist() {
  if (timer) { clearTimeout(timer); timer = null }
  if (loading.value || !dirty.value || invalid.value || saving) return
  saving = true
  const sent = normalised(form.value)
  try {
    if (await props.save(sent) && props.settings && JSON.stringify(normalised(form.value)) === JSON.stringify(sent)) {
      // Adopt the stored copy (the backend may normalise it) unless edited meanwhile.
      form.value = normalised(props.settings)
    }
  } finally {
    saving = false
  }
  // Edited while the save was in flight: persist the newer form too.
  if (dirty.value && !invalid.value) schedule()
}

function schedule() {
  if (timer) clearTimeout(timer)
  timer = setTimeout(() => { void persist() }, SAVE_DELAY_MS)
}

watch(form, () => { if (dirty.value && !invalid.value) schedule() }, { deep: true })

// Leaving the section mid-debounce: don't lose the edit.
onBeforeUnmount(() => { if (timer) void persist() })
</script>

<template>
  <Card body-class="p-4 space-y-4" data-settings-card="focus">
    <template #header>
      <Target class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('focus.settings.title') }}</span>
    </template>

    <p class="text-meta text-muted-foreground">{{ t('focus.settings.hint') }}</p>

    <!-- Working hours -->
    <div class="space-y-1.5">
      <label class="block text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('focus.settings.workHours') }}</label>
      <div class="flex items-center gap-2">
        <Input v-model="form.work_start" type="time" size="sm" class="w-28" :disabled="loading" :aria-label="t('focus.settings.workStart')" />
        <span class="text-muted-foreground">–</span>
        <Input v-model="form.work_end" type="time" size="sm" class="w-28" :disabled="loading" :aria-label="t('focus.settings.workEnd')" />
      </div>
    </div>

    <div class="space-y-1.5">
      <label class="block text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('focus.settings.workDays') }}</label>
      <div class="flex flex-wrap gap-1">
        <button
          v-for="d in DAYS"
          :key="d"
          type="button"
          class="h-7 w-10 cursor-pointer rounded-md border text-xs transition-colors"
          :class="form.work_days.includes(d)
            ? 'border-primary bg-primary text-primary-foreground'
            : 'border-border bg-background text-muted-foreground hover:bg-accent hover:text-foreground'"
          :aria-pressed="form.work_days.includes(d)"
          :disabled="loading"
          @click="toggleDay(d)"
        >
          {{ t(`focus.settings.days.${d}`) }}
        </button>
      </div>
    </div>

    <!-- Reminders -->
    <div class="space-y-3">
      <div class="flex items-center justify-between gap-4 rounded-lg border border-border/60 bg-muted/20 px-3.5 py-3">
        <div class="min-w-0">
          <p class="flex items-center gap-1.5 text-sm font-medium text-foreground">
            <Bell class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.75" />
            {{ t('focus.settings.reminders.title') }}
          </p>
          <p class="mt-0.5 text-meta text-muted-foreground">{{ t('focus.settings.reminders.hint') }}</p>
        </div>
        <ToggleSwitch
          size="md"
          :checked="form.notify_enabled"
          :label="t('focus.settings.reminders.title')"
          :disabled="loading"
          @toggle="form.notify_enabled = !form.notify_enabled"
        />
      </div>
      <div v-if="form.notify_enabled" class="space-y-3">
        <div class="grid grid-cols-1 gap-1.5 @[28rem]/panel:grid-cols-2">
          <label v-for="k in NOTIFY_KINDS" :key="k" class="flex cursor-pointer items-start gap-2 text-xs">
            <input v-model="form.notify_kinds[k]" type="checkbox" class="mt-0.5 accent-primary" :disabled="loading" />
            <span class="min-w-0">
              <span class="block">{{ t(`focus.settings.reminders.kinds.${k}`) }}</span>
              <span class="block text-2xs leading-snug text-muted-foreground">{{ t(`focus.settings.reminders.kindHints.${k}`) }}</span>
            </span>
          </label>
        </div>
        <div class="space-y-1.5">
          <label class="block text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('focus.settings.reminders.morningTime') }}</label>
          <Input
            v-model="form.morning_time"
            type="time"
            size="sm"
            class="w-28"
            :disabled="loading || !form.notify_kinds.morning"
            :aria-label="t('focus.settings.reminders.morningTime')"
            data-morning-time
          />
        </div>
        <p class="text-2xs leading-relaxed text-muted-foreground">{{ t('focus.settings.reminders.workHoursOnly') }}</p>
      </div>
    </div>

    <p v-if="invalid" class="text-meta text-destructive">{{ invalid }}</p>
    <p v-else-if="error" class="text-meta text-destructive">{{ error }}</p>
  </Card>
</template>
