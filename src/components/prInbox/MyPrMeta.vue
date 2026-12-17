<script setup lang="ts">
// State of one of the user's PRs as a wrapping line: unresolved threads,
// conflict, CI and (optionally) bot comments. Props-only (shared with the
// Remote Control web client). The default slot goes first on the same line.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { ciTone, type MyPrItem } from '@/lib/myPrs'
import { Check, Clock, MessageSquare, TriangleAlert, X } from 'lucide-vue-next'

const props = defineProps<{ item: MyPrItem; showBots: boolean }>()

const { t } = useI18n()

const CI = {
  ok: { icon: Check, cls: 'text-success' },
  failed: { icon: X, cls: 'text-destructive' },
  running: { icon: Clock, cls: 'text-warning' },
} as const

const ci = computed(() => ciTone(props.item.ci_state))
</script>

<template>
  <span class="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-0.5 text-meta text-muted-foreground">
    <slot />
    <span v-if="item.unresolved_count > 0" class="inline-flex items-center gap-1 whitespace-nowrap text-warning">
      <MessageSquare class="h-3 w-3 shrink-0" :stroke-width="2" aria-hidden="true" />
      {{ t('prInbox.mine.unresolvedThreads', { count: item.unresolved_count }, item.unresolved_count) }}
    </span>
    <span v-if="item.conflict" class="inline-flex items-center gap-1 whitespace-nowrap text-destructive">
      <TriangleAlert class="h-3 w-3 shrink-0" :stroke-width="2" aria-hidden="true" />
      {{ t('prInbox.mine.conflict') }}
    </span>
    <span v-if="ci" class="inline-flex items-center gap-1 whitespace-nowrap" :class="CI[ci].cls">
      <component :is="CI[ci].icon" class="h-3 w-3 shrink-0" :stroke-width="2" aria-hidden="true" />
      {{ t(`prInbox.mine.ci.${ci}`) }}
    </span>
    <span v-if="showBots && item.bot_comment_count > 0" class="whitespace-nowrap">
      {{ t('prInbox.mine.botComments', { count: item.bot_comment_count }, item.bot_comment_count) }}
    </span>
  </span>
</template>
