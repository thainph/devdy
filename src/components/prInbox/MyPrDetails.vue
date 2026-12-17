<script setup lang="ts">
// Detail panel for one "My PR": reviewer list + unresolved threads + Open button.
// Props-only — no Tauri, no Pinia. Shared between the desktop inline expand and
// the phone bottom sheet (W4). URL opens via emit so the caller decides how.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { reviewerKey, type MyPrItem, type MyPrReviewState } from '@/lib/myPrs'
import { Button } from '@/components/ui'
import MyPrReviewerAvatar from './MyPrReviewerAvatar.vue'
import { ExternalLink } from 'lucide-vue-next'

const props = defineProps<{
  item: MyPrItem
  now: number
  showBots: boolean
}>()

const emit = defineEmits<{ open: [url: string] }>()

const { t } = useI18n()

const STATE_CLASS: Record<MyPrReviewState, string> = {
  approved: 'text-success',
  approved_stale: 'text-warning',
  changes_requested: 'text-destructive',
  commented: 'text-info',
  pending: 'text-muted-foreground',
}

function relativeTime(iso: string | null): string {
  if (!iso) return ''
  const diff = props.now - new Date(iso).getTime()
  const mins = Math.round(diff / 60000)
  if (mins < 1) return t('prInbox.justNow')
  if (mins < 60) return t('prInbox.minsAgo', { mins })
  const hours = Math.round(mins / 60)
  if (hours < 24) return t('prInbox.hoursAgo', { hours })
  const days = Math.round(hours / 24)
  if (days < 30) return t('prInbox.daysAgo', { days })
  return new Date(iso).toLocaleDateString(undefined, { month: 'short', day: 'numeric' })
}

// Threads to show: bots filtered unless showBots; body is plain text
const visibleThreads = computed(() =>
  props.item.threads.filter(th => props.showBots || !th.is_bot),
)

// If more unresolved threads exist beyond the page (unresolved_count > visible human threads)
const hiddenThreadCount = computed(() => {
  const visibleHuman = props.item.threads.filter(th => !th.is_bot).length
  return Math.max(0, props.item.unresolved_count - visibleHuman)
})
</script>

<template>
  <div class="border-t border-border/50 bg-background p-4">
    <div class="grid gap-5 @[36rem]/list:grid-cols-[minmax(0,5fr)_minmax(0,8fr)]">
      <!-- Reviewers -->
      <div>
        <h3 class="mb-2 text-xs font-semibold text-muted-foreground">
          {{ t('prInbox.mine.reviewers') }}
        </h3>
        <div v-if="item.reviewers.length === 0" class="text-meta text-muted-foreground">
          {{ t('prInbox.mine.noReviewers') }}
        </div>
        <div v-else class="flex flex-col gap-2">
          <div
            v-for="(rv, i) in item.reviewers"
            :key="reviewerKey(rv, i)"
            class="flex items-center gap-2.5"
          >
            <MyPrReviewerAvatar :reviewer="rv" />
            <div class="min-w-0 flex-1">
              <p class="truncate text-xs font-medium leading-tight">{{ rv.login }}</p>
              <p class="text-2xs" :class="STATE_CLASS[rv.state]">{{ t(`prInbox.mine.reviewStatus.${rv.state}`) }}</p>
            </div>
            <time
              v-if="rv.submitted_at"
              class="shrink-0 text-2xs text-muted-foreground"
            >
              {{ relativeTime(rv.submitted_at) }}
            </time>
          </div>
        </div>
      </div>

      <!-- Unresolved threads -->
      <div>
        <h3 class="mb-2 text-xs font-semibold text-muted-foreground">
          {{ t('prInbox.mine.threads') }}
        </h3>
        <div v-if="visibleThreads.length === 0 && hiddenThreadCount === 0" class="text-meta text-muted-foreground">
          {{ t('prInbox.mine.noThreads') }}
        </div>
        <div v-else class="flex flex-col divide-y divide-border/40">
          <div
            v-for="(th, i) in visibleThreads"
            :key="i"
            class="py-2 first:pt-0 last:pb-0"
          >
            <div class="mb-1 flex items-baseline gap-1.5">
              <span class="text-xs font-semibold">{{ th.author }}</span>
              <span class="text-2xs text-muted-foreground">{{ relativeTime(th.created_at) }}</span>
            </div>
            <!-- Plain text — no v-html -->
            <p class="whitespace-pre-line break-words text-xs text-foreground">{{ th.body }}</p>
            <p v-if="th.path" class="mt-0.5 truncate font-mono text-2xs text-muted-foreground">
              {{ th.path }}<template v-if="th.line">:{{ th.line }}</template>
            </p>
          </div>

          <!-- "N more threads" if unresolved_count exceeds visible human threads -->
          <p
            v-if="hiddenThreadCount > 0"
            class="pt-2 text-2xs text-muted-foreground"
          >
            {{ t('prInbox.mine.moreThreads', { count: hiddenThreadCount }, hiddenThreadCount) }}
          </p>
        </div>
      </div>

      <!-- Footer actions -->
      <div class="@[36rem]/list:col-span-2 flex flex-wrap gap-2">
        <Button variant="outline" size="sm" @click="emit('open', item.html_url)">
          <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.mine.openOnGitHub') }}
        </Button>
      </div>
    </div>
  </div>
</template>
