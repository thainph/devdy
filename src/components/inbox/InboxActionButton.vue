<script setup lang="ts">
// Primary action of an inbox card (PR Inbox "AI review", Mentions "Check with
// AI"), icon-only; `title` carries the label. The button tracks the linked
// session: none → start (Sparkles), starting / running → spinner, done → open
// it (Eye). A dot in the run-status colour sits on its corner once a session
// exists (runDisplay mirrors StatusBadge's palette). An unread item takes
// that corner instead (the row itself carries no unread mark); a running
// session still shows through the spinner. Once the session has finished the
// corner shows its status glyph (shape, not just colour) and the status is
// spoken as part of the label.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Button } from '@/components/ui'
import { runStatusColorClass, runStatusIcon, runStatusDotClass } from '@/lib/runDisplay'
import { Eye, Loader2, Sparkles } from 'lucide-vue-next'

const props = withDefaults(defineProps<{
  state: 'none' | 'starting' | 'running' | 'done'
  title: string
  /** Status of the linked session, for the corner dot. */
  runStatus?: string | null
  compact?: boolean
  disabled?: boolean
  unread?: boolean
  /** Appended to the title when unread ("unread"). */
  unreadLabel?: string
}>(), { runStatus: null, compact: false, disabled: false, unread: false, unreadLabel: '' })

const emit = defineEmits<{ click: [] }>()

const hasSession = computed(() => props.state === 'running' || props.state === 'done')
const dotStatus = computed(() => (props.state === 'running' ? 'running' : props.runStatus))
const { t, te } = useI18n()
const statusLabel = computed(() => {
  const s = dotStatus.value
  return hasSession.value && s && te(`common.status.${s}`) ? t(`common.status.${s}`) : ''
})
const label = computed(() =>
  [props.title, statusLabel.value, props.unread ? props.unreadLabel : ''].filter(Boolean).join(' · '),
)
</script>

<template>
  <Button
    :variant="hasSession ? 'outline' : 'primary'"
    :size="compact ? 'icon-sm' : 'icon'"
    class="relative"
    :disabled="disabled || state === 'starting'"
    :title="label"
    :aria-label="label"
    @click="emit('click')"
  >
    <!-- Spin an HTML wrapper, not the <svg>: WebKit runs a transform animation
         on an SVG element on the main thread, so it stalls whenever the list
         re-renders; on an HTML element it runs on the compositor. -->
    <span v-if="state === 'starting' || state === 'running'" class="inline-flex animate-spin will-change-transform">
      <Loader2 class="h-3.5 w-3.5" :stroke-width="2" />
    </span>
    <Eye v-else-if="state === 'done'" class="h-3.5 w-3.5" :stroke-width="1.75" />
    <Sparkles v-else class="h-3.5 w-3.5" :stroke-width="1.75" />
    <!-- Unread: amber on the filled (start) button, primary on the outline one -->
    <span
      v-if="unread"
      class="absolute -right-1 -top-1 h-2.5 w-2.5 rounded-full ring-2 ring-card"
      :class="hasSession ? 'bg-primary' : 'bg-warning'"
    />
    <span
      v-else-if="hasSession && dotStatus === 'running'"
      class="absolute -right-0.5 -top-0.5 h-2 w-2 rounded-full ring-2 ring-card animate-pulse"
      :class="runStatusDotClass(dotStatus)"
    />
    <component
      :is="runStatusIcon(dotStatus)"
      v-else-if="hasSession && dotStatus"
      class="absolute -right-1 -top-1 h-3 w-3 rounded-full bg-card"
      :class="runStatusColorClass(dotStatus)"
      :stroke-width="2.5"
      aria-hidden="true"
    />
  </Button>
</template>
