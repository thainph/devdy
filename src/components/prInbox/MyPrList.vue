<script setup lang="ts">
// One "My PRs" tab (to fix / waiting / ready to merge) of the Remote Control
// web client's desktop layout: its PRs in collapsible groups (by project,
// repository, GitHub account, or none), each a MyPrGroupHeader + InboxList
// frame of expandable MyPrRow rows. Props-only — no Tauri, no Pinia.
// Container query @container/list (set here) lets rows size themselves.
import { computed, nextTick, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import type { MyPrGroupBy, MyPrItem, MyPrsSeen, MyPrTab } from '@/lib/myPrs'
import { groupMyPrSections, hiddenDraftCount, myPrSectionSummary, myPrsInTab } from '@/lib/myPrs'
import InboxList from '@/components/inbox/InboxList.vue'
import MyPrGroupHeader from './MyPrGroupHeader.vue'
import MyPrRow from './MyPrRow.vue'
import { SearchX } from 'lucide-vue-next'

const props = defineProps<{
  /** Every PR of the user's; the list shows those of `tab`. */
  items: MyPrItem[]
  tab: MyPrTab
  groupBy: MyPrGroupBy
  seen: MyPrsSeen
  now: number
  query: string
  density: 'comfortable' | 'compact'
  showDrafts: boolean
  showBots: boolean
  showAccount: boolean
  expandedKey: string | null
}>()

const emit = defineEmits<{
  toggle: [key: string]
  open: [url: string]
  /** Asked for from the empty state, when only hidden drafts match. */
  'show-drafts': []
}>()

const { t } = useI18n()

const collapsed = ref<Record<string, boolean>>({})
const isCollapsed = (key: string) => collapsed.value[key] ?? false
function toggleGroup(key: string) {
  collapsed.value = { ...collapsed.value, [key]: !isCollapsed(key) }
}

const sections = computed(() =>
  groupMyPrSections(myPrsInTab(props.items, props.tab, { query: props.query, showDrafts: props.showDrafts }), props.groupBy),
)
// Drafts only ever sit in the "to fix" tab.
const hiddenDrafts = computed(() =>
  props.tab === 'fix' ? hiddenDraftCount(props.items, props.query, props.showDrafts) : 0,
)
// The account is the group's name already.
const rowAccount = computed(() => props.showAccount && props.groupBy !== 'account')

const root = ref<HTMLElement | null>(null)

/** Open the PR's group and scroll its row to the top of the list. */
async function reveal(key: string) {
  const section = sections.value.find(g => g.items.some(i => i.key === key))
  if (section) collapsed.value = { ...collapsed.value, [section.key]: false }
  await nextTick()
  root.value?.querySelector(`[data-my-pr-key="${CSS.escape(key)}"]`)?.scrollIntoView({ block: 'start' })
}

defineExpose({ reveal })
</script>

<template>
  <div ref="root" class="@container/list flex flex-col gap-4">
    <div
      v-if="sections.length === 0"
      class="flex flex-wrap items-center gap-x-2 gap-y-1 rounded-lg border border-dashed border-border/60 px-3 py-3 text-xs text-muted-foreground"
      role="status"
    >
      <SearchX class="h-4 w-4 shrink-0" :stroke-width="1.75" aria-hidden="true" />
      <span>{{ query.trim() ? t('prInbox.mine.emptySearch') : t(`prInbox.mine.tabEmpty.${tab}`) }}</span>
      <template v-if="hiddenDrafts > 0">
        <span>{{ t('prInbox.mine.draftsHidden', { count: hiddenDrafts }, hiddenDrafts) }}</span>
        <button type="button" class="font-medium text-primary hover:underline cursor-pointer" @click="emit('show-drafts')">
          {{ t('prInbox.mine.showDraftsAction') }}
        </button>
      </template>
    </div>

    <section
      v-for="section in sections"
      :key="section.key"
      class="flex flex-col gap-1.5"
      :data-my-pr-group="section.key"
    >
      <MyPrGroupHeader
        v-if="section.kind !== 'all'"
        :section="section"
        :group-by="groupBy"
        :collapsed="isCollapsed(section.key)"
        :summary="tab === 'fix' ? myPrSectionSummary(section.items, seen) : null"
        @toggle="toggleGroup(section.key)"
      />

      <InboxList v-if="section.kind === 'all' || !isCollapsed(section.key)">
        <MyPrRow
          v-for="(item, i) in section.items"
          :key="item.key"
          :data-my-pr-key="item.key"
          class="scroll-mt-9"
          :item="item"
          :seen="seen"
          :now="now"
          :density="density"
          :show-bots="showBots"
          :show-account="rowAccount"
          :expanded="expandedKey === item.key"
          :index="i"
          @toggle="emit('toggle', item.key)"
          @open="url => emit('open', url)"
        />
      </InboxList>
    </section>
  </div>
</template>
