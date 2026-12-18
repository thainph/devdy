<script setup lang="ts">
// One "My PRs" row on the shared InboxCard layout (like the PR Inbox cards):
// title (opens the PR on GitHub) · repo #n · one review chip · reviewer
// avatars · time · one action button tied to the linked session
// (MyPrActionButton). Everything else (copy link, open / link / unlink a
// session) is in the right-click menu the view owns.
// Props-only — no Tauri, no Pinia.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import type { MyPrItem, MyPrsSeen } from '@/lib/myPrs'
import { hasNewResponse } from '@/lib/myPrs'
import { myPrAction, REVIEW_STATUS_CHIP, reviewStatusOf, rowReviewers } from '@/lib/myPrSessions'
import { Badge } from '@/components/ui'
import InboxCard from '@/components/inbox/InboxCard.vue'
import MyPrActionButton from './MyPrActionButton.vue'
import PrAvatar from './PrAvatar.vue'
import { Users } from 'lucide-vue-next'

const props = withDefaults(defineProps<{
  item: MyPrItem
  seen: MyPrsSeen
  now: number
  density: 'comfortable' | 'compact'
  showBots: boolean
  showAccount: boolean
  /** Effective status of the linked session (live wins over the list's). */
  sessionStatus: string | null
  /** "Address feedback" is being handled for this PR. */
  starting?: boolean
  selected?: boolean
  index?: number
}>(), { starting: false, selected: false, index: 0 })

const emit = defineEmits<{
  open: [url: string]
  select: []
  action: []
  menu: [x: number, y: number]
}>()

const { t } = useI18n()

const compact = computed(() => props.density === 'compact')
const isNew = computed(() => hasNewResponse(props.item, props.seen))
const status = computed(() => reviewStatusOf(props.item))
const action = computed(() => myPrAction(props.item, props.sessionStatus))
const actionTitle = computed(() => {
  if (props.starting) return t('prInbox.mine.action.starting')
  if (action.value === 'fix' && !props.item.session) return t('prInbox.mine.action.fixNew')
  return t(`prInbox.mine.action.${action.value}`)
})

const reviewers = computed(() => rowReviewers(props.item, props.showBots))
const reviewersTitle = computed(() =>
  props.item.reviewers
    .filter(r => props.showBots || !r.is_bot)
    .map(r => `${r.login}: ${t(`prInbox.mine.reviewStatus.${r.state}`)}`)
    .join(', '),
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
  <InboxCard
    :title="item.title"
    kind="PullRequest"
    :owner="item.owner"
    :repo="item.repo"
    :number="item.number"
    :time="relativeTime(item.updated_at)"
    :account="showAccount ? { label: item.account_label, tone: 'bg-muted-foreground', title: item.account_label } : null"
    :compact="compact"
    :selected="selected"
    :index="index"
    @select="emit('select')"
    @open="emit('open', item.html_url)"
    @menu="(x, y) => emit('menu', x, y)"
  >
    <template #badges>
      <Badge v-if="item.draft" tone="neutral" size="xs" class="shrink-0">{{ t('prInbox.draft') }}</Badge>
      <span
        v-if="isNew"
        class="h-2 w-2 shrink-0 rounded-full bg-primary"
        role="img"
        :aria-label="t('prInbox.mine.newDot')"
        :title="t('prInbox.mine.newDot')"
      />
    </template>

    <template #meta>
      <span
        class="inline-flex shrink-0 items-center rounded-[5px] px-1.5 py-0.5 text-2xs font-medium"
        :class="REVIEW_STATUS_CHIP[status]"
      >{{ t(`prInbox.mine.reviewChip.${status}`) }}</span>
      <span
        v-if="reviewers.shown.length > 0"
        role="img"
        class="flex shrink-0 items-center gap-1"
        :title="reviewersTitle"
        :aria-label="reviewersTitle"
      >
        <span class="flex -space-x-1.5">
          <span
            v-for="r in reviewers.shown"
            :key="`${r.kind}:${r.login}`"
            class="rounded-full ring-2 ring-card"
            :class="{ 'opacity-60': r.state === 'pending' }"
          >
            <PrAvatar v-if="r.kind === 'user'" :url="r.avatar_url" :name="r.login" :size="16" />
            <span v-else class="flex h-4 w-4 items-center justify-center rounded-full bg-muted text-muted-foreground">
              <Users class="h-2.5 w-2.5" :stroke-width="2" />
            </span>
          </span>
        </span>
        <span v-if="reviewers.more > 0" class="text-2xs">+{{ reviewers.more }}</span>
      </span>
    </template>

    <template #action>
      <MyPrActionButton
        :action="action"
        :title="actionTitle"
        :run-status="sessionStatus"
        :starting="starting"
        :compact="compact"
        @click="emit('action')"
      />
    </template>
  </InboxCard>
</template>
