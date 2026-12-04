<script setup lang="ts">
/**
 * PR Inbox pane for the Remote Control desktop layout (T4).
 * A web-adapted version of PrInboxView: same shared components, no Tauri.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import type { PaneEmits, PaneProps } from '../panes'
import { paneKeyOf } from '@/lib/remoteDesktop/surfaceHash'
import { useControllerSession } from '@/controller/session'
import { createPrInboxSource } from '../sources/inbox'
import type { PrInboxItem } from '@/stores/prInbox'
import { groupPrInbox } from '@/lib/prInboxGroups'
import { ambiguousRepoNames, makeBotPredicate } from '@/lib/prInboxFilters'

/** Use the wire key when available (lowercase); fall back to reconstructed. */
function itemKey(item: PrInboxItem): string {
  return item.key ?? `${item.owner.toLowerCase()}/${item.repo.toLowerCase()}#${item.number}`
}
import PrInboxCard from '@/components/prInbox/PrInboxCard.vue'
import InboxGroupHeader from '@/components/inbox/InboxGroupHeader.vue'
import InboxList from '@/components/inbox/InboxList.vue'
import { Button, Skeleton, Banner, PageHeader } from '@/components/ui'
import {
  RefreshCw, Sparkles, GitPullRequest, Folder, BookMarked, CircleDashed,
} from 'lucide-vue-next'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const session = useControllerSession()
const source = createPrInboxSource(session.prStore)

const paneKey = computed(() => paneKeyOf(props.surface))
const now = Date.now()

const items = computed(() => source.items.value ?? [])

const grouped = computed(() => groupPrInbox(items.value, {
  groupBy: 'project',
  hideBots: false,
  isBot: makeBotPredicate([]),
}))

const ambiguousRepos = computed(() => ambiguousRepoNames(items.value))
const collapsed = ref<Set<string>>(new Set())

function toggleGroup(key: string) {
  const next = new Set(collapsed.value)
  if (next.has(key)) next.delete(key)
  else next.add(key)
  collapsed.value = next
}

function runStatus(item: PrInboxItem): string | null {
  return item.existing_run_status ?? null
}

function isBusy(item: PrInboxItem): boolean {
  return !!source.busyKeys.value[itemKey(item)]
}

async function reviewPr(item: PrInboxItem) {
  const key = itemKey(item)
  const runId = await source.review(key)
  if (runId && item.project_id) emit('open-session', runId, item.project_id)
  else if (runId) emit('open-session', runId)
}

async function openRun(item: PrInboxItem) {
  if (item.existing_run_id) {
    emit('open-session', item.existing_run_id, item.project_id ?? undefined)
  }
}

function groupLabel(group: { kind: string; label: string }): string {
  if (group.kind === 'unmapped') return t('prInbox.notInDevdyGroup')
  if (group.kind === 'bots') return t('prInbox.botsGroup')
  return group.label
}
</script>

<template>
  <section class="flex h-full min-h-0 flex-col" :data-pane-key="paneKey">
    <PageHeader :title="t('prInbox.title')">
      <template #actions>
        <Button
          variant="outline"
          size="icon"
          :disabled="source.loading.value"
          :title="t('common.refresh')"
          :aria-label="t('common.refresh')"
          @click="source.refresh()"
        >
          <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': source.loading.value }" :stroke-width="1.75" />
        </Button>
      </template>
    </PageHeader>

    <div class="flex-1 overflow-auto p-3 @[40rem]/screen:p-6 @container/screen">
      <Banner v-if="source.error.value" tone="destructive" class="mb-4">{{ source.error.value }}</Banner>

      <div v-if="source.loading.value && items.length === 0" class="flex flex-col gap-2">
        <Skeleton v-for="i in 5" :key="i" class="h-20 rounded-lg" />
      </div>

      <div
        v-else-if="items.length === 0 && !source.error.value"
        class="flex h-full min-h-80 flex-col items-center justify-center text-center"
      >
        <div class="mb-4 flex h-12 w-12 items-center justify-center rounded-xl bg-muted">
          <GitPullRequest class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
        </div>
        <p class="text-sm font-medium">{{ t('prInbox.emptyTitle') }}</p>
      </div>

      <div v-else class="@container/list flex flex-col gap-5">
        <section v-for="group in grouped.groups" :key="group.key" class="flex flex-col gap-2">
          <InboxGroupHeader
            v-if="grouped.groups.length > 1 || group.kind !== 'all'"
            :label="groupLabel(group)"
            :count="group.items.length"
            :collapsed="collapsed.has(group.key)"
            @toggle="toggleGroup(group.key)"
          >
            <template #icon>
              <CircleDashed v-if="group.kind === 'unmapped'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
              <Sparkles v-else-if="group.kind === 'bots'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
              <BookMarked v-else-if="group.kind === 'normal'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
              <Folder v-else class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
            </template>
          </InboxGroupHeader>
          <InboxList v-if="!collapsed.has(group.key)">
            <PrInboxCard
              v-for="item in group.items"
              :key="itemKey(item)"
              :data-inbox-key="itemKey(item)"
              :item="item"
              density="comfortable"
              :show-owner="ambiguousRepos.has(item.repo.toLowerCase())"
              :is-bot="item.author_is_bot"
              :run-status="runStatus(item)"
              :reviewing="isBusy(item)"
              :now="now"
              @review="reviewPr"
              @open-run="openRun"
            />
          </InboxList>
        </section>
      </div>
    </div>
  </section>
</template>
