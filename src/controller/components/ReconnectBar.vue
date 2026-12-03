<script setup lang="ts">
/**
 * The thin bar under every screen's header while the Host can't be driven:
 * "Reconnecting… attempt 3 · 12s" during a re-dial, the status in words
 * otherwise. Reads the connection {@link CONNECTION_KEY} provides.
 */
import { computed, inject, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Loader2, WifiOff } from 'lucide-vue-next'
import { secondsSince, showReconnectBar } from '@/lib/controllerConnectionInfo'
import { CONNECTION_KEY } from '../connectionContext'

const conn = inject(CONNECTION_KEY, null)
const { t } = useI18n()

const visible = computed(() => !!conn && showReconnectBar(conn.status.value, conn.live.value))
const busy = computed(() => !!conn && ['joining', 'handshaking', 'reconnecting'].includes(conn.status.value))

// Tick once a second while shown, for the elapsed seconds.
const now = ref(Date.now())
let timer: ReturnType<typeof setInterval> | null = null
watch(
  visible,
  (on) => {
    if (timer) clearInterval(timer)
    timer = on ? setInterval(() => (now.value = Date.now()), 1000) : null
    now.value = Date.now()
  },
  { immediate: true },
)
onBeforeUnmount(() => timer && clearInterval(timer))

const detail = computed(() => {
  if (!conn || conn.status.value !== 'reconnecting' || conn.reconnectAttempt.value < 1) return null
  const secs = secondsSince(conn.downSince.value, now.value) ?? 0
  return t('controller.connection.attempt', { n: conn.reconnectAttempt.value, s: secs })
})
const label = computed(() =>
  conn?.status.value === 'reconnecting' ? t('controller.session.reconnecting') : (conn?.statusLabel.value ?? ''),
)
</script>

<template>
  <div
    v-if="visible"
    role="status"
    aria-live="polite"
    class="flex h-6.5 shrink-0 items-center gap-1.5 px-3 text-xs font-medium"
    :class="conn?.status.value === 'error' ? 'bg-destructive/12 text-destructive' : 'bg-warning/12 text-warning'"
  >
    <Loader2 v-if="busy" class="h-3 w-3 shrink-0 animate-spin" :stroke-width="2.25" />
    <WifiOff v-else class="h-3 w-3 shrink-0" :stroke-width="2.25" />
    <span class="min-w-0 truncate">{{ label }}</span>
    <span v-if="detail" class="ml-auto shrink-0 tabular-nums opacity-80">{{ detail }}</span>
  </div>
</template>
