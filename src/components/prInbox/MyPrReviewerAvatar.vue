<script setup lang="ts">
// A reviewer's avatar with their verdict as an icon in the corner (never by
// colour alone); someone who has not reviewed yet is faded in a dashed ring.
// Decorative: the text next to it or the parent's label says the same.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import type { MyPrReviewer } from '@/lib/myPrs'
import PrAvatar from './PrAvatar.vue'
import { Check, MessageSquare, Undo2, X } from 'lucide-vue-next'

const props = withDefaults(defineProps<{ reviewer: MyPrReviewer; size?: number }>(), { size: 28 })

const { t } = useI18n()

const MARKS = {
  approved: { icon: Check, cls: 'bg-success text-success-foreground' },
  approved_stale: { icon: Undo2, cls: 'bg-warning text-warning-foreground' },
  changes_requested: { icon: X, cls: 'bg-destructive text-destructive-foreground' },
  commented: { icon: MessageSquare, cls: 'bg-info text-info-foreground' },
  pending: null,
} as const

const mark = computed(() => MARKS[props.reviewer.state])
</script>

<template>
  <span
    class="relative shrink-0 rounded-full"
    :class="{ 'outline-1 outline-dashed outline-muted-foreground': !mark }"
    :title="`${reviewer.login}: ${t(`prInbox.mine.reviewStatus.${reviewer.state}`)}`"
    aria-hidden="true"
  >
    <PrAvatar :url="reviewer.avatar_url" :name="reviewer.login" :size="size" :class="{ 'opacity-60 grayscale': !mark }" />
    <span
      v-if="mark"
      class="absolute -bottom-0.5 -right-1 flex h-3.5 w-3.5 items-center justify-center rounded-full ring-2 ring-card"
      :class="mark.cls"
    >
      <component :is="mark.icon" class="h-2.5 w-2.5" :stroke-width="3" />
    </span>
  </span>
</template>
