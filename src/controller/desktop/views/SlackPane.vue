<script setup lang="ts">
// Slack Threads pane of the web layout: the shared SlackSidebar /
// SlackThreadPane over the controller's slackStore, behaving like the desktop's
// SlackThreadsWindow. Search, rename, project, re-translate, refresh, delete,
// replies (with the Vietnamese → English translation), customers, "+ New" (add
// by link), "+ Todo" and the linked sessions (open, unlink, "New session from
// this thread": useWebLinks) go to the Host. With host feature `slack_parity`
// the Host also pushes the list, the open thread and job progress as they
// change (the desktop's `slack-threads://changed` / `progress` events);
// `slack_files` hands over the thread's downloaded images. What an older Host
// cannot do is hidden; its list is searched here. Discord threads are
// read-only, and only a Host with `discord_threads` takes their links.
//
// URL params (the surface's): `id` (the open thread), `projectId` (the
// sidebar's project filter), `add=1` (open the add dialog).
import { computed, onBeforeUnmount, onMounted, provide, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ListPlus, RotateCw, Slack } from 'lucide-vue-next'
import { Banner, Button } from '@/components/ui'
import DetailEmpty from '@/components/listDetail/DetailEmpty.vue'
import { PLATFORM_KEY, usePlatform } from '@/lib/platform'
import { provideListPane } from '@/composables/useListPane'
import { useToast } from '@/composables/useToast'
import { useConfirm } from '@/composables/useConfirm'
import {
  SLACK_NO_PROJECT,
  clearSlackFilters,
  defaultSlackListView,
  inSlackSource,
  matchesSlackView,
  parseSlackSort,
  settleSlackSource,
  slackActivityCounts,
  type SlackListView,
} from '@/lib/slackListView'
import { projectOptions as allProjectOptions, projectOptionsForIds } from '@/lib/projectOptions'
import { errorCode } from '@/lib/slackTypes'
import { errorKey } from '@/lib/slackTextKeys'
import type { ThreadProvider } from '@/lib/providerOf'
import { checkLinkWithProvider } from '@/lib/slackThreadUtils'
import { createRequestGuard } from '@/lib/requestGuard'
import { createRetryMsgId, type RetryMsgId } from '@/lib/remoteDesktop/retryMsgId'
import { matchesSlackQuery, slackRefusal, webImageSrc } from '@/lib/remoteDesktop/slackWeb'
import type { TodoPrefill } from '@/lib/focus'
import SlackSidebar from '@/components/slack/SlackSidebar.vue'
import SlackThreadPane from '@/components/slack/SlackThreadPane.vue'
import SlackAddDialogView from '@/components/slack/SlackAddDialogView.vue'
import { useSlackText } from '@/components/slack/useSlackText'
import { linkReference } from '@/lib/linkReference'
import type { AddSlackThreadResult, SlackThreadRunLink } from '@/stores/slackThreads'
import { FEATURE_DATA, FEATURE_DISCORD_THREADS, FEATURE_SLACK_ACCOUNTS, FEATURE_SLACK_ACTIONS, FEATURE_SLACK_FILES, FEATURE_SLACK_PARITY, hostHas } from '../../protocol'
import { useControllerSession } from '../../session'
import { createSlackSource, fetchableImages, mapThreadSummary } from '../sources/slack'
import { useWebLinks } from '../useWebLinks'
import WebTodoCaptureModal from '../WebTodoCaptureModal.vue'
import type { PaneProps, PaneEmits } from '../panes'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

provideListPane('slack', { autoHide: true })

const { t, te } = useI18n()
const { toast } = useToast()
const { confirm } = useConfirm()
const { errorText } = useSlackText()
const session = useControllerSession()
const { slackStore, runStore } = session

// Fetched images (`blob:`) and public https avatars load; a Host path never does.
const platform = usePlatform()
provide(PLATFORM_KEY, { ...platform, resolveFileSrc: webImageSrc })

const source = createSlackSource(slackStore)

