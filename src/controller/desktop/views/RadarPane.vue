<script setup lang="ts">
/**
 * The web desktop layout's Delivery Radar pane (D7): the desktop's
 * DeliveryRadarView over the Host's saved boards. Its projects are the ones
 * with a GitHub Project board; Refresh fetches them from GitHub on the Host
 * (`radar_refresh`), and the settings / done-status dialogs and "Hide from
 * Radar" edit the Host's radar settings (`radar_settings_set`) — all three
 * need a Host with `radar_actions`; an older one keeps the read-only radar.
 * A row's "Add todo" opens the capture dialog prefilled from the issue.
 */
import { computed, onBeforeUnmount, onMounted, provide, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ChevronRight, ExternalLink, EyeOff, FolderOpen, Link2, ListPlus, Radar, RefreshCw, Search, Settings2,
} from 'lucide-vue-next'
import { Banner, Button, ContextMenu, DropdownItem, Input, SegmentedControl, Skeleton } from '@/components/ui'
import DoneStatusesModal from '@/components/radar/DoneStatusesModal.vue'
import RadarBoard from '@/components/radar/RadarBoard.vue'
import RadarProjectPicker from '@/components/radar/RadarProjectPicker.vue'
import RadarSettingsModal from '@/components/radar/RadarSettingsModal.vue'
import { RADAR_SETTINGS_KEY } from '@/components/radar/radarSettingsPort'
import { useSearchBox } from '@/composables/useFindShortcut'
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
import type { TodoPrefill } from '@/lib/focus'
import { sortProjectsByName } from '@/lib/projectOptions'
import { buildAllMilestoneViews, extractAllIssues } from '@/lib/radarPhone'
import { radarMembers } from '@/lib/radarSettings'
import { paneKeyOf } from '@/lib/remoteDesktop/surfaceHash'
import { visibleInterval } from '@/lib/visibleInterval'
import { FEATURE_DATA, FEATURE_RADAR, hostHas } from '../../protocol'
import { useControllerSession } from '../../session'
import { createRadarSource } from '../sources/radar'
import WebTodoCaptureModal from '../WebTodoCaptureModal.vue'
import type { PaneEmits, PaneProps } from '../panes'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t, te } = useI18n()
const platform = usePlatform()
const session = useControllerSession()
const { toast } = useToast()

const source = createRadarSource()
provide(RADAR_SETTINGS_KEY, source.settings)

// Remembered in this browser, as the desktop remembers them.
const PROJECTS_KEY = 'devdy:radarProjects'
const GROUP_KEY = 'devdy:radarGroupMode'
const VIEW_KEY = 'devdy:radarViewMode'
function readStored(key: string): string | null {
  try {
    return localStorage.getItem(key)
  } catch {
    return null
  }
}
function store(key: string, value: string): void {
  try {
    localStorage.setItem(key, value)
  } catch {
    /* best-effort */
  }
}

// ── Project scope ─────────────────────────────────────────────────────────────
// Only projects with a linked GitHub Project board carry the Deadline field (an
// older Host does not say which: every project then).
const boardInfo = computed(() => new Map((source.boards.value ?? []).map((b) => [b.project_id, b])))
const boardProjects = computed(() =>
  sortProjectsByName(
    session.runStore.state.projectList
      .filter((p) => source.boards.value === null || boardInfo.value.has(p.id))
      .map((p) => ({ id: p.id, name: p.name })),
  ),
)

// Empty = all board projects.
const selectedProjects = ref<Set<string>>(new Set())
const scopeProjects = computed(() =>
  selectedProjects.value.size === 0
    ? boardProjects.value
    : boardProjects.value.filter((p) => selectedProjects.value.has(p.id)),
)
const scopeIds = computed(() => scopeProjects.value.map((p) => p.id))

// The remembered scope, once the projects are known.
let restored = false
watch(
  boardProjects,
  (list) => {
    if (restored || !list.length) return
    restored = true
    if (selectedProjects.value.size) return
    try {
      const saved = JSON.parse(readStored(PROJECTS_KEY) ?? '[]') as string[]
      selectedProjects.value = new Set(saved.filter((id) => list.some((p) => p.id === id)))
    } catch {
      /* ignore */
    }
  },
  { immediate: true },
)
watch(selectedProjects, (v) => store(PROJECTS_KEY, JSON.stringify([...v])))

