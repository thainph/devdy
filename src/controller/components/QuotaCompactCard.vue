<script setup lang="ts">
/**
 * P17c (pending P11's first tab): the compact quota card — one row per
 * account with its 5-hour and weekly bars, the run's account marked, the
 * account with the most left, and the nearest run-out forecast. Tapping it
 * opens the quota sheet (`open`). Ready to drop onto the first tab; it takes
 * the same accounts as {@link QuotaPanel}.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronRight } from 'lucide-vue-next'
import { mostHeadroom, type QuotaAccountView } from '@/lib/controllerQuota'
import { BAR_FILL, TONE_TEXT } from './quotaFormat'

const props = defineProps<{ accounts: QuotaAccountView[] }>()
defineEmits<{ open: [] }>()

const { t } = useI18n()

const best = computed(() => mostHeadroom(props.accounts))
const rows = computed(() => props.accounts.filter((a) => a.headroom !== null))
const forecast = computed(() => {
  const soonest = rows.value
    .map((a) => ({ a, f: a.forecast }))
    .filter((x) => x.f.kind === 'exhaust')
    .sort((x, y) => (x.f.kind === 'exhaust' && y.f.kind === 'exhaust' ? x.f.at - y.f.at : 0))[0]
  if (!soonest || soonest.f.kind !== 'exhaust') return null
  const time = new Date(soonest.f.at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  return `${soonest.a.label}: ${t('controller.quota.forecast', { time })}`
})
const grid = 'grid grid-cols-[5.25rem_1fr_2.25rem_1fr_2.25rem] items-center gap-1.5'
</script>

<template>
  <button
    type="button"
    class="ui-card grid w-full cursor-pointer gap-1.5 rounded-xl border border-border bg-card px-3 py-2.5 text-left"
    @click="$emit('open')"
  >
    <span class="flex items-center gap-1.5">
      <b class="text-sm font-semibold">{{ t('controller.quota.cardTitle') }}</b>
      <span v-if="best" class="min-w-0 truncate text-xs text-muted-foreground">
        · {{ t('controller.quota.mostLeft') }} {{ best.label }}
      </span>
      <span class="flex-1" />
      <ChevronRight class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="2" />
    </span>
    <span :class="grid" class="text-2xs uppercase tracking-wider text-subtle-foreground">
      <span />
      <span>{{ t('controller.quota.window.five') }}</span>
      <span />
      <span>{{ t('controller.quota.window.week') }}</span>
      <span />
    </span>
    <span v-for="a in rows" :key="a.key" :class="grid" class="text-xs">
      <span class="truncate" :class="a.active ? 'font-semibold text-primary' : ''">{{ a.label }}</span>
      <template v-for="w in [a.five, a.week]" :key="w === a.five ? '5h' : 'week'">
        <span class="block h-[5px] overflow-hidden rounded-full bg-foreground/10">
          <i v-if="w" class="block h-full rounded-full" :class="BAR_FILL[w.tone]" :style="{ width: `${w.fill}%` }" />
        </span>
        <b class="text-right font-semibold tabular-nums" :class="w ? TONE_TEXT[w.tone] : 'text-muted-foreground'">
          {{ w ? `${w.percent}%` : '–' }}
        </b>
      </template>
    </span>
    <span v-if="forecast" class="text-xs text-warning">{{ forecast }}</span>
  </button>
</template>
