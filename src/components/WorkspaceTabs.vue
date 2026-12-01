<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ArrowRightToLine,
  ArrowUpNarrowWide,
  Check,
  ChevronDown,
  Columns2,
  Copy,
  ExternalLink,
  FolderSearch,
  Moon,
  PanelRight,
  PanelRightClose,
  Pin,
  PinOff,
  Plus,
  Settings,
  X,
  XSquare,
} from 'lucide-vue-next'
import { revealItemInDir } from '@tauri-apps/plugin-opener'
import router from '@/router'
import { useToast } from '@/composables/useToast'
import { Button, ContextMenu, DropdownItem, DropdownMenu, DropdownSeparator } from '@/components/ui'
import WorkspaceTab from '@/components/WorkspaceTab.vue'
import { tabEntryKey, useWorkspaceTabsStore, type TabColor, type TabEntry } from '@/stores/workspaceTabs'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useProjectsStore } from '@/stores/projects'
import { useRunsStore } from '@/stores/runs'
import { useDragSort } from '@/composables/useDragSort'
import { entryIcon, entryLabel, TAB_TINTS } from '@/lib/tabMeta'
import { TAB_COLORS } from '@/lib/workspaceState'
import { tabStripLayout } from '@/lib/tabStripLayout'
import { activityRank, sortByActivity } from '@/lib/tabSort'
import { popOutSurface, routedKey } from '@/lib/surfaceOpen'
import {
  canOpenInRightHalf,
  canSplit,
  closeEntriesRightOf,
  closeEntry,
  closeIdleEntries,
  closeOtherEntries,
  entriesRightOf,
  idleEntries,
  openInRightHalf,
  selectEntry,
  toggleSplit,
} from '@/lib/tabActions'

/**
 * The shared tab strip of the main window: one tab per open PROJECT (its runs
 * are switched from RunView's History list; the tab returns to the last-viewed
 * run), PAGE (Dashboard, Settings…) and SURFACE — PR Inbox, Calendar, Slack
 * threads, Todos, a file… shown in this window instead of their own
 * (lib/surfaces). A surface tab can pop out into its own window.
 *
 * Split view is a mode, toggled by the button at the strip's right edge (⌘\): on,
 * a session tab shows in the left half and any other tab in the right half
 * (lib/tabActions). Both tabs on screen are marked, the focused one lifted.
 *
 * Aggregate live status (any run streaming / awaiting permission) is read from
 * liveRuns.
 */

const { t } = useI18n()
const tabsStore = useWorkspaceTabsStore()
const live = useLiveRunsStore()
const projectsStore = useProjectsStore()
const runsStore = useRunsStore()
const { toast } = useToast()

/** The tab the router shows (reactive: reads the router's current route). */
const routed = computed(() => routedKey())

function isActive(e: TabEntry): boolean {
  const key = tabEntryKey(e)
  if (tabsStore.isSplit) {
    return tabsStore.focusedPane === 'right' ? key === tabsStore.splitId : key === routed.value
  }
  return key === routed.value
}

/** Shown in the half that doesn't have the focus — dimmer than active, still marked. */
function isVisible(e: TabEntry): boolean {
  const key = tabEntryKey(e)
  return key === routed.value || key === tabsStore.splitId
}

function look(e: TabEntry): 'active' | 'visible' | 'idle' {
  return isActive(e) ? 'active' : isVisible(e) ? 'visible' : 'idle'
}

function projectName(projectId: string): string {
  return projectsStore.projects.find((p) => p.id === projectId)?.name ?? t('misc.tabs.project')
}

function label(e: TabEntry): string {
  return entryLabel(e, t, projectName)
}

interface ProjectState {
  running: boolean
  pending: number
}

/**
 * Live status per open project, built in one pass over the sessions. A computed
 * rather than a per-tab helper so a drag — which re-renders the strip on every
 * pointer frame — doesn't re-scan every session four times per tab per frame.
 */
const states = computed(() => {
  const map: Record<string, ProjectState> = {}
  for (const tab of tabsStore.tabs) map[tab.projectId] = { running: false, pending: 0 }
  live.sessions.forEach((s) => {
    // A worker is shown (and its permissions answered) inside its conductor's
    // session, which may be in another project — light that project's tab.
    const parentId = runsStore.runMeta.get(s.runId)?.conductor_run_id
    const owner = (parentId && runsStore.runMeta.get(parentId)?.project_id) || s.projectId
    const st = map[owner]
    if (!st) return
    if (s.status === 'running') st.running = true
    st.pending += s.permissionQueue.length
  })
  return map
})

