<script setup lang="ts">
// Slack Threads pane of the web layout: the shared SlackSidebar /
// SlackThreadPane over the controller's slackStore. Rename, project,
// re-translate, refresh and replies go to the Host; what the web cannot do
// (add, delete, linked sessions, customers, reply translation) is not shown.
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
import { FEATURE_SLACK_ACTIONS, hostHas } from '../../protocol'
import { useControllerSession } from '../../session'
import { createSlackSource } from '../sources/slack'
import type { PaneProps, PaneEmits } from '../panes'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

provideListPane('slack', { autoHide: true })

const { t } = useI18n()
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
      :can-add="false"
      @select="select"
      @retry="slackStore.load()"
      @reload="slackStore.load()"
    />

    <SlackThreadPane
      v-if="detail"
      :view="detail"
      :links="[]"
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
      :show-sessions="false"
      @start-rename="renaming = true"
      @commit-rename="commitRename"
      @cancel-rename="renaming = false"
      @toggle-original="showOriginal = !showOriginal"
      @refresh="slackStore.state.detailId && slackStore.refresh(slackStore.state.detailId)"
      @retranslate="retranslate"
      @open-in-slack="detail?.threadUrl && platform.openExternal(detail.threadUrl)"
      @copy-id="copyId"
      @set-project="setProject"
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
  </div>
</template>