// Opened on one project (the Projects page's Radar button: `?project=<id>`),
// as on the desktop: show only that project, also when the tab is re-pointed.
// Applied once per project, as soon as it is known (the list may come later).
let scopedTo: string | null = null
watch(
  () => [props.surface.kind === 'surface' ? props.surface.params.project : undefined, boardProjects.value] as const,
  ([id]) => {
    if (!id || id === scopedTo || !boardProjects.value.some((p) => p.id === id)) return
    scopedTo = id
    restored = true
    selectedProjects.value = new Set([id])
  },
  { immediate: true },
)

// ── Classification / grouping ─────────────────────────────────────────────────
const now = ref(Date.now())
const statusFilter = ref<RadarStatus | null>(null)
const query = ref('')
const searchBox = ref<HTMLElement | null>(null)
useSearchBox(searchBox)

type RadarViewMode = 'issues' | 'milestones'
const viewMode = ref<RadarViewMode>(readStored(VIEW_KEY) === 'milestones' ? 'milestones' : 'issues')
watch(viewMode, (m) => store(VIEW_KEY, m))
const viewModeOptions = computed(() => [
  { value: 'issues' as const, label: t('radar.viewIssues') },
  { value: 'milestones' as const, label: t('radar.viewMilestones') },
])

const groupMode = ref<RadarGroupMode>(readStored(GROUP_KEY) === 'project' ? 'project' : 'person')
watch(groupMode, (m) => store(GROUP_KEY, m))
const groupModeOptions = computed(() => [
  { value: 'person' as const, label: t('radar.groupPerson') },
  { value: 'project' as const, label: t('radar.groupProject') },
])

const scopeSet = computed(() => new Set(scopeIds.value))
const scopeSnapshots = computed(() => source.snapshots.value.filter((s) => scopeSet.value.has(s.projectId)))
const allIssues = computed(() => extractAllIssues([...scopeSnapshots.value], source.projectNames.value))

const classified = computed(() =>
  classifyAll(allIssues.value, now.value, source.thresholds.value, source.doneRules.value),
)

const counts = computed(() => countByStatus(classified.value))