function stateOf(e: TabEntry): ProjectState {
  return (e.type === 'project' && states.value[e.projectId]) || { running: false, pending: 0 }
}

// Right-click menu of a tab.
const menu = ref<{ open: boolean; x: number; y: number; tab: TabEntry | null }>({ open: false, x: 0, y: 0, tab: null })
function openMenu(e: TabEntry, ev: MouseEvent) {
  menu.value = { open: true, x: ev.clientX, y: ev.clientY, tab: e }
}
function closeMenu() {
  menu.value.open = false
}
function runMenu(action: () => void) {
  closeMenu()
  action()
}

function activityOf(e: TabEntry): ProjectState | null {
  return e.type === 'project' ? (states.value[e.projectId] ?? null) : null
}
const isBusy = (e: TabEntry) => activityRank(activityOf(e)) < 2

/** Any project tab busy (streaming or awaiting a permission)? Enables "Sort by activity". */
const anyActive = computed(() => Object.values(states.value).some((s) => activityRank(s) < 2))

function sortTabsByActivity() {
  tabsStore.reorder(sortByActivity(tabsStore.entries, activityOf))
}

// Auto-sort: a project that gets busier (a run starts, a permission is asked)
// moves its tab up. One going quiet stays put, so the strip doesn't jump back.
const ranks = computed(() => {
  const out: Record<string, number> = {}
  for (const [id, st] of Object.entries(states.value)) out[id] = activityRank(st)
  return out
})
watch(ranks, (next, prev) => {
  if (!tabsStore.autoSort) return
  if (Object.entries(next).some(([id, r]) => r < (prev?.[id] ?? 2))) sortTabsByActivity()
})

function toggleAutoSort() {
  tabsStore.setAutoSort(!tabsStore.autoSort)
  if (tabsStore.autoSort) sortTabsByActivity()
}

const menuColor = computed(() => (menu.value.tab ? (tabsStore.colors[tabEntryKey(menu.value.tab)] ?? null) : null))
function setColor(color: TabColor | null) {
  if (menu.value.tab) tabsStore.setColor(tabEntryKey(menu.value.tab), color)
  closeMenu()
}

const menuRightCount = computed(() => (menu.value.open && menu.value.tab ? entriesRightOf(menu.value.tab).length : 0))
const menuIdleCount = computed(() => (menu.value.open ? idleEntries(isBusy).length : 0))
const menuOthersCount = computed(() =>
  menu.value.tab ? tabsStore.entries.filter((x) => !x.pinned && tabEntryKey(x) !== tabEntryKey(menu.value.tab!)).length : 0,
)

function popOut(e: TabEntry) {
  if (e.type === 'surface') void popOutSurface(e.id)
}

// --- Project actions ------------------------------------------------------------
function projectOf(e: TabEntry) {
  return e.type === 'project' ? projectsStore.projects.find((p) => p.id === e.projectId) : undefined
}

async function newSession(e: TabEntry) {
  if (e.type !== 'project') return
  const projectId = e.projectId
  let runId: string
  try {
    runId = (await runsStore.createSessionRun(projectId)).id
  } catch (err) {
    toast.error(t('run.createSessionFailed', { error: String(err) }))
    return
  }
  await runsStore.refreshMeta(projectId).catch(() => {})
  tabsStore.open(projectId, runId)
  await router.push({ name: 'project-run-detail', params: { projectId, runId } }).catch(() => {})
}

function revealProject(e: TabEntry) {
  const path = projectOf(e)?.path
  if (path) revealItemInDir(path).catch(() => toast.error(t('misc.tabs.revealFailed')))
}

async function copyProjectPath(e: TabEntry) {
  const path = projectOf(e)?.path
  if (!path) return
  try {
    await navigator.clipboard.writeText(path)
    toast.success(t('misc.tabs.pathCopied'))
  } catch {
    toast.error(t('files.tree.toastFailedCopyPath'))
  }
}

function openProjectSettings(e: TabEntry) {
  if (e.type === 'project') void router.push({ name: 'project-settings', params: { projectId: e.projectId } }).catch(() => {})
}

