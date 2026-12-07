<script setup lang="ts">
// Shown in every window while a device sync applies / undoes / recovers: every Devdy write
// waits meanwhile (sync_freeze in the backend), so the user knows why a save is slow or was
// refused with "sync in progress". Not dismissable; it goes when the sync ends.
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { Loader2 } from 'lucide-vue-next'
import { invoke } from '@/lib/tauri'
import { DEVICE_SYNC_FREEZE } from '@/lib/deviceSync'

const { t } = useI18n()
const frozen = ref(false)
let unlisten: UnlistenFn | null = null

onMounted(async () => {
  try {
    unlisten = await listen<{ frozen: boolean }>(DEVICE_SYNC_FREEZE, (e) => {
      frozen.value = !!e.payload?.frozen
    })
    // A window opened during a sync.
    frozen.value = await invoke<boolean>('device_sync_frozen')
  } catch {
    // Outside Tauri: never frozen.
  }
})
onBeforeUnmount(() => unlisten?.())
</script>

<template>
  <div
    v-if="frozen"
    class="pointer-events-none fixed inset-x-0 top-2 z-[100] flex justify-center px-4"
    role="status"
    aria-live="polite"
  >
    <div class="flex items-center gap-2 rounded-lg border border-info/40 bg-card px-3 py-1.5 text-meta shadow-lg">
      <Loader2 class="h-3.5 w-3.5 shrink-0 animate-spin text-info" :stroke-width="1.75" />
      <span class="font-medium">{{ t('deviceSync.freeze.title') }}</span>
      <span class="text-muted-foreground">{{ t('deviceSync.freeze.hint') }}</span>
    </div>
  </div>
</template>
