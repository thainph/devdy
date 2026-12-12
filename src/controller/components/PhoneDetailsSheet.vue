<script setup lang="ts">
/**
 * Bottom sheet opened when the user taps row 3 of PhoneSessionHeader.
 * Shows context, quota (5h + 7d), workers and connection details.
 */
import { computed, inject } from 'vue'
import { useI18n } from 'vue-i18n'
import { Network, Wifi, WifiOff } from 'lucide-vue-next'
import { contextPercent, phoneContextTone } from '@/lib/controllerSessionStatus'
import { resolveContextLimit, formatTokensShort } from '@/lib/contextLimits'
import { QUOTA_KEY } from '../quotaContext'
import { CONNECTION_KEY } from '../connectionContext'

const props = defineProps<{
  title: string
  contextTokens: number
  contextModel: string | null
  workersCount?: string | null
}>()

const emit = defineEmits<{
  close: []
  openWorkers: []
}>()

const { t } = useI18n()

const quota = inject(QUOTA_KEY, null)
const conn = inject(CONNECTION_KEY, null)

// ── Context ───────────────────────────────────────────────────────────────────

const contextLimit = computed(() => resolveContextLimit(props.contextModel, null))
const contextPct = computed(() => contextPercent(props.contextTokens, contextLimit.value))
const contextTone = computed(() => phoneContextTone(contextPct.value))

function toneColor(tone: 'ok' | 'warn' | 'hot'): string {
  if (tone === 'hot') return 'var(--color-destructive)'
  if (tone === 'warn') return 'var(--color-warning)'
  return 'var(--color-primary)'
}

// ── Quota ─────────────────────────────────────────────────────────────────────

const accounts = computed(() => quota?.accounts.value ?? [])
// Prefer the account that is active for this run; fall back to first with 5h data, then any account.
const mainAccount = computed(
  () => accounts.value.find((a) => a.active) ?? accounts.value.find((a) => a.five) ?? accounts.value[0] ?? null,
)

const q5pct = computed(() => mainAccount.value?.five?.percent ?? null)
const q5tone = computed(() => (q5pct.value !== null ? phoneContextTone(q5pct.value) : 'ok'))

// 7-day window — QuotaAccountView.week (rolling week), not .seven.
const q7pct = computed((): number | null => mainAccount.value?.week?.percent ?? null)
const q7tone = computed(() => (q7pct.value !== null ? phoneContextTone(q7pct.value) : 'ok'))

// ── Connection ────────────────────────────────────────────────────────────────

const connStatus = computed(() => conn?.status.value ?? 'disconnected')
// A connected status alone is not enough — the Host must also be live (handshake complete).
const isConnected = computed(() => connStatus.value === 'connected' && (conn?.live.value ?? false))
const statusLabel = computed(() => {
  switch (connStatus.value) {
    case 'joining': return t('controller.session.joining')
    case 'handshaking': return t('controller.session.securing')
    case 'connected': return t('controller.session.connected')
    case 'reconnecting': return t('controller.session.reconnecting')
    case 'error': return t('controller.session.error')
    case 'disconnected': return t('controller.session.disconnected')
    default: return t('controller.session.idle')
  }
})
</script>

