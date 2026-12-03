<script setup lang="ts">
/**
 * The load states of a controller list, checked in order: failed (message +
 * Retry), loading (spinner), empty (one muted line, or the `empty` slot) and
 * otherwise the list itself (default slot).
 */
import { useI18n } from 'vue-i18n'
import { AlertTriangle, Loader2 } from 'lucide-vue-next'
import { Button } from '@/components/ui'

const props = withDefaults(defineProps<{
  /** The list could not be loaded: show the Retry block. */
  failed?: boolean
  /** Nothing to show yet: show the spinner. */
  loading?: boolean
  /** Loaded but nothing matches. */
  empty?: boolean
  /** The line shown when `empty` (unless the `empty` slot is given). */
  emptyText?: string
  /** A warning glyph above the failure message. */
  failedIcon?: boolean
  /** The Retry button's label (default: the shared "Try again"). */
  retryLabel?: string
}>(), {
  failed: false,
  loading: false,
  empty: false,
  emptyText: '',
  failedIcon: false,
  retryLabel: undefined,
})

const emit = defineEmits<{
  retry: []
}>()

defineSlots<{
  default?: () => unknown
  empty?: () => unknown
}>()

const { t } = useI18n()
</script>

<template>
  <div v-if="failed" class="flex flex-col items-center gap-3 py-10 text-sm text-subtle-foreground">
    <AlertTriangle v-if="failedIcon" class="h-6 w-6 text-warning" :stroke-width="1.5" />
    {{ t('controller.data.loadFailed') }}
    <Button variant="outline" @click="emit('retry')">
      {{ props.retryLabel ?? t('controller.data.retry') }}
    </Button>
  </div>
  <p v-else-if="loading" class="flex items-center justify-center gap-2 py-10 text-sm text-subtle-foreground">
    <Loader2 class="h-4 w-4 animate-spin" :stroke-width="2" /> {{ t('controller.data.loading') }}
  </p>
  <template v-else-if="empty">
    <slot name="empty">
      <p class="py-10 text-center text-sm text-subtle-foreground">{{ emptyText }}</p>
    </slot>
  </template>
  <slot v-else />
</template>
