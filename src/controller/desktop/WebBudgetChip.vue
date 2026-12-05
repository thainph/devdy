<script setup lang="ts">
/**
 * The quota chip for the desktop-browser layout's session composer (#usage
 * slot). Presents BudgetBadgeView fed from the session's quota context, with
 * click-to-open-sheet behaviour matching the phone's QuotaStrip.
 *
 * No Tauri imports — safe for the controller bundle.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import BudgetBadgeView, { type ProviderView } from '@/components/BudgetBadgeView.vue'
import type { QuotaAccountView } from '@/lib/controllerQuota'
import { useControllerSession } from '../session'

const { t } = useI18n()
const session = useControllerSession()

function toProviderView(
  a: QuotaAccountView,
  isDefault: boolean,
  refreshing: boolean,
  onRefresh: () => void,
): ProviderView {
  // Show the 5-hour window preferentially (the constrained window for Max plans),
  // falling back to the weekly window.
  const w = a.five ?? a.week
  const hasData = w !== null
  return {
    key: a.key,
    kind: a.engine,
    label: a.label,
    isDefault,
    source: hasData ? 'plan' : 'disabled',
    hasPlan: hasData,
    enabled: hasData,
    period: a.five ? '5h' : 'week',
    percent: w?.percent ?? 0,
    isWarning: w?.tone === 'warning',
    isOver: w?.tone === 'over',
    reset: w?.resetAt != null ? new Date(w.resetAt).toISOString() : null,
    capturedAt: a.capturedAt != null ? new Date(a.capturedAt).toISOString() : null,
    isStale: a.stale,
    rolledOver: w?.rolledOver ?? false,
    hasStatus: hasData,
    refreshing,
    refreshError: null,
    refreshUnavailable: false,
    onRefresh,
  }
}

const defaultAccountId = computed<string | null>(() => {
  const def = session.runStore.state.claudeAccountChoices.find((c) => c.is_default)
  return def?.id ?? null
})

const providers = computed<ProviderView[]>(() => {
  const accounts = session.quotaCtx.accounts.value
  const refreshing = session.quotaCtx.refreshing.value
  const onRefresh = session.quotaCtx.refresh
  const defId = defaultAccountId.value
  return accounts.map((a) =>
    toProviderView(
      a,
      a.engine === 'claude' && defId !== null && a.key === `claude:${defId}`,
      refreshing,
      onRefresh,
    ),
  )
})

const ariaLabel = computed(() => {
  const list = providers.value
    .filter((p) => p.hasStatus)
    .map((p) => `${p.label} ${p.percent}%`)
    .join(', ')
  return t('controller.quota.strip', { list })
})

function openSheet(): void {
  session.quotaCtx.sheetOpen.value = true
}
</script>

<template>
  <div
    v-if="session.quotaCtx.hasData.value"
    role="button"
    tabindex="0"
    :aria-label="ariaLabel"
    class="-my-2.5 cursor-pointer py-2.5"
    @click="openSheet"
    @keydown.enter.prevent="openSheet"
    @keydown.space.prevent="openSheet"
  >
    <BudgetBadgeView :providers="providers" />
  </div>
</template>
