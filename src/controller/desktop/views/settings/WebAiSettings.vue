<script setup lang="ts">
// Settings → AI & Models on the web: the desktop's card (views/SettingsView,
// `ai`) — run defaults and translation — over the Host's settings. The
// desktop's Validate / Reload buttons run the CLI on the Host's machine and
// stay there; the Codex list is the Host's discovered one when it has it.
// A browser may tighten the run defaults but not loosen them: bypassing
// permissions and turning strict MCP config off are desktop-only (the Host
// refuses them), so neither is offered here.
import { computed, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Cpu, ShieldAlert, Sparkles } from 'lucide-vue-next'
import { AppSelect, Card, ToggleSwitch } from '@/components/ui'
import { codexOptions, MODEL_OPTIONS, withCurrentModel } from '@/lib/engineOptions'
import { FEATURE_SETTINGS_MIRROR, hostHas } from '../../../protocol'
import { useControllerSession } from '../../../session'
import type { AppSettingsSource } from '../../sources/appSettings'

const props = defineProps<{ source: AppSettingsSource }>()

const { t } = useI18n()
const session = useControllerSession()
const s = computed(() => props.source.draft.value)

function set(key: string, value: string): void {
  props.source.draft.value = { ...props.source.draft.value, [key]: value }
  props.source.scheduleSave()
}

const withDefaultLabel = (opts: typeof MODEL_OPTIONS.claude) =>
  opts.map((o) => (o.value === '' ? { ...o, label: t('settings.ai.modelDefault') } : o))
const claudeModelOptions = computed(() => withCurrentModel(withDefaultLabel(MODEL_OPTIONS.claude), s.value.claude_model))
const codexModelOptions = computed(() =>
  withCurrentModel(codexOptions(withDefaultLabel(MODEL_OPTIONS.codex), session.runStore.state.discoveredModels.codex), s.value.codex_model),
)
const translateModelOptions = computed(() =>
  s.value.translate_engine === 'codex' ? codexModelOptions.value : claudeModelOptions.value,
)
// Reset the translation model when switching to an engine that doesn't offer it.
watch(
  () => s.value.translate_engine,
  (engine, prev) => {
    if (!prev || engine === prev) return
    if (!translateModelOptions.value.some((o) => o.value === s.value.translate_model)) set('translate_model', '')
  },
)

const ENGINE_OPTIONS = [
  { value: 'claude', label: 'claude' },
  { value: 'codex', label: 'codex' },
]
/** Engine section (settings_mirror) is the canonical editor for engine/model when available. */
const hasMirror = computed(() => hostHas(session.hostFeatures.value, FEATURE_SETTINGS_MIRROR))

const settingsBypass = computed(() => props.source.settings.value?.default_permission_mode === 'bypassPermissions')
/** Strict MCP config on the Host: can be turned on here, only off on the desktop. */
const strictLocked = computed(() => props.source.settings.value?.mcp_strict_config === 'true')
const permissionOptions = computed(() => [
  { value: 'default', label: t('settings.ai.permAskUi') },
  { value: 'acceptEdits', label: t('settings.ai.permAcceptEdits') },
  { value: 'plan', label: t('settings.ai.permPlan') },
  { value: 'auto', label: t('settings.ai.permAuto') },
  // Shown only when the desktop already chose it (so the select tells the truth).
  ...(settingsBypass.value ? [{ value: 'bypassPermissions', label: t('settings.ai.permBypass') }] : []),
])
const TRANSLATE_TARGET_OPTIONS = [
  { value: 'vi', label: 'Tiếng Việt' },
  { value: 'en', label: 'English' },
  { value: 'ja', label: '日本語 (Japanese)' },
  { value: 'zh', label: '中文 (Chinese)' },
  { value: 'ko', label: '한국어 (Korean)' },
]
const translateStyleOptions = computed(() => [
  { value: 'natural', label: t('settings.ai.styleNatural') },
  { value: 'literal', label: t('settings.ai.styleLiteral') },
  { value: 'technical', label: t('settings.ai.styleTechnical') },
  { value: 'formal', label: t('settings.ai.styleFormal') },
  { value: 'casual', label: t('settings.ai.styleCasual') },
])
</script>