<template>
  <!-- Backdrop -->
  <div
    class="fixed inset-0 z-40 bg-black/40"
    aria-hidden="true"
    @click="emit('close')"
  />

  <!-- Sheet -->
  <div
    role="dialog"
    :aria-label="t('controller.session.headerDetails')"
    class="fixed inset-x-0 bottom-0 z-50 flex flex-col rounded-t-2xl bg-card border border-border shadow-xl max-h-[70dvh] overflow-y-auto"
  >
    <!-- Grab handle -->
    <div class="flex justify-center pt-3 pb-1 shrink-0" @click="emit('close')">
      <span class="h-1 w-10 rounded-full bg-border" />
    </div>

    <div class="px-4 pb-6 space-y-5 pt-2">
      <!-- Context window -->
      <div class="space-y-1.5">
        <div class="flex items-baseline justify-between text-xs">
          <span class="font-semibold text-foreground">{{ t('controllerSession.strip.context', { used: formatTokensShort(contextTokens), limit: formatTokensShort(contextLimit), pct: contextPct }) }}</span>
          <span
            class="tabular-nums font-semibold text-sm"
            :class="contextTone === 'hot' ? 'text-destructive' : contextTone === 'warn' ? 'text-warning' : 'text-foreground'"
          >{{ contextPct }}%</span>
        </div>
        <div class="h-1.5 w-full rounded-full bg-muted overflow-hidden">
          <div
            class="h-full rounded-full transition-all"
            :style="{ width: `${contextPct}%`, background: toneColor(contextTone) }"
          />
        </div>
        <p v-if="contextModel" class="text-[11px] text-muted-foreground">{{ contextModel }}</p>
      </div>

      <!-- Quota 5h -->
      <div v-if="q5pct !== null" class="space-y-1.5">
        <div class="flex items-baseline justify-between text-xs">
          <span class="font-semibold text-foreground">{{ t('controller.session.quotaFiveHour') }}</span>
          <span
            class="tabular-nums font-semibold text-sm"
            :class="q5tone === 'hot' ? 'text-destructive' : q5tone === 'warn' ? 'text-warning' : 'text-foreground'"
          >{{ q5pct }}%</span>
        </div>
        <div class="h-1.5 w-full rounded-full bg-muted overflow-hidden">
          <div
            class="h-full rounded-full transition-all"
            :style="{ width: `${q5pct}%`, background: toneColor(q5tone) }"
          />
        </div>
      </div>

      <!-- Quota 7d -->
      <div v-if="q7pct !== null" class="space-y-1.5">
        <div class="flex items-baseline justify-between text-xs">
          <span class="font-semibold text-foreground">{{ t('controller.session.quotaWeek') }}</span>
          <span
            class="tabular-nums font-semibold text-sm"
            :class="q7tone === 'hot' ? 'text-destructive' : q7tone === 'warn' ? 'text-warning' : 'text-foreground'"
          >{{ q7pct }}%</span>
        </div>
        <div class="h-1.5 w-full rounded-full bg-muted overflow-hidden">
          <div
            class="h-full rounded-full transition-all"
            :style="{ width: `${q7pct}%`, background: toneColor(q7tone) }"
          />
        </div>
      </div>

      <!-- Open full quota details -->
      <button
        v-if="q5pct !== null || q7pct !== null"
        type="button"
        class="text-xs text-primary hover:underline cursor-pointer self-start"
        @click="quota && (quota.sheetOpen.value = true); emit('close')"
      >
        {{ t('controller.session.quotaOpenFull') }}
      </button>

      <!-- Workers row -->
      <button
        v-if="workersCount"
        type="button"
        class="w-full flex items-center gap-2 rounded-xl border border-border bg-muted/30 px-3 py-2.5 text-sm text-foreground hover:bg-muted cursor-pointer transition-colors"
        @click="emit('openWorkers')"
      >
        <Network class="h-4 w-4 text-muted-foreground shrink-0" :stroke-width="1.75" />
        <span class="flex-1 text-left">{{ t('controller.conductor.workers') }}</span>
        <span class="tabular-nums font-semibold text-muted-foreground">{{ workersCount }}</span>
      </button>

      <!-- Connection -->
      <div class="space-y-2">
        <div class="flex items-center gap-2">
          <component
            :is="isConnected ? Wifi : WifiOff"
            class="h-4 w-4 shrink-0"
            :class="isConnected ? 'text-success' : 'text-destructive'"
            :stroke-width="1.75"
          />
          <span class="flex-1 text-sm text-foreground font-medium">{{ statusLabel }}</span>
        </div>
        <p
          v-if="conn?.hostFingerprint.value"
          class="text-[11px] text-muted-foreground font-mono break-all"
        >
          {{ t('controller.session.verifiedFingerprint', { fp: conn.hostFingerprint.value }) }}
        </p>
        <button
          type="button"
          class="text-xs text-destructive hover:underline cursor-pointer"
          @click="conn?.disconnect(); emit('close')"
        >
          {{ t('controller.session.disconnect') }}
        </button>
      </div>
    </div>
  </div>
</template>