// --- Overflow (Chrome-style, lib/tabStripLayout) ------------------------------
// Tabs never shrink below TAB_MIN so a title stays readable; the rest hide
// behind the ▾ button, which lists every tab. The tab being opened always
// lands fully on screen (in split view, both halves' tabs do): the layout
// keeps them, and the room it lays out excludes the split button at the end
// of the row — counting it is what used to clip the last slot, exactly where
// a hidden tab is brought back.
const TAB_MIN = 140
const TAB_MAX = 200
const GAP = 4
const MORE_W = 52
/** The split toggle (Button icon-sm, 28px) and the gap before it. */
const CONTROLS_W = 28 + GAP
/** A pinned tab, and the divider after the pinned group. */
const PIN_W = 40
const PIN_SEP_W = 1

const wrapRef = ref<HTMLElement | null>(null)
const avail = ref(0)
let resize: ResizeObserver | null = null
onMounted(() => {
  resize = new ResizeObserver(([entry]) => {
    avail.value = entry.contentRect.width
  })
  if (wrapRef.value) resize.observe(wrapRef.value)
})
onBeforeUnmount(() => resize?.disconnect())
watch(wrapRef, (el, old) => {
  if (old) resize?.unobserve(old)
  if (el) resize?.observe(el)
})

/** Pinned tabs (always shown, icon-only) lead the strip; only the rest overflow. */
const pinnedCount = computed(() => tabsStore.entries.filter((e) => e.pinned).length)

const layout = computed(() => {
  const all = tabsStore.entries
  const np = pinnedCount.value
  const rest = all.slice(np)
  // The focused tab first, then the other half's tab in split view.
  const keep = [rest.findIndex(isActive), ...rest.map((e, i) => (isVisible(e) ? i : -1))].filter((i) => i >= 0)
  const pinnedW = np ? np * (PIN_W + GAP) + PIN_SEP_W + GAP : 0
  const l = tabStripLayout(
    rest.map(() => 1),
    avail.value > 0 ? Math.max(1, avail.value - CONTROLS_W - pinnedW) : 0,
    keep,
    { min: TAB_MIN, max: TAB_MAX, gap: GAP, more: MORE_W },
  )
  return {
    shown: [...all.slice(0, np).map((_, i) => i), ...l.shown.map((i) => i + np)],
    hidden: l.hidden.map((i) => i + np),
    width: l.width,
  }
})

const shownTabs = computed(() => layout.value.shown.map((i) => tabsStore.entries[i]).filter(Boolean))
const hiddenCount = computed(() => layout.value.hidden.length)

const tabWidth = computed(() => ({ width: `${layout.value.width}px` }))
const pinWidth = { width: `${PIN_W}px` }

// --- Drag & drop reorder ---------------------------------------------------
// The tab strip is a single-row case of the shared sortable; the whole tab is
// the handle, so a press only becomes a drag past a few
// pixels of travel — below that it stays an ordinary click.
const stripRef = ref<HTMLElement | null>(null)
const { dragFrom, start: startDrag, itemStyle: tabStyle, clickWasDrag } = useDragSort({
  container: stripRef,
  // Indices are positions among the SHOWN units; map them back to the strip.
  onDrop: (from, to) => {
    const { shown } = layout.value
    if (shown[from] === undefined || shown[to] === undefined) return
    // Arranging by hand ends auto-sort, which would undo it on the next run.
    if (from !== to && tabsStore.autoSort) {
      tabsStore.setAutoSort(false)
      toast.info(t('misc.tabs.autoSortOff'))
    }
    tabsStore.move(shown[from], shown[to])
  },
})

/** Click after a drag means "drop here", not "switch to this tab". */
function onTabClick(e: TabEntry) {
  if (clickWasDrag()) return
  selectEntry(e)
}

const splitLabel = computed(() =>
  tabsStore.isSplit ? t('surfaces.tabs.splitOff') : canSplit() ? t('surfaces.tabs.splitOn') : t('surfaces.tabs.splitNeedsSession'),
)
</script>

