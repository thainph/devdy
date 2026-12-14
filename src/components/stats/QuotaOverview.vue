<script setup lang="ts">
// Usage Stats "Quota" section, the desktop twin of the web's quota sheet
// (controller QuotaPanel): one card per account (each Claude account and
// Codex), sorted by headroom, each with its 5-hour and weekly windows
// (labelled bars, reset countdown), when the numbers were captured or that
// they are old, the 5-hour run-out forecast, and the default account marked.
// Refresh re-probes every account (`refresh_plan_usage_overview`).
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { visibleInterval } from '@/lib/visibleInterval'
import { CheckCircle2, Loader2, RefreshCw } from 'lucide-vue-next'
import { Badge, Button, Card } from '@/components/ui'
import { invoke } from '@/lib/tauri'
import {
  mostHeadroom, noteQuotaSamples, quotaAccounts, sortByHeadroom,
  type QuotaAccountIn, type QuotaAccountView, type QuotaBudgetIn, type QuotaWindowView, type QuotaWindowsIn,
} from '@/lib/controllerQuota'
import type { QuotaSample } from '@/lib/runtimeDashboard'
import { BAR_FILL, TONE_TEXT, formatAge, formatCountdown } from '@/controller/components/quotaFormat'

interface PlanUsageOverview {
  claude_accounts: QuotaAccountIn[]
  claude: QuotaBudgetIn | null
  claude_windows: QuotaWindowsIn | null
  codex_accounts?: QuotaAccountIn[]
  codex: QuotaBudgetIn | null
  codex_windows: QuotaWindowsIn | null
}

// Kept across remounts: the 5-hour forecast sharpens as readings accumulate.
let samples: Record<string, QuotaSample[]> = {}

const { t } = useI18n()

const overview = ref<PlanUsageOverview | null>(null)
const refreshing = ref(false)
const error = ref<string | null>(null)
const now = ref(Date.now())

const accounts = computed<QuotaAccountView[]>(() => {
  const o = overview.value
  if (!o) return []
  return quotaAccounts(
    {
      claudeAccounts: o.claude_accounts,
      claude: o.claude,
      claudeWindows: o.claude_windows,
      codexAccounts: o.codex_accounts,
      codex: o.codex,
      codexWindows: o.codex_windows,
    },
    now.value,
    samples,
  )
})
const sorted = computed(() => sortByHeadroom(accounts.value))
const best = computed(() => mostHeadroom(accounts.value))
/** Mark "default" when multiple Claude or Codex accounts exist. */
const markDefault = computed(() =>
  (overview.value?.claude_accounts.length ?? 0) > 1 ||
  (overview.value?.codex_accounts?.length ?? 0) > 1,
)

function take(o: PlanUsageOverview) {
  overview.value = o
  now.value = Date.now()
  samples = noteQuotaSamples(samples, accounts.value, now.value)
}

async function load() {
  try {
    take(await invoke<PlanUsageOverview>('get_plan_usage_overview'))
    error.value = null
  } catch (e) {
    error.value = String(e)
  }
}

async function refresh() {
  if (refreshing.value) return
  refreshing.value = true
  try {
    take(await invoke<PlanUsageOverview>('refresh_plan_usage_overview'))
    error.value = null
  } catch (e) {
    error.value = String(e)
  } finally {
    refreshing.value = false
  }
}

function kind(a: QuotaAccountView): string {
  const engine = a.engine === 'codex' ? 'Codex' : 'Claude'
  return a.plan ? `${engine} · ${a.plan.charAt(0).toUpperCase()}${a.plan.slice(1)}` : engine
}

function resetText(w: QuotaWindowView): string {
  if (w.rolledOver) return t('controller.quota.rolledOver')
  const left = formatCountdown(t, w.resetAt, now.value)
  if (left) return t('controller.quota.resetIn', { time: left })
  return w.resetAt !== null ? t('controller.quota.resetDue') : ''
}

function resetTitle(w: QuotaWindowView): string | undefined {
  return w.resetAt !== null ? new Date(w.resetAt).toLocaleString() : undefined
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

let stopTick: (() => void) | null = null
let unlisten: UnlistenFn | null = null
let disposed = false
onMounted(async () => {
  void load()
  stopTick = visibleInterval(() => { now.value = Date.now() }, 30_000)
  try {
    const off = await listen('plan_usage_updated', () => void load())
    if (disposed) off()
    else unlisten = off
  } catch {
    /* outside the Tauri shell */
  }
})
onBeforeUnmount(() => {
  disposed = true
  stopTick?.()
  unlisten?.()
})
</script>

<template>
  <Card class="border-border/60" body-class="flex flex-col gap-2.5 px-3 pt-2.5 pb-3">
    <div class="flex min-w-0 items-center gap-2">
      <h2 class="text-meta font-semibold text-muted-foreground">{{ t('stats.quota.title') }}</h2>
      <span v-if="best" class="flex min-w-0 items-center gap-1 text-meta text-muted-foreground">
        <CheckCircle2 class="h-3 w-3 shrink-0 text-success" :stroke-width="2" />
        <span class="truncate">
          {{ t('controller.quota.mostLeft') }} <b class="font-semibold text-foreground">{{ best.label }}</b>
        </span>
      </span>
      <Button
        variant="ghost"
        size="xs"
        class="ml-auto shrink-0"
        :disabled="refreshing"
        :aria-busy="refreshing"
        :title="t('stats.quota.refreshTitle')"
        @click="refresh"
      >
        <Loader2 v-if="refreshing" class="h-3 w-3 animate-spin" />
        <RefreshCw v-else class="h-3 w-3" :stroke-width="2" />
        {{ refreshing ? t('controller.quota.refreshing') : t('controller.quota.refresh') }}
      </Button>
    </div>

    <p v-if="error" class="text-xs text-destructive">{{ error }}</p>

    <div class="grid grid-cols-1 gap-2 @[36rem]/screen:grid-cols-2 @[64rem]/screen:grid-cols-3">
      <section
        v-for="a in sorted"
        :key="a.key"
        class="grid content-start gap-2 rounded-lg border bg-background/40 px-3 py-2.5"
        :class="a.active && markDefault ? 'border-primary/60 ring-1 ring-primary/30' : 'border-border/60'"
      >
        <div class="flex min-w-0 items-center gap-1.5">
          <b class="min-w-0 truncate text-sm font-semibold">{{ a.label }}</b>
          <Badge v-if="a.active && markDefault" tone="primary">{{ t('stats.quota.default') }}</Badge>
          <span class="flex-1" />
          <Badge v-if="a.stale" tone="warning">{{ t('controller.quota.stale') }}</Badge>
        </div>
        <p class="-mt-1.5 truncate text-meta text-muted-foreground">
          {{ kind(a) }}
          <template v-if="a.capturedAt !== null">
            ·
            <span :class="a.stale ? 'text-warning' : ''" :title="new Date(a.capturedAt).toLocaleString()">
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
          <p v-if="resetText(row.w)" class="-mt-1.5 pl-[3.75rem] text-meta text-subtle-foreground" :title="resetTitle(row.w)">
            {{ resetText(row.w) }}
          </p>
        </template>

        <p v-if="!a.five && !a.week" class="text-xs text-muted-foreground">{{ t('controller.quota.noData') }}</p>
        <p v-else-if="forecastText(a)" class="text-meta text-warning">{{ forecastText(a) }}</p>
      </section>
    </div>
  </Card>
</template>
