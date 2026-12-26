<script setup lang="ts">
// Settings → Usage & Budget on the web: the desktop's card (views/SettingsView,
// `usage`) — the context meter and the run-blocking budget — over the Host's
// settings.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Gauge } from 'lucide-vue-next'
import { Card, Input } from '@/components/ui'
import type { AppSettingsSource } from '../../sources/appSettings'

const props = defineProps<{ source: AppSettingsSource }>()

const { t } = useI18n()
const s = computed(() => props.source.draft.value)

function set(key: string, value: string | number): void {
  const { draft, scheduleSave } = props.source
  draft.value = { ...draft.value, [key]: String(value ?? '') }
  scheduleSave()
}
</script>

<template>
  <Card body-class="p-4 space-y-5" data-settings-card="usage">
    <template #header>
      <Gauge class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('settings.usage.title') }}</span>
    </template>

    <!-- Context window meter -->
    <div class="space-y-3">
      <div>
        <h3 class="text-xs font-semibold">{{ t('settings.usage.contextMeter') }}</h3>
        <p class="text-meta text-muted-foreground leading-relaxed mt-0.5">
          {{ t('settings.usage.contextMeterHint') }}
        </p>
      </div>
      <div class="grid grid-cols-2 gap-3">
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.usage.warnAt') }}</label>
          <Input :model-value="s.context_warn_percent" type="number" min="1" max="100" placeholder="80" data-setting="context_warn_percent" @update:model-value="(v) => set('context_warn_percent', v)" />
        </div>
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.usage.limitOverride') }}</label>
          <Input :model-value="s.context_limit_override" type="number" min="0" :placeholder="t('settings.usage.limitOverridePlaceholder')" @update:model-value="(v) => set('context_limit_override', v)" />
        </div>
      </div>
      <p class="text-meta text-muted-foreground leading-relaxed">
        {{ t('settings.usage.limitOverrideHint') }}
      </p>
    </div>

    <hr class="border-border/60" />

    <!-- Usage budget: run-blocking guardrail -->
    <div class="space-y-3">
      <div>
        <h3 class="text-xs font-semibold">{{ t('settings.usage.budgetTitle') }}</h3>
        <p class="text-meta text-muted-foreground leading-relaxed mt-0.5">
          {{ t('settings.usage.budgetHint') }}
        </p>
      </div>
      <div class="grid grid-cols-2 gap-3">
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.usage.block5h') }}</label>
          <Input :model-value="s.budget_5h_percent" type="number" min="1" max="100" :placeholder="t('settings.usage.emptyOff')" data-setting="budget_5h_percent" @update:model-value="(v) => set('budget_5h_percent', v)" />
        </div>
        <div class="space-y-1.5">
          <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('settings.usage.blockWeekly') }}</label>
          <Input :model-value="s.budget_week_percent" type="number" min="1" max="100" :placeholder="t('settings.usage.emptyOff')" @update:model-value="(v) => set('budget_week_percent', v)" />
        </div>
      </div>
    </div>
  </Card>
</template>
