<script setup lang="ts">
// "My PRs" list of the desktop PR Inbox: two collapsible groups ("Needs you" /
// "Waiting"), each an InboxGroupHeader + InboxList of MyPrCard rows tied to
// their linked session. Props-only — no Tauri, no Pinia: the view feeds the
// sessions' live status and handles the actions.
// (The Remote Control web client still lists My PRs with MyPrList.)
import { computed, nextTick, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import type { MyPrItem, MyPrsSeen } from '@/lib/myPrs'
import { hiddenDraftCount } from '@/lib/myPrs'
import { groupMyPrSessions, type MyPrSessionGroup } from '@/lib/myPrSessions'
import InboxGroupHeader from '@/components/inbox/InboxGroupHeader.vue'
import InboxList from '@/components/inbox/InboxList.vue'
import MyPrCard from './MyPrCard.vue'
import { AlertCircle, Clock, SearchX } from 'lucide-vue-next'

const props = defineProps<{
  items: MyPrItem[]
  seen: MyPrsSeen
  now: number
  query: string
  density: 'comfortable' | 'compact'
  showDrafts: boolean
  showBots: boolean
  showAccount: boolean
  selectedKey: string | null
  /** Effective status of a PR's linked session. */
  sessionStatus: (item: MyPrItem) => string | null
  /** Keys of the PRs whose "Address feedback" is being handled. */
  startingKeys: ReadonlySet<string>
}>()

const emit = defineEmits<{
  open: [item: MyPrItem]
  select: [item: MyPrItem]
  action: [item: MyPrItem]
  menu: [item: MyPrItem, x: number, y: number]
  /** Asked for from the empty state, when only hidden drafts match. */
  'show-drafts': []
}>()

const { t } = useI18n()

const collapsed = ref<Partial<Record<MyPrSessionGroup, boolean>>>({})
const isCollapsed = (group: MyPrSessionGroup) => collapsed.value[group] ?? false
function toggleGroup(group: MyPrSessionGroup) {
  collapsed.value = { ...collapsed.value, [group]: !isCollapsed(group) }
}

const groups = computed(() =>
  groupMyPrSessions(props.items, { query: props.query, showDrafts: props.showDrafts }),
)
const hiddenDrafts = computed(() => hiddenDraftCount(props.items, props.query, props.showDrafts))

const root = ref<HTMLElement | null>(null)

/** Open the PR's group and scroll its row to the top of the list. */
async function reveal(key: string) {
  const group = groups.value.find(g => g.items.some(i => i.key === key))?.group
  if (group) collapsed.value = { ...collapsed.value, [group]: false }
  await nextTick()
  root.value?.querySelector(`[data-my-pr-key="${CSS.escape(key)}"]`)?.scrollIntoView({ block: 'start' })
}

defineExpose({ reveal })

const GROUP_ICON = { attention: AlertCircle, waiting: Clock } as const
const GROUP_ICON_CLASS = { attention: 'text-destructive', waiting: 'text-warning' } as const
</script>

<template>
  <div ref="root" class="@container/list flex flex-col gap-4">
    <div
      v-if="groups.length === 0"
      class="flex flex-wrap items-center gap-x-2 gap-y-1 rounded-lg border border-dashed border-border/60 px-3 py-3 text-xs text-muted-foreground"
      role="status"
    >
      <SearchX class="h-4 w-4 shrink-0" :stroke-width="1.75" aria-hidden="true" />
      <span v-if="query.trim()">{{ t('prInbox.mine.emptySearch') }}</span>
      <template v-if="hiddenDrafts > 0">
        <span>{{ t('prInbox.mine.draftsHidden', { count: hiddenDrafts }, hiddenDrafts) }}</span>
        <button type="button" class="font-medium text-primary hover:underline cursor-pointer" @click="emit('show-drafts')">
          {{ t('prInbox.mine.showDraftsAction') }}
        </button>
      </template>
    </div>

    <section
      v-for="{ group, items: groupItems } in groups"
      :key="group"
      class="flex flex-col gap-1.5"
      :data-my-pr-group="group"
    >
      <InboxGroupHeader
        :label="t(`prInbox.mine.sessionGroups.${group}`)"
        :count="groupItems.length"
        :collapsed="isCollapsed(group)"
        @toggle="toggleGroup(group)"
      >
        <template #icon>
          <component :is="GROUP_ICON[group]" class="h-3.5 w-3.5 shrink-0" :class="GROUP_ICON_CLASS[group]" :stroke-width="1.75" />
        </template>
      </InboxGroupHeader>

      <InboxList v-if="!isCollapsed(group)">
        <MyPrCard
          v-for="(item, i) in groupItems"
          :key="item.key"
          :data-my-pr-key="item.key"
          class="scroll-mt-9"
          :item="item"
          :seen="seen"
          :now="now"
          :density="density"
          :show-bots="showBots"
          :show-account="showAccount"
          :session-status="sessionStatus(item)"
          :starting="startingKeys.has(item.key)"
          :selected="selectedKey === item.key"
          :index="i"
          @open="emit('open', item)"
          @select="emit('select', item)"
          @action="emit('action', item)"
          @menu="(x, y) => emit('menu', item, x, y)"
        />
      </InboxList>
    </section>
  </div>
</template>