/** Rename, project and re-translate need `slack_actions` (an older Host refuses them), as on the phone. */
const canAct = computed(() => hostHas(session.hostFeatures.value, FEATURE_SLACK_ACTIONS))
/** Search, delete, live updates, reply translation, customers, the richer fields. */
const parity = computed(() => hostHas(session.hostFeatures.value, FEATURE_SLACK_PARITY))
const canFiles = computed(() => hostHas(session.hostFeatures.value, FEATURE_SLACK_FILES))
const hasDiscord = computed(() => hostHas(session.hostFeatures.value, FEATURE_DISCORD_THREADS))
const canTranslate = computed(() => canAct.value && hostHas(session.hostFeatures.value, FEATURE_SLACK_ACCOUNTS))
const canTodo = computed(() => hostHas(session.hostFeatures.value, FEATURE_DATA))

/** The surface's string param `key`, or null. */
function param(key: string): string | null {
  const v = props.surface.kind === 'surface' ? props.surface.params?.[key] : undefined
  return typeof v === 'string' && v ? v : null
}

// ── Wording ─────────────────────────────────────────────────────────────────

/** A Host refusal as the shared components take it (`"<code>: "` when the
 * desktop words that code, else the controller's sentence). */
function refusal(reason: string | null, provider: ThreadProvider = openProvider()): string {
  return slackRefusal(
    reason,
    (code) => errorKey(code, provider, te) !== null,
    slackStore.state.error ?? t('controller.data.errors.failed'),
  )
}

/** Where the open thread lives. */
function openProvider(): ThreadProvider {
  return slackStore.providerOfThread(slackStore.state.detailId)
}

/** A Host refusal about the open thread, in the desktop's words. */
function refusalText(reason: string | null): string {
  const raw = refusal(reason)
  const { code, detail } = errorCode(raw)
  return code ? errorText(code, detail, openProvider()) : raw
}

// ── Sidebar state ────────────────────────────────────────────────────────────

const search = ref(slackStore.state.query)
/** Activity / project / sort / source (lib/slackListView); only the sort is remembered, as on the desktop. */
const SORT_KEY = 'slackThreads.order'
function loadSort() {
  try {
    return parseSlackSort(localStorage.getItem(SORT_KEY))
  } catch {
    return parseSlackSort(null)
  }
}
const listView = ref<SlackListView>({ ...defaultSlackListView(), sort: loadSort(), project: param('projectId') ?? '' })
watch(
  () => listView.value.sort,
  (sort) => {
    try {
      localStorage.setItem(SORT_KEY, sort)
    } catch {
      /* storage unavailable */
    }
  },
)
/** The project filter as a concrete project id (for Add), else null. */
const scopedProject = computed(() =>
  listView.value.project && listView.value.project !== SLACK_NO_PROJECT ? listView.value.project : null,
)

// The Host searches (titles, channels, workspaces and message text, as the
// desktop); an older Host lists everything and the rows are searched here.
let searchTimer: ReturnType<typeof setTimeout> | null = null
watch(search, (q) => {
  if (searchTimer) clearTimeout(searchTimer)
  if (parity.value) searchTimer = setTimeout(() => slackStore.load(q), 250)
})

const threads = computed(() => {
  const rows = slackStore.state.threads ?? []
  const local = parity.value ? rows : rows.filter((r) => matchesSlackQuery(r, search.value))
  return local.map(mapThreadSummary)
})

const visibleThreads = computed(() => {
  const now = Date.now()
  const detailId = slackStore.state.detailId
  return threads.value.filter((th) => matchesSlackView(th, listView.value, now, detailId))
})

/** Both Slack and Discord threads exist: the source filter and the row labels show. */
const hasMultipleSources = computed(() => slackStore.state.sources.length > 1)
watch(
  () => slackStore.state.sources,
  (sources) => (listView.value = settleSlackSource(listView.value, sources)),
)

