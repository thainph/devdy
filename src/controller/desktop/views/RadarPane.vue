<script setup lang="ts">
/**
 * The web desktop layout's Delivery Radar pane (D7).
 * View-only: settings, hide-from-radar and done-status edits are hidden (G20).
 * "Tạo todo mới" uses todo_add via the data store.
 */
import { computed, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ExternalLink, FolderOpen, Link2, ListPlus, Radar, RefreshCw, Search } from 'lucide-vue-next'
import { Button, ContextMenu, DropdownItem, Input, SegmentedControl, Skeleton } from '@/components/ui'
import RadarBoard from '@/components/radar/RadarBoard.vue'
import RadarProjectPicker from '@/components/radar/RadarProjectPicker.vue'
import { usePlatform } from '@/lib/platform'
import { useToast } from '@/composables/useToast'
import {
  buildGroups,
  classifyAll,
  countByStatus,
  filterIssues,
  type ClassifiedIssue,
  type RadarGroupMode,
  type RadarStatus,
} from '@/lib/deliveryRadar'
import {
  buildAllMilestoneViews,
  extractAllIssues,
} from '@/lib/radarPhone'
import { paneKeyOf } from '@/lib/remoteDesktop/surfaceHash'
import { FEATURE_DATA, FEATURE_RADAR, hostHas, todoAddCmd } from '../../protocol'
import { useControllerSession } from '../../session'
import { createRadarSource } from '../sources/radar'
import type { PaneEmits, PaneProps } from '../panes'

const props = defineProps<PaneProps>()
defineEmits<PaneEmits>()

const { t } = useI18n()
const platform = usePlatform()
const session = useControllerSession()
const { toast } = useToast()

const source = createRadarSource()

// ── Project scope ─────────────────────────────────────────────────────────────
// Use all projects the host knows about — the web can't tell which have a board.
const boardProjects = computed(() =>
  session.runStore.state.projectList.map((p) => ({ id: p.id, name: p.name })),
)

const selectedProjects = ref<Set<string>>(new Set())
const scopeProjects = computed(() =>
  selectedProjects.value.size === 0
    ? boardProjects.value
    : boardProjects.value.filter((p) => selectedProjects.value.has(p.id)),
)
const scopeIds = computed(() => scopeProjects.value.map((p) => p.id))

// Opened on one project (the Projects page's Radar button: `?project=<id>`),
// as on the desktop: show only that project, also when the tab is re-pointed.
// Applied once per project, as soon as it is known (the list may come later).
let scopedTo: string | null = null
watch(
  () => [props.surface.kind === 'surface' ? props.surface.params.project : undefined, boardProjects.value] as const,
  ([id]) => {
    if (!id || id === scopedTo || !boardProjects.value.some((p) => p.id === id)) return
    scopedTo = id
    selectedProjects.value = new Set([id])
  },
  { immediate: true },
)

// ── Classification / grouping ─────────────────────────────────────────────────
const now = ref(Date.now())
const statusFilter = ref<RadarStatus | null>(null)
const query = ref('')

type RadarViewMode = 'issues' | 'milestones'
const viewMode = ref<RadarViewMode>('issues')
const viewModeOptions = computed(() => [
  { value: 'issues' as const, label: t('radar.viewIssues') },
  { value: 'milestones' as const, label: t('radar.viewMilestones') },
])

const groupMode = ref<RadarGroupMode>('person')
const groupModeOptions = computed(() => [
  { value: 'person' as const, label: t('radar.groupPerson') },
  { value: 'project' as const, label: t('radar.groupProject') },
])

const allIssues = computed(() =>
  extractAllIssues([...source.snapshots.value], source.projectNames.value),
)

const classified = computed(() =>
  classifyAll(allIssues.value, now.value, source.thresholds.value, source.doneRules.value),
)

const counts = computed(() => countByStatus(classified.value))

const milestoneViews = computed(() =>
  buildAllMilestoneViews(
    [...source.snapshots.value],
    source.projectNames.value,
    now.value,
    source.thresholds.value,
    source.doneRules.value,
  ),
)

const groups = computed(() =>
  buildGroups(filterIssues(classified.value, { status: statusFilter.value, query: query.value }), groupMode.value),
)

