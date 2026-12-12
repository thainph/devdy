<script setup lang="ts">
/**
 * Settings mirror: Engine section. Default engine and per-engine model
 * defaults are web-editable. CLI paths and extra args are desktop-only
 * (not mirrored — a note explains this).
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Cpu, Lock } from 'lucide-vue-next'
import { AppSelect, Card } from '@/components/ui'
import { codexOptions, MODEL_OPTIONS, withCurrentModel } from '@/lib/engineOptions'
import { useControllerSession } from '../../../session'
import type { SettingsSnapshotSource } from '../../sources/settingsSnapshot'

const props = defineProps<{ source: SettingsSnapshotSource }>()

const { t } = useI18n()
const session = useControllerSession()

const snap = computed(() => props.source.snapshot.value)

const defaultEngine = ref('claude')
const claudeModel = ref('')
const codexModel = ref('')

watch(
  snap,
  (s) => {
    if (!s) return
    defaultEngine.value = s.default_engine
    claudeModel.value = s.claude_model
    codexModel.value = s.codex_model
  },
  { immediate: true },
)

const ENGINE_OPTIONS = [
  { value: 'claude', label: 'claude' },
  { value: 'codex', label: 'codex' },
]

const withDefaultLabel = (opts: typeof MODEL_OPTIONS.claude) =>
  opts.map((o) => (o.value === '' ? { ...o, label: t('settings.ai.modelDefault') } : o))

const claudeModelOptions = computed(() =>
  withCurrentModel(withDefaultLabel(MODEL_OPTIONS.claude), claudeModel.value),
)
const codexModelOptions = computed(() =>
  withCurrentModel(
    codexOptions(withDefaultLabel(MODEL_OPTIONS.codex), session.runStore.state.discoveredModels.codex),
    codexModel.value,
  ),
)

async function onEngineChange(engine: string): Promise<void> {
  const prev = defaultEngine.value
  defaultEngine.value = engine
  const ok = await props.source.setDefaultEngine(engine)
  if (!ok) defaultEngine.value = prev
  else props.source.load()
}

async function onClaudeModelChange(model: string): Promise<void> {
  const prev = claudeModel.value
  claudeModel.value = model
  const ok = await props.source.setEngineModel('claude', model)
  if (!ok) claudeModel.value = prev
  else props.source.load()
}

async function onCodexModelChange(model: string): Promise<void> {
  const prev = codexModel.value
  codexModel.value = model
  const ok = await props.source.setEngineModel('codex', model)
  if (!ok) codexModel.value = prev
  else props.source.load()
}
</script>

<template>
  <Card body-class="p-4 space-y-4" data-settings-card="engine">
    <template #header>
      <Cpu class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.sections.engine') }}</span>
    </template>

    <!-- Run defaults (editable) -->
    <div class="space-y-4">
      <div class="text-meta font-semibold uppercase tracking-wider text-muted-foreground">
        {{ t('settings.ai.runDefaults') }}
      </div>

      <div class="space-y-1.5">
        <label class="text-meta font-medium uppercase tracking-wider text-muted-foreground">
          {{ t('settings.ai.defaultEngine') }}
        </label>
        <AppSelect
          size="sm"
          :model-value="defaultEngine"
          :options="ENGINE_OPTIONS"
          data-setting="engine_default_engine"
          @update:model-value="(v: string) => onEngineChange(v)"
        />
      </div>

      <div class="space-y-1.5">
        <label class="text-meta font-medium uppercase tracking-wider text-muted-foreground">
          {{ t('settings.ai.defaultClaudeModel') }}
        </label>
        <AppSelect
          size="sm"
          :model-value="claudeModel"
          :options="claudeModelOptions"
          data-setting="engine_claude_model"
          @update:model-value="(v: string) => onClaudeModelChange(v)"
        />
      </div>

      <div class="space-y-1.5">
        <label class="text-meta font-medium uppercase tracking-wider text-muted-foreground">
          {{ t('settings.ai.defaultCodexModel') }}
        </label>
        <AppSelect
          size="sm"
          :model-value="codexModel"
          :options="codexModelOptions"
          data-setting="engine_codex_model"
          @update:model-value="(v: string) => onCodexModelChange(v)"
        />
      </div>
    </div>

    <div class="h-px bg-border" />

    <!-- CLI paths: desktop-only note -->
    <div class="flex items-start gap-2 rounded-lg border border-border bg-muted/40 px-3 py-2.5">
      <Lock class="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.5" />
      <p class="text-meta leading-relaxed text-muted-foreground">
        {{ t('remoteDesktop.settings.enginePathsOnDesktop') }}
      </p>
    </div>
  </Card>
</template>