const activityCounts = computed(() => slackActivityCounts(threads.value, listView.value))
/** Nothing yet (no search): the "nothing yet" hint rather than "no results". */
const emptyStore = computed(() => threads.value.length === 0 && !search.value.trim())
const errorLine = computed(() => slackStore.state.error ?? (slackStore.state.loadFailed ? t('controller.data.loadFailed') : null))

const projectName = (id: string) => runStore.state.projectList.find((p) => p.id === id)?.name

/** Projects of the filter menu: those with threads, plus the one filtered on. */
const filterOptions = computed(() => {
  const ids = new Set<string>()
  for (const th of threads.value) if (th.projectId) ids.add(th.projectId)
  if (scopedProject.value) ids.add(scopedProject.value)
  return projectOptionsForIds(ids, projectName)
})
const pickerOptions = computed(() => allProjectOptions(runStore.state.projectList))

// ── Detail state ─────────────────────────────────────────────────────────────

const detail = computed(() => source.detail.value)
const progress = computed(() => {
  const id = slackStore.state.detailId
  return id ? source.progress.value[id] ?? null : null
})

const SHOW_ORIGINAL_KEY = 'slackThreads.showOriginal'
function loadShowOriginal(): boolean {
  try {
    return localStorage.getItem(SHOW_ORIGINAL_KEY) === '1'
  } catch {
    return false
  }
}
const showOriginal = ref(loadShowOriginal())
function toggleShowOriginal() {
  showOriginal.value = !showOriginal.value
  try {
    localStorage.setItem(SHOW_ORIGINAL_KEY, showOriginal.value ? '1' : '0')
  } catch {
    /* storage unavailable */
  }
}

const openedNewCount = ref(0)
const renaming = ref(false)

/** `id|newest ts` the Host already marked seen (opening a thread marks it). */
const seen = new Set<string>()
function seenKey(): string | null {
  const d = slackStore.state.detail
  return d ? `${d.id}|${d.messages[d.messages.length - 1]?.ts ?? ''}` : null
}

function select(id: string) {
  const row = threads.value.find((th) => th.id === id)
  openedNewCount.value = row?.newCount ?? 0
  renaming.value = false
  slackStore.get(id)
}

