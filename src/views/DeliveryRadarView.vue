<script setup lang="ts">
// Delivery Radar: every open GitHub issue of the selected Devdy projects (all
// their repos), classified against the Deadline of each project's linked
// GitHub Project board and rolled up per assignee — so a manager sees at a
// glance who is late. Rendered only in its own OS window (lib/deliveryRadarWindow).
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import DockWindowButton from '@/components/surfaces/DockWindowButton.vue'
import { emit, listen, type UnlistenFn } from '@tauri-apps/api/event'
import { openUrl } from '@tauri-apps/plugin-opener'
import {
  BookMarked, ChevronRight, ExternalLink, EyeOff, Link2, FolderOpen, ListPlus, Radar, RefreshCw, Search, SearchX, Settings2, X,
} from 'lucide-vue-next'
import { useProjectsStore, type Project } from '@/stores/projects'
import { useDeliveryRadarStore } from '@/stores/deliveryRadar'
import {
  Banner, Button, Card, ContextMenu, DropdownItem, Input, SegmentedControl, Skeleton,
} from '@/components/ui'
import { useSearchBox } from '@/composables/useFindShortcut'
import { useToast } from '@/composables/useToast'
import { DELIVERY_RADAR_OPEN_ROUTE, type DeliveryRadarOpenRoute } from '@/lib/deliveryRadarWindow'
import TodoCaptureModal from '@/components/focus/TodoCaptureModal.vue'
import DoneStatusesModal from '@/components/radar/DoneStatusesModal.vue'
import RadarIssueRow from '@/components/radar/RadarIssueRow.vue'
import RadarMilestoneView from '@/components/radar/RadarMilestoneView.vue'
import RadarProjectPicker from '@/components/radar/RadarProjectPicker.vue'
import { IGRID, TONE_BG, TONE_CHIP, TONE_TEXT } from '@/components/radar/radarStyles'
import RadarSettingsModal from '@/components/radar/RadarSettingsModal.vue'
import type { TodoPrefill } from '@/lib/focus'
import { sortProjectsByName } from '@/lib/projectOptions'
import { visibleInterval } from '@/lib/visibleInterval'
import {
  buildGroups,
  buildMilestoneViews,
  classifyAll,
  countByStatus,
  filterIssues,
  sectionByRepo,
  swatchClass,
  visibleRows,
  type ClassifiedIssue,
  type RadarGroup,
  type RadarGroupMode,
  type RadarRepoSection,
  type RadarStatus,
} from '@/lib/deliveryRadar'

const props = defineProps<{
  /** Narrow to this project (a tab of the main window; the window reads `?project=`). */
  project?: string
}>()

const { t } = useI18n()
const projectsStore = useProjectsStore()
const store = useDeliveryRadarStore()
const { toast } = useToast()

const isRadarWindow = new URLSearchParams(window.location.search).get('radarWindow') === '1'
const PROJECTS_KEY = 'devdy:radarProjects'
const GROUP_KEY = 'devdy:radarGroupMode'
const BY_REPO_KEY = 'devdy:radarByRepo'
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

function toggleStatus(s: RadarStatus) {
  statusFilter.value = statusFilter.value === s ? null : s
}

// Columns of the summary table (on-track only counts towards "Open").
const COLUMNS: RadarStatus[] = ['overdue', 'due-soon', 'not-started', 'stale', 'no-deadline']
// Status strip: what needs someone's attention, then what is fine.
const HOT: RadarStatus[] = ['overdue', 'due-soon', 'not-started', 'stale']
const CALM: RadarStatus[] = ['no-deadline', 'on-track']

function statusHint(s: RadarStatus): string {
  const days = s === 'due-soon' ? store.thresholds.dueSoonDays : store.thresholds.staleDays
  return t(`radar.statusHint.${s}`, { days })
}

