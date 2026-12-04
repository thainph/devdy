<script setup lang="ts">
/**
 * The desktop layout's frame, the desktop app's chrome (src/components/shell):
 * the title bar with the project / screen tabs and the pending pill, the
 * sidebar (rows the remote protocol cannot serve left out), and the main area
 * whole or split, each half rendering what the surface router resolves for its
 * screen (./panes.ts). Plus the command palette, Focus mode and the keyboard
 * (./keymap.ts: the desktop's shortcuts, browser-reserved ones on ⌥).
 *
 * Tabs, the split, its ratio and the sidebar / Focus state are per browser
 * (stores/workspaceTabs, stores/uiLayout: localStorage).
 */
import { computed, onBeforeUnmount, provide, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Columns2 } from 'lucide-vue-next'
import AppSidebar from '@/components/shell/AppSidebar.vue'
import AppTitlebar from '@/components/shell/AppTitlebar.vue'
import FocusModePill from '@/components/shell/FocusModePill.vue'
import SplitHost from '@/components/shell/SplitHost.vue'
import WorkspaceTabsBar from '@/components/shell/WorkspaceTabsBar.vue'
import { buildTabMenu, type TabMenuAction, type TabMenuEntry } from '@/components/shell/tabMenu'
import type { PaletteMode } from '@/components/shell/palette'
import PendingApprovalsPill from '@/components/PendingApprovalsPill.vue'
import { ConfirmModal, PromptModal, ToastHost } from '@/components/ui'
import QuotaSheet from '@/controller/components/QuotaSheet.vue'
import { QUOTA_KEY } from '@/controller/quotaContext'
import { toggleActiveListPane } from '@/composables/useListPane'
import { useToast } from '@/composables/useToast'
import { entryLabel } from '@/lib/tabMeta'
import { activityRank, sortByActivity } from '@/lib/tabSort'
import { tabEntryKey, type TabColor, type TabEntry } from '@/lib/workspaceState'
import { runIdOf } from '@/lib/remoteDesktop/surfaceHash'
import type { SurfaceParams } from '@/lib/surfaces'
import type { WebCommand } from '@/lib/shortcutsWeb'
import { useUILayoutStore } from '@/stores/uiLayout'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import { useControllerSession } from '../session'
import { installKeymap, isEditableTarget, isMacPlatform, modalOpen } from './keymap'
import PermissionCorner from './PermissionCorner.vue'
import { useShellNav } from './shellNav'
import { createShellSource, type ProjectLiveState } from './sources/shell'
import { useSurfaceRouter } from './surfaceRouter'
import { openWebItemCreate } from './itemCreate'
import WebCommandPalette from './WebCommandPalette.vue'

const router = useSurfaceRouter()
const session = useControllerSession()
provide(QUOTA_KEY, session.quotaCtx)
const tabs = useWorkspaceTabsStore()
const ui = useUILayoutStore()
const { t } = useI18n()
const { toast } = useToast()

const source = createShellSource(session)

// The session's one-line notices (a turn the Host refused, an attachment that
// is not an image, "Always" not kept…): the phone shows them in its toast, this
// layout in its own.
watch(
  () => session.runStore.state.notice,
  (notice) => {
    if (!notice) return
    toast.info(notice)
    session.runStore.clearNotice()
  },
  { immediate: true },
)
const nav = useShellNav(router, source)
const mac = isMacPlatform()

// ── Tabs ─────────────────────────────────────────────────────────────────────
const IDLE: ProjectLiveState = { running: false, pending: 0 }

function labelOf(e: TabEntry): string {
  return entryLabel(e, t, (id) => source.projectName(id) ?? t('misc.tabs.project'))
}

function stateOf(e: TabEntry): ProjectLiveState {
  return (e.type === 'project' && source.projectStates.value[e.projectId]) || IDLE
}

function activityOf(e: TabEntry): ProjectLiveState | null {
  return e.type === 'project' ? (source.projectStates.value[e.projectId] ?? IDLE) : null
}
const isBusy = (e: TabEntry) => activityRank(activityOf(e)) < 2
const anyActive = computed(() => tabs.entries.some(isBusy))

function sortTabsByActivity(): void {
  tabs.reorder(sortByActivity(tabs.entries, activityOf))
}

