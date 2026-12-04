<script setup lang="ts">
// The desktop's context meter: RunContextMeter with the warning level and the
// limit override from the app settings.
import RunContextMeter from '@/components/run/RunContextMeter.vue'
import { useAppSettingsStore } from '@/stores/appSettings'
import type { RateLimitWindows } from '@/stores/liveRuns'

defineProps<{
  /** Tokens currently occupying the context window (0 = nothing yet). */
  tokens: number
  /** Model id from system.init, used to resolve the context limit. */
  model: string | null
  /** Real claude.ai subscription rate-limit windows, if reported. */
  rateLimit?: RateLimitWindows | null
}>()

const emit = defineEmits<{ (e: 'compact'): void }>()

const appSettings = useAppSettingsStore()
</script>

<template>
  <RunContextMeter
    :tokens="tokens"
    :model="model"
    :rate-limit="rateLimit"
    :warn-percent="appSettings.settings?.context_warn_percent"
    :limit-override="appSettings.settings?.context_limit_override"
    @compact="emit('compact')"
  />
</template>