// ── Expansion ────────────────────────────────────────────────────────────────
function groupId(g: RadarGroup): string {
  return g.key ?? '\u0000unassigned'
}
const expanded = ref<Set<string>>(new Set())
function toggleGroup(g: RadarGroup) {
  const next = new Set(expanded.value)
  const id = groupId(g)
  if (next.has(id)) next.delete(id)
  else next.add(id)
  expanded.value = next
}
const allExpanded = computed(() => groups.value.length > 0 && groups.value.every((g) => expanded.value.has(groupId(g))))
function toggleAll() {
  expanded.value = allExpanded.value ? new Set() : new Set(groups.value.map(groupId))
}
// Parent issues whose sub-issues are folded, per group (the same issue can sit
// in several person groups). Everything starts unfolded.
const collapsed = ref<Set<string>>(new Set())
function treeId(g: RadarGroup, i: ClassifiedIssue): string {
  return `${groupId(g)}\u0001${i.key}`
}
function toggleChildren(g: RadarGroup, i: ClassifiedIssue) {
  const next = new Set(collapsed.value)
  const id = treeId(g, i)
  if (next.has(id)) next.delete(id)
  else next.add(id)
  collapsed.value = next
}
function sectionRows(g: RadarGroup, rows: RadarGroup['rows']) {
  return visibleRows(rows, (key) => collapsed.value.has(`${groupId(g)}\u0001${key}`))
}

// Issues of a group split per repo (header only when the group spans several).
const byRepo = ref(localStorage.getItem(BY_REPO_KEY) !== '0')
watch(byRepo, (v) => {
  try { localStorage.setItem(BY_REPO_KEY, v ? '1' : '0') } catch { /* best-effort */ }
})
const foldedRepos = ref<Set<string>>(new Set())
function repoId(g: RadarGroup, s: RadarRepoSection): string {
  return `${groupId(g)}\u0002${s.key}`
}
function toggleRepo(g: RadarGroup, s: RadarRepoSection) {
  const next = new Set(foldedRepos.value)
  const id = repoId(g, s)
  if (next.has(id)) next.delete(id)
  else next.add(id)
  foldedRepos.value = next
}
/** Sections to render; `null` header = one flat list (split off, or a single repo). */
function groupSections(g: RadarGroup): { section: RadarRepoSection | null, rows: RadarGroup['rows'] }[] {
  const sections = byRepo.value ? sectionByRepo(g.rows) : []
  if (sections.length < 2) return [{ section: null, rows: g.rows }]
  return sections.map((section) => ({ section, rows: section.rows }))
}
/** Statuses that need attention, as compact counts on a repo header. */
function sectionHot(s: RadarRepoSection): RadarStatus[] {
  return HOT.filter((st) => s.counts[st] > 0)
}

// Narrowing to one status or a search means "show me those issues": open everything.
watch([statusFilter, query], ([s, q]) => {
  if (s || q.trim()) {
    expanded.value = new Set(groups.value.map(groupId))
    collapsed.value = new Set()
    foldedRepos.value = new Set()
  }
})
watch(groupMode, () => {
  expanded.value = new Set()
  collapsed.value = new Set()
  foldedRepos.value = new Set()
})

function groupLabel(g: RadarGroup): string {
  return g.key === null ? t('radar.unassigned') : g.label
}
function groupInitial(g: RadarGroup): string {
  return g.key === null ? '?' : (g.label.replace(/^[^\p{L}\p{N}]+/u, '')[0] ?? '?').toUpperCase()
}
/** Worst status that needs attention in the group: the colour of its left stripe. */
function groupSeverity(g: RadarGroup): RadarStatus | null {
  return HOT.find((s) => g.counts[s] > 0) ?? null
}
function isTesterGroup(g: RadarGroup): boolean {
  return groupMode.value === 'person' && g.key !== null && store.roleOf(g.key) === 'tester'
}

// ── Issue rows ───────────────────────────────────────────────────────────────
/** People shown on an issue's second line: everyone (project mode) or the co-assignees (person mode). */
function issuePeople(i: ClassifiedIssue, g: RadarGroup): string[] {
  if (groupMode.value === 'project') return i.assignees
  return g.key === null ? [] : i.assignees.filter((a) => a !== g.key)
}
function openIssue(i: ClassifiedIssue) {
  openUrl(i.htmlUrl).catch(() => {})
}

