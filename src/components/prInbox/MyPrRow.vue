<script setup lang="ts">
// One row of the "My PRs" list. Props-only — no Tauri, no Pinia.
// Sized by MyPrList's @container/list: below 38rem the title takes the full
// width (and may wrap) with the reviewers and the time on a line under it.
// Compact density hides the last-response line.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import type { MyPrItem, MyPrsSeen } from '@/lib/myPrs'
import { hasNewResponse } from '@/lib/myPrs'
import MyPrDetails from './MyPrDetails.vue'
import MyPrMeta from './MyPrMeta.vue'
import MyPrReviewers from './MyPrReviewers.vue'
import { ChevronDown, GitPullRequest, GitPullRequestDraft } from 'lucide-vue-next'

const props = defineProps<{
  item: MyPrItem
  seen: MyPrsSeen
  now: number
  density: 'comfortable' | 'compact'
  showBots: boolean
  showAccount: boolean
  expanded: boolean
  index?: number
}>()

const emit = defineEmits<{
  toggle: []
  open: [url: string]
}>()

const { t } = useI18n()

const compact = computed(() => props.density === 'compact')
const isNew = computed(() => hasNewResponse(props.item, props.seen))

const waitingFor = computed(() =>
  props.item.draft ? '' : props.item.reviewers.filter(r => r.state === 'pending').map(r => r.login).join(', '),
)

function relativeTime(iso: string): string {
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
</script>

<template>
  <div
    class="animate-fade-rise"
    :style="{ animationDelay: `${Math.min(index ?? 0, 12) * 40}ms` }"
  >
    <div
      class="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1.5 transition-colors @[38rem]/list:flex-nowrap"
      :class="[
        compact ? 'px-3 py-1.5' : 'px-3.5 py-2.5',
        expanded ? 'bg-accent/50' : 'hover:bg-accent/50',
      ]"
    >
      <div class="order-1 min-w-0 grow basis-[calc(100%-2.75rem)] @[38rem]/list:basis-0">
        <div class="flex min-w-0 items-center gap-1.5">
          <component
            :is="item.draft ? GitPullRequestDraft : GitPullRequest"
            class="h-3.5 w-3.5 shrink-0"
            :class="item.draft ? 'text-muted-foreground' : 'text-success'"
            :stroke-width="2"
            aria-hidden="true"
          />
          <button
            type="button"
            class="min-w-0 break-words text-left font-semibold leading-tight transition-colors hover:text-primary cursor-pointer @[38rem]/list:truncate"
            :class="compact ? 'text-xs' : 'text-sm'"
            :title="item.title"
            @click="emit('open', item.html_url)"
          >
            {{ item.title }}
          </button>
          <span
            v-if="isNew"
            class="h-2 w-2 shrink-0 rounded-full bg-primary"
            role="img"
            :aria-label="t('prInbox.mine.newDot')"
            :title="t('prInbox.mine.newDot')"
          />
        </div>

        <MyPrMeta :item="item" :show-bots="showBots" class="mt-0.5">
          <span class="min-w-0 break-all font-mono" :title="`${item.owner}/${item.repo}#${item.number}`">{{ item.repo }} #{{ item.number }}</span>
          <span v-if="showAccount" class="min-w-0 truncate text-subtle-foreground">{{ item.account_label }}</span>
        </MyPrMeta>

        <template v-if="!compact">
          <p v-if="item.last_activity" class="mt-1 truncate text-xs text-muted-foreground">
            <span class="font-medium text-foreground">{{ item.last_activity.author }}:</span>
            {{ item.last_activity.body || t(`prInbox.mine.reviewStatus.${item.last_activity.kind}`) }}
          </p>
          <p v-else-if="waitingFor" class="mt-1 truncate text-xs text-muted-foreground">
            {{ t('prInbox.mine.noActivity', { list: waitingFor }) }}
          </p>
        </template>
      </div>

      <button
        type="button"
        class="order-2 ml-auto flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground cursor-pointer @[38rem]/list:order-4 @[38rem]/list:ml-0 @[38rem]/list:h-7 @[38rem]/list:w-7"
        :aria-expanded="expanded"
        :aria-label="t('prInbox.mine.toggleDetails', { number: item.number })"
        :title="t('prInbox.mine.toggleDetails', { number: item.number })"
        @click="emit('toggle')"
      >
        <ChevronDown
          class="h-3.5 w-3.5 transition-transform"
          :class="{ 'rotate-180': expanded }"
          :stroke-width="2"
          aria-hidden="true"
        />
      </button>

      <MyPrReviewers :item="item" :size="compact ? 22 : 28" class="order-3" />

      <span class="order-3 shrink-0 whitespace-nowrap text-right text-meta tabular-nums text-subtle-foreground @[38rem]/list:min-w-20">
        {{ relativeTime(item.updated_at) }}
      </span>
    </div>

    <MyPrDetails
      v-if="expanded"
      :item="item"
      :now="now"
      :show-bots="showBots"
      @open="url => emit('open', url)"
    />
  </div>
</template>