const headerCount = computed(() =>
  viewMode.value === 'milestones'
    ? milestoneViews.value.filter((v) => !v.noMilestone && v.health !== 'done').length
    : classified.value.length,
)

const hasData = computed(() => source.snapshots.value.length > 0)

// ── Updated-at display ────────────────────────────────────────────────────────
function relativeTime(ms: number): string {
  const mins = Math.round((now.value - ms) / 60000)
  if (mins < 1) return t('radar.justNow')
  if (mins < 60) return t('radar.minutesAgo', { mins })
  const hours = Math.round(mins / 60)
  if (hours < 24) return t('radar.hoursAgo', { hours })
  return t('radar.daysAgo', { days: Math.round(hours / 24) })
}

// ── Row context menu ──────────────────────────────────────────────────────────
const rowMenu = ref<{ x: number; y: number; issue: ClassifiedIssue } | null>(null)

function openRowMenu(e: MouseEvent, issue: ClassifiedIssue) {
  rowMenu.value = { x: e.clientX, y: e.clientY, issue }
}

// ── Milestone link menu ───────────────────────────────────────────────────────
const msLinkMenu = ref<{ x: number; y: number; links: { htmlUrl: string; repo: string }[] } | null>(null)

// ── Todo creation (view-only "Tạo todo mới") ─────────────────────────────────
const canAddTodo = computed(() => hostHas(session.hostFeatures.value, FEATURE_DATA))

function addTodo(issue: ClassifiedIssue): void {
  if (!canAddTodo.value) return
  const text = `${issue.title} (${issue.repo}#${issue.number})`
  const dueDate = /^\d{4}-\d{2}-\d{2}/.exec(issue.deadline ?? '')?.[0] ?? null
  const sent = session.send(
    todoAddCmd({ text, projectId: issue.projectId, dueDate, sourceUrl: issue.htmlUrl }),
    (accepted) => {
      if (accepted) toast.success(t('item.todoAdded'))
      else toast.error(t('item.todoAdded'))
    },
  )
  if (!sent) toast.error(t('item.todoAdded'))
}

function copyLink(url: string) {
  window.navigator.clipboard
    .writeText(url)
    .then(() => toast.success(t('radar.linkCopied')))
    .catch(() => {})
}

// ── Lifecycle ─────────────────────────────────────────────────────────────────
onMounted(() => {
  source.refresh()
  now.value = Date.now()
})

watch(scopeIds, (ids, prev) => {
  if (ids.join() !== prev?.join()) source.refresh(ids)
})

// Also fire when the connection first authenticates (covers the deep-link case
// where the pane mounts before auth completes and the initial refresh was a no-op).
watch(
  () => session.hostFeatures.value,
  (features, prev) => {
    if (!prev && features && hostHas(features, FEATURE_RADAR)) source.refresh(scopeIds.value)
  },
)
</script>

