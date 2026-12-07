<script lang="ts">
/** Pre-computed display data for one provider row; fed by BudgetBadge (desktop
 *  stores/Tauri) or WebBudgetChip (web quota context). */
export interface ProviderView {
  key: string
  kind: 'claude' | 'codex'
  label: string
  isDefault?: boolean
  source: 'plan' | 'disabled'
  hasPlan: boolean
  enabled: boolean
  period: string
  percent: number
  isWarning: boolean
  isOver: boolean
  reset: string | null
  capturedAt: string | null
  isStale: boolean
  rolledOver: boolean
  hasStatus: boolean
  refreshing: boolean
  refreshError: string | null
  refreshUnavailable: boolean
  onRefresh: () => void
}
</script>

<script setup lang="ts">
import { onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { AlertTriangle, RefreshCw, Star } from 'lucide-vue-next'
import { visibleInterval } from '@/lib/visibleInterval'

defineProps<{ providers: ProviderView[] }>()

const { t } = useI18n()
const now = ref(Date.now())
const stopClock = visibleInterval(() => { now.value = Date.now() }, 30_000)
onUnmounted(() => stopClock())

const PERIOD_LABEL: Record<string, () => string> = {
  week: () => t('misc.budget.thisWeek'),
  '5h': () => t('misc.budget.last5h'),
}

const TONE_ROW: Record<string, string> = {
  over: 'border-destructive/40 bg-destructive/10 text-destructive',
  warning: 'border-warning/40 bg-warning/10 text-warning',
  stale: 'border-border/60 bg-muted/30 text-muted-foreground',
  ok: 'border-border/60 bg-muted/30 text-foreground',
  neutral: 'border-border/60 bg-muted/30 text-muted-foreground',
}

const TONE_DOT: Record<string, string> = {
  over: 'bg-destructive',
  warning: 'bg-warning',
  stale: 'bg-muted-foreground/40',
  ok: 'bg-success',
  neutral: 'bg-muted-foreground/30',
}

function tone(v: ProviderView): 'over' | 'warning' | 'stale' | 'ok' | 'neutral' {
  if (!v.hasStatus) return 'neutral'
  if (v.isOver) return 'over'
  if (v.isWarning) return 'warning'
  if (v.refreshError && !v.refreshUnavailable && v.isStale) return 'stale'
  if (v.enabled) return 'ok'
  return 'neutral'
}

function hasMeter(v: ProviderView): boolean {
  return v.hasStatus && v.enabled
}

function resetText(v: ProviderView): string {
  if (!v.reset) return v.period === '5h' && !v.hasPlan ? t('misc.budget.rolling5h') : ''
  const ms = new Date(v.reset).getTime() - now.value
  if (ms <= 0) return t('misc.budget.resetsSoon')
  const totalMinutes = Math.max(1, Math.ceil(ms / 60_000))
  const days = Math.floor(totalMinutes / 1440)
  const hours = Math.floor((totalMinutes % 1440) / 60)
  const minutes = totalMinutes % 60
  if (days > 0) return hours > 0 ? t('misc.budget.resetsInDaysHours', { days, hours }) : t('misc.budget.resetsInDays', { days })
  if (hours > 0) return minutes > 0 ? t('misc.budget.resetsInHoursMins', { hours, minutes }) : t('misc.budget.resetsInHours', { hours })
  return t('misc.budget.resetsInMins', { minutes })
}

function elapsedText(iso: string | null): string {
  if (!iso) return ''
  const ms = Math.max(0, now.value - new Date(iso).getTime())
  const totalMinutes = Math.max(1, Math.floor(ms / 60_000))
  if (totalMinutes < 60) return t('misc.budget.agoMins', { minutes: totalMinutes })
  const hours = Math.floor(totalMinutes / 60)
  const minutes = totalMinutes % 60
  if (hours < 24) return minutes > 0 ? t('misc.budget.agoHoursMins', { hours, minutes }) : t('misc.budget.agoHours', { hours })
  const days = Math.floor(hours / 24)
  return t('misc.budget.agoDays', { days })
}

function resetShort(v: ProviderView): string {
  if (!v.reset) return ''
  const ms = new Date(v.reset).getTime() - now.value
  if (ms <= 0) return t('misc.budget.soon')
  const totalMinutes = Math.max(1, Math.ceil(ms / 60_000))
  const days = Math.floor(totalMinutes / 1440)
  const hours = Math.floor((totalMinutes % 1440) / 60)
  const minutes = totalMinutes % 60
  if (days > 0) return hours > 0 ? `${days}d${hours}h` : `${days}d`
  if (hours > 0) return minutes > 0 ? `${hours}h${minutes}m` : `${hours}h`
  return `${minutes}m`
}

function compactStatus(v: ProviderView): string {
  if (v.refreshing) return t('misc.budget.checking')
  if (v.refreshError && !v.refreshUnavailable) return t('misc.budget.refreshFailed')
  return t('misc.budget.noPlanUsage')
}

function heading(v: ProviderView): string {
  if (!v.hasStatus) return v.refreshing ? t('misc.budget.refreshingUsage') : t('misc.budget.usageStatus')
  if (v.hasPlan) {
    if (v.isOver) return t('misc.budget.planLimitReached')
    if (v.rolledOver) return t('misc.budget.planWindowReset')
    const base = t('misc.budget.percentOfPlan', { percent: v.percent })
    return v.isStale && !v.refreshing ? t('misc.budget.cached', { base }) : base
  }
  return t('misc.budget.noPlanUsageYet')
}

function detail(v: ProviderView): string {
  const updatesHint = v.kind === 'codex' ? t('misc.budget.updatesCodex') : t('misc.budget.updatesClaude')
  const fetchingHint = v.kind === 'codex' ? t('misc.budget.fetchingCodex') : t('misc.budget.fetchingClaude')
  const noData = v.refreshError && !v.refreshUnavailable
    ? t('misc.budget.refreshFailedReason', { error: v.refreshError })
    : t('misc.budget.noPlanCaptured')
  if (!v.hasStatus) return v.refreshing ? fetchingHint : noData
  if (v.hasPlan) {
    const parts = [PERIOD_LABEL[v.period]?.() ?? v.period]
    const rt = resetText(v)
    if (rt) parts.push(rt)
    if (v.refreshing) {
      parts.push(t('misc.budget.refreshing'))
    } else if (v.rolledOver) {
      parts.push(t('misc.budget.runOnceToRefresh'))
    } else {
      const captured = elapsedText(v.capturedAt)
      if (captured) parts.push(v.isStale ? t('misc.budget.lastCaptured', { ago: captured }) : t('misc.budget.asOf', { ago: captured }))
      if (v.isStale) parts.push(updatesHint)
    }
    if (v.refreshError && !v.refreshUnavailable) parts.push(t('misc.budget.refreshFailedReason', { error: v.refreshError }))
    return parts.join(' · ')
  }
  return v.refreshing ? fetchingHint : noData
}

function baseTitle(v: ProviderView): string {
  if (v.hasPlan) return t('misc.budget.planUsageTitle', { label: v.label, period: PERIOD_LABEL[v.period]?.() ?? v.period })
  return t('misc.budget.usageStatusTitle', { label: v.label })
}

function titleFor(v: ProviderView): string {
  const title = baseTitle(v)
  return v.isDefault ? `${title} (${t('misc.budget.defaultAccount')})` : title
}

function tooltip(v: ProviderView): string {
  return `${titleFor(v)} — ${heading(v)} · ${detail(v)}`
}
</script>

<template>
  <!-- Inline chips, sized to ride on the composer's usage row next to the
       session context meter (see RunView). Horizontal, not stacked. -->
  <div class="flex flex-wrap items-center gap-1.5 min-w-0">
    <div
      v-for="v in providers"
      :key="v.key"
      class="group relative flex h-[19px] shrink-0 items-center gap-1.5 rounded-full border pl-1.5 pr-2 text-2xs leading-tight transition-colors"
      :class="TONE_ROW[tone(v)]"
      :title="tooltip(v)"
    >
      <!-- status indicator: alert icon when warning/over, quiet dot otherwise -->
      <AlertTriangle
        v-if="tone(v) === 'over' || tone(v) === 'warning'"
        class="h-2.5 w-2.5 shrink-0"
        :stroke-width="2.5"
      />
      <span v-else class="h-1.5 w-1.5 shrink-0 rounded-full" :class="TONE_DOT[tone(v)]" />

      <!-- provider label (account name for Claude rows); full name in tooltip -->
      <span class="max-w-[48px] shrink-0 truncate font-medium opacity-80">{{ v.label }}</span>
      <!-- the default account: marked with a star instead of sorting first -->
      <Star
        v-if="v.isDefault"
        class="-ml-1 h-2.5 w-2.5 shrink-0 fill-current opacity-70"
        :stroke-width="2"
        :aria-label="t('misc.budget.defaultAccount')"
      />

      <!-- meter: just the percent -->
      <span v-if="hasMeter(v)" class="shrink-0 font-mono font-semibold tabular-nums">{{ v.percent }}%</span>
      <!-- otherwise a muted status in place of the meter -->
      <span v-else class="max-w-[72px] shrink-0 truncate font-mono opacity-60">{{ compactStatus(v) }}</span>

      <!-- right slot: compact reset time; swaps to the refresh button on hover -->
      <div class="relative h-3 w-8 shrink-0">
        <span
          class="absolute inset-0 flex items-center justify-end font-mono tabular-nums opacity-60 transition-opacity"
          :class="v.refreshing ? 'opacity-0' : 'group-hover:opacity-0 group-focus-within:opacity-0'"
        >{{ hasMeter(v) ? resetShort(v) : '' }}</span>
        <button
          type="button"
          class="absolute inset-0 flex items-center justify-end rounded transition-opacity focus-visible:opacity-100 focus-visible:outline-none"
          :class="v.refreshing ? 'opacity-100' : 'cursor-pointer opacity-0 group-hover:opacity-100 group-focus-within:opacity-100'"
          :disabled="v.refreshing"
          :aria-label="t('misc.budget.refreshUsage', { label: v.label })"
          :title="t('misc.budget.refreshUsageTitle', { label: v.label })"
          @click.stop="v.onRefresh()"
        >
          <RefreshCw class="h-3 w-3" :class="{ 'animate-spin': v.refreshing }" :stroke-width="2" />
        </button>
      </div>
    </div>
  </div>
</template>
