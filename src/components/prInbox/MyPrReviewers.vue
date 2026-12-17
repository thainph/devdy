<script setup lang="ts">
// The reviewers of one of the user's PRs as a row of avatars, "+N" past `max`.
// Props-only (shared with the Remote Control web client). One label names every
// reviewer with their status, so it also reads well inside a button.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { reviewerKey, splitReviewers, type MyPrItem } from '@/lib/myPrs'
import MyPrReviewerAvatar from './MyPrReviewerAvatar.vue'

const props = withDefaults(defineProps<{
  item: MyPrItem
  max?: number
  /** Avatar size in pixels. */
  size?: number
}>(), { max: 5, size: 28 })

const { t } = useI18n()

const split = computed(() => splitReviewers(props.item.reviewers, props.max))

function describe(from: number): string {
  return props.item.reviewers.slice(from)
    .map(r => `${r.login}: ${t(`prInbox.mine.reviewStatus.${r.state}`)}`)
    .join(', ')
}
</script>

<template>
  <span
    v-if="item.reviewers.length > 0"
    class="inline-flex shrink-0 items-center gap-2"
    role="img"
    :aria-label="`${t('prInbox.mine.reviewers')}: ${describe(0)}`"
  >
    <MyPrReviewerAvatar v-for="(r, i) in split.shown" :key="reviewerKey(r, i)" :reviewer="r" :size="size" />
    <span
      v-if="split.more > 0"
      class="text-meta font-medium tabular-nums text-muted-foreground"
      :title="describe(max)"
      aria-hidden="true"
    >+{{ split.more }}</span>
  </span>
</template>
