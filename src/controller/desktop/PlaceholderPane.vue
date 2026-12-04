<script setup lang="ts">
/** A screen the desktop layout does not have yet (no entry in ./panes.ts). */
import { useI18n } from 'vue-i18n'
import { paneKeyOf } from '@/lib/remoteDesktop/surfaceHash'
import type { PaneEmits, PaneProps } from './panes'

const props = defineProps<PaneProps>()
defineEmits<PaneEmits>()
const { t } = useI18n()
</script>

<template>
  <section
    class="flex h-full min-h-0 flex-col items-center justify-center gap-1 p-6 text-center"
    :data-pane-key="paneKeyOf(props.surface)"
  >
    <h2 class="text-sm font-semibold text-foreground">{{ t('remoteDesktop.placeholder.title') }}</h2>
    <p class="text-xs text-muted-foreground">{{ t('remoteDesktop.placeholder.body') }}</p>
  </section>
</template>