// ── Followed people ──────────────────────────────────────────────────────────
// Group menu (right-click a person): stop following them.
const groupMenu = ref<{ x: number, y: number, group: RadarGroup } | null>(null)
function openGroupMenu(e: MouseEvent, g: RadarGroup) {
  if (groupMode.value === 'person') groupMenu.value = { x: e.clientX, y: e.clientY, group: g }
}
function hideGroup() {
  const g = groupMenu.value?.group
  groupMenu.value = null
  if (g) store.setHidden(g.key, true)
}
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
const hiddenCount = computed(() => store.hidden.length)

// Project warnings fold into one line once there are several.
const warningsOpen = ref(false)

// Row menu (right-click): "+ Todo" from the issue (title, project, link and
// deadline prefilled), open it on GitHub, copy its link.
const rowMenu = ref<{ x: number, y: number, issue: ClassifiedIssue } | null>(null)
const todoPrefill = ref<TodoPrefill | null>(null)
function openRowMenu(e: MouseEvent, issue: ClassifiedIssue) {
  rowMenu.value = { x: e.clientX, y: e.clientY, issue }
}
function addTodo(issue: ClassifiedIssue) {
  rowMenu.value = null
  todoPrefill.value = {
    text: `${issue.title} (${issue.repo}#${issue.number})`,
    projectId: issue.projectId,
    sourceUrl: issue.htmlUrl,
    dueDate: /^\d{4}-\d{2}-\d{2}/.exec(issue.deadline ?? '')?.[0] ?? null,
  }
}
function openFromMenu() {
  const issue = rowMenu.value?.issue
  rowMenu.value = null
  if (issue) openIssue(issue)
}
async function copyLinkFromMenu() {
  const issue = rowMenu.value?.issue
  rowMenu.value = null
  if (!issue) return
  try {
    await navigator.clipboard.writeText(issue.htmlUrl)
    toast.success(t('radar.linkCopied'))
  } catch (e) {
    toast.error(String(e))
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

// A narrow pane (split view) shrinks the status columns to their counts, a dot heading each.
const GRID = 'grid grid-cols-[minmax(0,1fr)_repeat(5,24px)_32px_52px] @[40rem]/screen:grid-cols-[minmax(140px,1fr)_repeat(5,minmax(56px,92px))_minmax(48px,68px)_minmax(64px,84px)] items-center gap-x-1'
</script>

<template>
  <div class="@container/screen flex flex-col h-full">
    <!-- One toolbar: title, scope, grouping, search, freshness, actions -->
    <div class="shrink-0 border-b border-border/60 px-3 py-2.5 flex items-center gap-x-2 gap-y-2 flex-wrap @[40rem]/screen:px-6">
      <div class="flex items-center gap-2 mr-2">
        <Radar class="h-4 w-4 text-primary shrink-0" :stroke-width="2" />
        <h1 class="text-sm font-semibold shrink-0">{{ t('radar.title') }}</h1>
        <span
          class="flex h-4 min-w-4 shrink-0 items-center justify-center rounded-full bg-muted px-1.5 text-[10px] font-medium text-muted-foreground"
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
        <span v-if="updatedAt" class="hidden @[64rem]/screen:inline text-[11px] text-muted-foreground whitespace-nowrap">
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
    <div v-else-if="!hasAnyData && store.isLoading" class="flex-1 min-h-0 overflow-auto p-3 space-y-4 @[40rem]/screen:p-6">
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

    <div v-else class="flex-1 min-h-0 overflow-auto">
      <div class="p-3 space-y-3 @[40rem]/screen:p-6">
        <!-- Per-project problems: one line when there are several -->
        <template v-if="banners.length">
          <button
            v-if="banners.length > 1"
            class="flex w-full items-center gap-2 rounded-md border px-3 py-1.5 text-left text-[12px] font-medium transition-colors"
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

        <!-- Mode B: per milestone -->
        <RadarMilestoneView
          v-if="viewMode === 'milestones'"
          :views="milestoneViews"
          :now="now"
          :query="query"
          :due-soon-days="store.thresholds.dueSoonDays"
          :lag-pct="store.thresholds.milestoneLagPct"
          @open-issue="openIssue"
          @row-menu="openRowMenu"
        />

        <template v-else>
        <!-- Status strip: needs attention (big, coloured) | fine (quiet). Click = filter. -->
        <Card body-class="grid grid-cols-1 @[36rem]/screen:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">
          <section v-for="(part, pi) in [HOT, CALM]" :key="pi" :class="pi === 1 ? 'border-t @[36rem]/screen:border-t-0 @[36rem]/screen:border-l border-border/60 bg-muted/30' : ''">
            <h3 class="px-3.5 pt-2 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
              {{ pi === 0 ? t('radar.needsAttention') : t('radar.fine') }}
            </h3>
            <div class="grid" :style="{ gridTemplateColumns: `repeat(${part.length}, minmax(0, 1fr))` }">
              <button
                v-for="s in part" :key="s"
                class="relative flex min-w-0 flex-col items-start gap-0.5 px-3.5 pt-1 pb-2.5 text-left transition-[background-color,opacity] hover:bg-accent/50"
                :class="[TONE_TEXT[s], statusFilter && statusFilter !== s ? 'opacity-45' : '']"
                :title="`${statusHint(s)} — ${t('radar.filterHint')}`"
                :aria-pressed="statusFilter === s"
                @click="toggleStatus(s)"
              >
                <span
                  class="font-semibold leading-tight tabular-nums"
                  :class="[pi === 0 ? 'text-2xl' : 'text-xl', counts[s] > 0 ? '' : 'text-muted-foreground/40']"
                >{{ counts[s] }}</span>
                <span class="flex max-w-full items-center gap-1.5 text-[12px] text-muted-foreground">
                  <span class="h-1.5 w-1.5 shrink-0 rounded-full" :class="TONE_BG[s]" />
                  <span class="truncate">{{ t(`radar.status.${s}`) }}</span>
                </span>
                <span v-if="statusFilter === s" class="absolute inset-x-2.5 bottom-0 h-0.5 rounded-t" :class="TONE_BG[s]" />
              </button>
            </div>
          </section>
        </Card>

        <!-- Filter state + table controls -->
        <div class="flex items-center gap-2 min-h-6 text-[12px] text-muted-foreground">
          <template v-if="statusFilter">
            {{ t('radar.filtering') }}
            <span class="inline-flex items-center gap-1 rounded-full py-0.5 pl-2 pr-1 font-medium" :class="TONE_CHIP[statusFilter]">
              {{ t(`radar.status.${statusFilter}`) }}
              <button class="rounded-full p-0.5 hover:bg-foreground/10" :title="t('radar.clearFilter')" :aria-label="t('radar.clearFilter')" @click="statusFilter = null">
                <X class="h-3 w-3" :stroke-width="2" />
              </button>
            </span>
          </template>
          <span v-else-if="groups.length">
            {{ groupMode === 'person' ? t('radar.groupsByPerson', { n: groups.length }, groups.length) : t('radar.groupsByProject', { n: groups.length }, groups.length) }}
          </span>
          <div class="ml-auto flex items-center gap-3">
            <button
              v-if="hiddenCount"
              class="inline-flex items-center gap-1 hover:text-foreground"
              :title="t('radar.settings.membersTitle')"
              @click="settingsOpen = true"
            >
              <EyeOff class="h-3 w-3" :stroke-width="1.75" />
              {{ t('radar.hiddenCount', { n: hiddenCount }) }}
            </button>
            <button
              v-if="groups.length"
              class="inline-flex items-center gap-1 rounded px-1 transition-colors"
              :class="byRepo ? 'text-foreground font-medium' : 'hover:text-foreground'"
              :aria-pressed="byRepo"
              :title="t('radar.byRepoHint')"
              @click="byRepo = !byRepo"
            >
              <BookMarked class="h-3 w-3" :class="byRepo ? 'text-primary' : ''" :stroke-width="1.75" />
              {{ t('radar.byRepo') }}
            </button>
            <button v-if="groups.length" class="font-medium text-primary hover:underline" @click="toggleAll">
              {{ allExpanded ? t('radar.collapseAll') : t('radar.expandAll') }}
            </button>
          </div>
        </div>

        <!-- Empty -->
        <div v-if="groups.length === 0" class="flex flex-col items-center justify-center min-h-60 text-center">
          <div class="flex h-12 w-12 items-center justify-center rounded-xl bg-muted mb-4">
            <SearchX class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
          </div>
          <p class="text-sm font-medium">{{ t('radar.nothingTitle') }}</p>
          <p class="text-xs text-muted-foreground mt-1">{{ t('radar.nothingHint') }}</p>
        </div>

        <!-- Rollup table -->
        <Card v-else body-class="text-xs">
          <div :class="GRID" class="pl-4 pr-3 h-8 border-b border-border/60 bg-muted/30 text-[11px] text-muted-foreground font-medium">
            <div class="truncate">{{ groupMode === 'person' ? t('radar.colPerson') : t('radar.colProject') }}</div>
            <div v-for="s in COLUMNS" :key="s" class="text-center truncate" :title="statusHint(s)">
              <span class="hidden @[40rem]/screen:inline">{{ t(`radar.status.${s}`) }}</span>
              <span class="inline-block h-1.5 w-1.5 rounded-full @[40rem]/screen:hidden" :class="TONE_BG[s]" :aria-label="t(`radar.status.${s}`)" />
            </div>
            <div class="text-center truncate" :title="t('radar.colTotal')">{{ t('radar.colTotal') }}</div>
            <div class="text-center truncate" :title="t('radar.colWorst')">{{ t('radar.colWorst') }}</div>
          </div>

          <div v-for="g in groups" :key="groupId(g)" class="border-b border-border/50 last:border-b-0">
            <button
              :class="GRID"
              class="relative w-full pl-4 pr-3 min-h-13 py-1.5 text-left hover:bg-accent/40 transition-colors"
              :aria-expanded="expanded.has(groupId(g))"
              @click="toggleGroup(g)"
              @contextmenu.prevent="openGroupMenu($event, g)"
            >
              <!-- Severity stripe: worst status needing attention -->
              <span v-if="groupSeverity(g)" class="absolute left-0 inset-y-2 w-[3px] rounded-r" :class="TONE_BG[groupSeverity(g)!]" />
              <span class="flex items-center gap-2 min-w-0">
                <ChevronRight
                  class="h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform"
                  :class="{ 'rotate-90': expanded.has(groupId(g)) }"
                  :stroke-width="2"
                />
                <span class="hidden h-6.5 w-6.5 shrink-0 items-center justify-center rounded-full bg-muted text-[11px] font-semibold text-muted-foreground @[40rem]/screen:flex">
                  {{ groupInitial(g) }}
                </span>
                <span class="flex min-w-0 flex-col">
                  <span class="flex items-center gap-1.5 min-w-0">
                    <span class="truncate text-[13px] font-semibold" :class="{ 'italic font-medium text-muted-foreground': g.key === null }">{{ groupLabel(g) }}</span>
                    <span
                      v-if="isTesterGroup(g)"
                      class="shrink-0 rounded border border-info/30 bg-info/15 px-1 text-[10px] font-medium text-info"
                      :title="t('radar.testerHint')"
                    >{{ t('radar.tester') }}</span>
                  </span>
                  <span class="truncate text-[11px] text-muted-foreground" :title="g.related.join(', ')">{{ g.related.join(' · ') }}</span>
                </span>
              </span>
              <span v-for="s in COLUMNS" :key="s" class="text-center tabular-nums">
                <span v-if="g.counts[s] > 0" class="text-[15px] font-semibold" :class="TONE_TEXT[s]">{{ g.counts[s] }}</span>
                <span v-else class="text-muted-foreground/35">·</span>
              </span>
              <span class="text-center font-semibold tabular-nums">{{ g.total }}</span>
              <span class="text-center tabular-nums" :class="g.worstLateDays ? 'text-destructive font-semibold' : 'text-muted-foreground/40'">
                {{ g.worstLateDays ? t('radar.nDays', { n: g.worstLateDays }, g.worstLateDays) : '–' }}
              </span>
            </button>

            <!-- Issues of the group -->
            <div v-if="expanded.has(groupId(g))" class="bg-muted/25 border-t border-border/40 pt-1 pb-1.5">
              <div :class="IGRID" class="pl-9 pr-3 py-1 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground/80">
                <span>{{ t('radar.colIssue') }}</span>
                <span class="hidden @[36rem]/screen:block truncate">{{ t('radar.colBoardStatus') }}</span>
                <span class="truncate">{{ t('radar.colDeadline') }}</span>
                <span class="truncate text-right">{{ t('radar.colUpdated') }}</span>
              </div>
              <template v-for="{ section, rows } in groupSections(g)" :key="section?.key ?? 'all'">
              <!-- Repo header: project (person mode), repo, open count, what needs attention. Click = fold. -->
              <button
                v-if="section"
                class="mx-1.5 mt-1.5 flex w-[calc(100%-0.75rem)] items-center gap-2 rounded-md px-2 py-1 text-left text-[11.5px] hover:bg-accent/50"
                :aria-expanded="!foldedRepos.has(repoId(g, section))"
                @click="toggleRepo(g, section)"
              >
                <ChevronRight
                  class="h-3 w-3 shrink-0 text-muted-foreground transition-transform"
                  :class="{ 'rotate-90': !foldedRepos.has(repoId(g, section)) }"
                  :stroke-width="2"
                />
                <template v-if="groupMode === 'person'">
                  <span class="h-1.75 w-1.75 shrink-0 rounded-[2px]" :class="swatchClass(section.projectName)" />
                  <span class="shrink-0 font-medium text-muted-foreground">{{ section.projectName }}</span>
                  <span class="shrink-0 text-muted-foreground/50">/</span>
                </template>
                <BookMarked v-else class="h-3 w-3 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <span class="truncate font-mono text-[11.5px] font-semibold text-foreground">{{ section.repo }}</span>
                <span class="shrink-0 rounded-full bg-muted px-1.5 text-[10px] font-medium tabular-nums text-muted-foreground">{{ section.total }}</span>
                <span class="ml-auto flex shrink-0 items-center gap-2.5 tabular-nums">
                  <span
                    v-for="st in sectionHot(section)" :key="st"
                    class="flex items-center gap-1 text-[11px] font-semibold"
                    :class="TONE_TEXT[st]"
                    :title="t(`radar.status.${st}`)"
                  >
                    <span class="h-1.5 w-1.5 rounded-full" :class="TONE_BG[st]" />{{ section.counts[st] }}
                  </span>
                </span>
              </button>
              <div v-if="!section || !foldedRepos.has(repoId(g, section))" class="divide-y divide-border/40" :class="{ 'ml-3 border-l border-border/50': section }">
              <RadarIssueRow
                v-for="{ issue: i, depth, hasChildren, hidden } in sectionRows(g, rows)" :key="i.key"
                :issue="i"
                :depth="depth"
                :has-children="hasChildren"
                :hidden="hidden"
                :now="now"
                :show-repo="!section || section.repo !== i.repo"
                :show-project="groupMode === 'person' && (!section || section.projectId !== i.projectId)"
                :people="issuePeople(i, g)"
                :co-assigned="groupMode === 'person'"
                :show-unassigned="groupMode === 'project'"
                @toggle-children="toggleChildren(g, i)"
                @open="openIssue(i)"
                @menu="openRowMenu($event, i)"
              />
              </div>
              </template>
            </div>
          </div>
        </Card>
        </template>
      </div>
    </div>

    <ContextMenu :open="!!rowMenu" :x="rowMenu?.x ?? 0" :y="rowMenu?.y ?? 0" @close="rowMenu = null">
      <DropdownItem @click="rowMenu && addTodo(rowMenu.issue)">
        <ListPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ t('focus.addTodoHint') }}
      </DropdownItem>
      <DropdownItem @click="openFromMenu">
        <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ t('radar.openOnGithub') }}
      </DropdownItem>
      <DropdownItem @click="copyLinkFromMenu">
        <Link2 class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ t('radar.copyLink') }}
      </DropdownItem>
    </ContextMenu>
    <ContextMenu :open="!!groupMenu" :x="groupMenu?.x ?? 0" :y="groupMenu?.y ?? 0" @close="groupMenu = null">
      <DropdownItem @click="hideGroup">
        <EyeOff class="h-3.5 w-3.5" :stroke-width="1.75" />
        {{ t('radar.hideMember', { name: groupMenu ? groupLabel(groupMenu.group) : '' }) }}
      </DropdownItem>
    </ContextMenu>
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