function menuFor(tab: TabEntry): TabMenuEntry[] {
  return buildTabMenu(
    tab,
    {
      // No windows to pop out to, no Finder / path / editable project settings.
      canPopout: false,
      projectExtras: false,
      canOpenRight: router.canOpenInRightHalf(tab),
      anyActive: anyActive.value,
      autoSort: tabs.autoSort,
      othersCount: tabs.entries.filter((x) => !x.pinned && tabEntryKey(x) !== tabEntryKey(tab)).length,
      rightCount: router.entriesRightOf(tab).length,
      idleCount: router.idleEntries(isBusy).length,
    },
    t,
  )
}

function onMenu(action: TabMenuAction, tab: TabEntry): void {
  switch (action) {
    case 'newSession':
      if (tab.type === 'project') startSession(tab.projectId)
      return
    case 'openRight':
      return router.openInRightHalf(tab)
    case 'pin':
      return tabs.setPinned(tabEntryKey(tab), !tab.pinned)
    case 'sortByActivity':
      return sortTabsByActivity()
    case 'autoSort':
      tabs.setAutoSort(!tabs.autoSort)
      if (tabs.autoSort) sortTabsByActivity()
      return
    case 'close':
      return router.closeEntry(tab)
    case 'closeOthers':
      return router.closeOtherEntries(tab)
    case 'closeRight':
      return router.closeEntriesRightOf(tab)
    case 'closeIdle':
      return router.closeIdleEntries(isBusy)
  }
}

function onColor(tab: TabEntry, color: TabColor | null): void {
  tabs.setColor(tabEntryKey(tab), color)
}

/** A drag dropped a tab. Arranging by hand ends auto-sort. */
function onMove(from: number, to: number): void {
  if (from !== to && tabs.autoSort) {
    tabs.setAutoSort(false)
    toast.info(t('misc.tabs.autoSortOff'))
  }
  tabs.move(from, to)
}

const splitLabel = computed(() =>
  router.isSplit.value
    ? t('surfaces.tabs.splitOff')
    : router.canSplit.value
      ? t('surfaces.tabs.splitOn')
      : t('surfaces.tabs.splitNeedsSession'),
)

/** A new session in `projectId`: its project tab with no run yet (the run
 * screen starts one from its composer). */
function startSession(projectId: string): void {
  router.open({ kind: 'project', projectId, runId: null })
}

// ── Pending pill + the corner stack (T2) ─────────────────────────────────────
const corner = ref<InstanceType<typeof PermissionCorner> | null>(null)
function onPendingPill(): void {
  const target = source.firstPending.value
  if (!target) return
  router.openSession(target.open)
  // The asking run's card comes to the front — a worker's own, not its
  // conductor's (unless the session docks it, split).
  corner.value?.bring(target.ask)
}
// While split, a session's prompt is docked in its own pane, not stacked.
const dockedRunIds = computed(() =>
  router.isSplit.value
    ? [runIdOf(router.left.value), runIdOf(router.right.value)].filter((id): id is string => !!id)
    : [],
)

// ── Layout ───────────────────────────────────────────────────────────────────
const sidebarVisible = computed(() => !ui.sidebarHidden && !ui.focusMode)

// ── Palette + keyboard ───────────────────────────────────────────────────────
const paletteMode = ref<PaletteMode | null>(null)
const palette = ref<InstanceType<typeof WebCommandPalette> | null>(null)
function togglePalette(mode: PaletteMode): void {
  paletteMode.value = paletteMode.value === mode ? null : mode
}

function onCommand(c: WebCommand): void {
  switch (c.cmd) {
    case 'palette':
      return togglePalette('all')
    case 'quickOpen':
      return togglePalette('quick')
    case 'settings':
      return router.openSurface('settings')
    case 'shortcuts':
      return router.openSurface('about')
    case 'gotoTab':
      return router.goToTabNumber(c.n)
    case 'tabOffset':
      return router.goToTabOffset(c.delta)
    case 'closeTab':
      return router.closeCurrentTab()
    case 'toggleSplit':
      return router.toggleSplit()
    case 'toggleSidebar':
      return ui.toggleSidebar()
    case 'toggleList':
      return void toggleActiveListPane()
    case 'toggleFocus':
      return ui.toggleFocus()
    case 'newSession':
      return palette.value?.newSession()
    case 'newTodo':
      // The new-todo form, captured from the session on screen (as the desktop's ⌥⌘N).
      return openWebItemCreate(router, 'todo')
  }
}
const offKeymap = installKeymap(onCommand, mac)

// Esc leaves Focus mode — unless something closer owns the key: a text field,
// an open dialog / menu, or a peeked list (it stops the event itself).
function onFocusEscape(e: KeyboardEvent): void {
  if (e.key !== 'Escape' || !ui.focusMode || e.defaultPrevented) return
  if (isEditableTarget(e.target)) return
  if (modalOpen(true)) return
  ui.focusMode = false
}
window.addEventListener('keydown', onFocusEscape)

