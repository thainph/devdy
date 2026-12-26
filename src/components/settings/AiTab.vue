<script setup lang="ts">
// Settings → AI & Models: run defaults + translation, grouped together. The
// settings and model choices are SettingsView's form (useSettingsForm).
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Cpu, ShieldAlert, Sparkles, RefreshCw, Loader2, BadgeCheck } from 'lucide-vue-next'
import { Card, AppSelect, ToggleSwitch } from '@/components/ui'
import { useModelCatalogStore } from '@/stores/modelCatalog'
import { useClaudeConnectorsStore } from '@/stores/claudeConnectors'
import { useSettingsForm } from './settingsForm'

const { t } = useI18n()
const modelCatalog = useModelCatalogStore()
const connectorStore = useClaudeConnectorsStore()
/** "Claude Docs (read only), Meetings (full)": what strict sessions load by default. */
const enabledConnectors = computed(() =>
  (connectorStore.list?.connectors ?? [])
    .filter((c) => c.access !== 'off')
    .map((c) => `${c.name} (${t(`mcp.connector.access.${c.access}`).toLowerCase()})`)
    .join(', '),
)
const { settings, claudeModelOptions, codexModelOptions, translateModelOptions } = useSettingsForm()

/** Format a cache timestamp for the "last refreshed" hint. */
function fmtRefreshed(iso: string | null | undefined): string {
  if (!iso) return ''
  const d = new Date(iso)
  return isNaN(d.getTime()) ? '' : d.toLocaleString()
}

const TRANSLATE_TARGET_OPTIONS = [
  { value: 'vi', label: 'Tiếng Việt' },
  { value: 'en', label: 'English' },
  { value: 'ja', label: '日本語 (Japanese)' },
  { value: 'zh', label: '中文 (Chinese)' },
  { value: 'ko', label: '한국어 (Korean)' },
]
const TRANSLATE_STYLE_OPTIONS = computed(() => [
  { value: 'natural', label: t('settings.ai.styleNatural') },
  { value: 'literal', label: t('settings.ai.styleLiteral') },
  { value: 'technical', label: t('settings.ai.styleTechnical') },
  { value: 'formal', label: t('settings.ai.styleFormal') },
  { value: 'casual', label: t('settings.ai.styleCasual') },
])
</script>

