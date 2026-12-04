<script setup lang="ts">
// Delivery Radar: every open GitHub issue of the selected Devdy projects (all
// their repos), classified against the Deadline of each project's linked
// GitHub Project board and rolled up per assignee — so a manager sees at a
// glance who is late. Rendered only in its own OS window (lib/deliveryRadarWindow).
import { computed, onBeforeUnmount, onMounted, provide, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import DockWindowButton from '@/components/surfaces/DockWindowButton.vue'
import { emit, listen, type UnlistenFn } from '@tauri-apps/api/event'
import { openUrl } from '@tauri-apps/plugin-opener'
import {
  ChevronRight, EyeOff, ExternalLink, FolderOpen, Link2, ListPlus, Radar, RefreshCw, Search, Settings2,
} from 'lucide-vue-next'
import { useProjectsStore, type Project } from '@/stores/projects'
import { useDeliveryRadarStore } from '@/stores/deliveryRadar'
import {
  Banner, Button, ContextMenu, DropdownItem, Input, SegmentedControl, Skeleton,
} from '@/components/ui'
import { useSearchBox } from '@/composables/useFindShortcut'
import { useToast } from '@/composables/useToast'
import { DELIVERY_RADAR_OPEN_ROUTE, type DeliveryRadarOpenRoute } from '@/lib/deliveryRadarWindow'
import TodoCaptureModal from '@/components/focus/TodoCaptureModal.vue'
import DoneStatusesModal from '@/components/radar/DoneStatusesModal.vue'
import RadarBoard from '@/components/radar/RadarBoard.vue'
import RadarProjectPicker from '@/components/radar/RadarProjectPicker.vue'
import RadarSettingsModal from '@/components/radar/RadarSettingsModal.vue'
import { RADAR_SETTINGS_KEY } from '@/components/radar/radarSettingsPort'
import type { TodoPrefill } from '@/lib/focus'
import { sortProjectsByName } from '@/lib/projectOptions'
import { visibleInterval } from '@/lib/visibleInterval'
import {
  buildGroups,
  buildMilestoneViews,
  classifyAll,
  countByStatus,
  filterIssues,
  type ClassifiedIssue,
  type RadarGroupMode,
  type RadarStatus,
} from '@/lib/deliveryRadar'

const props = defineProps<{
  /** Narrow to this project (a tab of the main window; the window reads `?project=`). */
  project?: string
}>()

const { t } = useI18n()
const projectsStore = useProjectsStore()
const store = useDeliveryRadarStore()
// The settings dialogs edit this store.
provide(RADAR_SETTINGS_KEY, store)
const { toast } = useToast()

const isRadarWindow = new URLSearchParams(window.location.search).get('radarWindow') === '1'
const PROJECTS_KEY = 'devdy:radarProjects'
const GROUP_KEY = 'devdy:radarGroupMode'
const VIEW_KEY = 'devdy:radarViewMode'

// ── Project scope ────────────────────────────────────────────────────────────
// Only projects with a linked GitHub Project board carry the Deadline field.
const boardProjects = computed(() => sortProjectsByName(projectsStore.projects.filter((p) => !!p.github_project_board_url)))
// Empty = all board projects.
const selectedProjects = ref<Set<string>>(new Set())
const scopeProjects = computed(() =>
  selectedProjects.value.size === 0
    ? boardProjects.value
    : boardProjects.value.filter((p) => selectedProjects.value.has(p.id)),
)
const scopeIds = computed(() => scopeProjects.value.map((p) => p.id))

function onlyProject(id: string) {
  if (boardProjects.value.some((p) => p.id === id)) selectedProjects.value = new Set([id])
}

// The tab re-pointed at another project (Projects screen → radar of that project).
watch(
  () => props.project,
  (id) => {
    if (id) onlyProject(id)
  },
)

watch(selectedProjects, (v) => {
  try { localStorage.setItem(PROJECTS_KEY, JSON.stringify([...v])) } catch { /* best-effort */ }
})

// ── Loading ──────────────────────────────────────────────────────────────────
const now = ref(Date.now())
let stopTick: (() => void) | null = null
let setProjectUnlisten: UnlistenFn | null = null

function refresh(force = false) {
  now.value = Date.now()
  return store.refresh(scopeIds.value, { force })
}

onMounted(async () => {
  if (isRadarWindow) {
    document.title = t('radar.windowTitle')
    // Reopening the window from a project card narrows it to that project.
    setProjectUnlisten = await listen<{ projectId: string }>('radar:set-project', (e) => {
      if (e.payload?.projectId) onlyProject(e.payload.projectId)
    })
  }
  if (projectsStore.projects.length === 0) {
    try { await projectsStore.fetchProjects() } catch { /* ignore */ }
  }
  const urlProject = props.project ?? new URLSearchParams(window.location.search).get('project')
  if (urlProject && boardProjects.value.some((p) => p.id === urlProject)) {
    selectedProjects.value = new Set([urlProject])
  } else {
    try {
      const saved = JSON.parse(localStorage.getItem(PROJECTS_KEY) ?? '[]') as string[]
      const known = saved.filter((id) => boardProjects.value.some((p) => p.id === id))
      selectedProjects.value = new Set(known)
    } catch { /* ignore */ }
  }
  void refresh()
  // Keep "overdue" / "updated … ago" honest while the window is visible
  // (catches up at once when it's shown again).
  stopTick = visibleInterval(() => { now.value = Date.now() }, 60_000)
})

onBeforeUnmount(() => {
  setProjectUnlisten?.()
  stopTick?.()
})

watch(scopeIds, (ids, prev) => {
  if (ids.join() !== prev?.join()) void refresh()
})

// ── Classification + grouping ────────────────────────────────────────────────
const classified = computed(() =>
  classifyAll(store.issuesFor(scopeProjects.value), now.value, store.thresholds, store.doneRules),
)
const counts = computed(() => countByStatus(classified.value))

const doneStatusesOpen = ref(false)
const settingsOpen = ref(false)
function openDoneRules() {
  settingsOpen.value = false
  doneStatusesOpen.value = true
}
const statusFilter = ref<RadarStatus | null>(null)
const query = ref('')
const searchBox = ref<HTMLElement | null>(null)
useSearchBox(searchBox)
const groupMode = ref<RadarGroupMode>(localStorage.getItem(GROUP_KEY) === 'project' ? 'project' : 'person')
watch(groupMode, (m) => {
  try { localStorage.setItem(GROUP_KEY, m) } catch { /* best-effort */ }
})
const groupModeOptions = computed(() => [
  { value: 'person' as const, label: t('radar.groupPerson') },
  { value: 'project' as const, label: t('radar.groupProject') },
])

// A = open issues rolled up per person / project; B = per milestone.
type RadarViewMode = 'issues' | 'milestones'
const viewMode = ref<RadarViewMode>(localStorage.getItem(VIEW_KEY) === 'milestones' ? 'milestones' : 'issues')
watch(viewMode, (m) => {
  try { localStorage.setItem(VIEW_KEY, m) } catch { /* best-effort */ }
})
const viewModeOptions = computed(() => [
  { value: 'issues' as const, label: t('radar.viewIssues') },
  { value: 'milestones' as const, label: t('radar.viewMilestones') },
])
const milestoneViews = computed(() =>
  store.milestonesFor(scopeProjects.value).flatMap(({ project, milestones }) =>
    buildMilestoneViews(project, milestones, now.value, store.thresholds, store.doneRules)),
)
/** The toolbar count: open issues (A) or milestones still in progress (B). */
const headerCount = computed(() =>
  viewMode.value === 'milestones'
    ? milestoneViews.value.filter((v) => !v.noMilestone && v.health !== 'done').length
    : classified.value.length,
)

const groups = computed(() =>
  buildGroups(filterIssues(classified.value, { status: statusFilter.value, query: query.value }), groupMode.value),
)

function copyLink(url: string) {
  window.navigator.clipboard
    .writeText(url)
    .then(() => toast.success(t('radar.linkCopied')))
    .catch((e) => toast.error(String(e)))
}

// Columns of the summary table (on-track only counts towards "Open").
// Everyone the settings can switch on/off: assignees seen in scope (with their
// open work, hidden or not) plus anyone already hidden.
const members = computed(() => {
  const open = classifyAll(store.issuesFor(scopeProjects.value), now.value, store.thresholds, {
    stages: store.stages, testers: store.testers,
  })
  const counts = new Map<string, number>()
  let unassigned = 0
  for (const i of open) {
    if (!i.assignees.length) unassigned++
    for (const a of i.activeAssignees) counts.set(a.toLowerCase(), (counts.get(a.toLowerCase()) ?? 0) + 1)
  }
  const logins = new Map<string, string>()
  for (const a of store.assigneesFor(scopeIds.value)) logins.set(a.toLowerCase(), a)
  for (const h of store.hidden) if (h !== null && !logins.has(h)) logins.set(h, h)
  return {
    people: [...logins.entries()].map(([id, login]) => ({ login, count: counts.get(id) ?? 0 })),
    unassigned,
  }
})

// Project warnings fold into one line once there are several.
const warningsOpen = ref(false)

// Context menus (moved here from RadarBoard to keep ContextMenu out of shared chunks).
const rowMenu = ref<{ x: number; y: number; issue: ClassifiedIssue } | null>(null)
const groupMenu = ref<{ x: number; y: number; group: { key: string | null; label: string } } | null>(null)
const msLinkMenu = ref<{ x: number; y: number; links: { htmlUrl: string; repo: string }[] } | null>(null)

function openRowMenu(e: MouseEvent, issue: ClassifiedIssue) {
  rowMenu.value = { x: e.clientX, y: e.clientY, issue }
}
function openGroupMenu(e: MouseEvent, group: { key: string | null; label: string }) {
  groupMenu.value = { x: e.clientX, y: e.clientY, group }
}
/** The group as its row names it: the Unassigned group has no label of its own. */
function groupMenuLabel(g: { key: string | null; label: string }): string {
  return g.key === null ? t('radar.unassigned') : g.label
}

// Row menu "Add Todo": open the capture modal prefilled from the issue.
const todoPrefill = ref<TodoPrefill | null>(null)
function addTodo(issue: ClassifiedIssue) {
  todoPrefill.value = {
    text: `${issue.title} (${issue.repo}#${issue.number})`,
    projectId: issue.projectId,
    sourceUrl: issue.htmlUrl,
    dueDate: /^\d{4}-\d{2}-\d{2}/.exec(issue.deadline ?? '')?.[0] ?? null,
  }
}

// ── Banners ──────────────────────────────────────────────────────────────────
function deadlineMapped(p: Project): boolean {
  try {
    return !!JSON.parse(p.github_project_field_mappings ?? 'null')?.deadlineFieldId
  } catch {
    return false
  }
}
const banners = computed(() => {
  const out: { id: string, tone: 'destructive' | 'warning' | 'info', text: string, project: Project, retry?: boolean, settings?: boolean }[] = []
  for (const p of scopeProjects.value) {
    const err = store.errors[p.id]
    if (err) out.push({ id: `${p.id}:err`, tone: 'destructive', text: t('radar.bannerError', { project: p.name, error: err }), project: p, retry: true })
    if (!deadlineMapped(p)) out.push({ id: `${p.id}:dl`, tone: 'warning', text: t('radar.bannerNoBoard', { project: p.name }), project: p, settings: true })
    const board = store.boards[p.id]?.board
    if (board?.skippedNonGithub) out.push({ id: `${p.id}:gl`, tone: 'info', text: t('radar.bannerSkippedNonGithub', { project: p.name }), project: p })
    if (board?.truncated) out.push({ id: `${p.id}:tr`, tone: 'warning', text: t('radar.bannerTruncated', { project: p.name }), project: p })
  }
  return out
})

const hasAnyData = computed(() => scopeIds.value.some((id) => !!store.boards[id]))
/** Nothing of this scope cached yet and loading: the skeleton shows. */
const firstLoad = computed(() => !hasAnyData.value && store.isLoading)
const updatedAt = computed(() => store.oldestSavedAt(scopeIds.value))

function relativeTime(ms: number | null | string): string {
  if (ms === null || ms === '') return ''
  const then = typeof ms === 'string' ? new Date(ms).getTime() : ms
  if (Number.isNaN(then)) return ''
  const mins = Math.round((now.value - then) / 60000)
  if (mins < 1) return t('radar.justNow')
  if (mins < 60) return t('radar.minutesAgo', { mins })
  const hours = Math.round(mins / 60)
  if (hours < 24) return t('radar.hoursAgo', { hours })
  return t('radar.daysAgo', { days: Math.round(hours / 24) })
}

/** Docking the window back as a tab keeps a single-project scope. */
function dockParams(): Record<string, string> {
  const [only] = selectedProjects.value
  return selectedProjects.value.size === 1 && only ? { project: only } : {}
}

function openSettings(p: Project) {
  // The radar lives in its own window: ask the main window to show the project settings.
  emit(DELIVERY_RADAR_OPEN_ROUTE, { path: `/projects/${p.id}/settings` } satisfies DeliveryRadarOpenRoute).catch(() => {})
}

</script>

<template>
  <div class="@container/screen flex flex-col h-full">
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
        <RadarProjectPicker v-model:selected="selectedProjects" :projects="boardProjects" :loading="store.loading" />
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
          :disabled="store.isLoading || scopeIds.length === 0"
          :title="updatedAt ? `${t('common.refresh')} · ${t('radar.updated', { time: relativeTime(updatedAt) })}` : t('common.refresh')"
          :aria-label="t('common.refresh')"
          @click="refresh(true)"
        >
          <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': store.isLoading }" :stroke-width="1.75" />
        </Button>
        <Button
          variant="outline"
          size="icon"
          :title="t('radar.settings.title')"
          :aria-label="t('radar.settings.title')"
          @click="settingsOpen = true"
        >
          <Settings2 class="h-3.5 w-3.5" :stroke-width="1.75" />
        </Button>
        <DockWindowButton
          v-if="isRadarWindow"
          surface="radar"
          :params="dockParams"
        />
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

    <!-- Kept mounted (v-show) while a scope with nothing cached loads: the board's
         expanded / folded groups survive the skeleton. -->
    <div v-if="boardProjects.length > 0" v-show="!firstLoad" class="flex-1 min-h-0 overflow-auto">
      <div class="p-3 space-y-3 @[40rem]/screen:p-6">
        <!-- Per-project problems: one line when there are several -->
        <template v-if="banners.length">
          <button
            v-if="banners.length > 1"
            class="flex w-full items-center gap-2 rounded-md border px-3 py-1.5 text-left text-xs font-medium transition-colors"
            :class="banners.some((b) => b.tone === 'destructive')
              ? 'border-destructive/35 bg-destructive/8 text-destructive hover:bg-destructive/12'
              : 'border-warning/35 bg-warning/8 text-warning hover:bg-warning/12'"
            :aria-expanded="warningsOpen"
            @click="warningsOpen = !warningsOpen"
          >
            {{ t('radar.warningsCount', { n: banners.length }, banners.length) }}
            <ChevronRight class="ml-auto h-3.5 w-3.5 transition-transform" :class="{ 'rotate-90': warningsOpen }" :stroke-width="2" />
          </button>
          <template v-if="banners.length === 1 || warningsOpen">
            <Banner v-for="b in banners" :key="b.id" :tone="b.tone">
              {{ b.text }}
              <template v-if="b.retry || b.settings" #actions>
                <Button v-if="b.retry" size="xs" variant="outline" @click="store.refresh([b.project.id], { force: true })">
                  {{ t('radar.retry') }}
                </Button>
                <Button v-if="b.settings" size="xs" variant="outline" @click="openSettings(b.project)">
                  {{ t('radar.bannerNoBoardLink') }}
                </Button>
              </template>
            </Banner>
          </template>
        </template>

        <!-- Board: status strip + rollup table (pure component shared with the web pane) -->
        <RadarBoard
          :groups="groups"
          :milestone-views="milestoneViews"
          :counts="counts"
          :view-mode="viewMode"
          :group-mode="groupMode"
          :status-filter="statusFilter"
          :query="query"
          :now="now"
          :thresholds="store.thresholds"
          :can-hide-member="true"
          :tester-logins="store.testers"
          :hidden-count="store.hidden.length"
          @update:status-filter="statusFilter = $event"
          @open-issue="(url) => openUrl(url).catch(() => {})"
          @add-todo="addTodo"
          @copy-link="copyLink"
          @hide-group="(key) => store.setHidden(key, true)"
          @row-menu="openRowMenu"
          @group-menu="openGroupMenu"
          @milestone-link-menu="(e, links) => msLinkMenu = { x: e.clientX, y: e.clientY, links }"
          @manage-hidden="settingsOpen = true"
        />

        <!-- Issue context menu -->
        <ContextMenu :open="!!rowMenu" :x="rowMenu?.x ?? 0" :y="rowMenu?.y ?? 0" @close="rowMenu = null">
          <DropdownItem @click="rowMenu && addTodo(rowMenu.issue); rowMenu = null">
            <ListPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('focus.addTodoHint') }}
          </DropdownItem>
          <DropdownItem @click="rowMenu && openUrl(rowMenu.issue.htmlUrl).catch(() => {}); rowMenu = null">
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
          <DropdownItem @click="groupMenu && store.setHidden(groupMenu.group.key, true); groupMenu = null">
            <EyeOff class="h-3.5 w-3.5" :stroke-width="1.75" />
            {{ t('radar.hideMember', { name: groupMenu ? groupMenuLabel(groupMenu.group) : '' }) }}
          </DropdownItem>
        </ContextMenu>

        <!-- Milestone multi-repo link menu -->
        <ContextMenu :open="!!msLinkMenu" :x="msLinkMenu?.x ?? 0" :y="msLinkMenu?.y ?? 0" @close="msLinkMenu = null">
          <DropdownItem v-for="l in msLinkMenu?.links ?? []" :key="l.htmlUrl" @click="openUrl(l.htmlUrl).catch(() => {}); msLinkMenu = null">
            <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
            <span class="font-mono">{{ l.repo }}</span>
          </DropdownItem>
        </ContextMenu>
      </div>
    </div>

    <TodoCaptureModal :open="!!todoPrefill" :prefill="todoPrefill" @close="todoPrefill = null" />
    <RadarSettingsModal
      :open="settingsOpen"
      :can-edit-done-rules="scopeIds.length > 0"
      :members="members"
      @close="settingsOpen = false"
      @done-rules="openDoneRules"
    />
    <DoneStatusesModal :open="doneStatusesOpen" :projects="scopeProjects" @close="doneStatusesOpen = false" />
  </div>
</template>