/** A thread asked for by the URL or a link: the source filter must not hide its row. */
function openFromElsewhere(id: string) {
  const row = threads.value.find((th) => th.id === id)
  if (!row || !inSlackSource(row, listView.value.source)) listView.value = { ...listView.value, source: '' }
  select(id)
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

/** Re-reading the open thread failed: its last good copy stays, with why. */
const detailErrorLine = computed(() =>
  slackStore.state.detailError ? refusalText(slackStore.state.detailErrorCode) : null,
)

// Replies that arrived while the thread is open (a live push) are marked seen
// once it has been on screen for a second, as the desktop does: re-reading it
// marks it on the Host.
let seenTimer: ReturnType<typeof setTimeout> | null = null
watch(
  () => [slackStore.state.detail?.id ?? null, slackStore.state.detail?.new_count ?? 0, seenKey()] as const,
  ([id, newCount, key]) => {
    if (seenTimer) clearTimeout(seenTimer)
    seenTimer = null
    if (!id || !key) return
    if (newCount <= 0 || seen.has(key)) {
      seen.add(key)
      return
    }
    seenTimer = setTimeout(() => {
      if (slackStore.state.detail?.id !== id || seen.has(key)) return
      seen.add(key)
      slackStore.get(id)
    }, 1000)
  },
)

// An older Host pushes nothing: while the open thread's job runs, re-read it.
let pollTimer: ReturnType<typeof setInterval> | null = null
watch(
  () => !parity.value && !!slackStore.state.detail && ['pending', 'fetching', 'translating'].includes(slackStore.state.detail.fetch_status),
  (busy) => {
    if (pollTimer) clearInterval(pollTimer)
    pollTimer = null
    if (!busy) return
    pollTimer = setInterval(() => {
      const id = slackStore.state.detailId
      if (!id) return
      slackStore.get(id)
      slackStore.load()
    }, 3000)
  },
  { immediate: true },
)

// The thread's images (host feature `slack_files`), fetched as it opens.
watch(
  () => slackStore.state.detail,
  (d) => {
    if (d && canFiles.value) slackStore.fetchFiles(fetchableImages(d))
  },
  { immediate: true },
)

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

// ── "+ Todo" ────────────────────────────────────────────────────────────────

const todoOpen = ref(false)
const todoPrefill = computed<TodoPrefill>(() => {
  const v = detail.value
  return v ? { text: v.title, projectId: v.projectId, sourceUrl: v.threadUrl ?? undefined } : {}
})

// ── Add dialog ──────────────────────────────────────────────────────────────

const addOpen = ref(false)
const addProjectId = ref<string | null>(null)
const noToken = ref(false)
const noDiscordToken = ref(false)
const tokenGuard = createRequestGuard()

function openAdd(projectId?: string | null) {
  addProjectId.value = projectId !== undefined ? projectId : scopedProject.value
  addOpen.value = true
}

function newMsgId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random().toString(36).slice(2)}`
}

/** One id per opening of the dialog: a re-send after a lost ack adds it once. */
let addMsgId = newMsgId()
watch(addOpen, async (open) => {
  tokenGuard.cancel()
  if (!open) return
  addMsgId = newMsgId()
  // Each opening asks which tokens are set up (none for the link's service: the dialog warns).
  noToken.value = false
  noDiscordToken.value = false
  if (!parity.value) return
  const isCurrent = tokenGuard.begin()
  const tokens = await slackStore.tokens()
  if (!isCurrent()) return
  noToken.value = tokens.slack === 'none'
  noDiscordToken.value = tokens.discord === false
})

let addedProvider: ThreadProvider = 'slack'

/** The Host's add. A refusal rejects with its code where the Slack wording
 * knows it (the dialog words it like the desktop), else with the sentence. */
async function addThread(url: string, projectId: string | null): Promise<AddSlackThreadResult> {
  const existed = new Set(threads.value.map((th) => th.id))
  const { id, reason } = await slackStore.addThread(url, projectId, addMsgId)
  const provider = checkLinkWithProvider(url).provider ?? 'slack'
  if (!id) throw new Error(refusal(reason ?? 'failed', provider))
  addedProvider = provider
  return { id, status: existed.has(id) ? 'existing' : 'created', fetchStatus: 'pending' }
}

function onAdded(res: AddSlackThreadResult) {
  addOpen.value = false
  if (res.status === 'existing') toast.info(t('slackThread.add.existing'))
  else toast.success(t(addedProvider === 'discord' ? 'slackThread.add.addedDiscord' : 'slackThread.add.added'))
  // Make sure the new row is visible under the current filters.
  if (!visibleThreads.value.some((x) => x.id === res.id)) listView.value = clearSlackFilters(listView.value)
  select(res.id)
}

// ── Thread actions ──────────────────────────────────────────────────────────

async function commitRename(title: string) {
  renaming.value = false
  const v = detail.value
  if (!v || !title || title === v.title) return
  const { ok, reason } = await slackStore.renameThread(v.id, title)
  if (!ok) toast.error(t('slackThread.renameFailed', { error: refusalText(reason) }))
}

async function setProject(projectId: string | null) {
  const v = detail.value
  if (!v || projectId === v.projectId) return
  const { ok, reason } = await slackStore.setThreadProject(v.id, projectId)
  if (!ok) toast.error(refusalText(reason))
}

async function retranslate() {
  const v = detail.value
  if (v && !(await slackStore.retranslate(v.id))) toast.error(slackStore.state.error ?? t('controller.data.errors.failed'))
}

async function translateThread() {
  const v = detail.value
  if (!v) return
  const { ok, reason } = await slackStore.translateThread(v.id)
  if (!ok) toast.error(refusalText(reason))
}

async function removeThread() {
  const v = detail.value
  if (!v) return
  const ok = await confirm({
    title: t(openProvider() === 'discord' ? 'slackThread.confirm.deleteTitleDiscord' : 'slackThread.confirm.deleteTitle'),
    message: t('slackThread.confirm.deleteMessage'),
    confirmLabel: t('common.delete'),
  })
  if (!ok) return
  const res = await slackStore.remove(v.id)
  if (!res.ok) toast.error(refusalText(res.reason))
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

/** Per thread: the same `client_msg_id` for a retry of the same reply (posted
 * once even if the first ack was lost), a new one once it went through. */
const replyIds = new Map<string, RetryMsgId>()

/** Rejects on a refusal (`"<code>: "`), so the composer keeps the draft and
 * words it like the desktop. Once posted the Host refreshes the thread from
 * Slack: re-read it so it shows that job, and the new reply when it lands. */
async function onSend(threadId: string, text: string): Promise<void> {
  let ids = replyIds.get(threadId)
  if (!ids) replyIds.set(threadId, (ids = createRetryMsgId(newMsgId)))
  const { ok, reason } = await slackStore.postReply(threadId, text, ids.idFor(text))
  if (!ok) throw new Error(refusal(reason))
  ids.done()
  slackStore.reloadIfOpen(threadId)
}

/** The desktop's reply translation (Vietnamese → English), on the Host. */
function onTranslate(text: string): Promise<string> {
  return slackStore.translateReply(text, newMsgId())
}

/** Customers (desktop's customer manager): marked on the Host per workspace. */
const customerMgr = computed(() => {
  if (!parity.value) return null
  return {
    isCustomer: (teamId: string, userId: string) => slackStore.isCustomer(teamId, userId),
    mark: (_teamId: string, userId: string) => setCustomer(userId, true),
    unmark: (_teamId: string, userId: string) => setCustomer(userId, false),
  }
})

async function setCustomer(userId: string, mark: boolean): Promise<void> {
  const id = detail.value?.id
  if (!id) return
  const { ok, reason } = await slackStore.setCustomer(id, userId, mark)
  // The pane shows a rejection as `String(e)`: the desktop's plain text.
  if (!ok) return Promise.reject(refusalText(reason))
}

// ── Reload ──────────────────────────────────────────────────────────────────

const reloading = ref(false)
/** The ⋯ menu's Reload: the list and the open thread again. */
function reloadAll() {
  reloading.value = true
  slackStore.load()
  if (slackStore.state.detailId) slackStore.get(slackStore.state.detailId)
}
watch(
  () => slackStore.state.listLoading,
  (loading) => {
    if (!loading) reloading.value = false
  },
)

// ── URL ─────────────────────────────────────────────────────────────────────

/** The thread the surface asks for (`?id=`: a reload, a restored tab). */
const surfaceId = computed(() => param('id'))

// The picked thread goes into the surface params (and the URL), so a reload
// keeps it; a thread gone (deleted) leaves it.
watch(
  () => slackStore.state.detailId,
  (id) => {
    if (props.surface.kind !== 'surface' || id === surfaceId.value) return
    const next = { ...props.surface.params }
    if (id) next.id = id
    else if (surfaceId.value) delete next.id
    else return
    delete next.add
    emit('set-params', next)
  },
)

// `?projectId=` re-points the project filter; `?add=1` opens the add dialog.
watch(
  () => param('projectId'),
  (projectId, prev) => {
    if (projectId !== prev && projectId) listView.value = { ...listView.value, project: projectId }
  },
)
watch(
  () => param('add'),
  (add) => {
    if (add !== '1' || props.surface.kind !== 'surface') return
    openAdd(param('projectId'))
    const next = { ...props.surface.params }
    delete next.add
    emit('set-params', next)
  },
  { immediate: true },
)

// ── Load ─────────────────────────────────────────────────────────────────────

onMounted(() => {
  if (slackStore.state.threads === null && !slackStore.state.loadFailed) {
    slackStore.load(parity.value ? search.value : undefined)
  }
  if (parity.value && slackStore.state.customers === null) slackStore.loadCustomers()
})
watch(
  surfaceId,
  (id) => {
    if (id && id !== slackStore.state.detailId) openFromElsewhere(id)
  },
  { immediate: true },
)
onBeforeUnmount(() => {
  tokenGuard.dispose()
  for (const timer of [searchTimer, seenTimer]) if (timer) clearTimeout(timer)
  if (pollTimer) clearInterval(pollTimer)
})
</script>

<template>
  <div class="flex h-full min-h-0 w-full flex-col overflow-hidden" data-pane-key="slack">
    <!-- Re-reading the open thread failed: its last good copy stays on screen. -->
    <Banner
      v-if="detail && detailErrorLine"
      tone="destructive"
      class="shrink-0 items-center rounded-none border-x-0 border-t-0 px-4 text-xs"
      data-testid="slack-detail-error"
    >
      <p class="truncate" :title="detailErrorLine">{{ detailErrorLine }}</p>
      <template #actions>
        <Button variant="outline" size="xs" @click="slackStore.state.detailId && slackStore.get(slackStore.state.detailId)">
          <RotateCw class="h-3 w-3" :stroke-width="1.75" />
          {{ t('slackThread.banner.retry') }}
        </Button>
      </template>
    </Banner>

    <div class="relative flex min-h-0 flex-1">
      <SlackSidebar
        v-model:search="search"
        v-model:view="listView"
        :threads="visibleThreads"
        :counts="activityCounts"
        :empty-store="emptyStore"
        :selected-id="slackStore.state.detailId"
        :progress="source.progress.value"
        :project-options="filterOptions"
        :error="errorLine"
        :pinned="false"
        :embedded="true"
        :reloading="reloading"
        :can-add="canAct"
        :has-multiple-sources="hasMultipleSources"
        :accept-discord="hasDiscord"
        @select="select"
        @add="openAdd()"
        @retry="slackStore.load()"
        @reload="reloadAll"
      />

      <SlackThreadPane
        v-if="detail"
        :view="detail"
        :links="threadLinks"
        :progress="progress"
        :show-original="showOriginal"
        :new-count="openedNewCount"
        :renaming="renaming"
        :refreshing="slackStore.state.detailRefreshing"
        :copied-id="copiedId"
        :project-options="canAct ? pickerOptions : undefined"
        :customer-mgr="customerMgr"
        :on-send="onSend"
        :on-translate="parity ? onTranslate : undefined"
        :can-rename="canAct"
        :can-delete="parity"
        :can-retranslate="canAct"
        :can-translate="canTranslate"
        :show-sessions="links.enabled.value"
        @start-rename="renaming = true"
        @commit-rename="commitRename"
        @cancel-rename="renaming = false"
        @toggle-original="toggleShowOriginal"
        @refresh="slackStore.state.detailId && slackStore.refresh(slackStore.state.detailId)"
        @retranslate="retranslate"
        @translate-thread="translateThread"
        @open-in-slack="detail?.threadUrl && platform.openExternal(detail.threadUrl)"
        @copy-id="copyId"
        @delete="removeThread"
        @set-project="setProject"
        @open-run="links.open"
        @unlink-run="(link) => links.unlink(detail?.id, link)"
        @new-session="newSession"
      >
        <template v-if="canTodo" #add-todo>
          <Button
            variant="outline"
            size="sm"
            class="shrink-0"
            :title="t('focus.addTodoHint')"
            data-testid="slack-add-todo"
            @click.stop="todoOpen = true"
          >
            <ListPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('focus.addTodo') }}
          </Button>
        </template>
      </SlackThreadPane>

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
    </div>

    <SlackAddDialogView
      :open="addOpen"
      :default-project-id="addProjectId"
      :project-options="pickerOptions"
      :no-token="noToken"
      :no-discord-token="noDiscordToken"
      :accept-discord="hasDiscord"
      :add="addThread"
      @close="addOpen = false"
      @added="onAdded"
    />

    <WebTodoCaptureModal :open="todoOpen" :prefill="todoPrefill" @close="todoOpen = false" />
  </div>
</template>
