<script setup lang="ts">
// Slack Threads pane of the web layout: the shared SlackSidebar /
// SlackThreadPane over the controller's slackStore. Rename, project,
// re-translate, refresh, replies, "+ New" (add by link) and the linked
// sessions (open, unlink, "New session from this thread": useWebLinks) go to
// the Host; what the web cannot do (delete, customers, reply translation) is
// not shown.
import { computed, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { RotateCw, Slack } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import DetailEmpty from '@/components/listDetail/DetailEmpty.vue'
import { usePlatform } from '@/lib/platform'
import { provideListPane } from '@/composables/useListPane'
import { useToast } from '@/composables/useToast'
import {
  SLACK_NO_PROJECT,
  defaultSlackListView,
  matchesSlackView,
  slackActivityCounts,
  type SlackListView,
} from '@/lib/slackListView'
import { projectOptions as allProjectOptions, projectOptionsForIds } from '@/lib/projectOptions'
import SlackSidebar from '@/components/slack/SlackSidebar.vue'
import SlackThreadPane from '@/components/slack/SlackThreadPane.vue'
import SlackAddDialogView from '@/components/slack/SlackAddDialogView.vue'
import { linkReference } from '@/lib/linkReference'
import { clearSlackFilters } from '@/lib/slackListView'
import type { AddSlackThreadResult, SlackThreadRunLink } from '@/stores/slackThreads'
import { FEATURE_SLACK_ACTIONS, hostHas } from '../../protocol'
import { useControllerSession } from '../../session'
import { createSlackSource } from '../sources/slack'
import { useWebLinks } from '../useWebLinks'
import type { PaneProps, PaneEmits } from '../panes'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

provideListPane('slack', { autoHide: true })

const { t, te } = useI18n()
const { toast } = useToast()
const platform = usePlatform()
const session = useControllerSession()
const { slackStore, runStore } = session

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
const errorLine = computed(() => slackStore.state.error ?? (slackStore.state.loadFailed ? t('controller.data.loadFailed') : null))

const projectName = (id: string) => runStore.state.projectList.find((p) => p.id === id)?.name

/** Projects of the filter menu: those with threads, plus the one filtered on. */
const filterOptions = computed(() => {
  const ids = new Set<string>()
  for (const th of threads.value) if (th.projectId) ids.add(th.projectId)
  const scoped = listView.value.project
  if (scoped && scoped !== SLACK_NO_PROJECT) ids.add(scoped)
  return projectOptionsForIds(ids, projectName)
})
const pickerOptions = computed(() => allProjectOptions(runStore.state.projectList))
/** Rename, project and re-translate need `slack_actions` (an older Host refuses them), as on the phone. */
const canAct = computed(() => hostHas(session.hostFeatures.value, FEATURE_SLACK_ACTIONS))

// ── Detail state ─────────────────────────────────────────────────────────────

const detail = computed(() => source.detail.value)
const showOriginal = ref(false)
const openedNewCount = ref(0)
const renaming = ref(false)

function select(id: string) {
  const row = threads.value.find((th) => th.id === id)
  openedNewCount.value = row?.newCount ?? 0
  renaming.value = false
  slackStore.get(id)
}

/** The detail side with no thread to show: loading the picked one, its load
 * failed, the list failed, or nothing picked yet. Always offers the list back. */
const emptyRetry = computed(
  () => (!!slackStore.state.detailId && slackStore.state.detailFailed) || slackStore.state.loadFailed,
)
const emptyText = computed(() => {
  if (emptyRetry.value) return t('controller.data.loadFailed')
  if (slackStore.state.detailId) return t('common.loading')
  return t('slackThread.noSelection')
})

// ── Linked sessions ─────────────────────────────────────────────────────────

const links = useWebLinks('slack')
/** The open thread's linked sessions, as the header's Sessions menu wants them. */
const threadLinks = computed<SlackThreadRunLink[]>(() => {
  const id = detail.value?.id
  return id ? links.linksOf(id).map((l) => ({ ...l, threadId: id })) : []
})
watch(
  () => [detail.value?.id ?? null, links.enabled.value] as const,
  ([id]) => links.load(id),
  { immediate: true },
)

function newSession() {
  const v = detail.value
  if (!v) return
  const text = linkReference('slack', v.id, v.title.trim() || t('slackThread.untitled'))
  void links.newSession(v.id, v.projectId, text, t('slackThread.links.needProject'))
}

// ── Add dialog ──────────────────────────────────────────────────────────────

const addOpen = ref(false)
const addProjectId = computed(() =>
  listView.value.project && listView.value.project !== SLACK_NO_PROJECT ? listView.value.project : null,
)

function newMsgId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random().toString(36).slice(2)}`
}

/** One id per opening of the dialog: a re-send after a lost ack adds it once. */
let addMsgId = newMsgId()
watch(addOpen, (open) => {
  if (open) addMsgId = newMsgId()
})

/** The Host's add. A refusal rejects with its code where the Slack wording
 * knows it (the dialog words it like the desktop), else with the sentence. */
async function addThread(url: string, projectId: string | null): Promise<AddSlackThreadResult> {
  const existed = new Set(threads.value.map((th) => th.id))
  const { id, reason } = await slackStore.addThread(url, projectId, addMsgId)
  if (!id) {
    const code = reason ?? 'failed'
    throw new Error(te(`slackThread.errors.${code}`) ? `${code}: ` : (slackStore.state.error ?? code))
  }
  return { id, status: existed.has(id) ? 'existing' : 'created', fetchStatus: 'pending' }
}

function onAdded(res: AddSlackThreadResult) {
  addOpen.value = false
  if (res.status === 'existing') toast.info(t('slackThread.add.existing'))
  else toast.success(t('slackThread.add.added'))
  // Make sure the new row is visible under the current filters.
  listView.value = clearSlackFilters(listView.value)
  select(res.id)
}

/** A refused action: the store has already put it into words. */
function refused() {
  toast.error(slackStore.state.error ?? t('controller.data.errors.failed'))
}

async function commitRename(title: string) {
  renaming.value = false
  const v = detail.value
  if (!v || !title || title === v.title) return
  if (!(await slackStore.rename(v.id, title))) refused()
}

async function setProject(projectId: string | null) {
  const v = detail.value
  if (!v || projectId === v.projectId) return
  if (!(await slackStore.setProject(v.id, projectId))) refused()
}

async function retranslate() {
  const v = detail.value
  if (v && !(await slackStore.retranslate(v.id))) refused()
}

const copiedId = ref(false)
async function copyId() {
  const id = detail.value?.id
  if (!id) return
  try {
    await navigator.clipboard.writeText(id)
    copiedId.value = true
    setTimeout(() => (copiedId.value = false), 1500)
    toast.success(t('item.idCopied'))
  } catch {
    /* clipboard unavailable */
  }
}

/** Rejects on a refusal, so the composer keeps the draft and shows why. */
async function onSend(threadId: string, text: string): Promise<void> {
  if (!(await slackStore.reply(threadId, text))) throw new Error(slackStore.state.error ?? t('controller.data.errors.failed'))
}

/** The thread the surface asks for (`?id=`: a reload, a restored tab). */
const surfaceId = computed(() => {
  const id = props.surface.kind === 'surface' ? props.surface.params?.id : undefined
  return typeof id === 'string' && id ? id : null
})

// The picked thread goes into the surface params (and the URL), so a reload
// keeps it.
watch(
  () => slackStore.state.detailId,
  (id) => {
    if (!id || id === surfaceId.value || props.surface.kind !== 'surface') return
    emit('set-params', { ...props.surface.params, id })
  },
)

// ── Load ─────────────────────────────────────────────────────────────────────

onMounted(() => {
  if (slackStore.state.threads === null && !slackStore.state.loadFailed) {
    slackStore.load()
  }
})
watch(
  surfaceId,
  (id) => {
    if (id && id !== slackStore.state.detailId) select(id)
  },
  { immediate: true },
)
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
      :project-options="filterOptions"
      :error="errorLine"
      :pinned="false"
      :embedded="true"
      :reloading="false"
      :can-add="canAct"
      @select="select"
      @add="addOpen = true"
      @retry="slackStore.load()"
      @reload="slackStore.load()"
    />

    <SlackThreadPane
      v-if="detail"
      :view="detail"
      :links="threadLinks"
      :progress="null"
      :show-original="showOriginal"
      :new-count="openedNewCount"
      :renaming="renaming"
      :refreshing="slackStore.state.detailRefreshing"
      :copied-id="copiedId"
      :project-options="canAct ? pickerOptions : undefined"
      :customer-mgr="null"
      :on-send="onSend"
      :can-rename="canAct"
      :can-delete="false"
      :can-retranslate="canAct"
      :show-sessions="links.enabled.value"
      @start-rename="renaming = true"
      @commit-rename="commitRename"
      @cancel-rename="renaming = false"
      @toggle-original="showOriginal = !showOriginal"
      @refresh="slackStore.state.detailId && slackStore.refresh(slackStore.state.detailId)"
      @retranslate="retranslate"
      @open-in-slack="detail?.threadUrl && platform.openExternal(detail.threadUrl)"
      @copy-id="copyId"
      @set-project="setProject"
      @open-run="links.open"
      @unlink-run="(link) => links.unlink(detail?.id, link)"
      @new-session="newSession"
    />

    <DetailEmpty v-else :icon="Slack" :text="emptyText">
      <Button
        v-if="emptyRetry"
        variant="outline"
        size="xs"
        class="mt-2"
        @click="slackStore.state.detailId ? slackStore.get(slackStore.state.detailId) : slackStore.load()"
      >
        <RotateCw class="h-3 w-3" :stroke-width="1.75" />
        {{ t('slackThread.banner.retry') }}
      </Button>
    </DetailEmpty>

    <SlackAddDialogView
      :open="addOpen"
      :default-project-id="addProjectId"
      :project-options="pickerOptions"
      :no-token="false"
      :can-open-mcp="false"
      :add="addThread"
      @close="addOpen = false"
      @added="onAdded"
    />
  </div>
</template>
