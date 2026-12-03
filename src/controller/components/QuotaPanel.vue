<script setup lang="ts">
/**
 * P17b: the quota sheet's content — one card per account (Claude accounts and
 * Codex), sorted by headroom, each with its 5-hour and weekly windows (labelled
 * bars, reset countdown), when the numbers were captured or that they are old,
 * and the account the run in view uses marked. On top: the account with the
 * most left and a Refresh button (`list_plan_usage`, busy while the Host
 * probes). Hosted by {@link QuotaSheet} for now; it only needs its props, so
 * it can move into a shared sheet as is.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { CheckCircle2, Loader2, RefreshCw } from 'lucide-vue-next'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import { mostHeadroom, sortByHeadroom, type QuotaAccountView, type QuotaWindowView } from '@/lib/controllerQuota'
import { BAR_FILL, TONE_TEXT, formatAge, formatCountdown } from './quotaFormat'

const props = defineProps<{
  accounts: QuotaAccountView[]
  now: number
  refreshing: boolean
}>()
defineEmits<{ refresh: [] }>()

const { t } = useI18n()

const sorted = computed(() => sortByHeadroom(props.accounts))
const best = computed(() => mostHeadroom(props.accounts))

function kind(a: QuotaAccountView): string {
  const engine = a.engine === 'codex' ? 'Codex' : 'Claude'
  return a.plan ? `${engine} · ${a.plan.charAt(0).toUpperCase()}${a.plan.slice(1)}` : engine
}

function resetText(w: QuotaWindowView): string {
  if (w.rolledOver) return t('controller.quota.rolledOver')
  const left = formatCountdown(t, w.resetAt, props.now)
  if (left) return t('controller.quota.resetIn', { time: left })
  return w.resetAt !== null ? t('controller.quota.resetDue') : ''
}

function forecastText(a: QuotaAccountView): string | null {
  if (a.forecast.kind !== 'exhaust') return null
  const at = new Date(a.forecast.at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  return t('controller.quota.forecast', { time: at })
}

function windows(a: QuotaAccountView): { key: string; label: string; w: QuotaWindowView }[] {
  return [
    { key: '5h', label: t('controller.quota.window.five'), w: a.five },
    { key: 'week', label: t('controller.quota.window.week'), w: a.week },
  ].filter((x): x is { key: string; label: string; w: QuotaWindowView } => !!x.w)
}
</script>

<template>
  <div class="flex min-h-0 flex-col">
    <div class="flex items-center gap-2 px-4 pb-2.5 text-xs text-muted-foreground">
      <template v-if="best">
        <CheckCircle2 class="h-3.5 w-3.5 shrink-0 text-success" :stroke-width="2" />
        <span class="min-w-0 flex-1 truncate">
          {{ t('controller.quota.mostLeft') }} <b class="font-semibold text-foreground">{{ best.label }}</b>
        </span>
      </template>
      <span v-else class="flex-1" />
      <Button
        variant="outline"
        size="sm"
        class="h-9 shrink-0"
        :disabled="refreshing"
        :aria-busy="refreshing"
        @click="$emit('refresh')"
      >
        <Loader2 v-if="refreshing" class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
        <RefreshCw v-else class="h-3.5 w-3.5" :stroke-width="2" />
        {{ refreshing ? t('controller.quota.refreshing') : t('controller.quota.refresh') }}
      </Button>
    </div>

    <div class="grid min-h-0 gap-2 overflow-auto px-3 pb-1">
      <section
        v-for="a in sorted"
        :key="a.key"
        class="ui-card grid gap-2 rounded-xl border bg-card px-3 py-2.5"
        :class="a.active ? 'border-primary/60 ring-1 ring-primary/30' : 'border-border'"
      >
        <div class="flex min-w-0 items-center gap-1.5">
          <b class="min-w-0 truncate text-sm font-semibold">{{ a.label }}</b>
          <Badge v-if="a.active" tone="primary">{{ t('controller.quota.thisRun') }}</Badge>
          <span class="flex-1" />
          <Badge v-if="a.stale" tone="warning">{{ t('controller.quota.stale') }}</Badge>
        </div>
        <p class="-mt-1.5 truncate text-meta text-muted-foreground">
          {{ kind(a) }}
          <template v-if="a.capturedAt !== null">
            ·
            <span :class="a.stale ? 'text-warning' : ''">
              {{ t('controller.quota.updated', { age: formatAge(t, a.capturedAt, now) }) }}
            </span>
          </template>
        </p>

        <template v-for="row in windows(a)" :key="row.key">
          <div class="grid grid-cols-[3.25rem_1fr_2.75rem] items-center gap-2 text-xs">
            <span class="text-muted-foreground">{{ row.label }}</span>
            <span
              class="block h-1.5 overflow-hidden rounded-full bg-foreground/10"
              role="meter"
              :aria-label="`${a.label} ${row.label}`"
              :aria-valuenow="row.w.percent"
              aria-valuemin="0"
              aria-valuemax="100"
            >
              <i
                class="block h-full rounded-full transition-[width] duration-300"
                :class="BAR_FILL[row.w.tone]"
                :style="{ width: `${row.w.fill}%` }"
              />
            </span>
            <b class="text-right font-semibold tabular-nums" :class="TONE_TEXT[row.w.tone]">{{ row.w.percent }}%</b>
          </div>
          <p v-if="resetText(row.w)" class="-mt-1.5 pl-[3.75rem] text-meta text-subtle-foreground">
            {{ resetText(row.w) }}
          </p>
        </template>

        <p v-if="!a.five && !a.week" class="text-xs text-muted-foreground">{{ t('controller.quota.noData') }}</p>
        <p v-else-if="forecastText(a)" class="text-meta text-warning">{{ forecastText(a) }}</p>
      </section>
    </div>
  </div>
</template>
