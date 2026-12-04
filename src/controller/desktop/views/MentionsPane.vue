<script setup lang="ts">
/**
 * GitHub Mentions pane for the Remote Control desktop layout (T4).
 * A web-adapted version of GithubMentionsView: same shared components, no Tauri.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import type { PaneEmits, PaneProps } from '../panes'
import { paneKeyOf } from '@/lib/remoteDesktop/surfaceHash'
import { useControllerSession } from '@/controller/session'
import { createMentionsSource } from '../sources/inbox'
import {
  checkStatusOf,
  groupMentions,
  splitByCategory,
  MENTION_CATEGORIES,
  type MentionCategory,
  type MentionGroup,
  type MentionItem,
} from '@/lib/mentionGroups'
import { usePlatform } from '@/lib/platform'
import MentionCard from '@/components/githubMentions/MentionCard.vue'
import InboxGroupHeader from '@/components/inbox/InboxGroupHeader.vue'
import InboxList from '@/components/inbox/InboxList.vue'
import { Button, Skeleton, Banner, PageHeader, SegmentedControl } from '@/components/ui'
import {
  AtSign, RefreshCw, Reply, Info, CheckCheck,
  Folder, CircleDashed,
} from 'lucide-vue-next'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const platform = usePlatform()
const session = useControllerSession()
const source = createMentionsSource(session.mentionsStore)

const paneKey = computed(() => paneKeyOf(props.surface))

const items = computed(() => source.items.value ?? [])
const tab = ref<MentionCategory>('reply')
const collapsed = ref<Set<string>>(new Set())

const split = computed(() => splitByCategory(items.value))
const groups = computed(() => groupMentions(split.value[tab.value], 'project'))

const CATEGORY_ICONS = { reply: Reply, fyi: Info, done: CheckCheck } as const
const tabOptions = computed(() => MENTION_CATEGORIES.map(c => ({
  value: c,
  label: `${t(`githubMentions.tab.${c}`)} · ${split.value[c].length}`,
  icon: CATEGORY_ICONS[c],
  title: t(`githubMentions.tab.${c}Hint`),
})))

function runStatus(item: MentionItem): string | null {
  return item.existing_run_status ?? null
}

function checkStatus(item: MentionItem) {
  return checkStatusOf(item, runStatus(item))
}

function isBusy(item: MentionItem): boolean {
  return !!source.busyKeys.value[item.key]
}

function groupLabel(g: MentionGroup): string {
  if (g.unmapped) return t('githubMentions.notInDevdyGroup')
  return g.label ?? ''
}

function toggleGroup(key: string) {
  const next = new Set(collapsed.value)
  if (next.has(key)) next.delete(key)
  else next.add(key)
  collapsed.value = next
}

function openMention(item: MentionItem) {
  const url = item.trigger?.html_url || item.html_url
  platform.openExternal(url)
}

async function checkMention(item: MentionItem) {
  const status = checkStatus(item)
  if (status === 'running' || status === 'done') {
    if (item.existing_run_id) {
      emit('open-session', item.existing_run_id, item.project_id ?? undefined)
    }
    return
  }
  if (status !== 'none') return
  const runId = await source.checkStart(item.key)
  if (runId && item.project_id) emit('open-session', runId, item.project_id)
  else if (runId) emit('open-session', runId)
}
</script>

<template>
  <section class="flex h-full min-h-0 flex-col" :data-pane-key="paneKey">
    <PageHeader :title="t('githubMentions.title')">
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
          <AtSign class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
        </div>
        <p class="text-sm font-medium">{{ t('githubMentions.emptyTitle') }}</p>
      </div>

      <div v-else class="@container/list flex flex-col gap-5">
        <div class="flex flex-wrap items-center gap-3">
          <SegmentedControl
            :model-value="tab"
            :options="tabOptions"
            :stretch="false"
            @update:model-value="(v) => { tab = v as MentionCategory }"
          />
        </div>

        <p v-if="split[tab].length === 0" class="flex items-center gap-2 text-xs text-muted-foreground">
          {{ t(`githubMentions.tabEmpty.${tab}`, { days: 3 }) }}
        </p>

        <section v-for="g in groups" :key="g.key" class="flex flex-col gap-2">
          <InboxGroupHeader
            v-if="groups.length > 1"
            :label="groupLabel(g)"
            :count="g.items.length"
            :collapsed="collapsed.has(g.key)"
            @toggle="toggleGroup(g.key)"
          >
            <template #icon>
              <CircleDashed v-if="g.unmapped" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
              <Folder v-else class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
            </template>
          </InboxGroupHeader>
          <InboxList v-if="!collapsed.has(g.key)">
            <MentionCard
              v-for="(item, i) in g.items"
              :key="item.key"
              :data-inbox-key="item.key"
              :item="item"
              :check-status="checkStatus(item)"
              :starting="isBusy(item)"
              :run-status="runStatus(item)"
              :index="i"
              @check="checkMention"
              @open="openMention"
            />
          </InboxList>
        </section>
      </div>
    </div>
  </section>
</template>