const milestoneViews = computed(() =>
  buildAllMilestoneViews(
    [...scopeSnapshots.value],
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

const hasAnyData = computed(() => scopeSnapshots.value.length > 0)
/** Nothing of this scope here yet and loading: the skeleton shows. */
const firstLoad = computed(() => !hasAnyData.value && source.loading.value)
const updatedAt = computed(() => {
  const times = scopeSnapshots.value.map((s) => s.savedAt)
  return times.length ? Math.min(...times) : null
})

// ── Settings ─────────────────────────────────────────────────────────────────
const canAct = source.canAct
const settingsOpen = ref(false)
const doneStatusesOpen = ref(false)
function openDoneRules(): void {
  settingsOpen.value = false
  doneStatusesOpen.value = true
}
const hiddenCount = computed(() => source.settings.hidden.length)

// Everyone the settings can switch on/off: assignees seen in scope (with their
// open work, hidden or not) plus anyone already hidden.
const members = computed(() => {
  const open = classifyAll(allIssues.value, now.value, source.thresholds.value, {
    stages: source.settings.stages,
    testers: source.settings.testers,
  })
  return radarMembers(open, source.settings.assigneesFor(scopeIds.value), source.settings.hidden)
})

// ── Banners ──────────────────────────────────────────────────────────────────
/** A refresh failure as the Host sends it: a short code (an older Host sent
 * the error text, shown as is). */
function fetchErrorText(code: string): string {
  return te(`radar.fetchError.${code}`) ? t(`radar.fetchError.${code}`) : code
}
type BannerRow = {
  id: string
  tone: 'destructive' | 'warning' | 'info'
  text: string
  projectId: string
  retry?: boolean
  settings?: boolean
}
const banners = computed(() => {
  const out: BannerRow[] = []
  for (const p of scopeProjects.value) {
    const err = source.errors.value[p.id]
    if (err) out.push({ id: `${p.id}:err`, tone: 'destructive', text: t('radar.bannerError', { project: p.name, error: fetchErrorText(err) }), projectId: p.id, retry: canAct.value })
    const info = boardInfo.value.get(p.id)
    if (info && !info.deadline_mapped) out.push({ id: `${p.id}:dl`, tone: 'warning', text: t('radar.bannerNoBoard', { project: p.name }), projectId: p.id, settings: true })
    const board = source.boardOf(p.id)
    if (board?.skippedNonGithub) out.push({ id: `${p.id}:gl`, tone: 'info', text: t('radar.bannerSkippedNonGithub', { project: p.name }), projectId: p.id })
    if (board?.truncated) out.push({ id: `${p.id}:tr`, tone: 'warning', text: t('radar.bannerTruncated', { project: p.name }), projectId: p.id })
  }
  return out
})
// Project warnings fold into one line once there are several.
const warningsOpen = ref(false)

/** The project's settings (the Projects page on it), as the desktop opens them. */
function openProjectSettings(projectId: string): void {
  emit('open-surface', 'projects', { settings: projectId })
}

// ── Updated-at display ────────────────────────────────────────────────────────
function relativeTime(ms: number): string {
  const mins = Math.round((now.value - ms) / 60000)
  if (mins < 1) return t('radar.justNow')
  if (mins < 60) return t('radar.minutesAgo', { mins })
  const hours = Math.round(mins / 60)
  if (hours < 24) return t('radar.hoursAgo', { hours })
  return t('radar.daysAgo', { days: Math.round(hours / 24) })
}

// ── Context menus ─────────────────────────────────────────────────────────────
const rowMenu = ref<{ x: number; y: number; issue: ClassifiedIssue } | null>(null)
const groupMenu = ref<{ x: number; y: number; group: { key: string | null; label: string } } | null>(null)
const msLinkMenu = ref<{ x: number; y: number; links: { htmlUrl: string; repo: string }[] } | null>(null)

function openRowMenu(e: MouseEvent, issue: ClassifiedIssue) {
  rowMenu.value = { x: e.clientX, y: e.clientY, issue }
}
function openGroupMenu(e: MouseEvent, group: { key: string | null; label: string }) {
  if (canAct.value) groupMenu.value = { x: e.clientX, y: e.clientY, group }
}
/** The group as its row names it: the Unassigned group has no label of its own. */
function groupMenuLabel(g: { key: string | null; label: string }): string {
  return g.key === null ? t('radar.unassigned') : g.label
}

// ── Add todo: the capture dialog prefilled from the issue ────────────────────
const canAddTodo = computed(() => hostHas(session.hostFeatures.value, FEATURE_DATA))
const todoPrefill = ref<TodoPrefill | null>(null)
function addTodo(issue: ClassifiedIssue): void {
  if (!canAddTodo.value) return
  todoPrefill.value = {
    text: `${issue.title} (${issue.repo}#${issue.number})`,
    projectId: issue.projectId,
    sourceUrl: issue.htmlUrl,
    dueDate: /^\d{4}-\d{2}-\d{2}/.exec(issue.deadline ?? '')?.[0] ?? null,
  }
}

function copyLink(url: string) {
  window.navigator.clipboard
    .writeText(url)
    .then(() => toast.success(t('radar.linkCopied')))
    .catch((e) => toast.error(String(e)))
}

// ── Loading ───────────────────────────────────────────────────────────────────
function refresh(force = false): void {
  now.value = Date.now()
  source.refresh(scopeIds.value, { force })
}

let stopTick: (() => void) | null = null
onMounted(() => {
  refresh()
  // Keep "overdue" / "updated … ago" honest while the page is visible.
  stopTick = visibleInterval(() => (now.value = Date.now()), 60_000)
})
onBeforeUnmount(() => stopTick?.())

watch(scopeIds, (ids, prev) => {
  if (ids.join() !== prev?.join()) refresh()
})

// Also fire when the connection first authenticates (covers the deep-link case
// where the pane mounts before auth completes and the initial refresh was a no-op).
watch(
  () => session.hostFeatures.value,
  (features, prev) => {
    if (!prev && features && hostHas(features, FEATURE_RADAR)) refresh()
  },
)

const failedText = computed(() => (source.failed.value ? session.errors.describe(source.failed.value) : ''))
</script>

<template>
  <section
    class="@container/screen flex flex-col h-full min-h-0"
    :data-pane-key="paneKeyOf(props.surface)"
  >
    <!-- One toolbar: title, scope, grouping, search, freshness, actions -->
    <div class="shrink-0 border-b border-border/60 px-3 py-2.5 flex items-center gap-x-2 gap-y-2 flex-wrap @[40rem]/screen:px-6">
      <div class="flex items-center gap-2 mr-2">
        <Radar class="h-4 w-4 text-primary shrink-0" :stroke-width="2" />
        <h1 class="text-sm font-semibold shrink-0">{{ t('radar.title') }}</h1>
        <span
          class="flex h-4 min-w-4 shrink-0 items-center justify-center rounded-full bg-muted px-1.5 text-2xs font-medium text-muted-foreground"
          :title="viewMode === 'milestones' ? t('radar.ms.inProgress') : t('radar.openIssues')"
        >{{ headerCount }}</span>
      </div>
      <template v-if="boardProjects.length > 0">
        <RadarProjectPicker v-model:selected="selectedProjects" :projects="boardProjects" :loading="source.loading.value ? new Set(scopeIds) : undefined" />
        <SegmentedControl v-model="viewMode" :options="viewModeOptions" :stretch="false" />
        <SegmentedControl v-if="viewMode === 'issues'" v-model="groupMode" :options="groupModeOptions" :stretch="false" />
      </template>
      <div class="ml-auto flex min-w-0 max-w-full items-center gap-2">
        <div v-if="boardProjects.length > 0" ref="searchBox" data-find-shortcut class="relative w-56 min-w-0">
          <Search class="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" :stroke-width="1.75" />
          <Input
            v-model="query"
            size="sm"
            class="pl-7"
            :placeholder="viewMode === 'milestones' ? t('radar.ms.searchPlaceholder') : t('radar.searchPlaceholder')"
            :aria-label="viewMode === 'milestones' ? t('radar.ms.searchPlaceholder') : t('radar.searchPlaceholder')"
          />
        </div>
        <span v-if="updatedAt" class="hidden @[64rem]/screen:inline text-meta text-muted-foreground whitespace-nowrap">
          {{ t('radar.updated', { time: relativeTime(updatedAt) }) }}
        </span>
        <Button
          variant="outline"
          size="icon"
          :disabled="source.loading.value || scopeIds.length === 0"
          :title="updatedAt ? `${t('common.refresh')} · ${t('radar.updated', { time: relativeTime(updatedAt) })}` : t('common.refresh')"
          :aria-label="t('common.refresh')"
          data-radar-refresh
          @click="refresh(true)"
        >
          <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': source.loading.value }" :stroke-width="1.75" />
        </Button>
        <Button
          v-if="canAct"
          variant="outline"
          size="icon"
          :title="t('radar.settings.title')"
          :aria-label="t('radar.settings.title')"
          @click="settingsOpen = true"
        >
          <Settings2 class="h-3.5 w-3.5" :stroke-width="1.75" />
        </Button>
      </div>
    </div>

    <!-- No board-configured projects -->
    <div v-if="boardProjects.length === 0" class="flex flex-col items-center justify-center flex-1 min-h-0 p-6 text-center">
      <div class="flex h-12 w-12 items-center justify-center rounded-xl bg-muted mb-4">
        <FolderOpen class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
      </div>
      <p class="text-sm font-medium">{{ t('radar.noBoardTitle') }}</p>
      <p class="text-xs text-muted-foreground mt-1 max-w-80">{{ t('radar.noBoardHint') }}</p>
    </div>

    <!-- The read was refused / never answered, with nothing to show -->
    <div v-else-if="source.failed.value && !hasAnyData && !source.loading.value" class="flex-1 min-h-0 overflow-auto p-3 @[40rem]/screen:p-6" data-radar-failed>
      <Banner tone="destructive">
        {{ failedText }}
        <template #actions>
          <Button size="xs" variant="outline" @click="refresh()">{{ t('radar.retry') }}</Button>
        </template>
      </Banner>
    </div>

    <!-- First load: skeleton mirroring the strip + table -->
    <div v-else-if="firstLoad" class="flex-1 min-h-0 overflow-auto p-3 space-y-4 @[40rem]/screen:p-6">
      <div class="grid grid-cols-3 @[52rem]/screen:grid-cols-6 gap-3">
        <div v-for="i in 6" :key="i" class="rounded-lg border border-border/60 bg-card p-3 space-y-2.5">
          <Skeleton class="h-6 w-10 rounded" />
          <Skeleton class="h-2.5 w-16 rounded" />
        </div>
      </div>
      <div class="rounded-lg border border-border/60 overflow-hidden">
        <div v-for="i in 6" :key="i" class="flex items-center gap-4 border-b border-border/30 last:border-b-0 px-3 h-12">
          <Skeleton class="h-6 w-6 rounded-full" />
          <Skeleton class="h-2.5 w-28 rounded" />
          <Skeleton v-for="j in 5" :key="j" class="h-2.5 w-8 rounded" />
        </div>
      </div>
    </div>

    <!-- Kept mounted (v-show) while a scope with nothing here loads: the board's
         expanded / folded groups survive the skeleton. -->
    <div v-if="boardProjects.length > 0" v-show="!firstLoad && !(source.failed.value && !hasAnyData && !source.loading.value)" class="flex-1 min-h-0 overflow-auto">
      <div class="p-3 space-y-3 @[40rem]/screen:p-6">
        <!-- A write / refresh the Host refused, while boards show -->
        <Banner v-if="source.failed.value && hasAnyData" tone="destructive">{{ failedText }}</Banner>

        <!-- Per-project problems: one line when there are several -->
        <template v-if="banners.length">
          <button
            v-if="banners.length > 1"
            class="flex w-full items-center gap-2 rounded-md border px-3 py-1.5 text-left text-xs font-medium transition-colors"
            :class="banners.some((b) => b.tone === 'destructive')
              ? 'border-destructive/35 bg-destructive/8 text-destructive hover:bg-destructive/12'
              : 'border-warning/35 bg-warning/8 text-warning hover:bg-warning/12'"
            :aria-expanded="warningsOpen"
            data-radar-warnings
            @click="warningsOpen = !warningsOpen"
          >
            {{ t('radar.warningsCount', { n: banners.length }, banners.length) }}
            <ChevronRight class="ml-auto h-3.5 w-3.5 transition-transform" :class="{ 'rotate-90': warningsOpen }" :stroke-width="2" />
          </button>
          <template v-if="banners.length === 1 || warningsOpen">
            <Banner v-for="b in banners" :key="b.id" :tone="b.tone" :data-radar-banner="b.id">
              {{ b.text }}
              <template v-if="b.retry || b.settings" #actions>
                <Button v-if="b.retry" size="xs" variant="outline" @click="source.refresh([b.projectId], { force: true })">
                  {{ t('radar.retry') }}
                </Button>
                <Button v-if="b.settings" size="xs" variant="outline" @click="openProjectSettings(b.projectId)">
                  {{ t('radar.bannerNoBoardLink') }}
                </Button>
              </template>
            </Banner>
          </template>
        </template>

        <!-- Board: status strip + rollup table (pure component shared with the desktop) -->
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
          :can-hide-member="canAct"
          :tester-logins="source.settings.testers"
          :hidden-count="hiddenCount"
          @update:status-filter="statusFilter = $event"
          @open-issue="(url) => platform.openExternal(url)"
          @add-todo="addTodo"
          @copy-link="copyLink"
          @hide-group="(key) => source.settings.setHidden(key, true)"
          @row-menu="openRowMenu"
          @group-menu="openGroupMenu"
          @milestone-link-menu="(e, links) => msLinkMenu = { x: e.clientX, y: e.clientY, links }"
          @manage-hidden="settingsOpen = true"
        />

        <!-- Issue context menu -->
        <ContextMenu :open="!!rowMenu" :x="rowMenu?.x ?? 0" :y="rowMenu?.y ?? 0" @close="rowMenu = null">
          <DropdownItem :disabled="!canAddTodo" @click="rowMenu && addTodo(rowMenu.issue); rowMenu = null">
            <ListPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('focus.addTodoHint') }}
          </DropdownItem>
          <DropdownItem @click="rowMenu && platform.openExternal(rowMenu.issue.htmlUrl); rowMenu = null">
            <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('radar.openOnGithub') }}
          </DropdownItem>
          <DropdownItem @click="rowMenu && copyLink(rowMenu.issue.htmlUrl); rowMenu = null">
            <Link2 class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('radar.copyLink') }}
          </DropdownItem>
        </ContextMenu>

        <!-- Group context menu (hide member) -->
        <ContextMenu :open="!!groupMenu" :x="groupMenu?.x ?? 0" :y="groupMenu?.y ?? 0" @close="groupMenu = null">
          <DropdownItem @click="groupMenu && source.settings.setHidden(groupMenu.group.key, true); groupMenu = null">
            <EyeOff class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('radar.hideMember', { name: groupMenu ? groupMenuLabel(groupMenu.group) : '' }) }}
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

    <WebTodoCaptureModal :open="!!todoPrefill" :prefill="todoPrefill" @close="todoPrefill = null" />
    <RadarSettingsModal
      v-if="canAct"
      :open="settingsOpen"
      :can-edit-done-rules="scopeIds.length > 0"
      :members="members"
      @close="settingsOpen = false"
      @done-rules="openDoneRules"
    />
    <DoneStatusesModal v-if="canAct" :open="doneStatusesOpen" :projects="scopeProjects" @close="doneStatusesOpen = false" />
  </section>
</template>