<template>
  <!-- Lives inside the app title bar (see App.vue), which owns the row's height,
       background and bottom border — hence none of those here. -->
  <div
    v-if="tabsStore.entries.length > 0"
    ref="wrapRef"
    class="flex items-center gap-1 min-w-0 flex-1 h-full overflow-hidden"
  >
  <div ref="stripRef" class="flex items-center gap-1 min-w-0 h-full overflow-hidden">
    <template v-for="(tab, index) in shownTabs" :key="tabEntryKey(tab)">
      <!-- divider after the pinned group -->
      <span v-if="pinnedCount > 0 && index === pinnedCount" class="h-4 w-px shrink-0 bg-border" aria-hidden="true" />
      <WorkspaceTab
        :data-drag-index="index"
        :tab="tab"
        :label="label(tab)"
        :running="stateOf(tab).running"
        :pending="stateOf(tab).pending"
        :color="tabsStore.colors[tabEntryKey(tab)] ?? null"
        :look="dragFrom === index ? 'active' : look(tab)"
        :class="dragFrom === index ? 'shadow-md !cursor-grabbing' : ''"
        :style="[tab.pinned ? pinWidth : tabWidth, tabStyle(index)]"
        :title="`${label(tab)} — ${t('misc.tabs.dragToReorder')}`"
        @pointerdown="startDrag(index, $event)"
        @click="onTabClick(tab)"
        @contextmenu.prevent="openMenu(tab, $event)"
        @close="closeEntry(tab)"
      />
    </template>
  </div>

  <ContextMenu :open="menu.open" :x="menu.x" :y="menu.y" @close="closeMenu">
    <template v-if="menu.tab">
      <!-- open -->
      <DropdownItem v-if="menu.tab.type === 'project'" @click="runMenu(() => void newSession(menu.tab!))">
        <Plus class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        {{ t('misc.tabs.newSession') }}
      </DropdownItem>
      <DropdownItem v-if="menu.tab.type === 'surface'" @click="runMenu(() => popOut(menu.tab!))">
        <ExternalLink class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        {{ t('surfaces.tabs.popOut') }}
      </DropdownItem>
      <DropdownItem v-if="menu.tab.type !== 'project'" :disabled="!canOpenInRightHalf(menu.tab)" @click="runMenu(() => void openInRightHalf(menu.tab!))">
        <PanelRight class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        {{ t('misc.tabs.openRight') }}
      </DropdownItem>
      <DropdownSeparator />

      <!-- pin / colour -->
      <DropdownItem @click="runMenu(() => tabsStore.setPinned(tabEntryKey(menu.tab!), !menu.tab!.pinned))">
        <component :is="menu.tab.pinned ? PinOff : Pin" class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        {{ menu.tab.pinned ? t('misc.tabs.unpin') : t('misc.tabs.pin') }}
      </DropdownItem>
      <div class="flex items-center gap-2 px-2.5 py-1.5 text-body text-popover-foreground">
        <span class="flex-1">{{ t('misc.tabs.color') }}</span>
        <button
          type="button"
          role="menuitem"
          class="flex h-4 w-4 items-center justify-center rounded-full text-muted-foreground shadow-[inset_0_0_0_1px_hsl(var(--border))] cursor-pointer focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          :class="!menuColor && 'ring-2 ring-foreground/70 ring-offset-1 ring-offset-popover'"
          :title="t('misc.tabs.noColor')"
          :aria-label="t('misc.tabs.noColor')"
          @click="setColor(null)"
        >
          <X class="h-2.5 w-2.5" :stroke-width="2.5" />
        </button>
        <button
          v-for="c in TAB_COLORS"
          :key="c"
          type="button"
          role="menuitem"
          class="h-4 w-4 rounded-full shadow-[inset_0_0_0_1px_rgb(0_0_0/0.12)] cursor-pointer focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          :class="menuColor === c && 'ring-2 ring-foreground/70 ring-offset-1 ring-offset-popover'"
          :style="{ background: TAB_TINTS[c] }"
          :title="t(`misc.tabs.colors.${c}`)"
          :aria-label="t(`misc.tabs.colors.${c}`)"
          @click="setColor(c)"
        />
      </div>

      <!-- project -->
      <template v-if="menu.tab.type === 'project'">
        <DropdownSeparator />
        <DropdownItem @click="runMenu(() => revealProject(menu.tab!))">
          <FolderSearch class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          {{ t('misc.tabs.revealInFinder') }}
        </DropdownItem>
        <DropdownItem @click="runMenu(() => void copyProjectPath(menu.tab!))">
          <Copy class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          {{ t('misc.tabs.copyPath') }}
        </DropdownItem>
        <DropdownItem @click="runMenu(() => openProjectSettings(menu.tab!))">
          <Settings class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
          {{ t('misc.tabs.projectSettings') }}
        </DropdownItem>
      </template>
      <DropdownSeparator />

      <!-- order -->
      <DropdownItem :disabled="!anyActive || tabsStore.autoSort" @click="runMenu(sortTabsByActivity)">
        <ArrowUpNarrowWide class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        {{ t('misc.tabs.sortByActivity') }}
      </DropdownItem>
      <DropdownItem role="menuitemcheckbox" :aria-checked="tabsStore.autoSort" @click="runMenu(toggleAutoSort)">
        <span class="flex h-3.5 w-3.5 shrink-0 items-center justify-center">
          <Check v-if="tabsStore.autoSort" class="h-3.5 w-3.5" :stroke-width="2" />
        </span>
        {{ t('misc.tabs.autoSort') }}
      </DropdownItem>
      <DropdownSeparator />

      <!-- close -->
      <DropdownItem @click="runMenu(() => closeEntry(menu.tab!))">
        <X class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        {{ t('misc.tabs.closeTab') }}
      </DropdownItem>
      <DropdownItem :disabled="menuOthersCount === 0" @click="runMenu(() => void closeOtherEntries(menu.tab!))">
        <XSquare class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        {{ t('misc.tabs.closeOthers') }}
      </DropdownItem>
      <DropdownItem :disabled="menuRightCount === 0" @click="runMenu(() => void closeEntriesRightOf(menu.tab!))">
        <ArrowRightToLine class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        <span class="flex-1">{{ t('misc.tabs.closeRight') }}</span>
        <span v-if="menuRightCount" class="text-meta text-muted-foreground tabular-nums">{{ menuRightCount }}</span>
      </DropdownItem>
      <DropdownItem :disabled="menuIdleCount === 0" @click="runMenu(() => closeIdleEntries(isBusy))">
        <Moon class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        <span class="flex-1">{{ t('misc.tabs.closeIdle') }}</span>
        <span v-if="menuIdleCount" class="text-meta text-muted-foreground tabular-nums">{{ menuIdleCount }}</span>
      </DropdownItem>
    </template>
  </ContextMenu>

  <!-- Every tab, for the ones hidden past the edge (Chrome's tab list). -->
  <DropdownMenu v-if="hiddenCount > 0" align="right" class="shrink-0">
    <template #trigger>
      <button
        type="button"
        class="flex h-7 items-center gap-1 rounded-md px-2 text-meta font-medium text-muted-foreground hover:bg-accent/50 hover:text-foreground cursor-pointer"
        :title="t('misc.tabs.allTabs', { n: hiddenCount })"
        :aria-label="t('misc.tabs.allTabs', { n: hiddenCount })"
      >
        +{{ hiddenCount }}
        <ChevronDown class="h-3.5 w-3.5" :stroke-width="2" />
      </button>
    </template>
    <div class="max-h-[60vh] w-72 overflow-y-auto">
      <DropdownItem
        v-for="entry in tabsStore.entries"
        :key="tabEntryKey(entry)"
        :class="isActive(entry) ? 'bg-accent' : ''"
        @click="selectEntry(entry)"
      >
        <component :is="entryIcon(entry)" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
        <span class="min-w-0 flex-1 truncate">{{ label(entry) }}</span>
        <span
          v-if="stateOf(entry).pending > 0"
          class="flex h-4 min-w-[16px] items-center justify-center rounded-full bg-warning px-1 text-2xs font-medium text-warning-foreground leading-none shrink-0"
        >{{ stateOf(entry).pending }}</span>
        <span
          class="flex h-4 w-4 items-center justify-center rounded shrink-0 text-muted-foreground hover:bg-foreground/10 hover:text-foreground"
          role="button"
          :aria-label="t('misc.tabs.closeTab')"
          @click.stop="closeEntry(entry)"
        >
          <X class="h-3 w-3" :stroke-width="2" />
        </span>
      </DropdownItem>
    </div>
  </DropdownMenu>

  <!-- Split view on / off (⌘\) — pinned to the strip's right edge, however
       few tabs are open. -->
  <Button
    variant="ghost"
    size="icon-sm"
    class="ml-auto shrink-0"
    :class="tabsStore.isSplit && 'bg-primary/15 text-primary hover:bg-primary/25 hover:text-primary'"
    :disabled="!canSplit()"
    :title="splitLabel"
    :aria-label="splitLabel"
    :aria-pressed="tabsStore.isSplit"
    @click="toggleSplit"
  >
    <component :is="tabsStore.isSplit ? PanelRightClose : Columns2" class="h-3.5 w-3.5" :stroke-width="1.75" />
  </Button>
  </div>
</template>
