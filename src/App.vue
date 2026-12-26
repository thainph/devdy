<script setup lang="ts">
import { computed, defineAsyncComponent, onMounted, onBeforeUnmount, reactive, ref, watch } from 'vue'
import { RouterView, useRoute, useRouter } from 'vue-router'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { useProjectsStore } from '@/stores/projects'
import { useFocusStore } from '@/stores/focus'
import { useGithubMentionsStore } from '@/stores/githubMentions'
import { usePrInboxStore } from '@/stores/prInbox'
import { FOCUS_OPEN_WINDOW, type FocusOpenTodo } from '@/lib/focus'
import { invoke } from '@/lib/tauri'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useClaudeConnectorsStore } from '@/stores/claudeConnectors'
import { tabEntryKey, useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import { useUILayoutStore } from '@/stores/uiLayout'
import { useI18n } from 'vue-i18n'
import { setLocale } from '@/i18n'
import { Columns2, ListTodo, LockKeyhole, Slack, StickyNote } from 'lucide-vue-next'
import { activeListPaneHidden, toggleActiveListPane } from '@/composables/useListPane'
import type { SidebarBadge, SidebarRow } from '@/components/shell/sidebar'
import type { PaletteMode } from '@/components/shell/palette'
import { ConfirmModal, PromptModal, ToastHost } from '@/components/ui'
import SyncFreezeBanner from '@/components/deviceSync/SyncFreezeBanner.vue'
import { useEnginesStore } from '@/stores/engines'
import { PR_INBOX_OPEN_WINDOW, PR_INBOX_WINDOW_OPEN_ROUTE, type PrInboxWindowOpenRoute } from '@/lib/prInboxWindow'
import { CALENDAR_WINDOW_OPEN_ROUTE, type CalendarWindowOpenRoute } from '@/lib/calendarWindow'
import { DELIVERY_RADAR_OPEN_ROUTE, type DeliveryRadarOpenRoute } from '@/lib/deliveryRadarWindow'
import {
  SLACK_API_RECEIVED,
  type SlackApiReceived,
  SLACK_NOTIFICATION_CLICKED,
  type SlackNotificationClicked,
  SLACK_WINDOW_OPEN_ROUTE,
  type SlackWindowOpenRoute,
} from '@/lib/slackWindow'
import {
  WINDOW_NEW_SESSION,
  WINDOW_OPEN_RUN,
  createdFromSource,
  linkTargetRun,
  type WindowNewSession,
  type WindowOpenRun,
} from '@/lib/sessionLinks'
import { useChatDraftsStore } from '@/stores/chatDrafts'
import { useToast } from '@/composables/useToast'
import { useAgentAmbient } from '@/composables/useAgentAmbient'
import { applySystemAccent } from '@/lib/systemAccent'
import { initAppearance } from '@/lib/appTheme'
import { applyScaleSettings, listenScaleSettings, stepAndPersistUiScale } from '@/lib/uiScaleRuntime'
import { openItemCreate } from '@/lib/itemWindow'
import { openSecretNotesWindow } from '@/lib/secretNotesWindow'
import { applyAppMenu, IS_MAC, listenMenuActions, menuBindingKey, registerMenuAction } from '@/lib/appMenu'
import {
  closeCurrentTab,
  goToTabNumber,
  goToTabOffset,
  navigateFocused,
  navigateRightPane,
  popOutCurrent,
  routeSplitNavigation,
  settleStartupNavigation,
  toggleSplit,
} from '@/lib/tabActions'
import { openPath, openUrl } from '@tauri-apps/plugin-opener'
import { appDataDir, join } from '@tauri-apps/api/path'
import { NAV_ROUTES, pageRouteFor } from '@/lib/navigation'
import { navPathActive, sidebarSlots, type ListNavId } from '@/lib/sidebarLayout'
import { dockAllSurfaceWindows, entryLocation, listenSurfaceRequests, openSurface, rightPaneLocation } from '@/lib/surfaceOpen'
import { monitorCount } from '@/lib/surfacePlacement'
import { cleanParams, shouldDockOnMonitorChange, SURFACE_PATHS, surfaceForPath, surfaceTabId, type SurfaceKind } from '@/lib/surfaces'
import ErrorBoundary from '@/components/ErrorBoundary.vue'
import { IS_SESSION_WINDOW, SESSION_WINDOW_PROJECT_ID, SESSION_WINDOW_RUN_ID } from '@/lib/windowMode'
import { getVersion } from '@tauri-apps/api/app'
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow'
import { entryLabel } from '@/lib/tabMeta'
import { routedKey } from '@/lib/surfaceOpen'
import { useRunsStore } from '@/stores/runs'
import { useConductorStore } from '@/stores/conductor'
import {
  refreshTray,
  buildTrayItems,
  runDisplayName,
  parseTrayAction,
  setNotificationPause,
  trayClock,
  TRAY_ACTION,
  TRAY_OPEN_RUN,
  type TrayOpenRun,
} from '@/lib/tray'
import { refreshForeground, usePermissionDecisions } from '@/composables/usePermissionDecisions'
import { useRemoteToolPerms } from '@/composables/useRemoteToolPerms'
import { stackLayout } from '@/lib/permissionSurface'
import { useGoogleCalendarStore } from '@/stores/googleCalendar'
import { focusSessionWindow } from '@/lib/sessionWindow'
import { useBackgroundProcessesStore } from '@/stores/backgroundProcesses'
import { EVT_TRAY_OPEN } from '@/lib/backgroundProcesses'
import { getAllWebviewWindows } from '@tauri-apps/api/webviewWindow'

// Pop-out windows load the same SPA with a query flag; render a bare,
// chrome-less host (no sidebar / nav / background work) in those cases.
const isFileWindow = new URLSearchParams(window.location.search).get('fileWindow') === '1'
const isPermissionWindow = new URLSearchParams(window.location.search).get('permissionWindow') === '1'
const isItemListWindow = new URLSearchParams(window.location.search).get('itemListWindow') === '1'
const isSecretNotesWindow = new URLSearchParams(window.location.search).get('secretNotesWindow') === '1'
const isRadarWindow = new URLSearchParams(window.location.search).get('radarWindow') === '1'
const isSlackWindow = new URLSearchParams(window.location.search).get('slackWindow') === '1'
const isPrInboxWindow = new URLSearchParams(window.location.search).get('prInboxWindow') === '1'
const isGithubMentionsWindow = new URLSearchParams(window.location.search).get('githubMentionsWindow') === '1'
const isCalendarWindow = new URLSearchParams(window.location.search).get('calendarWindow') === '1'
// A session pop-out is different from the bare pop-outs above: it reuses the full
// RunView (routed to one run) with the app chrome hidden, so it still needs the
// stores + router — only the sidebar / nav / docks / app-wide notifiers are cut.
// Captured at module load (see windowMode) so it survives the router rewriting
// the URL out from under us on the first navigation.
const isSessionWindow = IS_SESSION_WINDOW
// All pop-out kinds only need the theme applied; skip the main app's data work.
const isPopoutWindow =
  isFileWindow ||
  isPermissionWindow ||
  isItemListWindow ||
  isSecretNotesWindow ||
  isRadarWindow ||
  isSlackWindow ||
  isPrInboxWindow ||
  isGithubMentionsWindow ||
  isCalendarWindow

// Each pop-out's screen is its own chunk: a window loads only the one it shows,
// and the main window none of them.
const FileViewerWindow = defineAsyncComponent(() => import('@/views/FileViewerWindow.vue'))
const PermissionWindow = defineAsyncComponent(() => import('@/views/PermissionWindow.vue'))
const ItemListWindow = defineAsyncComponent(() => import('@/views/ItemListWindow.vue'))
const SecretNotesWindow = defineAsyncComponent(() => import('@/views/SecretNotesWindow.vue'))
const SlackThreadsWindow = defineAsyncComponent(() => import('@/views/SlackThreadsWindow.vue'))
const PrInboxWindow = defineAsyncComponent(() => import('@/views/PrInboxWindow.vue'))
const GithubMentionsWindow = defineAsyncComponent(() => import('@/views/GithubMentionsWindow.vue'))
const CalendarWindow = defineAsyncComponent(() => import('@/views/CalendarWindow.vue'))
const DeliveryRadarView = defineAsyncComponent(() => import('@/views/DeliveryRadarView.vue'))
// The main window's overlays and headless services (and the session window's
// few): chunks of their own too, so the bare pop-outs above never load them.
const PermissionNotifier = defineAsyncComponent(() => import('@/components/PermissionNotifier.vue'))
const PermissionWindowManager = defineAsyncComponent(() => import('@/components/PermissionWindowManager.vue'))
const CalendarReminder = defineAsyncComponent(() => import('@/components/CalendarReminder.vue'))
const CommandPalette = defineAsyncComponent(() => import('@/components/CommandPalette.vue'))
const ImageCompareHost = defineAsyncComponent(() => import('@/components/ImageCompareHost.vue'))
const PaneRouterView = defineAsyncComponent(() => import('@/components/PaneRouterView.vue'))
const OrphanProcessesPrompt = defineAsyncComponent(() => import('@/components/processes/OrphanProcessesPrompt.vue'))
const InterruptedRunsDialog = defineAsyncComponent(() => import('@/components/recovery/InterruptedRunsDialog.vue'))
const QuitProcessesDialog = defineAsyncComponent(() => import('@/components/processes/QuitProcessesDialog.vue'))
// The main window's chrome (title bar, tabs, sidebar, split host, engine
// setup…): async too, so neither the bare pop-outs nor a session window load it.
// The main window fetches them all at once as it starts (in parallel, not one
// by one as each first renders); they are local assets, so it is near-instant.
const mainChrome = {
  WorkspaceTabs: () => import('@/components/WorkspaceTabs.vue'),
  PendingApprovalsPill: () => import('@/components/PendingApprovalsPill.vue'),
  AppTitlebar: () => import('@/components/shell/AppTitlebar.vue'),
  AppSidebar: () => import('@/components/shell/AppSidebar.vue'),
  SplitHost: () => import('@/components/shell/SplitHost.vue'),
  FocusModePill: () => import('@/components/shell/FocusModePill.vue'),
  RemoteIndicator: () => import('@/components/RemoteIndicator.vue'),
  EngineSetupView: () => import('@/views/EngineSetupView.vue'),
  SurfaceHost: () => import('@/components/surfaces/SurfaceHost.vue'),
  BackgroundProcessesDock: () => import('@/components/processes/BackgroundProcessesDock.vue'),
}
if (!isPopoutWindow && !isSessionWindow) for (const load of Object.values(mainChrome)) load().catch(() => {})
const WorkspaceTabs = defineAsyncComponent(mainChrome.WorkspaceTabs)
const PendingApprovalsPill = defineAsyncComponent(mainChrome.PendingApprovalsPill)
const AppTitlebar = defineAsyncComponent(mainChrome.AppTitlebar)
const AppSidebar = defineAsyncComponent(mainChrome.AppSidebar)
const SplitHost = defineAsyncComponent(mainChrome.SplitHost)
const FocusModePill = defineAsyncComponent(mainChrome.FocusModePill)
const RemoteIndicator = defineAsyncComponent(mainChrome.RemoteIndicator)
const EngineSetupView = defineAsyncComponent(mainChrome.EngineSetupView)
const SurfaceHost = defineAsyncComponent(mainChrome.SurfaceHost)
const BackgroundProcessesDock = defineAsyncComponent(mainChrome.BackgroundProcessesDock)

const route = useRoute()
const router = useRouter()
const projectsStore = useProjectsStore()
const enginesStore = useEnginesStore()
const mentionsStore = useGithubMentionsStore()
const prInboxStore = usePrInboxStore()
// Focus board for the sidebar badge (number of overdue todos).
const focusStore = useFocusStore()
const appSettings = useAppSettingsStore()
const claudeConnectorsStore = useClaudeConnectorsStore()
const tabsStore = useWorkspaceTabsStore()
const uiLayout = useUILayoutStore()
const live = useLiveRunsStore()
const runsStore = useRunsStore()
const conductorStore = useConductorStore()
const bgProcs = useBackgroundProcessesStore()
// App-wide agent state on `<html data-agent-state>` (static waiting/error edge) — main window only.
if (!isPopoutWindow && !isSessionWindow) useAgentAmbient()
const draftsStore = useChatDraftsStore()
const { toast } = useToast()
const { t, locale } = useI18n()

// Session pop-out: drive the router to the run as early as possible (in setup,
// before first paint) so the window lands on RunView instead of flashing the
// default `/projects` redirect on the way there.
if (isSessionWindow && SESSION_WINDOW_PROJECT_ID && SESSION_WINDOW_RUN_ID) {
  router
    .replace({
      name: 'project-run-detail',
      params: { projectId: SESSION_WINDOW_PROJECT_ID, runId: SESSION_WINDOW_RUN_ID },
    })
    .catch(() => {})
}

// Session pop-out: keep the OS window title on the run's name so the menu-bar
// switcher (lib/tray.ts) can label this window, and refresh the tray whenever the
// title lands or is renamed.
if (isSessionWindow && SESSION_WINDOW_RUN_ID) {
  const runId = SESSION_WINDOW_RUN_ID
  watch(
    () =>
      runsStore.runMeta.get(runId)?.title ??
      runsStore.runs.find((r) => r.id === runId)?.title ??
      null,
    async (title) => {
      const name = (title && title.trim()) || t('tray.untitledSession')
      try {
        await getCurrentWebviewWindow().setTitle(name)
      } catch {
        /* outside the Tauri shell */
      }
      void refreshTray()
    },
    { immediate: true },
  )
}

// Main window: OS title follows what's on screen — the focused tab (the right
// half when split and focused), and for a project tab the run being viewed —
// e.g. "Fix login — my-app — Devdy". Screens that aren't a tab keep plain "Devdy".
if (!isPopoutWindow && !isSessionWindow) {
  const appName = import.meta.env.DEV ? 'Devdy (dev)' : 'Devdy'
  const projectName = (id: string) => projectsStore.projects.find((p) => p.id === id)?.name ?? t('misc.tabs.project')
  watch(
    () => {
      const key =
        tabsStore.isSplit && tabsStore.focusedPane === 'right' ? tabsStore.splitId : routedKey()
      const e = tabsStore.entry(key)
      if (!e) return appName
      const label = entryLabel(e, t, projectName)
      if (e.type !== 'project') return `${label} — ${appName}`
      const runId = key === routedKey() ? router.currentRoute.value.params.runId : e.lastRunId
      if (typeof runId !== 'string' || !runId) return `${label} — ${appName}`
      const { name } = runDisplayName(runId, e.projectId)
      return name && name !== label ? `${name} — ${label} — ${appName}` : `${label} — ${appName}`
    },
    async (title) => {
      try {
        await getCurrentWebviewWindow().setTitle(title)
      } catch {
        /* outside the Tauri shell */
      }
    },
    { immediate: true },
  )
}

// Main window owns the menu-bar badge (`⚠N` waiting / the running count) and
// the tray's body. Refresh the tray whenever either changes — sessions starting /
// finishing / blocking on a permission, or being renamed (even runs never popped
// out into their own window), counts moving, the clock passing a minute.
// Debounced: a burst of stream events shouldn't rebuild the native menu on every one.
let trayClockTimer: ReturnType<typeof setInterval> | null = null
if (!isPopoutWindow && !isSessionWindow) {
  let trayTimer: ReturnType<typeof setTimeout> | null = null
  watch(
    () => JSON.stringify(buildTrayItems()),
    () => {
      if (trayTimer) clearTimeout(trayTimer)
      trayTimer = setTimeout(() => {
        trayTimer = null
        void refreshTray()
      }, 250)
    },
  )
  // "in 25m", today's todos and the pause deadline are time-relative.
  // Must be a plain setInterval — the tray is used while the window is hidden.
  trayClockTimer = setInterval(() => {
    trayClock.value = Date.now()
  }, 30_000)

  // A session whose `run:done` was missed would stay "running" forever and keep
  // the badge lit; poll the backend's live runs while any session claims to run.
  let reconcileTimer: ReturnType<typeof setInterval> | null = null
  watch(
    () => live.runningIds.length > 0,
    (anyRunning) => {
      if (anyRunning && !reconcileTimer) {
        reconcileTimer = setInterval(() => void live.reconcileRunning(), 10_000)
      } else if (!anyRunning && reconcileTimer) {
        clearInterval(reconcileTimer)
        reconcileTimer = null
      }
    },
    { immediate: true },
  )
}

// A session row in the menu-bar switcher (or a linked session in the Slack /
// Notes / Todos windows) was clicked: show the run where it lives — its own
// pop-out if it has one, otherwise this window. `projectHint` covers runs this
// window never loaded.
async function openRunFromTray(runId: string, projectHint?: string) {
  if (await focusSessionWindow(runId)) return
  const projectId =
    live.sessions.get(runId)?.projectId ?? runsStore.runMeta.get(runId)?.project_id ?? projectHint
  if (!projectId) return
  try {
    const win = getCurrentWebviewWindow()
    await win.unminimize()
    await win.show()
    await win.setFocus()
  } catch {
    /* best-effort focus */
  }
  live.markSeen(runId)
  // Open the project's workspace tab before routing — the run workspace is
  // driven by the tabs store (see PermissionNotifier.navigateToRun).
  tabsStore.open(projectId, runId)
  router
    .push({ name: 'project-run-detail', params: { projectId, runId } })
    .catch(() => {})
}

// A tray session row: open the run and, when it waits on a permission / question,
// bring that prompt up too (its in-app card once this window is in front).
const permissionDecisions = usePermissionDecisions()
// Remote Control reads / edits a project's tool permissions through this window.
useRemoteToolPerms()
async function openRunFromTrayRow(runId: string) {
  await openRunFromTray(runId)
  if (!live.sessions.get(runId)?.permissionQueue.length) return
  await refreshForeground()
  permissionDecisions.focusRun(runId)
}

// A `tray:act:` row of the menu-bar dropdown (lib/tray.ts).
async function onTrayAction(raw: string) {
  const action = parseTrayAction(raw)
  if (!action) return
  if (action.kind === 'new-session') {
    await startSessionIn(action.projectId)
  } else if (action.kind === 'palette') {
    // Open, never toggle closed (unlike ⌘K): raise this window, then show it.
    try {
      const win = getCurrentWebviewWindow()
      await win.unminimize()
      await win.show()
      await win.setFocus()
    } catch {
      /* best-effort focus */
    }
    paletteMode.value = 'all'
  } else if (action.kind === 'event') {
    const ev = useGoogleCalendarStore().reminderEvents.find((x) => x.id === action.eventId)
    void openSurface('calendar', {}, { calendarEvent: ev })
  } else {
    await setNotificationPause(action.mode).catch((e) => toast.error(String(e)))
  }
}

// A router-less pop-out (Slack threads / PR Inbox / Delivery Radar window) asked to show an app
// screen: bring this window forward and navigate. Only in-app paths.
async function openRouteFromWindow(path: string | undefined) {
  if (!path || !path.startsWith('/')) return
  try {
    const win = getCurrentWebviewWindow()
    await win.unminimize()
    await win.show()
    await win.setFocus()
  } catch {
    /* best-effort focus */
  }
  router.push(path).catch(() => {})
}

// "New session from this thread / note / todo" in a pop-out: the session is
// created here, where the drafts store lives, its composer is prefilled with
// the target's reference (not sent), the target is linked to it, then it opens.
// One request per target at a time: a double click must not create two sessions.
const newSessionPending = new Set<string>()
async function newSessionFromWindow({ projectId, text, target }: WindowNewSession) {
  const key = `${target.kind}:${target.id}`
  if (newSessionPending.has(key)) return
  newSessionPending.add(key)
  try {
    await startSessionIn(projectId, async (runId) => {
      draftsStore.set(runId, { text, images: [], files: [] })
      try {
        await linkTargetRun(target, runId, createdFromSource(target.kind))
      } catch (e) {
        // Best-effort: the session and its prefilled composer still open.
        console.warn('[links] linking the new session failed', e)
      }
    })
  } finally {
    newSessionPending.delete(key)
  }
}

// Create a fresh session in `projectId` and open it here (the tray's "New
// session" too). `prepare` runs between creating and opening it.
async function startSessionIn(projectId: string, prepare?: (runId: string) => Promise<void>) {
  let runId: string
  try {
    runId = (await runsStore.createSessionRun(projectId)).id
  } catch (e) {
    toast.error(t('run.createSessionFailed', { error: String(e) }))
    return
  }
  await prepare?.(runId)
  await runsStore.refreshMeta(projectId).catch(() => {})
  await openRunFromTray(runId, projectId)
}

const isRunRoute = computed(
  () => route.name === 'project-run' || route.name === 'project-run-detail',
)
// The macOS accent may change in System Settings while we're in the background.
window.addEventListener('focus', () => applySystemAccent(document.documentElement.dataset.theme ?? ''))

// Force a clean RunView remount only when the *project* changes (heavy stream
// state survives in the liveRuns store); switching runs within a project is
// handled in-place by RunView's own activeRunId watcher. Non-run routes keep a
// stable per-view key so their existing reuse behaviour is unchanged.
const routeKey = computed(() =>
  isRunRoute.value ? `run-${route.params.projectId}` : String(route.name ?? route.path),
)

// Views kept alive across navigation, so returning to one is instant: no
// teardown, no setup() re-run, no DOM rebuild, and scroll position + form state
// survive. Each still refreshes its data on re-entry via `useActivatedRefresh`.
//
// Matched by COMPONENT NAME, which is why every view listed here declares
// `defineOptions({ name })` rather than relying on the name Vue infers from the
// filename.
//
// RunView is deliberately absent: its heavy stream state already lives in the
// liveRuns store (so it survives navigation anyway) and `routeKey` exists
// precisely to force it to remount when the project changes. Do not add it.
//
// Only views with no timers, no event listeners and no cleanup hooks are listed.
// Anything with a lifecycle side effect needs its `onMounted`/`onUnmounted` work
// moved to `onActivated`/`onDeactivated` first — under KeepAlive those hooks no
// longer fire on navigation, so a timer would otherwise run forever in the
// background.
//
// Surface tabs (PR Inbox, Calendar, Todos…) are not cached here: App keeps one
// SurfaceHost per open tab itself (see `hostedSurfaceTabs`).
const CACHED_VIEWS = [
  'SkillsView',
  'RulesView',
  'McpServersView',
  'ServersView',
]

// Pin every project the user opens as a workspace tab; remember the run being
// viewed so re-selecting the tab returns to it.
watch(
  () => [route.name, route.params.projectId, route.params.runId] as const,
  ([name, projectId, runId]) => {
    // A session pop-out is locked to one run; it must not pin workspace tabs.
    if (isSessionWindow) return
    if ((name === 'project-run' || name === 'project-run-detail') && typeof projectId === 'string') {
      // A run opened under the wrong project (e.g. a conductor reached through a
      // worker it spawned in another project): move to the run's own project
      // instead of pinning it as this project's last run.
      const owner = typeof runId === 'string' ? runsStore.runMeta.get(runId)?.project_id : undefined
      if (owner && owner !== projectId) {
        router.replace({ name: 'project-run-detail', params: { projectId: owner, runId } }).catch(() => {})
        return
      }
      tabsStore.open(projectId, typeof runId === 'string' ? runId : null)
      // The session the split's left half shows (the last one viewed).
      tabsStore.setLeft(`project:${projectId}`)
    }
  },
  { immediate: true },
)

// Every screen the router shows is a tab of the strip: a surface (re-pointed at
// what it shows) or a page (Dashboard, Skills, Settings…, remembering its query).
// Projects get theirs from the run-route watcher above. The router shows the
// left / only pane.
watch(
  () => route.fullPath,
  () => {
    if (isSessionWindow) return
    if (!tabsStore.isSplit) tabsStore.focusedPane = 'left'
    const kind = surfaceForPath(route.path)
    if (kind) tabsStore.openSurface(kind, cleanParams(kind, route.query))
    else if (pageRouteFor(route.path)) tabsStore.openPage(route.path, route.fullPath)
  },
  { immediate: true },
)

// Split view: the router only shows the session on the left; any other screen
// it is asked for shows in the right half instead (lib/tabActions). Main
// window only.
const offRightHalfGuard =
  isPopoutWindow || isSessionWindow ? null : router.beforeEach((to) => routeSplitNavigation(to))
// The startup navigation leaves the restored split as it was (lib/tabActions).
if (!isPopoutWindow && !isSessionWindow) void settleStartupNavigation()

/** The surface tab the router shows (left / only pane), if any. */
const routedSurfaceId = computed(() => {
  const kind = surfaceForPath(route.path)
  return kind ? surfaceTabId(kind, cleanParams(kind, route.query)) : null
})

// Surface tabs live like windows: each open tab has ONE SurfaceHost from its
// first visit until it is closed or popped out — kept alive (its own KeepAlive,
// so `onActivated` refreshes still run) while another tab shows, and teleported
// into the right pane while it is the split tab. Switching tabs or moving one
// into / out of the split loses nothing; closing one tears it down. Mounted
// lazily: restored tabs cost nothing until opened.
const visitedSurfaces = reactive(new Set<string>())
watch(
  routedSurfaceId,
  (routed) => {
    if (!routed) return
    visitedSurfaces.add(routed)
  },
  { immediate: true },
)
watch(
  () => tabsStore.splitId,
  (split) => {
    if (split && tabsStore.surfaceTab(split)) visitedSurfaces.add(split)
  },
  { immediate: true },
)
const hostedSurfaceTabs = computed(() =>
  tabsStore.entries.filter(
    (e): e is Extract<typeof e, { type: 'surface' }> => e.type === 'surface' && visitedSurfaces.has(e.id),
  ),
)
watch(
  () => tabsStore.entries.length,
  () => {
    // Forget closed tabs, so reopening one starts fresh.
    for (const id of [...visitedSurfaces]) if (!tabsStore.surfaceTab(id)) visitedSurfaces.delete(id)
  },
)

// ── Split view ──────────────────────────────────────────────────────────────
// The left half is the router's session; the right half shows any other
// screen: a surface through its SurfaceHost (teleported into #devdy-split-body
// above), a page or a screen that isn't a tab (a project's settings) through a
// pane-scoped router (PaneRouterView), so it reads its own route and its links
// go through the router (lib/tabActions `navigateRightPane`). Nothing there
// yet: a hint to pick a screen.

/** The tab in the right half, while split. */
const rightEntry = computed(() => tabsStore.entry(tabsStore.splitId))
/** Path of the routed screen in the right half (a page, or a screen that isn't a tab), else ''. */
const rightLocation = computed(() => {
  const e = rightEntry.value
  const moved = rightPaneLocation.value
  if (!e) return tabsStore.isSplit && moved && moved.key === null ? moved.fullPath : ''
  if (e.type === 'surface') return ''
  if (moved && moved.key === tabEntryKey(e)) return moved.fullPath
  return router.resolve(entryLocation(e)).fullPath
})
/** Key of the routed screen in the right half, for its PaneRouterView (one for any screen that isn't a tab). */
const rightRoutedKey = computed(() => tabsStore.splitId ?? 'screen')
// Where the right half moved to only holds for the tab it was set for (a
// screen that isn't a tab holds while the half has no tab).
watch(
  () => tabsStore.splitId,
  (key) => {
    if (rightPaneLocation.value && rightPaneLocation.value.key !== key) rightPaneLocation.value = null
  },
)
/** Path the right half shows, for the sidebar highlight. */
const rightPath = computed(() => {
  const e = rightEntry.value
  if (e?.type === 'surface') return SURFACE_PATHS[e.surface]
  return rightLocation.value ? router.resolve(rightLocation.value).path : null
})

// While split, the sidebar shrinks to its icons (Settings → Windows & tabs).
const compactSidebar = computed(
  () => tabsStore.isSplit && appSettings.settings?.split_compact_sidebar !== 'false',
)

/** Sidebar surfaces open as a tab (split: in the right half, lib/tabActions). */
function openSurfaceFocused(kind: SurfaceKind, params: Record<string, unknown> = {}) {
  void openSurface(kind, params)
}

// Global listener that mirrors backend-reported active runs into the liveRuns
// store (see onMounted). Torn down on unmount to avoid a dangling subscription.
let unlistenProjectsChanged: UnlistenFn | null = null
let unlistenScale: UnlistenFn | null = null
let unmounted = false
let unlistenActivated: UnlistenFn | null = null

// Listeners for a session row / a `tray:act:` row clicked in the menu-bar
// dropdown (see lib/tray.ts).
let unlistenTrayRun: UnlistenFn | null = null
let unlistenConductorMemory: UnlistenFn | null = null
let unlistenTrayAction: UnlistenFn | null = null
let unlistenFocusOpen: UnlistenFn | null = null
let unlistenPrInboxOpen: UnlistenFn | null = null

// Listener for the tray's "Background processes" row (lib/tray.ts).
let unlistenTrayProcs: UnlistenFn | null = null

// Listener for a clicked Slack thread OS notification (see lib/slackWindow.ts).
let unlistenCaptureNotification: UnlistenFn | null = null

// Listener for a Slack thread received over the Inbox API (see lib/slackWindow.ts).
let unlistenSlackApiReceived: UnlistenFn | null = null

// Listener for the Slack threads window asking to navigate (e.g. to the MCP settings).
let unlistenSlackRoute: UnlistenFn | null = null

// Listener for the PR Inbox window asking to navigate (e.g. "Add to devdy").
let unlistenPrInboxRoute: UnlistenFn | null = null
let unlistenCalendarRoute: UnlistenFn | null = null
let unlistenRadarRoute: UnlistenFn | null = null

// Listeners for the Slack / Notes / Todos windows opening a linked session or
// starting a new one (lib/sessionLinks).
let unlistenWindowRun: UnlistenFn | null = null
let unlistenWindowNewSession: UnlistenFn | null = null
let unlistenSurfaces: UnlistenFn | null = null

// Screen count, polled: when the second screen goes away, its surface windows
// (PR Inbox, Calendar…) come back as tabs if the setting asks for it. macOS has
// no "monitors changed" event the webview can hear.
let monitorTimer: ReturnType<typeof setInterval> | null = null
// Tracks whether any pop-out windows exist (surface windows, session pop-outs…).
// Initialised once on mount; refreshed on visibility change so the interval
// never needs an IPC call. Defaults to true so we don't miss a monitor change
// that happened before the first check.
let hasSurfaceWindows = true
let visibilityChangeHandler: (() => void) | null = null
async function refreshSurfaceWindowCount() {
  try { hasSurfaceWindows = (await getAllWebviewWindows()).length > 1 } catch { /* keep true */ }
}
function startMonitorWatch() {
  let last = 0
  let monitorTick = 0
  const check = async () => {
    const now = await monitorCount(true)
    const before = last
    last = now
    if (!before || !shouldDockOnMonitorChange(before, now, appSettings.settings?.window_dock_on_unplug !== 'false')) return
    const n = await dockAllSurfaceWindows()
    if (n > 0) toast.info(t('surfaces.toast.docked', { n }, n))
  }
  void check()
  // A hidden (minimised / closed-to-tray) main window has no tabs on screen to
  // dock into view; the next visible tick still sees the change.
  // Skip when no pop-out windows exist (nothing to dock). The count is refreshed
  // on visibility change and every ~30 s (6th tick) as a safety net so that a
  // pop-out opened while the main window stays visible does not leave the flag
  // stale indefinitely — no IPC inside the other hot-path ticks.
  monitorTimer = setInterval(() => {
    monitorTick++
    if (monitorTick % 6 === 0) void refreshSurfaceWindowCount()
    if (document.hidden || !hasSurfaceWindows) return
    void check()
  }, 5000)
}

// True when the event target is a text-entry surface where Backspace/navigation
// keys are legitimately used to edit text.
function isEditableTarget(el: EventTarget | null): boolean {
  const node = el as HTMLElement | null
  if (!node || typeof node.closest !== 'function') return false
  if (node.isContentEditable) return true
  return !!node.closest('input, textarea, select, [contenteditable=""], [contenteditable="true"]')
}

// Swallow navigation keys (mainly Backspace) when focus is NOT in a text field.
// Vietnamese IMEs (Telex/VNI) compose diacritics by injecting Backspace at the
// OS level; if the composer hasn't been focused yet, those Backspaces reach the
// webview and trigger history "back" navigation — the app appears to jump to a
// different screen while the user is just typing. Blocking them here is the
// backstop; RunView still focuses the composer on session open.
// Esc leaves Focus mode — unless something closer owns the key: a text field,
// an open dialog / menu, or a peeked list (it stops the event itself).
function onFocusEscape(e: KeyboardEvent) {
  if (e.key !== 'Escape' || !uiLayout.focusMode || e.defaultPrevented) return
  if (isEditableTarget(e.target)) return
  if (document.querySelector('[role="dialog"], [role="menu"]')) return
  uiLayout.focusMode = false
}

function onGlobalNavKeyGuard(e: KeyboardEvent) {
  if (e.key === 'Backspace' && !isEditableTarget(e.target)) {
    e.preventDefault()
  }
}

// The sidebar is gone either because the user hid it (any route, persisted) or
// because focus mode is collapsing a run down to its conversation.
const sidebarVisible = computed(
  () => !uiLayout.sidebarHidden && !uiLayout.focusMode,
)

// Command palette (⌘K everything / ⌘P quick open). The same shortcut again
// closes it; the other one switches mode.
const paletteMode = ref<PaletteMode | null>(null)
function togglePalette(mode: PaletteMode) {
  paletteMode.value = paletteMode.value === mode ? null : mode
}

// File → New Session away from a project screen: the palette asks which
// project ('project' mode), then the session is created and opened like one
// started from the tray.
async function newSessionInProject(projectId: string) {
  let runId: string
  try {
    runId = (await runsStore.createSessionRun(projectId)).id
  } catch (e) {
    toast.error(t('run.createSessionFailed', { error: String(e) }))
    return
  }
  await runsStore.refreshMeta(projectId).catch(() => {})
  await openRunFromTray(runId, projectId)
}

// ── Native menu bar ─────────────────────────────────────────────────────────
// Every menu action that isn't screen-specific is bound here, at the app root,
// so it works from any route. RunView stacks its own `file.newSession` (in its
// project) over the picker fallback below, and binds the `session.*` items
// while they apply to the session it shows.
function bindGlobalMenuActions() {
  const unbinds = [
    registerMenuAction(
      'file.newSession',
      () => {
        paletteMode.value = 'project'
      },
      { fallback: true },
    ),
    // A NEW todo / note is captured in the Todos / Notes screen's detail pane,
    // from every entry point — menu, shortcut, run screen (lib/itemWindow).
    registerMenuAction('file.newTodo', () =>
      openItemCreate('todo', routeCaptureContext()),
    ),
    registerMenuAction('file.newNote', () =>
      openItemCreate('note', routeCaptureContext()),
    ),
    registerMenuAction('window.todoList', () =>
      openSurface('todos', { projectId: routeCaptureContext().projectId }),
    ),
    registerMenuAction('window.noteList', () =>
      openSurface('notes', { projectId: routeCaptureContext().projectId }),
    ),
    registerMenuAction('window.secretNotes', () =>
      openSecretNotesWindow({ projectId: routeCaptureContext().projectId }),
    ),
    registerMenuAction('window.slackThreads', () =>
      openSurface('slack', { projectId: routeCaptureContext().projectId }),
    ),
    registerMenuAction('view.toggleSidebar', () => uiLayout.toggleSidebar()),
    registerMenuAction('view.toggleFocus', () => uiLayout.toggleFocus()),
    // ⌘B: the list column of the screen in view (composables/useListPane).
    registerMenuAction('view.toggleList', () => void toggleActiveListPane()),
    // Windows/Linux only — macOS uses the OS full-screen item (see appMenu.ts).
    // ⌘= / ⌘− / ⌘0 from any window: Rust forwards them here without focusing main.
    registerMenuAction('view.zoomIn', () => void stepUiScale(1)),
    registerMenuAction('view.zoomOut', () => void stepUiScale(-1)),
    registerMenuAction('view.zoomReset', () => void stepUiScale(0)),
    registerMenuAction('view.toggleFullscreen', async () => {
      const win = getCurrentWebviewWindow()
      await win.setFullscreen(!(await win.isFullscreen())).catch(() => {})
    }),
    registerMenuAction('help.docs', () => void openUrl(DOCS_URL).catch(() => {})),
    registerMenuAction('help.reportIssue', () => void openUrl(NEW_ISSUE_URL).catch(() => {})),
    registerMenuAction('help.openLogs', async () => {
      try {
        // Same folder lib.rs points the tracing file appender at.
        await openPath(await join(await appDataDir(), 'logs'))
      } catch (e) {
        toast.error(String(e))
      }
    }),
    registerMenuAction('help.reload', () => window.location.reload()),
    // The shortcut list on the About screen (lib/shortcuts).
    registerMenuAction('help.shortcuts', () => router.push({ path: '/about', hash: '#shortcuts' }).catch(() => {})),
    // Palette + tab strip; Rust drops these while a pop-out has the focus.
    registerMenuAction('palette.open', () => togglePalette('all')),
    registerMenuAction('palette.quickOpen', () => togglePalette('quick')),
    registerMenuAction('tabs.prev', () => goToTabOffset(-1)),
    registerMenuAction('tabs.next', () => goToTabOffset(1)),
    registerMenuAction('tabs.close', closeCurrentTab),
    registerMenuAction('tabs.toggleSplit', toggleSplit),
    registerMenuAction('tabs.popOut', popOutCurrent),
    ...[1, 2, 3, 4, 5, 6, 7, 8, 9].map((n) => registerMenuAction(`tabs.goto.${n}`, () => goToTabNumber(n))),
    ...NAV_ROUTES.map((r) =>
      registerMenuAction(`go.${r.path}`, () => (r.surface ? openSurface(r.surface) : router.push(r.path))),
    ),
  ]
  return () => unbinds.forEach((off) => off())
}

const DOCS_URL = 'https://github.com/thainph/devdy#readme'
const NEW_ISSUE_URL = 'https://github.com/thainph/devdy/issues/new'

let unbindMenuActions: (() => void) | null = null
let unlistenMenu: UnlistenFn | null = null

// Labels carry both the language AND the current layout state ("Hide" vs "Show
// Sidebar"), and the Session items are greyed out unless the session in view
// can take them (`menuBindingKey`), so the menu is rebuilt whenever any of those
// moves. Watching the i18n
// locale rather than the settings row avoids rebuilding with stale labels: the
// setting is what *drives* the switch, `locale` is what has actually applied.
// The View menu's list item also names the state of the screen in view, read
// from the DOM once it has settled (after a navigation or a ⌘B).
function menuState() {
  return { sidebarHidden: uiLayout.sidebarHidden, focusMode: uiLayout.focusMode, listHidden: activeListPaneHidden() }
}
watch(
  () =>
    [
      locale.value,
      uiLayout.sidebarHidden,
      uiLayout.focusMode,
      menuBindingKey(),
      route.fullPath,
      uiLayout.hiddenPanes.join(),
      tabsStore.focusedPane,
    ] as const,
  () => {
    if (isPopoutWindow || isSessionWindow) return
    // Read once the navigation has settled; unchanged menus are not resent.
    applyAppMenu(menuState)
  },
)

// Rebuild the tray on language change so its labels follow the app language,
// matching the app menu above.
watch(locale, () => {
  if (isSessionWindow) return
  void refreshTray()
})

// File the capture under whatever the user is looking at, so capturing from a
// run needs no project picking at all.
function routeCaptureContext() {
  return {
    projectId: typeof route.params.projectId === 'string' ? route.params.projectId : null,
    runId: typeof route.params.runId === 'string' ? route.params.runId : null,
  }
}

onBeforeUnmount(() => {
  unmounted = true
  unlistenScale?.()
  unlistenScale = null
  unlistenProjectsChanged?.()
  unlistenProjectsChanged = null
  unlistenActivated?.()
  unlistenActivated = null
  unlistenTrayRun?.()
  unlistenTrayRun = null
  unlistenConductorMemory?.()
  unlistenConductorMemory = null
  unlistenTrayAction?.()
  unlistenTrayAction = null
  unlistenFocusOpen?.()
  unlistenFocusOpen = null
  unlistenPrInboxOpen?.()
  unlistenPrInboxOpen = null
  unlistenTrayProcs?.()
  unlistenTrayProcs = null
  unlistenCaptureNotification?.()
  unlistenCaptureNotification = null
  unlistenSlackApiReceived?.()
  unlistenSlackApiReceived = null
  unlistenSlackRoute?.()
  unlistenSlackRoute = null
  unlistenPrInboxRoute?.()
  unlistenPrInboxRoute = null
  unlistenCalendarRoute?.()
  unlistenCalendarRoute = null
  unlistenRadarRoute?.()
  unlistenRadarRoute = null
  unlistenWindowRun?.()
  unlistenWindowRun = null
  unlistenWindowNewSession?.()
  unlistenWindowNewSession = null
  unlistenSurfaces?.()
  unlistenSurfaces = null
  if (trayClockTimer) clearInterval(trayClockTimer)
  trayClockTimer = null
  if (monitorTimer) clearInterval(monitorTimer)
  monitorTimer = null
  if (visibilityChangeHandler) {
    document.removeEventListener('visibilitychange', visibilityChangeHandler)
    visibilityChangeHandler = null
  }
  unbindMenuActions?.()
  unbindMenuActions = null
  unlistenMenu?.()
  unlistenMenu = null
  window.removeEventListener('keydown', onGlobalNavKeyGuard, true)
  window.removeEventListener('keydown', onFocusEscape)
  offRightHalfGuard?.()
})

// App version shown in the sidebar footer; read from Tauri so it always matches
// the packaged build (tauri.conf.json) instead of a hardcoded string.
const appVersion = ref('')
onMounted(async () => {
  window.addEventListener('keydown', onGlobalNavKeyGuard, true)
  if (!isPopoutWindow && !isSessionWindow) window.addEventListener('keydown', onFocusEscape)
  try {
    appVersion.value = await getVersion()
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }
})

/** Sidebar row: on screen in either half. */
function navActive(path: string, prefix = false): boolean {
  return navPathActive(path, route.path, prefix) || navPathActive(path, rightPath.value, prefix)
}

// Same source of truth as the native "Go" menu (see lib/navigation.ts); the row
// order (and the list screens closing out the daily-work group) is
// lib/sidebarLayout's, shared with the Remote Control web client.
const LIST_ROWS: Record<ListNavId, { icon: typeof ListTodo; labelKey: string }> = {
  todos: { icon: ListTodo, labelKey: 'item.navTodos' },
  notes: { icon: StickyNote, labelKey: 'item.navNotes' },
  secretNotes: { icon: LockKeyhole, labelKey: 'secretNotes.nav' },
  slack: { icon: Slack, labelKey: 'slackThread.nav' },
}

const sidebarRows = computed<SidebarRow[]>(() =>
  sidebarSlots(NAV_ROUTES).map((slot, i): SidebarRow => {
    if (slot.kind === 'divider') return { kind: 'divider', key: `divider-${i}` }
    if (slot.kind === 'list') {
      const row = LIST_ROWS[slot.id]
      return {
        kind: 'item',
        key: `list:${slot.id}`,
        label: t(row.labelKey),
        icon: row.icon,
        // Secret notes are their own window: never "on screen" here.
        active: slot.id !== 'secretNotes' && navActive(slot.path),
        badge:
          slot.id === 'todos'
            ? { count: focusStore.overdueCount, tone: 'destructive', title: t('item.lateness.overdue') }
            : null,
      }
    }
    const r = slot.route
    let badge: SidebarBadge | null = null
    if (r.path === '/github-mentions') {
      badge = { count: mentionsStore.pendingCount, tone: 'primary', title: t('githubMentions.pendingTitle') }
    } else if (r.path === '/pr-inbox') {
      badge = { count: prInboxStore.pendingCount, tone: 'primary', title: t('prInbox.pendingTitle') }
    } else if (r.path === '/projects') {
      badge = { count: projectsStore.conflicts.length + projectsStore.ruleConflicts.length, tone: 'warning' }
    }
    return {
      kind: 'item',
      key: r.path,
      label: t(r.labelKey),
      icon: r.icon,
      indicator: true,
      // Surfaces (PR Inbox, Calendar…) are buttons; pages are links whose
      // sub-paths keep them lit.
      active: r.surface ? navActive(r.path) : navActive(r.path, true),
      href: r.surface ? undefined : r.path,
      badge,
    }
  }),
)

function onSidebarSelect(key: string) {
  const projectId = routeCaptureContext().projectId
  if (key === 'list:todos') return openSurfaceFocused('todos', { projectId })
  if (key === 'list:notes') return openSurfaceFocused('notes', { projectId })
  if (key === 'list:secretNotes') return void openSecretNotesWindow({ projectId })
  if (key === 'list:slack') return openSurfaceFocused('slack', { projectId })
  const r = NAV_ROUTES.find((x) => x.path === key)
  if (!r) return
  // Surfaces open as a tab or their own window (lib/surfaceOpen); pages
  // navigate the focused half of a split (lib/tabActions).
  if (r.surface) openSurfaceFocused(r.surface)
  else navigateFocused(r.path)
}

// Title-bar "waiting for you" pill: runs blocked on a permission / question.
// Only the main window owns the permission flow (a pop-out sees a single run).
const pendingPillCount = computed(() => (IS_SESSION_WINDOW ? 0 : permissionDecisions.entries.value.length))
// Click → bring the first asking run's card to the front of the in-app stack
// ("first" = what the stack shows first: its front card, else the first
// hidden one); with no in-app stack, that run's session instead.
function onPendingPill() {
  const l = stackLayout(
    permissionDecisions.entries.value,
    permissionDecisions.collapsed.value,
    permissionDecisions.promoted.value,
  )
  const runId = (l.visible[0] ?? l.overflow[0] ?? l.collapsed[0])?.runId
  if (runId) permissionDecisions.focusRun(runId)
}

async function stepUiScale(direction: -1 | 0 | 1) {
  try {
    await appSettings.ensureLoaded()
    const s = appSettings.settings
    await stepAndPersistUiScale({ ui_scale: s?.ui_scale ?? '', reading_text_size: s?.reading_text_size ?? '' }, direction)
  } catch (e) {
    toast.error(String(e))
  }
}

onMounted(async () => {
  // Only the main window (RunView, Settings, MCP, project screens) and a session
  // window (its RunView) show connectors; the bare pop-outs never do.
  if (!isPopoutWindow) void claudeConnectorsStore.start()
  // Every window follows UI scale / reading size changes made in any other.
  void listenScaleSettings((v) => {
    if (appSettings.settings) Object.assign(appSettings.settings, v)
  }).then((fn) => {
    if (unmounted) fn?.()
    else unlistenScale = fn
  })
  if (isPopoutWindow || isSessionWindow) {
    // A project added, removed or renamed from Remote Control or by a run's
    // devdy tools (the desktop's own changes refetch already; a quiet re-read
    // costs nothing). Every window keeps its own project list.
    unlistenProjectsChanged = await listen('projects:list_changed', () => {
      void projectsStore.refreshQuietly()
    })
  }
  if (isPopoutWindow) {
    // Pop-out window: only theme matters; skip the main app's data fetches.
    try {
      await appSettings.refresh()
      initAppearance(appSettings.settings)
      setLocale(appSettings.settings?.language ?? 'en')
      applyScaleSettings(appSettings.settings)
    } catch {
      initAppearance(null)
    }
    return
  }
  if (isSessionWindow) {
    // Chrome-less run window: apply the theme, then let RunView (already routed to
    // the run in setup) fetch its own projects / runs and open its stream. Skip
    // the main window's app-wide services — native menu, the
    // run:activated mirror and PermissionNotifier — so a popped-out session can't
    // double-fire OS notifications the main window already owns.
    try {
      await appSettings.refresh()
      initAppearance(appSettings.settings)
      setLocale(appSettings.settings?.language ?? 'en')
      applyScaleSettings(appSettings.settings)
    } catch {
      initAppearance(null)
    }
    return
  }
  void focusStore.start()
  // Initialize the Engine Manager: check status and subscribe to progress events.
  enginesStore.init().catch(() => {})
  // B.5b: Toast when a background engine auto-update completes or fails.
  // Track which engines we've seen in the 'installing' state; when they leave
  // that state we know an install just finished (user-triggered or background).
  const _bgInstalling = new Set<string>()
  watch(
    () => enginesStore.statuses.map((s) => ({ engine: s.engine, state: s.state, version: s.installedVersion })),
    (statuses) => {
      for (const s of statuses) {
        if (s.state === 'installing') {
          _bgInstalling.add(s.engine)
        } else if (_bgInstalling.has(s.engine)) {
          _bgInstalling.delete(s.engine)
          if (s.state === 'ok') {
            toast.success(t('engines.toast.updatedBackground', { engine: s.engine, version: s.version ?? '' }))
          } else if (s.state === 'error' || s.state === 'broken') {
            toast.error(t('engines.toast.installFailed', { engine: s.engine }))
          }
        }
      }
    },
  )
  // Sidebar badge: mentions waiting for an answer (the backend polls).
  void mentionsStore.watchCache()
  // Sidebar badge: PRs waiting for your review (the backend polls).
  void prInboxStore.watchCache()
  // Tracked background processes: counts for the sidebar row + tray, and the
  // first snapshot the startup orphan prompt waits on.
  void bgProcs.start()

  // Native menu bar: bind the actions first, then install the menu, so an
  // impatient click on a freshly drawn item can't land on nothing.
  unbindMenuActions = bindGlobalMenuActions()
  try {
    unlistenMenu = await listenMenuActions()
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }
  applyAppMenu(menuState)

  // Populate the menu-bar dropdown (pop-outs re-send the window list as they
  // open — see lib/tray.ts / lib/sessionWindow.ts).
  void refreshTray()

  // Attach per-run listeners for any run the backend reports as active — even
  // ones this window never opened (started/resumed from a remote Controller, or
  // still live after a restart). This is what lets a remotely-driven run's
  // permission / question prompts surface on the desktop (dashboard +
  // native notification), not just on the phone. `startListening` is idempotent,
  // so re-announcing a locally-started run is a harmless no-op.
  try {
    unlistenActivated = await listen<{ run_id: string; project_id: string }>(
      'run:activated',
      async (e) => {
        const { run_id, project_id } = e.payload ?? {}
        if (!run_id || !project_id) return
        // `activate` (not just `startListening`): on a backend-driven resume the
        // listeners survived the previous turn, so only this resets the stale
        // terminal status. Light listeners only: a view showing the run
        // follows its transcript itself (useRunTranscript).
        live.activate(run_id, project_id).catch(() => {})
        // A freshly-spawned run (notably a conductor's worker) lands in
        // live.sessions the instant it activates, but the dock groups workers
        // under their conductor via runMeta[run].conductor_run_id — which only
        // list_runs fills. Without this, a new worker flashes as a standalone
        // row until something opens a RunView for its project and refetches.
        // refreshMeta learns the worker's conductor so the dock nests it at
        // once; when the run is in the on-screen project it also refreshes the
        // foreground runs list (quietly, no loading flash) so RunView's History
        // gives the conductor its expand chevron immediately too.
        if (!runsStore.runMeta.has(run_id)) {
          await runsStore.refreshMeta(project_id).catch(() => {})
        }
        // The conductor may live in another project: learn its project too, or
        // the dock would file (and open) the conductor under the worker's project.
        await runsStore.ensureConductorMeta(run_id).catch(() => {})
        // Worker of the conductor currently open in a RunView? Refresh that
        // conductor's right-side worker panel too. The panel is otherwise driven
        // ONLY by the per-select `conductor:changed` listener — a single point of
        // failure that, if it misses or is torn down, leaves a freshly-spawned
        // worker invisible until the user reopens the session. Piggybacking on
        // this always-on `run:activated` signal (the same one the dock trusts)
        // makes the new worker appear in the panel the instant it activates.
        const meta = runsStore.runMeta.get(run_id)
        if (meta?.conductor_run_id && meta.conductor_run_id === conductorStore.selectedId) {
          conductorStore.refreshDetail().catch(() => {})
        }
      },
    )
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  try {
    unlistenTrayRun = await listen<TrayOpenRun>(TRAY_OPEN_RUN, (e) => {
      if (e.payload?.runId) void openRunFromTrayRow(e.payload.runId)
    })
    // A conductor's worker spawn warned or refused for macOS memory pressure
    // (conductor/tools.rs `memory_gate`): tell the human, with a way back to
    // that session.
    unlistenConductorMemory = await listen<{ conductor_run_id: string; outcome: string; level: string }>(
      'conductor:memory',
      (e) => {
        const { conductor_run_id: id, outcome, level } = e.payload ?? {}
        if (!id) return
        const session =
          runsStore.runMeta.get(id)?.title ?? runsStore.runs.find((r) => r.id === id)?.title ?? t('tray.untitledSession')
        const blocked = outcome === 'blocked'
        const msg = t(blocked ? 'conductor.memory.blocked' : 'conductor.memory.warned', { session, level })
        const action = { label: t('conductor.memory.open'), run: () => void openRunFromTrayRow(id) }
        if (blocked) toast.error(msg, { action })
        else toast.info(msg, { action })
      },
    )
    unlistenTrayAction = await listen<string>(TRAY_ACTION, (e) => {
      if (typeof e.payload === 'string') void onTrayAction(e.payload)
    })
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  // A todo reminder click (or the tray's Todos row): open the Todos window on
  // that todo. The id is also parked in Rust for a window that reads it on
  // mount — taken here so it is not reused later.
  try {
    unlistenFocusOpen = await listen<FocusOpenTodo>(FOCUS_OPEN_WINDOW, (e) => {
      void invoke('focus_take_open_todo').catch(() => {})
      void openSurface('todos', e.payload?.todo_id ? { id: e.payload.todo_id } : {})
    })
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  // A "new PR to review" notification click while the PR Inbox window is
  // closed (pr_inbox::open_window): open it.
  try {
    unlistenPrInboxOpen = await listen(PR_INBOX_OPEN_WINDOW, () => {
      void openSurface('prInbox')
    })
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  // The tray's "Background processes" row: show the Processes screen here.
  try {
    unlistenTrayProcs = await listen(EVT_TRAY_OPEN, () => {
      void openRouteFromWindow('/processes')
    })
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  // A clicked "Slack thread translated / failed" notification opens the Slack
  // threads window on that thread. Registered here, past the pop-out / session
  // early returns, so only the main window handles it.
  try {
    unlistenCaptureNotification = await listen<SlackNotificationClicked>(
      SLACK_NOTIFICATION_CLICKED,
      (e) => {
        const { id, kind } = e.payload ?? {}
        if (id && kind === 'slack') void openSurface('slack', { id })
      },
    )
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  // A Slack thread sent from the browser extension opens the Slack threads
  // window on it right away (it fills in as the background job progresses).
  try {
    unlistenSlackApiReceived = await listen<SlackApiReceived>(SLACK_API_RECEIVED, (e) => {
      if (e.payload?.id) void openSurface('slack', { id: e.payload.id })
    })
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  // The Slack threads window has no router of this app: it asks the main window
  // to focus itself and navigate (e.g. to the MCP settings when no token is set).
  try {
    unlistenSlackRoute = await listen<SlackWindowOpenRoute>(SLACK_WINDOW_OPEN_ROUTE, (e) => {
      void openRouteFromWindow(e.payload?.path)
    })
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  // Same for the PR Inbox window (e.g. "Add to devdy" → the Projects screen).
  try {
    unlistenPrInboxRoute = await listen<PrInboxWindowOpenRoute>(PR_INBOX_WINDOW_OPEN_ROUTE, (e) => {
      void openRouteFromWindow(e.payload?.path)
    })
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  // Same for the Calendar window (e.g. "Reconnect" → the Settings screen).
  try {
    unlistenCalendarRoute = await listen<CalendarWindowOpenRoute>(CALENDAR_WINDOW_OPEN_ROUTE, (e) => {
      void openRouteFromWindow(e.payload?.path)
    })
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  // Same for the Delivery Radar window (e.g. "Open settings" → a project's settings).
  try {
    unlistenRadarRoute = await listen<DeliveryRadarOpenRoute>(DELIVERY_RADAR_OPEN_ROUTE, (e) => {
      void openRouteFromWindow(e.payload?.path)
    })
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  // Linked sessions / "New session from this …" of the Slack, Notes and Todos
  // windows (no router of this app there).
  try {
    unlistenWindowRun = await listen<WindowOpenRun>(WINDOW_OPEN_RUN, (e) => {
      const { projectId, runId } = e.payload ?? {}
      if (projectId && runId) void openRunFromTray(runId, projectId)
    })
    unlistenWindowNewSession = await listen<WindowNewSession>(WINDOW_NEW_SESSION, (e) => {
      const p = e.payload
      if (p?.projectId && p.target?.id) void newSessionFromWindow(p)
    })
  } catch {
    // Ignore (e.g. running outside the Tauri shell during dev in a browser).
  }

  // Pop-outs asking for a surface tab, and surface windows docking back.
  unlistenSurfaces = await listenSurfaceRequests()
  void refreshSurfaceWindowCount()
  visibilityChangeHandler = () => {
    if (!document.hidden) void refreshSurfaceWindowCount()
  }
  document.addEventListener('visibilitychange', visibilityChangeHandler)
  startMonitorWatch()

  // Load projects up front so app-wide UI (e.g. permission notifications) can
  // resolve project names without waiting for the Projects view to open.
  projectsStore.fetchProjects()
  projectsStore.fetchConflicts()
  projectsStore.fetchRuleConflicts()
  // See the pop-out / session window branch above; the main window also keeps
  // the conflict lists current.
  unlistenProjectsChanged = await listen('projects:list_changed', () => {
    void projectsStore.refreshQuietly()
    projectsStore.fetchConflicts().catch(() => {})
    projectsStore.fetchRuleConflicts().catch(() => {})
  })
  try {
    await appSettings.refresh()
    initAppearance(appSettings.settings)
    setLocale(appSettings.settings?.language ?? 'en')
    applyScaleSettings(appSettings.settings)
  } catch {
    initAppearance(null)
  }
})
</script>

<template>
  <!-- Every window: a device sync is applying (all writes wait meanwhile). -->
  <SyncFreezeBanner />

  <!-- Pop-out file viewer window: bare layout, no app chrome. -->
  <FileViewerWindow v-if="isFileWindow" />

  <!-- Pop-out permission prompt window: bare layout, mirrors the main window. -->
  <PermissionWindow v-else-if="isPermissionWindow" />

  <!-- THE todo / note window: create or edit, the only place either is written. -->

  <!-- THE todo / note LIST window: stands beside the main window, replacing the drawer. -->
  <ItemListWindow v-else-if="isItemListWindow" />

  <!-- THE Secret notes window: the password-sealed vault (local only). -->
  <SecretNotesWindow v-else-if="isSecretNotesWindow" />

  <!-- THE Slack threads window: Slack-like reader of the fetched + translated threads. -->
  <SlackThreadsWindow v-else-if="isSlackWindow" />

  <!-- THE PR Inbox window: the PR Inbox screen on its own OS window. -->
  <PrInboxWindow v-else-if="isPrInboxWindow" />

  <!-- THE GitHub Mentions window: the mentions list on its own OS window. -->
  <GithubMentionsWindow v-else-if="isGithubMentionsWindow" />

  <!-- THE Calendar window: the Calendar screen on its own OS window. -->
  <CalendarWindow v-else-if="isCalendarWindow" />


  <!-- Delivery Radar pop-out: the radar plus the dialog / toast hosts its row
       menu ("+ Todo") needs, like PrInboxWindow. -->
  <div
    v-else-if="isRadarWindow"
    class="app-shell flex h-screen w-screen flex-col overflow-hidden bg-background text-foreground"
  >
    <DeliveryRadarView class="min-h-0 flex-1" />
    <ConfirmModal />
    <ToastHost />
  </div>

  <!-- Session pop-out: one run in its own OS window. Reuses the full RunView via
       the router, but with no sidebar / nav / docks / app-wide notifiers — just
       the conversation, its toolbar and composer. -->
  <div
    v-else-if="isSessionWindow"
    class="app-shell flex flex-col h-screen bg-background text-foreground overflow-hidden"
  >
    <main class="flex-1 min-w-0 flex flex-col overflow-hidden">
      <!-- `.session-host`: tahoe.css floats the session in the same glass pane
           as the main window's (`.split-host`). -->
      <div class="session-host flex-1 min-w-0 overflow-auto">
        <!-- Same key as the main window: hopping from a conductor to a worker in
             another project remounts RunView on that project. -->
        <ErrorBoundary :reset-key="route.fullPath">
          <RouterView v-slot="{ Component }">
            <component :is="Component" :key="routeKey" />
          </RouterView>
        </ErrorBoundary>
      </div>
    </main>
    <!-- Overlay hosts the run screen relies on; NOT PermissionNotifier /
         CalendarReminder — those stay owned by the main window. -->
    <ConfirmModal />
    <PromptModal />
    <ToastHost />
    <ImageCompareHost />
  </div>

  <div v-else class="app-shell flex flex-col h-screen bg-background text-foreground overflow-hidden">
    <!-- Engine Setup overlay: shown when required engines are missing and the user
         has not dismissed it yet for this session. -->
    <EngineSetupView v-if="enginesStore.showSetup" />

    <!-- Unified title bar: brand + open-project tabs + global actions on ONE 44px
         row spanning the whole window, above both columns.

         This is the app's only chrome row. The sidebar has no brand header of
         its own any more, so nothing competes with a view's header for the top
         line, and the run screen gains back ~52px of height for the conversation.
         Hidden in focus mode, where the point is no chrome at all. -->
    <AppTitlebar v-if="!uiLayout.focusMode" :divider="tabsStore.entries.length > 0">
      <WorkspaceTabs />
      <!-- Runs waiting for an approval; click = that run's card / session.
           Search (⌘K) and the sidebar (⌃⌘S) are keyboard / menu only. -->
      <template #actions>
        <PendingApprovalsPill :count="pendingPillCount" @click="onPendingPill" />
      </template>
    </AppTitlebar>

    <div class="flex flex-1 min-h-0">
    <!-- Sidebar. Hidden either by the title-bar toggle (all routes, persisted) or
         by focus mode — the latter only while in the run workspace, so other
         routes like project settings keep their navigation. Once hidden it is
         gone entirely; View → Show Sidebar brings it back. Split view shrinks
         it to its icons. -->
    <AppSidebar :rows="sidebarRows" :visible="sidebarVisible" :compact="compactSidebar" @select="onSidebarSelect">
      <template #footer>
        <!-- Warning row while processes outlive their session -->
        <BackgroundProcessesDock />

        <!-- Version footer -->
        <div class="flex items-center justify-between gap-2 px-4 py-3 border-t border-border/50">
          <p v-if="appVersion && !compactSidebar" class="text-2xs text-subtle-foreground font-mono">v{{ appVersion }}</p>
          <!-- This machine's Remote Control dot (+ device sync); hidden until a relay is set up. -->
          <RemoteIndicator />
        </div>
      </template>
    </AppSidebar>

    <!-- Main content -->
    <main class="flex-1 min-w-0 flex flex-col overflow-hidden">
      <div class="flex-1 min-w-0 overflow-hidden">
        <!-- `:key` stays on the inner <component>, NOT on <RouterView>: KeepAlive
             caches entries by their vnode key, and a key on the RouterView would
             tear the whole cache down on every navigation — the opposite of the
             point. `routeKey` keeps its existing contract either way (see above):
             run routes get `run-<projectId>` so RunView still remounts per
             project, other routes get a stable per-view key. -->
        <!-- Split: the session (the routed screen) on the left, any other
             screen on the right. A click in a half focuses it, so keyboard
             shortcuts act there. -->
        <SplitHost
          :is-split="tabsStore.isSplit"
          :focused="tabsStore.focusedPane"
          :ratio="tabsStore.ratio"
          :resize-label="t('surfaces.tabs.resizeSplit')"
          @focus="tabsStore.focusedPane = $event"
          @set-ratio="(r, total) => tabsStore.setRatio(r, total)"
        >
          <template #left>
            <ErrorBoundary :reset-key="route.fullPath">
              <RouterView v-slot="{ Component }">
                <KeepAlive :include="CACHED_VIEWS" :max="8">
                  <component :is="Component" :key="routeKey" />
                </KeepAlive>
              </RouterView>
            </ErrorBoundary>
            <template v-for="tab in hostedSurfaceTabs" :key="tab.id">
              <Teleport defer to="#devdy-split-body" :disabled="tab.id !== tabsStore.splitId">
                <KeepAlive>
                  <SurfaceHost
                    v-if="tab.id === routedSurfaceId || tab.id === tabsStore.splitId"
                    :surface="tab.surface"
                    :params="tab.params"
                    class="h-full"
                  />
                </KeepAlive>
              </Teleport>
            </template>
          </template>
          <!-- Always in the DOM (hidden when not split): the teleport target of
               the split tab's host. -->
          <template #right>
            <div v-show="rightEntry?.type === 'surface'" id="devdy-split-body" class="min-h-0 flex-1 overflow-auto" />
            <div v-if="rightLocation" class="min-h-0 flex-1 overflow-auto">
              <ErrorBoundary :reset-key="rightLocation">
                <PaneRouterView :key="rightRoutedKey" :location="rightLocation" @navigate="navigateRightPane" />
              </ErrorBoundary>
            </div>
            <div
              v-if="tabsStore.isSplit && !rightEntry && !rightLocation"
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

    <!-- Focus mode (⌘.): the chrome is gone, so a faint pill at the top is the
         way back (also ⌘. and Esc). -->
    <FocusModePill v-if="uiLayout.focusMode" :shortcut="IS_MAC ? '⌘.' : 'Ctrl+.'" @exit="uiLayout.focusMode = false" />

    <!-- Headless: fires native OS notifications for runs awaiting input while the
         app is backgrounded; the in-app signal is the History attention icon. -->
    <PermissionNotifier />

    <!-- Headless: opens one standalone permission window per run that is asking
         (viewed, popped-out, or background) and owns the resolve logic. -->
    <PermissionWindowManager />

    <!-- Headless: fires native reminders for upcoming calendar events app-wide;
         clicking opens the event's detail drawer on the Calendar screen. -->
    <CalendarReminder />

    <!-- Startup prompt for processes left running by the previous app session -->
    <OrphanProcessesPrompt />

    <!-- Startup prompt: sessions interrupted by a crash / power loss (resume or dismiss) -->
    <InterruptedRunsDialog />

    <!-- Answers the backend's quit prompt when background processes are running -->
    <QuitProcessesDialog />

    <!-- ⌘K / ⌘P command palette (title-bar search button, View / Go menu) -->
    <CommandPalette v-model:mode="paletteMode" @new-session="newSessionInProject" />

    <!-- App-wide confirm dialog host (see useConfirm) -->
    <ConfirmModal />

    <!-- App-wide text-input dialog host (see usePrompt) -->
    <PromptModal />

    <!-- App-wide toast host (see useToast) -->
    <ToastHost />

    <!-- Sidebar hidden: the Remote Control dot moves to a corner while a
         Controller drives this one, so that warning is never invisible. -->
    <RemoteIndicator v-if="!sidebarVisible" floating />

    <!-- App-wide side-by-side image comparison (banner + picker + compare view) -->
    <ImageCompareHost />
  </div>
</template>
