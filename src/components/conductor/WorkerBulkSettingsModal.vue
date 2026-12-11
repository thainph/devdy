<script setup lang="ts">
// Bulk "pin model for all workers": writes the same model pin to every idle
// worker so their next turn runs on it. No engine switching (use handoff for
// that) and no account override (account follows Settings).
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Sparkles } from 'lucide-vue-next'
import AppSelect from '@/components/AppSelect.vue'
import { Button, Modal } from '@/components/ui'
import { MODEL_OPTIONS, withCurrentModel } from '@/lib/engineOptions'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useModelCatalogStore } from '@/stores/modelCatalog'
import { useRunsStore } from '@/stores/runs'
import type { ConductorWorker } from '@/stores/conductor'
import { useToast } from '@/composables/useToast'
import { settingsModelForEngine } from '@/lib/runSettings'

const props = defineProps<{
  open: boolean
  workers: ConductorWorker[]
}>()
const emit = defineEmits<{ close: []; applied: [] }>()

const { t } = useI18n()
const { toast } = useToast()
const appSettings = useAppSettingsStore()
const modelCatalog = useModelCatalogStore()
const runsStore = useRunsStore()

// All workers share the same engine (spawned by the conductor which picks one
// engine). Take the first worker's engine, default to settings.
const workersEngine = computed(() =>
  props.workers[0]?.engine || appSettings.settings?.default_engine || 'claude',
)

const modelOptions = computed(() => {
  const eng = workersEngine.value
  const def = settingsModelForEngine(eng, appSettings.settings)
  const defLabel = def ? t('run.modelDefaultWith', { model: def }) : t('run.modelDefault')
  let opts = eng === 'codex'
    ? modelCatalog.codexOptions(MODEL_OPTIONS.codex)
    : modelCatalog.withValidation(MODEL_OPTIONS.claude)
  // Keep the shared pinned model selectable even if it left the curated table.
  const cur = shared(props.workers.map((w) => w.model_pin ?? ''))
  if (cur) opts = withCurrentModel(opts, cur)
  return [
    { value: '', label: defLabel },
    ...opts.filter(o => o.value !== ''),
  ]
})

const model = ref('')

// Preselect what the workers already share, so opening + Apply is a no-op.
function shared<T>(values: T[]): T | undefined {
  return values.length && values.every((v) => v === values[0]) ? values[0] : undefined
}
watch(
  () => props.open,
  (open) => {
    if (!open) return
    const m = shared(props.workers.map((w) => w.model_pin ?? ''))
    model.value = m && modelOptions.value.some((o) => o.value === m) ? m : ''
  },
)

const applying = ref(false)
async function apply() {
  if (applying.value) return
  applying.value = true
  const nextPin = model.value || null
  const eng = workersEngine.value
  let changed = 0
  let skipped = 0
  let wrongEngine = 0
  const failed: string[] = []
  try {
    for (const w of props.workers) {
      // Skip workers on a different engine — the chosen model may not exist there.
      if (w.engine && w.engine !== eng) {
        wrongEngine++
        continue
      }
      // A running worker keeps the sidecar it spawned with; re-apply once idle.
      if (w.status === 'running') {
        skipped++
        continue
      }
      // Skip workers that already have the target pin — avoids a redundant backend call.
      if ((w.model_pin ?? null) === nextPin) {
        changed++ // counts as applied (already in desired state)
        continue
      }
      try {
        await runsStore.setRunModelPin(w.worker_id, nextPin)
        changed++
      } catch (e) {
        failed.push(String(e))
      }
    }
  } finally {
    applying.value = false
  }
  emit('applied')
  const summary = t('conductor.workerSettingsApplied', { changed, skipped })
  if (failed.length) {
    toast.error(`${summary} ${t('conductor.workerSettingsFailed', { n: failed.length, error: failed[0] })}`)
    return
  }
  if (wrongEngine) toast.info(t('conductor.workerSettingsWrongEngine', { n: wrongEngine }), 4000)
  if (skipped) toast.info(summary, 4000)
  else toast.success(summary)
  emit('close')
}
</script>

<template>
  <Modal :open="open" size="sm" :title="t('conductor.workerSettingsTitle')" @close="emit('close')">
    <div class="space-y-3 p-4">
      <p class="text-xs text-muted-foreground">{{ t('conductor.workerSettingsHint') }}</p>
      <div class="space-y-1.5">
        <div class="flex items-center gap-1.5 text-2xs font-medium uppercase text-muted-foreground">
          <Sparkles class="h-3 w-3 shrink-0" :stroke-width="1.5" />
          <span>{{ t('run.modelSetting') }}</span>
        </div>
        <AppSelect v-model="model" size="sm" :options="modelOptions" :disabled="applying" class="w-full" />
      </div>
    </div>
    <template #footer>
      <Button variant="ghost" size="sm" :disabled="applying" @click="emit('close')">{{ t('common.cancel') }}</Button>
      <Button variant="primary" size="sm" :disabled="applying || !workers.length" @click="apply">
        {{ t('conductor.workerSettingsApply') }}
      </Button>
    </template>
  </Modal>
</template>
