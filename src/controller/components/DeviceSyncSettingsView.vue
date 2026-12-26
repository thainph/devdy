<script setup lang="ts">
/**
 * Setting → Sync from another device (host feature `device_sync`): the phone's full-screen
 * page around the shared {@link DeviceSyncFlow}. Leaving the page discards a plan under review.
 */
import { useI18n } from 'vue-i18n'
import { createDeviceSyncFlow } from '../deviceSync'
import DeviceSyncFlow from './DeviceSyncFlow.vue'

const { t } = useI18n()
const flow = createDeviceSyncFlow()
</script>

<template>
  <main class="h-full min-h-0 overflow-auto px-3 py-3 text-foreground">
    <h2 class="mb-1.5 px-0.5 text-2xs font-medium uppercase tracking-wider text-muted-foreground">
      {{ t('deviceSync.title') }}
    </h2>
    <div class="ui-card rounded-xl border border-border bg-card p-3">
      <p class="mb-3 text-meta text-muted-foreground">{{ t('controller.deviceSync.intro') }}</p>
      <DeviceSyncFlow :flow="flow" />
    </div>
  </main>
</template>
