<script setup lang="ts">
/**
 * Conductor workers chip: Network icon + total, green dot + running count,
 * amber dot + count waiting for approval. Tap opens the workers sheet.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Network } from 'lucide-vue-next'
import { STATUS_CHIP, STATUS_CHIP_NEUTRAL } from './statusChip'

const props = defineProps<{ total: number; running: number; awaiting: number }>()
const emit = defineEmits<{ open: [] }>()
const { t } = useI18n()

const label = computed(() =>
  t('controllerSession.workers.chip', { total: props.total, running: props.running, awaiting: props.awaiting }),
)
</script>

<template>
  <button
    type="button"
    :class="[STATUS_CHIP, STATUS_CHIP_NEUTRAL]"
    :title="label"
    :aria-label="label"
    aria-haspopup="dialog"
    @click="emit('open')"
  >
    <Network class="h-3 w-3 shrink-0 text-muted-foreground" :stroke-width="2" />
    <b class="font-semibold tabular-nums">{{ total }}</b>
    <template v-if="running">
      <span class="h-1.5 w-1.5 shrink-0 rounded-full bg-success" aria-hidden="true" />
      <span class="tabular-nums">{{ running }}</span>
    </template>
    <template v-if="awaiting">
      <span class="h-1.5 w-1.5 shrink-0 rounded-full bg-warning" aria-hidden="true" />
      <span class="tabular-nums">{{ awaiting }}</span>
    </template>
  </button>
</template>
