<script setup lang="ts">
// The one action of a "My PRs" row (MyPrCard), icon-only, `title` carries the
// label — the My PRs counterpart of InboxActionButton:
//   fix  → wrench, filled: address the review feedback (resume the linked
//          session, or start one)
//   run  → spinner: the linked session is running, open it
//   view → eye + status dot: a linked session, nothing to do, open it
//   none → plus: no session yet, start one on the PR
// `starting` shows the spinner while the click is being handled.
// Props-only — no Tauri, no Pinia.
import { computed } from 'vue'
import { Button } from '@/components/ui'
import { runStatusDotClass } from '@/lib/runDisplay'
import type { MyPrAction } from '@/lib/myPrSessions'
import { Eye, Loader2, Plus, Wrench } from 'lucide-vue-next'

const props = withDefaults(defineProps<{
  action: MyPrAction
  title: string
  /** Effective status of the linked session, for the dot on `view`. */
  runStatus?: string | null
  starting?: boolean
  compact?: boolean
}>(), { runStatus: null, starting: false, compact: false })

const emit = defineEmits<{ click: [] }>()

const spinning = computed(() => props.starting || props.action === 'run')
</script>

<template>
  <Button
    :variant="action === 'fix' ? 'primary' : 'outline'"
    :size="compact ? 'icon-sm' : 'icon'"
    class="relative"
    :disabled="starting"
    :title="title"
    :aria-label="title"
    @click="emit('click')"
  >
    <!-- Spin an HTML wrapper, not the <svg> (see InboxActionButton). -->
    <span v-if="spinning" class="inline-flex animate-spin will-change-transform">
      <Loader2 class="h-3.5 w-3.5" :stroke-width="2" />
    </span>
    <Wrench v-else-if="action === 'fix'" class="h-3.5 w-3.5" :stroke-width="1.75" />
    <Eye v-else-if="action === 'view'" class="h-3.5 w-3.5" :stroke-width="1.75" />
    <Plus v-else class="h-3.5 w-3.5" :stroke-width="1.75" />
    <span
      v-if="action === 'view' && runStatus && !starting"
      class="absolute -right-1 -top-1 h-2.5 w-2.5 rounded-full ring-2 ring-card"
      :class="runStatusDotClass(runStatus)"
    />
  </Button>
</template>
