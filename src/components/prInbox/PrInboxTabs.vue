<script setup lang="ts">
// The PR Inbox's two lists, as the switcher GitHub Mentions puts above its own
// (same control, same place: it scrolls with the list). Props-only: shared by
// the app and the web client's desktop layout.
import { computed, nextTick, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Eye, GitPullRequest } from 'lucide-vue-next'
import { SegmentedControl } from '@/components/ui'
import { focusAfterSwitch } from './prInboxTabsFocus'

type InboxTab = 'asked' | 'mine'

const props = defineProps<{
  tab: InboxTab
  /** null = not known yet (no count). */
  askedCount: number | null
  mineCount: number | null
  /** PRs with a response the user has not seen. */
  newCount: number
}>()
const emit = defineEmits<{ 'update:tab': [tab: InboxTab] }>()

const { t } = useI18n()
const label = (text: string, count: number | null) => (count === null ? text : `${text} · ${count}`)
const options = computed(() => [
  { value: 'asked' as const, label: label(t('prInbox.mine.reviewTabLabel'), props.askedCount), icon: Eye },
  {
    value: 'mine' as const,
    label: label(t('prInbox.mine.tabLabel'), props.mineCount),
    icon: GitPullRequest,
    dot: props.newCount > 0 ? t('prInbox.mine.newDot') : undefined,
  },
])

// Each list has its own scroller, so switching re-creates this control: hand
// the keyboard focus over to the new one.
const root = ref<HTMLElement | null>(null)
async function select(tab: InboxTab) {
  focusAfterSwitch.value = !!root.value?.contains(document.activeElement)
  emit('update:tab', tab)
  await nextTick()
  focusAfterSwitch.value = false
}
onMounted(() => {
  if (focusAfterSwitch.value) root.value?.querySelector<HTMLElement>('[aria-pressed="true"]')?.focus()
})
</script>

<template>
  <div ref="root" class="mb-5 flex items-center">
    <SegmentedControl :model-value="tab" :options="options" :stretch="false" @update:model-value="select" />
  </div>
</template>