<template>
  <Card body-class="p-4 space-y-5">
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
        <p class="text-meta text-muted-foreground leading-relaxed">{{ t('settings.ai.runDefaultsNote') }}</p>
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.defaultEngine') }}</label>
          <AppSelect
            size="sm"
            v-model="settings.default_engine"
            :options="[
              { value: 'claude', label: 'claude' },
              { value: 'codex', label: 'codex' },
            ]"
          />
        </div>
        <div class="space-y-1.5">
          <div class="flex items-center justify-between">
            <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.defaultClaudeModel') }}</label>
            <button
              class="inline-flex items-center gap-1 text-2xs text-muted-foreground hover:text-foreground transition-colors cursor-pointer disabled:opacity-50"
              :disabled="modelCatalog.validating"
              :title="t('settings.ai.validateModelsTitle')"
              @click="modelCatalog.validateClaude()"
            >
              <component :is="modelCatalog.validating ? Loader2 : BadgeCheck" class="h-3 w-3" :class="{ 'animate-spin': modelCatalog.validating }" :stroke-width="1.75" />
              {{ modelCatalog.validating ? t('settings.ai.validating') : t('settings.ai.validate') }}
            </button>
          </div>
          <AppSelect size="sm" v-model="settings.claude_model" :options="claudeModelOptions" />
          <p v-if="modelCatalog.validationError" class="text-meta text-warning">{{ t('settings.ai.validateError') }}</p>
          <p v-else-if="modelCatalog.validating" class="text-meta text-muted-foreground">{{ t('settings.ai.validateRunning') }}</p>
          <p v-else-if="modelCatalog.unsupportedModels.length" class="text-meta text-warning">{{ t('settings.ai.validateSomeFailed', { models: modelCatalog.unsupportedModels.join(', '), when: fmtRefreshed(modelCatalog.validationCheckedAt) }) }}</p>
          <p v-else-if="modelCatalog.validationCheckedAt" class="text-meta text-muted-foreground">{{ t('settings.ai.validateAllOk', { when: fmtRefreshed(modelCatalog.validationCheckedAt) }) }}</p>
          <p v-else class="text-meta text-muted-foreground">{{ t('settings.ai.validateHint') }}</p>
        </div>
        <div class="space-y-1.5">
          <div class="flex items-center justify-between">
            <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.defaultCodexModel') }}</label>
            <button
              class="inline-flex items-center gap-1 text-2xs text-muted-foreground hover:text-foreground transition-colors cursor-pointer disabled:opacity-50"
              :disabled="modelCatalog.codexLoading"
              :title="t('settings.ai.reloadCodexModelsTitle')"
              @click="modelCatalog.refreshCodex()"
            >
              <component :is="modelCatalog.codexLoading ? Loader2 : RefreshCw" class="h-3 w-3" :class="{ 'animate-spin': modelCatalog.codexLoading }" :stroke-width="1.75" />
              {{ modelCatalog.codexLoading ? t('settings.ai.loading') : t('settings.ai.reload') }}
            </button>
          </div>
          <AppSelect size="sm" v-model="settings.codex_model" :options="codexModelOptions" />
          <p v-if="modelCatalog.codexError" class="text-meta text-warning">{{ t('settings.ai.modelsRefreshError') }}</p>
          <p v-else-if="modelCatalog.codexRefreshedAt" class="text-meta text-muted-foreground">{{ t('settings.ai.modelsCached', { count: modelCatalog.codexModels.length, when: fmtRefreshed(modelCatalog.codexRefreshedAt) }) }}</p>
          <p v-else class="text-meta text-muted-foreground">{{ t('settings.ai.codexRefreshHint') }}</p>
        </div>
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider flex items-center gap-1.5">
            <ShieldAlert class="h-3 w-3" :stroke-width="1.75" />{{ t('settings.ai.defaultPermissionMode') }}
          </label>
          <AppSelect
            size="sm"
            v-model="settings.default_permission_mode"
            :options="[
              { value: 'default', label: t('settings.ai.permAskUi') },
              { value: 'acceptEdits', label: t('settings.ai.permAcceptEdits') },
              { value: 'plan', label: t('settings.ai.permPlan') },
              { value: 'auto', label: t('settings.ai.permAuto') },
              { value: 'bypassPermissions', label: t('settings.ai.permBypass') },
            ]"
          />
          <p class="text-meta text-muted-foreground leading-relaxed">
            {{ t('settings.ai.permissionHint') }}
          </p>
        </div>
        <div class="flex items-start justify-between gap-3">
          <div class="min-w-0">
            <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.strictMcp') }}</div>
            <p class="text-meta text-muted-foreground leading-relaxed mt-0.5">{{ t('settings.ai.strictMcpHint') }}</p>
            <p v-if="settings.mcp_strict_config === 'true'" class="mt-1.5 text-meta leading-relaxed text-muted-foreground">
              <template v-if="connectorStore.error && !connectorStore.list">{{ t('settings.ai.connectorsUnreadable') }}</template>
              <template v-else-if="!connectorStore.list">{{ t('mcp.connector.reloading') }}</template>
              <template v-else>
                {{ t('settings.ai.connectorsLoaded') }}
                <b class="font-semibold text-foreground">{{ enabledConnectors || t('settings.ai.connectorsNone') }}</b>.
              </template>
              {{ ' ' }}<RouterLink to="/mcp" class="text-primary hover:underline">{{ t('settings.ai.connectorsChoose') }}</RouterLink>
            </p>
            <p class="mt-1.5 text-meta leading-relaxed" :class="settings.mcp_strict_config === 'true' ? 'text-muted-foreground' : 'text-warning'">
              {{ settings.mcp_strict_config === 'true' ? t('settings.ai.strictMcpWhenOff') : t('mcp.connector.strictOffHint') }}
            </p>
          </div>
          <ToggleSwitch
            size="md"
            :checked="settings.mcp_strict_config === 'true'"
            :label="t('settings.ai.strictMcp')"
            @toggle="settings.mcp_strict_config = settings.mcp_strict_config === 'true' ? 'false' : 'true'"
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
          <AppSelect
            size="sm"
            v-model="settings.translate_engine"
            :options="[
              { value: 'claude', label: 'claude' },
              { value: 'codex', label: 'codex' },
            ]"
          />
        </div>
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.translateModel') }}</label>
          <AppSelect size="sm" v-model="settings.translate_model" :options="translateModelOptions" />
          <p class="text-meta text-muted-foreground">{{ t('settings.ai.translateModelHint') }}</p>
        </div>
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.targetLanguage') }}</label>
          <AppSelect size="sm" v-model="settings.translate_target_lang" :options="TRANSLATE_TARGET_OPTIONS" />
          <p class="text-meta text-muted-foreground">{{ t('settings.ai.targetLanguageHint') }}</p>
        </div>
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.ai.translationStyle') }}</label>
          <AppSelect size="sm" v-model="settings.translate_style" :options="TRANSLATE_STYLE_OPTIONS" />
        </div>
      </div>
  </Card>
</template>