<template>
  <Card body-class="p-4 space-y-5" data-settings-card="ai">
    <template #header>
      <Sparkles class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.ai.title') }}</span>
    </template>

    <!-- Group 1: run defaults -->
    <div class="space-y-4">
      <div class="flex items-center gap-1.5 text-muted-foreground">
        <Cpu class="h-3 w-3" :stroke-width="1.75" />
        <span class="text-meta font-semibold uppercase tracking-wider">{{ t('settings.ai.runDefaults') }}</span>
      </div>
      <!-- Engine / model selects are owned by the Engine section when settings_mirror is on. -->
      <template v-if="!hasMirror">
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.defaultEngine') }}</label>
          <AppSelect size="sm" :model-value="s.default_engine" :options="ENGINE_OPTIONS" data-setting="default_engine" @update:model-value="(v: string) => set('default_engine', v)" />
        </div>
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.defaultClaudeModel') }}</label>
          <AppSelect size="sm" :model-value="s.claude_model" :options="claudeModelOptions" @update:model-value="(v: string) => set('claude_model', v)" />
        </div>
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.defaultCodexModel') }}</label>
          <AppSelect size="sm" :model-value="s.codex_model" :options="codexModelOptions" @update:model-value="(v: string) => set('codex_model', v)" />
        </div>
      </template>
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider flex items-center gap-1.5">
          <ShieldAlert class="h-3 w-3" :stroke-width="1.75" />{{ t('settings.ai.defaultPermissionMode') }}
        </label>
        <AppSelect size="sm" :model-value="s.default_permission_mode" :options="permissionOptions" data-setting="default_permission_mode" @update:model-value="(v: string) => set('default_permission_mode', v)" />
        <p class="text-meta text-muted-foreground leading-relaxed">
          {{ t('settings.ai.permissionHint') }}
        </p>
        <p class="text-meta text-muted-foreground leading-relaxed" data-bypass-desktop-only>
          {{ t('remoteDesktop.settings.bypassOnDesktop') }}
        </p>
      </div>
      <div class="flex items-start justify-between gap-3">
        <div class="min-w-0">
          <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.strictMcp') }}</div>
          <p class="text-meta text-muted-foreground leading-relaxed mt-0.5">{{ t('settings.ai.strictMcpHint') }}</p>
          <p v-if="strictLocked" class="text-meta text-muted-foreground leading-relaxed mt-0.5" data-strict-desktop-only>
            {{ t('remoteDesktop.settings.strictMcpOffOnDesktop') }}
          </p>
        </div>
        <ToggleSwitch
          size="md"
          :checked="s.mcp_strict_config === 'true'"
          :disabled="strictLocked"
          :label="t('settings.ai.strictMcp')"
          data-setting="mcp_strict_config"
          @toggle="set('mcp_strict_config', s.mcp_strict_config === 'true' ? 'false' : 'true')"
        />
      </div>
    </div>

    <div class="h-px bg-border" />

    <!-- Group 2: translation of highlighted text -->
    <div class="space-y-4">
      <div class="flex items-center gap-1.5 text-muted-foreground">
        <Sparkles class="h-3 w-3" :stroke-width="1.75" />
        <span class="text-meta font-semibold uppercase tracking-wider">{{ t('settings.ai.translation') }}</span>
      </div>
      <p class="text-meta text-muted-foreground leading-relaxed">
        {{ t('settings.ai.translationHint') }}
      </p>
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.translateEngine') }}</label>
        <AppSelect size="sm" :model-value="s.translate_engine" :options="ENGINE_OPTIONS" @update:model-value="(v: string) => set('translate_engine', v)" />
      </div>
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.translateModel') }}</label>
        <AppSelect size="sm" :model-value="s.translate_model" :options="translateModelOptions" @update:model-value="(v: string) => set('translate_model', v)" />
        <p class="text-meta text-muted-foreground">{{ t('settings.ai.translateModelHint') }}</p>
      </div>
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.targetLanguage') }}</label>
        <AppSelect size="sm" :model-value="s.translate_target_lang" :options="TRANSLATE_TARGET_OPTIONS" @update:model-value="(v: string) => set('translate_target_lang', v)" />
        <p class="text-meta text-muted-foreground">{{ t('settings.ai.targetLanguageHint') }}</p>
      </div>
      <div class="space-y-1.5">
        <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.translationStyle') }}</label>
        <AppSelect size="sm" :model-value="s.translate_style" :options="translateStyleOptions" @update:model-value="(v: string) => set('translate_style', v)" />
      </div>
    </div>
  </Card>
</template>
