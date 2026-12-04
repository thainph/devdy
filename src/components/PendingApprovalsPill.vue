<script setup lang="ts">
// Title-bar "waiting for you" pill: how many runs are blocked on a permission /
// question request. Presentational — the app around it counts (desktop:
// usePermissionDecisions in App.vue; web: the session's pending queues) and
// decides what a click brings up. Renders nothing at 0.
//
// Props:
//   - `count`: prompts waiting.
//   - `showLabel` (default true): the "waiting" text after the count; pass
//     `:show-label="false"` for a count-only pill in tight spots.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { ShieldAlert } from 'lucide-vue-next'

const props = withDefaults(defineProps<{ count: number; showLabel?: boolean }>(), { showLabel: true })
const emit = defineEmits<{ click: [] }>()

const { t } = useI18n()

const title = computed(() => t('permission.pill.title', { n: props.count }))
</script>

<template>
  <button
    v-if="count > 0"
    type="button"
    class="inline-flex h-6 shrink-0 items-center gap-1 rounded-full border border-warning/30 bg-warning/15 px-2 text-2xs font-medium text-warning transition-colors hover:bg-warning/25 cursor-pointer"
    :title="title"
    :aria-label="title"
    @click="emit('click')"
  >
    <ShieldAlert class="h-3 w-3" :stroke-width="2" />
    <span class="tabular-nums">{{ count }}</span>
    <span v-if="props.showLabel">{{ t('permission.pill.label') }}</span>
  </button>
</template>
