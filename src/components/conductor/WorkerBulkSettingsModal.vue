<script setup lang="ts">
// Bulk "apply to all workers": the same model (→ engine) + Claude account picks
// as the composer's run-settings menu, written to every idle worker of a
// conductor so their next turn (session_send or a manual resume) runs on them.
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Sparkles, UserCircle } from 'lucide-vue-next'
import AppSelect from '@/components/AppSelect.vue'
import { Button, Modal } from '@/components/ui'
import { MODEL_OPTIONS, combinedModelOptions, engineForModel } from '@/lib/engineOptions'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useClaudeAccountsStore } from '@/stores/claudeAccounts'
import { useModelCatalogStore } from '@/stores/modelCatalog'
import { useRunsStore } from '@/stores/runs'
import type { ConductorWorker } from '@/stores/conductor'
import { useToast } from '@/composables/useToast'

const props = defineProps<{
  open: boolean
  workers: ConductorWorker[]
  /** Label of the "Default" account tier (project → default account). */
  defaultAccountLabel: string
}>()
const emit = defineEmits<{ close: []; applied: [] }>()

const { t } = useI18n()
const { toast } = useToast()
const appSettings = useAppSettingsStore()
const claudeStore = useClaudeAccountsStore()
const modelCatalog = useModelCatalogStore()
const runsStore = useRunsStore()

const defaultEngine = computed(() => appSettings.settings?.default_engine || 'claude')
const modelOptions = computed(() => {
  const def = (defaultEngine.value === 'codex'
    ? appSettings.settings?.codex_model
    : appSettings.settings?.claude_model) || ''
  return combinedModelOptions({
    claude: modelCatalog.withValidation(MODEL_OPTIONS.claude),
    codex: modelCatalog.codexOptions(MODEL_OPTIONS.codex),
    defaultLabel: def ? t('run.modelDefaultWith', { model: def }) : t('run.modelDefault'),
    claudeLabel: 'Claude',
    codexLabel: 'Codex',
  })
})
const accountOptions = computed(() => [
  { value: '', label: props.defaultAccountLabel },
  ...claudeStore.accounts.map((acc) => ({
    value: acc.id,
    label: `${acc.label}${acc.email ? ` · ${acc.email}` : ''}`,
  })),
])

const model = ref('')
const accountId = ref('')
// The picked model implies the engine, exactly like the composer; Default
// follows the global default engine.
const engine = computed(() => engineForModel(model.value, modelOptions.value) || defaultEngine.value)

// Preselect what the workers already share, so opening + Apply is a no-op.
function shared<T>(values: T[]): T | undefined {
  return values.length && values.every((v) => v === values[0]) ? values[0] : undefined
}
watch(
  () => props.open,
  (open) => {
    if (!open) return
    const m = shared(props.workers.map((w) => w.model ?? ''))
    model.value = m && modelOptions.value.some((o) => !o.header && o.value === m) ? m : ''
    const claude = props.workers.filter((w) => w.engine === 'claude')
    accountId.value = shared(claude.map((w) => w.claude_account_id ?? '')) ?? ''
  },
)

const applying = ref(false)
async function apply() {
  if (applying.value) return
  applying.value = true
  const eng = engine.value
  const nextModel = model.value || null
  const nextAccount = accountId.value || null
  let changed = 0
  let skipped = 0
  const failed: string[] = []
  try {
    for (const w of props.workers) {
      // A running worker keeps the sidecar it spawned with; re-apply once idle.
      if (w.status === 'running') {
        skipped++
        continue
      }
      try {
        if (w.engine !== eng || (w.model ?? null) !== nextModel) {
          await runsStore.setRunEngineModel(w.worker_id, eng, nextModel)
        }
        if (eng === 'claude' && (w.claude_account_id ?? null) !== nextAccount) {
          await runsStore.setRunClaudeAccount(w.worker_id, nextAccount)
        }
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
        <div class="flex items-center gap-1.5 text-[10px] font-medium uppercase text-muted-foreground">
          <Sparkles class="h-3 w-3 shrink-0" :stroke-width="1.5" />
          <span>{{ t('run.modelSetting') }}</span>
        </div>
        <AppSelect v-model="model" size="sm" :options="modelOptions" :disabled="applying" class="w-full" />
      </div>
      <div v-if="engine === 'claude' && claudeStore.accounts.length" class="space-y-1.5">
        <div class="flex items-center gap-1.5 text-[10px] font-medium uppercase text-muted-foreground">
          <UserCircle class="h-3 w-3 shrink-0" :stroke-width="1.5" />
          <span>{{ t('run.claudeAccountSetting') }}</span>
        </div>
        <AppSelect v-model="accountId" size="sm" :options="accountOptions" :disabled="applying" class="w-full" />
      </div>
      <p v-if="workers.some((w) => w.engine !== engine)" class="text-xs text-muted-foreground">
        {{ t('conductor.workerSettingsEngineNote') }}
      </p>
    </div>
    <template #footer>
      <Button variant="ghost" size="sm" :disabled="applying" @click="emit('close')">{{ t('common.cancel') }}</Button>
      <Button variant="primary" size="sm" :disabled="applying || !workers.length" @click="apply">
        {{ t('conductor.workerSettingsApply') }}
      </Button>
    </template>
  </Modal>
</template>
