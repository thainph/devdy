<script setup lang="ts">
/**
 * Slack Threads pane for the Remote Control desktop layout. Shows the thread
 * sidebar on the left and the thread detail pane on the right, using the same
 * shared components as the desktop SlackThreadsWindow — but driven by the
 * controller's slackStore instead of Tauri IPC.
 *
 * Customer management and auto-translate are unavailable on the web.
 * Unsupported desktop actions (delete, new session, rename, MCP settings) are
 * handled silently — SlackThreadHeader shows them but they are no-ops here until
 * those features are added.
 */
import { computed, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { usePlatform } from '@/lib/platform'
import { provideListPane } from '@/composables/useListPane'
import {
  defaultSlackListView,
  matchesSlackView,
  slackActivityCounts,
  type SlackListView,
} from '@/lib/slackListView'
import SlackSidebar from '@/components/slack/SlackSidebar.vue'
import SlackThreadPane from '@/components/slack/SlackThreadPane.vue'
import { useControllerSession } from '../../session'
import { createSlackSource } from '../sources/slack'
import type { PaneProps, PaneEmits } from '../panes'

defineProps<PaneProps>()
defineEmits<PaneEmits>()

provideListPane('slack', { autoHide: true })

const { t } = useI18n()
const platform = usePlatform()
const session = useControllerSession()
const slackStore = session.slackStore

const source = createSlackSource(slackStore)

// ── Sidebar state ────────────────────────────────────────────────────────────

const search = ref('')
const listView = ref<SlackListView>(defaultSlackListView())

const threads = computed(() => source.threads.value ?? [])

const visibleThreads = computed(() => {
  const now = Date.now()
  const detailId = slackStore.state.detailId
  return threads.value.filter((th) => matchesSlackView(th, listView.value, now, detailId))
})

const activityCounts = computed(() => slackActivityCounts(threads.value, listView.value))
const emptyStore = computed(() => threads.value.length === 0)
const errorLine = computed(() => slackStore.state.error ?? (slackStore.state.loadFailed ? t('common.loadFailed') : null))

// ── Detail state ─────────────────────────────────────────────────────────────

const detail = computed(() => source.detail.value)
const showOriginal = ref(false)
const openedNewCount = ref(0)

function select(id: string) {
  const row = threads.value.find((t) => t.id === id)
  openedNewCount.value = row?.newCount ?? 0
  slackStore.get(id)
}

// ── Reply ────────────────────────────────────────────────────────────────────

async function onSend(threadId: string, text: string): Promise<boolean> {
  return slackStore.reply(threadId, text)
}

// ── Load ─────────────────────────────────────────────────────────────────────

onMounted(() => {
  if (slackStore.state.threads === null && !slackStore.state.loadFailed) {
    slackStore.load()
  }
})
</script>

<template>
  <div class="flex h-full min-h-0 w-full overflow-hidden" data-pane-key="slack">
    <SlackSidebar
      v-model:search="search"
      v-model:view="listView"
      :threads="visibleThreads"
      :counts="activityCounts"
      :empty-store="emptyStore"
      :selected-id="slackStore.state.detailId"
      :progress="{}"
      :project-options="[]"
      :error="errorLine"
      :pinned="false"
      :embedded="true"
      :reloading="false"
      @select="select"
      @add="() => {}"
      @retry="slackStore.load()"
      @toggle-pin="() => {}"
      @dock="() => {}"
      @reload="slackStore.load()"
    />

    <SlackThreadPane
      v-if="detail"
      :view="detail"
      :links="[]"
      :progress="null"
      :show-original="showOriginal"
      :new-count="openedNewCount"
      :renaming="false"
      :refreshing="slackStore.state.detailRefreshing"
      :copied-id="false"
      :project-options="[]"
      :customer-mgr="null"
      :on-send="onSend"
      @start-rename="() => {}"
      @commit-rename="() => {}"
      @cancel-rename="() => {}"
      @toggle-original="showOriginal = !showOriginal"
      @refresh="slackStore.state.detailId && slackStore.refresh(slackStore.state.detailId)"
      @retranslate="() => {}"
      @open-in-slack="detail?.threadUrl && platform.openExternal(detail.threadUrl)"
      @open-mcp="() => {}"
      @open-run="() => {}"
      @unlink-run="() => {}"
      @new-session="() => {}"
      @copy-id="() => {}"
      @delete="() => {}"
      @set-project="() => {}"
    />

    <div v-else-if="!slackStore.state.loadFailed" class="flex flex-1 items-center justify-center">
      <p class="text-sm text-muted-foreground">{{ t('slackThread.noSelection') }}</p>
    </div>
  </div>
</template>