<template>
  <section
    class="@container/screen flex flex-col h-full min-h-0"
    :data-pane-key="paneKeyOf(props.surface)"
  >
    <!-- Toolbar -->
    <div class="shrink-0 border-b border-border/60 px-3 py-2.5 flex items-center gap-x-2 gap-y-2 flex-wrap @[40rem]/screen:px-6">
      <div class="flex items-center gap-2 mr-2">
        <Radar class="h-4 w-4 text-primary shrink-0" :stroke-width="2" />
        <h1 class="text-sm font-semibold shrink-0">{{ t('radar.title') }}</h1>
        <span class="flex h-4 min-w-4 shrink-0 items-center justify-center rounded-full bg-muted px-1.5 text-2xs font-medium text-muted-foreground">
          {{ headerCount }}
        </span>
      </div>
      <template v-if="boardProjects.length > 0">
        <RadarProjectPicker v-model:selected="selectedProjects" :projects="boardProjects" :loading="source.loading.value ? new Set(scopeIds) : undefined" />
        <SegmentedControl v-model="viewMode" :options="viewModeOptions" :stretch="false" />
        <SegmentedControl v-if="viewMode === 'issues'" v-model="groupMode" :options="groupModeOptions" :stretch="false" />
      </template>
      <div class="ml-auto flex min-w-0 max-w-full items-center gap-2">
        <div v-if="boardProjects.length > 0" class="relative w-56 min-w-0">
          <Search class="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" :stroke-width="1.75" />
          <Input v-model="query" size="sm" class="pl-7" :placeholder="t('radar.searchPlaceholder')" :aria-label="t('radar.searchPlaceholder')" />
        </div>
        <span v-if="source.updatedAt.value" class="hidden @[64rem]/screen:inline text-meta text-muted-foreground whitespace-nowrap">
          {{ t('radar.updated', { time: relativeTime(source.updatedAt.value) }) }}
        </span>
        <Button
          variant="outline"
          size="icon"
          :disabled="source.loading.value || scopeIds.length === 0"
          :title="t('common.refresh')"
          :aria-label="t('common.refresh')"
          @click="source.refresh(scopeIds)"
        >
          <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': source.loading.value }" :stroke-width="1.75" />
        </Button>
      </div>
    </div>

    <!-- No projects -->
    <div v-if="boardProjects.length === 0" class="flex flex-col items-center justify-center flex-1 min-h-0 p-6 text-center">
      <div class="flex h-12 w-12 items-center justify-center rounded-xl bg-muted mb-4">
        <FolderOpen class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
      </div>
      <p class="text-sm font-medium">{{ t('radar.noBoardTitle') }}</p>
      <p class="text-xs text-muted-foreground mt-1 max-w-80">{{ t('radar.noBoardHint') }}</p>
    </div>

    <!-- First load skeleton -->
    <div v-else-if="!hasData && source.loading.value" class="flex-1 min-h-0 overflow-auto p-3 space-y-4 @[40rem]/screen:p-6">
      <div class="grid grid-cols-3 @[52rem]/screen:grid-cols-6 gap-3">
        <div v-for="i in 6" :key="i" class="rounded-lg border border-border/60 bg-card p-3 space-y-2.5">
          <Skeleton class="h-6 w-10 rounded" />
          <Skeleton class="h-2.5 w-16 rounded" />
        </div>
      </div>
    </div>

    <!-- Board -->
    <div v-else class="flex-1 min-h-0 overflow-auto">
      <div class="p-3 space-y-3 @[40rem]/screen:p-6">
        <RadarBoard
          :groups="groups"
          :milestone-views="milestoneViews"
          :counts="counts"
          :view-mode="viewMode"
          :group-mode="groupMode"
          :status-filter="statusFilter"
          :query="query"
          :now="now"
          :thresholds="source.thresholds.value"
          :can-hide-member="false"
          @update:status-filter="statusFilter = $event"
          @open-issue="(url) => platform.openExternal(url)"
          @add-todo="addTodo"
          @copy-link="copyLink"
          @hide-group="() => {}"
          @row-menu="openRowMenu"
          @group-menu="() => {}"
          @milestone-link-menu="(e, links) => {
            if (links.length <= 1) { links[0] && platform.openExternal(links[0].htmlUrl) }
            else { msLinkMenu = { x: e.clientX, y: e.clientY, links } }
          }"
        />

        <!-- Issue row context menu -->
        <ContextMenu :open="!!rowMenu" :x="rowMenu?.x ?? 0" :y="rowMenu?.y ?? 0" @close="rowMenu = null">
          <DropdownItem :disabled="!canAddTodo" @click="rowMenu && addTodo(rowMenu.issue); rowMenu = null">
            <ListPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('focus.addTodoHint') }}
          </DropdownItem>
          <DropdownItem @click="rowMenu && copyLink(rowMenu.issue.htmlUrl); rowMenu = null">
            <Link2 class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('radar.copyLink') }}
          </DropdownItem>
          <DropdownItem @click="rowMenu && platform.openExternal(rowMenu.issue.htmlUrl); rowMenu = null">
            <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('radar.openOnGithub') }}
          </DropdownItem>
        </ContextMenu>

        <!-- Milestone multi-repo link menu -->
        <ContextMenu :open="!!msLinkMenu" :x="msLinkMenu?.x ?? 0" :y="msLinkMenu?.y ?? 0" @close="msLinkMenu = null">
          <DropdownItem v-for="l in msLinkMenu?.links ?? []" :key="l.htmlUrl" @click="platform.openExternal(l.htmlUrl); msLinkMenu = null">
            <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
            <span class="font-mono">{{ l.repo }}</span>
          </DropdownItem>
        </ContextMenu>
      </div>
    </div>
  </section>
</template>