onBeforeUnmount(() => {
  offKeymap()
  window.removeEventListener('keydown', onFocusEscape)
})

const CONNECTION_DOT = { ok: 'bg-success', wait: 'bg-warning', down: 'bg-destructive' } as const
</script>

<template>
  <div class="app-shell ctl-desktop-shell flex flex-col h-dvh bg-background text-foreground overflow-hidden">
    <AppTitlebar v-if="!ui.focusMode" :divider="tabs.entries.length > 0">
      <WorkspaceTabsBar
        :entries="tabs.entries"
        :label-of="labelOf"
        :state-of="stateOf"
        :look-of="router.lookOf"
        :colors="tabs.colors"
        :is-split="router.isSplit.value"
        :can-split="router.canSplit.value"
        :split-label="splitLabel"
        :menu-for="menuFor"
        @select="router.selectEntry"
        @close="router.closeEntry"
        @move="onMove"
        @menu="onMenu"
        @color="onColor"
        @toggle-split="router.toggleSplit"
      />
      <template #actions>
        <PendingApprovalsPill :count="source.pendingTotal.value" @click="onPendingPill" />
      </template>
    </AppTitlebar>

    <div class="flex flex-1 min-h-0">
      <!-- While split the sidebar shrinks to its icons, as on the desktop. -->
      <AppSidebar :rows="nav.rows.value" :visible="sidebarVisible" :compact="router.isSplit.value" @select="nav.select">
        <template #footer="{ compact }">
          <!-- The browser's connection to the Host (the desktop shows its own
               version and Remote Control dot here). -->
          <div class="flex items-center justify-between gap-2 px-4 py-3 border-t border-border/50">
            <p v-if="!compact" class="text-2xs text-subtle-foreground font-mono">{{ t('remoteDesktop.footer.client') }}</p>
            <span
              class="inline-flex items-center gap-1.5 text-2xs text-muted-foreground"
              :title="source.connection.value.label"
              data-connection-dot
            >
              <span class="h-2 w-2 shrink-0 rounded-full" :class="CONNECTION_DOT[source.connection.value.tone]" />
              <span v-if="!compact">{{ t('remoteDesktop.footer.remote') }}</span>
            </span>
          </div>
        </template>
      </AppSidebar>

      <main class="flex-1 min-w-0 flex flex-col overflow-hidden">
        <div class="flex-1 min-w-0 overflow-hidden">
          <SplitHost
            :is-split="router.isSplit.value"
            :focused="router.focused.value"
            :ratio="tabs.ratio"
            :resize-label="t('surfaces.tabs.resizeSplit')"
            @focus="router.setFocused"
            @set-ratio="(r, total) => tabs.setRatio(r, total)"
          >
            <template #left>
              <component
                :is="router.resolve(router.left.value)"
                :surface="router.left.value"
                pane="left"
                :focused="router.focused.value === 'left'"
                @open-session="router.openSession"
                @open-surface="router.openSurface"
                @set-params="(p: SurfaceParams) => router.setParams(router.left.value, p)"
              />
            </template>
            <template #right>
              <component
                :is="router.resolve(router.right.value)"
                v-if="router.isSplit.value && router.right.value"
                :surface="router.right.value"
                pane="right"
                :focused="router.focused.value === 'right'"
                @open-session="router.openSession"
                @open-surface="router.openSurface"
                @set-params="(p: SurfaceParams) => router.right.value && router.setParams(router.right.value, p)"
              />
              <div
                v-else-if="router.isSplit.value"
                class="flex flex-1 flex-col items-center justify-center gap-2 p-6 text-center"
              >
                <Columns2 class="h-6 w-6 text-subtle-foreground" :stroke-width="1.5" />
                <p class="max-w-xs text-sm text-muted-foreground">{{ t('surfaces.tabs.rightEmpty') }}</p>
              </div>
            </template>
          </SplitHost>
        </div>
      </main>
    </div>

    <FocusModePill v-if="ui.focusMode" :shortcut="mac ? '⌘.' : 'Ctrl+.'" @exit="ui.focusMode = false" />

    <WebCommandPalette
      ref="palette"
      v-model:mode="paletteMode"
      :screens="nav.screens.value"
      @new-session="startSession"
    />

    <PermissionCorner ref="corner" :docked-run-ids="dockedRunIds" @open-session="router.openSession" />

    <QuotaSheet />
    <ConfirmModal />
    <PromptModal />
    <ToastHost />
  </div>
</template>
