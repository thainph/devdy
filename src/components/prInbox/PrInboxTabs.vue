<script setup lang="ts">
// The PR Inbox's four lists by what comes next — PRs to review, then the
// user's own to fix / waiting for others / ready to merge — as the switcher
// GitHub Mentions puts above its own (same control, same place: it scrolls
// with the list). Below 40rem of the screen container the labels go short
// ("Review · Fix · Waiting · Merge"); a track still too wide scrolls sideways.
// Props-only: shared by the app and the web client's desktop layout.
import { computed, nextTick, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Clock, Eye, GitMerge, Wrench } from 'lucide-vue-next'
import { SegmentedControl } from '@/components/ui'
import { PR_INBOX_TABS, type MyPrTab, type PrInboxTab } from '@/lib/myPrs'
import { focusAfterSwitch } from './prInboxTabsFocus'

const props = defineProps<{
  tab: PrInboxTab
  /** null = not known yet (no count). */
  reviewCount: number | null
  /** The user's PRs per tab; null = not known yet. */
  myCounts: Record<MyPrTab, number> | null
  /** PRs with a response the user has not seen, per tab. */
  myNews: Record<MyPrTab, number>
}>()
const emit = defineEmits<{ 'update:tab': [tab: PrInboxTab] }>()

const { t } = useI18n()
const ICONS = { review: Eye, fix: Wrench, wait: Clock, ready: GitMerge } as const

function count(tab: PrInboxTab): number | null {
  return tab === 'review' ? props.reviewCount : (props.myCounts?.[tab] ?? null)
}
function options(short: boolean) {
  return PR_INBOX_TABS.map(value => {
    const text = t(short ? `prInbox.mine.tabsShort.${value}` : `prInbox.mine.tabs.${value}`)
    const n = count(value)
    return {
      value,
      label: n === null ? text : `${text} · ${n}`,
      icon: short ? undefined : ICONS[value],
      title: short ? t(`prInbox.mine.tabs.${value}`) : undefined,
      dot: value !== 'review' && props.myNews[value] > 0 ? t('prInbox.mine.newDot') : undefined,
    }
  })
}
const longOptions = computed(() => options(false))
const shortOptions = computed(() => options(true))

// Each list has its own scroller, so switching re-creates this control: hand
// the keyboard focus over to the new one (the visible one of the two tracks).
const root = ref<HTMLElement | null>(null)
async function select(tab: PrInboxTab) {
  focusAfterSwitch.value = !!root.value?.contains(document.activeElement)
  emit('update:tab', tab)
  await nextTick()
  focusAfterSwitch.value = false
}
onMounted(() => {
  if (!focusAfterSwitch.value) return
  const pressed = root.value?.querySelectorAll<HTMLElement>('[aria-pressed="true"]') ?? []
  ;[...pressed].find(el => el.offsetParent !== null)?.focus()
})
</script>

<template>
  <div ref="root" class="mb-5 flex min-w-0 items-center">
    <SegmentedControl
      :model-value="tab"
      :options="longOptions"
      :stretch="false"
      class="hidden max-w-full shrink @[40rem]/screen:flex"
      @update:model-value="select"
    />
    <SegmentedControl
      :model-value="tab"
      :options="shortOptions"
      :stretch="false"
      class="max-w-full shrink @[40rem]/screen:hidden"
      @update:model-value="select"
    />
  </div>
</template>
