<script setup lang="ts">
// Why the auto-balancer prefers one account: each account's score and the two
// plan windows behind it (Claude and Codex Settings).
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { formatCountdown } from '@/controller/components/quotaFormat'
import type { AccountLoad, BalanceRecommendation, WindowSurplus } from '@/stores/claudeAccounts'

const props = defineProps<{ balance: BalanceRecommendation }>()
const { t, n } = useI18n()

const now = ref(Date.now())
let timer: ReturnType<typeof setInterval> | undefined
onMounted(() => { timer = setInterval(() => { now.value = Date.now() }, 30_000) })
onUnmounted(() => clearInterval(timer))

const decimal = (v: number) => n(v, { minimumFractionDigits: 2, maximumFractionDigits: 2 })

function windowText(name: string, w: WindowSurplus | null): string | null {
  if (!w) return null
  if (w.exhausted) return t('settings.claude.balance.full', { name })
  const args = { name, surplus: decimal(w.surplus), percent: Math.round(w.percent) }
  const time = w.reset ? formatCountdown(t, Date.parse(w.reset), now.value) : null
  return time
    ? t('settings.claude.balance.windowReset', { ...args, time })
    : t('settings.claude.balance.window', args)
}

function detail(a: AccountLoad): string {
  const parts = [
    windowText(t('settings.claude.balance.fiveHour'), a.five_hour),
    windowText(t('settings.claude.balance.week'), a.week),
  ].filter(Boolean)
  return parts.length ? parts.join(' · ') : t('settings.claude.balance.noData')
}

const rows = computed(() =>
  [...props.balance.accounts]
    .sort((a, b) => Number(b.eligible) - Number(a.eligible) || b.score - a.score)
    .map((a) => ({ id: a.id, label: a.label, eligible: a.eligible, score: decimal(a.score), detail: detail(a) })),
)
</script>

<template>
  <div class="space-y-2">
    <p class="text-meta text-muted-foreground leading-relaxed">{{ t('settings.claude.balance.scoreHint') }}</p>
    <ul class="space-y-1.5">
      <li v-for="r in rows" :key="r.id" :data-account="r.id">
        <div class="flex items-baseline justify-between gap-3 text-meta">
          <span class="min-w-0 truncate font-medium">{{ r.label }}</span>
          <span class="shrink-0 tabular-nums" :class="r.eligible ? '' : 'text-muted-foreground'">
            {{ r.eligible ? t('settings.claude.balance.score', { score: r.score }) : t('settings.claude.balance.unavailable') }}
          </span>
        </div>
        <p class="text-meta text-muted-foreground tabular-nums">{{ r.detail }}</p>
      </li>
    </ul>
  </div>
</template>
