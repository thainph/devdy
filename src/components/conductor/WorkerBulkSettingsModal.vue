<script setup lang="ts">
// Bulk "pin model for all workers": writes the same model pin to every idle
// worker so their next turn runs on it. No engine switching (use handoff for
// that) and no account override (account follows Settings).
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Sparkles } from 'lucide-vue-next'
import AppSelect from '@/components/AppSelect.vue'
import { Button, Modal } from '@/components/ui'
import {
  combinedModelOptions,
  engineForModel,
  MODEL_OPTIONS,
  withCurrentModel,
} from '@/lib/engineOptions'
import type { CombinedOption } from '@/lib/engineOptions'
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

// Return the common value when every element matches; undefined if the list is
// empty or heterogeneous.
function shared<T>(values: T[]): T | undefined {
  return values.length && values.every((v) => v === values[0]) ? values[0] : undefined
}

// All distinct engines present among the worker list.
const uniqueEngines = computed(() => {
  const seen = new Set<string>()
  for (const w of props.workers) if (w.engine) seen.add(w.engine)
  return [...seen]
})

// When all workers are on the same engine, that engine; else falls back to the
// settings default (used only for the Default label in the single-engine picker).
const singleEngine = computed(() =>
  uniqueEngines.value.length === 1
    ? uniqueEngines.value[0]
    : (appSettings.settings?.default_engine || 'claude'),
)

// true when the worker list spans more than one engine.
const isMultiEngine = computed(() => uniqueEngines.value.length > 1)

// Combined option list built when workers span multiple engines. Each entry
// carries an `engine` field that `engineForModel` uses to route the apply loop.
const combinedOpts = computed<CombinedOption[]>(() => {
  if (!isMultiEngine.value) return []
  const cur = shared(props.workers.map(w => w.model_pin ?? ''))
  let claudeOpts = modelCatalog.withValidation(MODEL_OPTIONS.claude)
  let codexOpts = modelCatalog.codexOptions(MODEL_OPTIONS.codex)
  // Keep the shared pinned model selectable even if it left the curated table.
  if (cur) {
    if (cur.startsWith('gpt-')) codexOpts = withCurrentModel(codexOpts, cur)
    else claudeOpts = withCurrentModel(claudeOpts, cur)
  }
  return combinedModelOptions({
    claude: claudeOpts,
    codex: codexOpts,
    defaultLabel: t('run.modelDefault'),
    claudeLabel: 'Claude',
    codexLabel: 'Codex',
  })
})

// Model options presented to the user. Multi-engine: a grouped picker covering
// all engines present. Single-engine: the per-engine list (with current-model
// guard) and a localised Default label.
const modelOptions = computed(() => {
  if (isMultiEngine.value) return combinedOpts.value
  const eng = singleEngine.value
  const def = settingsModelForEngine(eng, appSettings.settings)
  const defLabel = def ? t('run.modelDefaultWith', { model: def }) : t('run.modelDefault')
  let opts = eng === 'codex'
    ? modelCatalog.codexOptions(MODEL_OPTIONS.codex)
    : modelCatalog.withValidation(MODEL_OPTIONS.claude)
  const cur = shared(props.workers.map(w => w.model_pin ?? ''))
  if (cur) opts = withCurrentModel(opts, cur)
  return [
    { value: '', label: defLabel },
    ...opts.filter(o => o.value !== ''),
  ]
})

const model = ref('')

// Preselect what the workers already share, so opening + Apply is a no-op.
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
  // Which engine does the selected model belong to?
  //   '' (Default) → apply to all workers regardless of engine
  //   specific model → apply only to workers on the matching engine
  const selectedEngine = isMultiEngine.value
    ? engineForModel(model.value, combinedOpts.value)
    : (model.value ? singleEngine.value : '')
  let changed = 0
  let skipped = 0
  let wrongEngine = 0
  const failed: string[] = []
  try {
    for (const w of props.workers) {
      // Skip workers on a different engine — the chosen model may not exist there.
      if (selectedEngine && w.engine && w.engine !== selectedEngine) {
        wrongEngine++
        continue
      }
      // A running worker keeps the sidecar it spawned with; re-apply once idle.
      if (w.status === 'running') {
        skipped++
        continue
      }
      // Always call the backend — the command is idempotent and skipping
      // "already-set" workers would cause an under-count in the summary toast.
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
