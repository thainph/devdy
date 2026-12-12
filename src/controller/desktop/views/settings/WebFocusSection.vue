<script setup lang="ts">
/**
 * Settings → "Working hours & reminders" on the web desktop.
 * Card layout mirrors src/components/FocusSettings.vue; data comes from the
 * web DataStore via props (the host's focus_settings_get / focus_settings_set
 * actions) instead of the Pinia store that uses Tauri.
 */
import { computed, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Bell, Target } from 'lucide-vue-next'
import { Button, Card, Input, ToggleSwitch } from '@/components/ui'
import { useToast } from '@/composables/useToast'
import { DEFAULT_FOCUS_SETTINGS, NOTIFY_KINDS, notifyKindsOf, type FocusSettings } from '@/lib/focus'
import type { WriteOutcome } from '../../../dataStore'

const props = defineProps<{
  /** The Host's current settings; null while loading. */
  settings: FocusSettings | null
  failed: boolean
  busy: boolean
  /** The last write-refused message, translated. */
  error: string | null
  save: (settings: FocusSettings) => Promise<WriteOutcome>
}>()

const emit = defineEmits<{ load: []; 'clear-error': [] }>()

const { t } = useI18n()
const { toast } = useToast()

const form = ref<FocusSettings>({ ...DEFAULT_FOCUS_SETTINGS })
const saving = ref(false)

const DAYS = [1, 2, 3, 4, 5, 6, 7]

function normalised(s: FocusSettings): FocusSettings {
  return { ...s, work_days: [...s.work_days], notify_kinds: notifyKindsOf(s.notify_kinds) }
}

onMounted(() => emit('load'))

// Sync from host whenever the host copy changes (or first arrives), but not
// while a save is in flight (we're waiting for the ack to overwrite the form).
watch(
  () => props.settings,
  (s) => { if (s && !saving.value) form.value = normalised(s) },
  { immediate: true },
)

function toggleDay(d: number) {
  const days = new Set(form.value.work_days)
  if (days.has(d)) days.delete(d)
  else days.add(d)
  form.value.work_days = [...days].sort((a, b) => a - b)
}

const HM = /^\d{2}:\d{2}$/
const formError = computed(() => {
  const { work_start: s, work_end: e, morning_time: m } = form.value
  if (!HM.test(s) || !HM.test(e) || e <= s) return t('focus.settings.invalidHours')
  if (form.value.work_days.length === 0) return t('focus.settings.noDays')
  if (!HM.test(m)) return t('focus.settings.reminders.invalidMorning')
  return null
})

const loading = computed(() => props.settings === null && !props.failed)

const dirty = computed(
  () => !!props.settings &&
    JSON.stringify(normalised(props.settings)) !== JSON.stringify(normalised(form.value)),
)

async function onSave() {
  if (formError.value || saving.value) return
  saving.value = true
  try {
    const outcome = await props.save(normalised(form.value))
    if (outcome.ok) toast.success(t('focus.settings.saved'))
  } catch (e) {
    toast.error(String(e))
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <Card body-class="p-4 space-y-5">
    <div class="flex items-center gap-2">
      <Target class="h-4 w-4 text-muted-foreground" :stroke-width="1.75" />
      <span class="text-xs font-semibold">{{ t('focus.settings.title') }}</span>
    </div>
    <p class="text-meta leading-relaxed text-muted-foreground">{{ t('focus.settings.hint') }}</p>

    <!-- Working hours -->
    <div class="space-y-1.5">
      <label class="block text-meta font-medium text-muted-foreground">{{ t('focus.settings.workHours') }}</label>
      <div class="flex items-center gap-2">
        <Input v-model="form.work_start" type="time" size="sm" class="w-28" :disabled="loading" :aria-label="t('focus.settings.workStart')" />
        <span class="text-muted-foreground">–</span>
        <Input v-model="form.work_end" type="time" size="sm" class="w-28" :disabled="loading" :aria-label="t('focus.settings.workEnd')" />
      </div>
    </div>

    <div class="space-y-1.5">
      <label class="block text-meta font-medium text-muted-foreground">{{ t('focus.settings.workDays') }}</label>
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
    <div class="space-y-2 border-t border-border/60 pt-4">
      <div class="flex items-center justify-between gap-3">
        <div class="min-w-0">
          <p class="flex items-center gap-1.5 text-xs font-medium">
            <Bell class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.75" />
            {{ t('focus.settings.reminders.title') }}
          </p>
          <p class="mt-0.5 text-meta leading-relaxed text-muted-foreground">{{ t('focus.settings.reminders.hint') }}</p>
        </div>
        <ToggleSwitch
          size="md"
          :checked="form.notify_enabled"
          :label="t('focus.settings.reminders.title')"
          :disabled="loading"
          @toggle="form.notify_enabled = !form.notify_enabled"
        />
      </div>
      <div v-if="form.notify_enabled" class="space-y-2 pl-5">
        <div class="grid grid-cols-1 gap-1.5 @[28rem]/panel:grid-cols-2">
          <label v-for="k in NOTIFY_KINDS" :key="k" class="flex cursor-pointer items-start gap-2 text-xs">
            <input v-model="form.notify_kinds[k]" type="checkbox" class="mt-0.5 accent-primary" :disabled="loading" />
            <span class="min-w-0">
              <span class="block">{{ t(`focus.settings.reminders.kinds.${k}`) }}</span>
              <span class="block text-2xs leading-snug text-muted-foreground">{{ t(`focus.settings.reminders.kindHints.${k}`) }}</span>
            </span>
          </label>
        </div>
        <div class="flex items-center gap-2">
          <label class="text-meta text-muted-foreground">{{ t('focus.settings.reminders.morningTime') }}</label>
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

    <p v-if="failed" class="text-meta text-destructive">{{ t('focus.settings.invalidHours') }}</p>
    <p v-else-if="formError" class="text-meta text-destructive">{{ formError }}</p>

    <div class="flex justify-end">
      <Button size="sm" :disabled="loading || !dirty || !!formError || saving" @click="onSave">
        {{ t('focus.settings.save') }}
      </Button>
    </div>
  </Card>
</template>
