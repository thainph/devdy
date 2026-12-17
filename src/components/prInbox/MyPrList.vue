<script setup lang="ts">
// "My PRs" list: 4 collapsible groups (action / ready / waiting / draft),
// each in an InboxGroupHeader + InboxList frame. Props-only — no Tauri, no
// Pinia. Reused by the desktop view and by W4 on the web controller.
// Container query @container/list (set here) lets rows size themselves.
import { computed, nextTick, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import type { MyPrItem, MyPrGroup, MyPrsSeen } from '@/lib/myPrs'
import { groupMyPrs, hiddenDraftCount } from '@/lib/myPrs'
import InboxGroupHeader from '@/components/inbox/InboxGroupHeader.vue'
import InboxList from '@/components/inbox/InboxList.vue'
import MyPrRow from './MyPrRow.vue'
import {
  AlertCircle, CheckCircle, Clock, CircleDashed, SearchX,
} from 'lucide-vue-next'

const props = defineProps<{
  items: MyPrItem[]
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

// Collapsible group state — keyed by group id
const collapsed = ref<Partial<Record<MyPrGroup, boolean>>>({})

function isCollapsed(group: MyPrGroup): boolean {
  return collapsed.value[group] ?? false
}

function toggleGroup(group: MyPrGroup) {
  collapsed.value = { ...collapsed.value, [group]: !isCollapsed(group) }
}

// Groups (filtered + ordered)
const groups = computed(() =>
  groupMyPrs(props.items, { query: props.query, showDrafts: props.showDrafts }),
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

const GROUP_ICON = {
  action: AlertCircle,
  ready: CheckCircle,
  waiting: Clock,
  draft: CircleDashed,
} as const

const GROUP_ICON_CLASS = {
  action: 'text-destructive',
  ready: 'text-success',
  waiting: 'text-warning',
  draft: 'text-muted-foreground',
} as const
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
    >
      <InboxGroupHeader
        :label="t(`prInbox.mine.groups.${group}`)"
        :count="groupItems.length"
        :collapsed="isCollapsed(group)"
        @toggle="toggleGroup(group)"
      >
        <template #icon>
          <component
            :is="GROUP_ICON[group]"
            class="h-3.5 w-3.5 shrink-0"
            :class="GROUP_ICON_CLASS[group]"
            :stroke-width="1.75"
          />
        </template>
      </InboxGroupHeader>

      <InboxList v-if="!isCollapsed(group)">
        <MyPrRow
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
          :expanded="expandedKey === item.key"
          :index="i"
          @toggle="emit('toggle', item.key)"
          @open="url => emit('open', url)"
        />
      </InboxList>
    </section>
  </div>
</template>
