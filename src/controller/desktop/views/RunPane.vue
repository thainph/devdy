<script setup lang="ts">
/**
 * The session screen of the desktop-browser layout (mockup D2): the desktop
 * RunView's shared leaves (src/components/run/*) over the web run source
 * (../sources/run.ts). History | transcript | side-panel strip, the composer
 * with the context meter, and — while split — the run's prompt docked in place
 * of the composer (the corner stack skips it, PermissionCorner).
 *
 * Left out on purpose (the remote protocol has no action for them): open in VS
 * Code / Finder / terminal, project settings, the account summary, the Worker
 * panel's bulk engine / model / account and its pre-launch launch limit (a new
 * session's first turn carries no worker cap), translating a selection, a note
 * from a selection or the linked-notes menu (the web Notes pane takes no
 * run-filed create request yet). The Messages panel lists every prompt of the
 * session from the Host's prompt index (host feature `prompt_index`; the
 * loaded transcript's prompts on an older Host); a prompt outside the loaded
 * window opens a window at it, paged older and newer like the desktop's
 * history view, until Latest goes back to the live tail.
 */
import { computed, markRaw, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ArrowUpDown, Cpu, FilePen, Github, Gitlab, GitPullRequest, MessageSquare, Network, RotateCcw, SquareTerminal, Trash2 } from 'lucide-vue-next'
import { Button, DropdownItem, DropdownSeparator, Modal } from '@/components/ui'
import RunHeader from '@/components/run/RunHeader.vue'
import RunAccountsMenu from '@/components/run/RunAccountsMenu.vue'
import RunHistoryRail from '@/components/run/RunHistoryRail.vue'
import RunTitlebar from '@/components/run/RunTitlebar.vue'
import RunConversation from '@/components/run/RunConversation.vue'
import RunLatestButton from '@/components/run/RunLatestButton.vue'
import RunDock from '@/components/run/RunDock.vue'
import RunComposer, { type RunSelectOption } from '@/components/run/RunComposer.vue'
import RunFetchPanel from '@/components/run/RunFetchPanel.vue'
import RunContextMeter from '@/components/run/RunContextMeter.vue'
import RunAttentionBanner from '@/components/RunAttentionBanner.vue'
import SavedPromptPicker from '@/components/SavedPromptPicker.vue'
import CapturePickerMenu from '@/components/CapturePickerMenu.vue'
import SidePanelStrip from '@/components/sidePanels/SidePanelStrip.vue'
import FilesSidePanel from '@/components/sidePanels/FilesSidePanel.vue'
import BashSidePanel from '@/components/sidePanels/BashSidePanel.vue'
import MessagesSidePanel from '@/components/sidePanels/MessagesSidePanel.vue'
import type { SidePanelDef } from '@/components/sidePanels/types'
import ListPaneButtons from '@/components/listDetail/ListPaneButtons.vue'
import ListSidebarHeader from '@/components/listDetail/ListSidebarHeader.vue'
import ListSearchBox from '@/components/listDetail/ListSearchBox.vue'
import ListMenuLabel from '@/components/listDetail/ListMenuLabel.vue'
import ListMenuCheck from '@/components/listDetail/ListMenuCheck.vue'
import ListFilterSummary from '@/components/listDetail/ListFilterSummary.vue'
import {
  defaultRunHistoryView,
  matchesRunHistoryStatus,
  RUN_HISTORY_DENSITIES,
  RUN_HISTORY_STATUSES,
  runHistoryFilterSummary,
  runHistoryStatusCounts,
  runHistoryViewChanged,
  type RunHistoryFlags,
  type RunHistoryStatus,
} from '@/lib/runHistoryView'
import { isRunning } from '@/lib/remoteDashboard'
import { isUnread } from '@/lib/remoteInbox'
import RunLinkedKindMenu from '@/components/sessions/RunLinkedKindMenu.vue'
import { provideListPane, useListPaneSidebar } from '@/composables/useListPane'
import { isMacPlatform } from '../keymap'
import { runRefLine } from '@/lib/runRef'
import type { TodoPrefill } from '@/lib/focus'
import { ListPlus, ListTodo } from 'lucide-vue-next'
import { useUILayoutStore } from '@/stores/uiLayout'
import { turnLabel, useTurnNavigator } from '@/composables/useTurnNavigator'
import {
  loadedOffset,
  locatePrompt,
  nextPromptTarget,
  prevPromptTarget,
  sessionNavTurns,
  type LoadedRange,
} from '@/lib/remoteDesktop/promptNav'
import { useScrollMemory } from '@/composables/useScrollMemory'
import { tailMark } from '@/lib/sessionLanding'
import { usePlatform } from '@/lib/platform'
import { useMarkdown } from '@/lib/markdown'
import { matchProjectFile } from '@/lib/fileLinks'
import { changedFiles } from '@/lib/toolFiles'
import { bashHistory } from '@/lib/bashHistory'
import { memoOnTools, stableList } from '@/lib/entryCache'
import { effectiveModelOptions, PERMISSION_MODE_OPTIONS } from '@/lib/engineOptions'
import { shortModelLabel } from '@/lib/modelShortLabel'
import { useFollowAfterSend } from '@/composables/useFollowAfterSend'
import { webProjectRuns, webRunLabel, webRunRow } from '@/lib/remoteDesktop/runRows'
import { runOverBudget, SENDABLE_IMAGE_TYPES, wireDecision } from '@/lib/remoteDesktop/runComposer'
import { formatTokensShort, mergeContextModel, resolveContextLimit, selectContextModel } from '@/lib/contextLimits'
import { contextPercent, contextTone } from '@/lib/controllerSessionStatus'
import { useConfirm } from '@/composables/useConfirm'
import WebBudgetChip from '../WebBudgetChip.vue'
import type { RunAccountBadge, RunAwsChip, RunAzureChip, RunCloudflareChip, RunHistoryDensity, RunServerChip, RunServerTone } from '@/lib/runViewTypes'
import { serverChipTitle } from '@/lib/projectCards'
import type { PermissionRequest } from '@/lib/viewTypes'
import type { StreamEntry } from '@/lib/streamEvents'
import { FEATURE_FILE_GIT_STATUS, FEATURE_FILE_OPS, FEATURE_PRE_START_ENGINE, fsCreateDirCmd, fsCreateFileCmd, fsDeleteCmd, fsRenameCmd, handoffRunCmd, hostHas, listProjectFilesCmd, listSavedPromptsCmd, runToolResultCmd, runUploadFileCmd } from '../../protocol'
import { useControllerSession } from '../../session'
import type { PaneEmits, PaneProps } from '../panes'
import { registerRunPane, runPaneRunIds } from '../runPanes'
import { createCaptureSource } from '../sources/capture'
import { createRunSource } from '../sources/run'
import { createWorkerSource } from '../sources/workers'
import { useSurfaceRouter } from '../surfaceRouter'
import { MAX_ATTACHMENT_BYTES, MAX_UPLOAD_BYTES, useWebComposer } from '../useWebComposer'
import WebFileViewer from '../WebFileViewer.vue'
import WebFileTree from './WebFileTree.vue'
import WebTodoCaptureModal from '../WebTodoCaptureModal.vue'
import WebWorkerSidePanel from './WebWorkerSidePanel.vue'
import WebSessionMenu from '../WebSessionMenu.vue'
import { useRailMenu } from '../railMenu'
import { useRunFetch } from '../runFetch'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const session = useControllerSession()
const router = useSurfaceRouter()
const platform = usePlatform()
const uiLayout = useUILayoutStore()
const st = session.runStore.state
const { renderText, loadMarkdown } = useMarkdown()
onMounted(loadMarkdown)

// ── what the pane shows ──────────────────────────────────────────────────────
const runId = computed(() => (props.surface.kind === 'project' || props.surface.kind === 'run' ? props.surface.runId : null))
const projectId = computed<string | null>(() => {
  const s = props.surface
  if (s.kind === 'project') return s.projectId
  if (s.kind !== 'run') return null
  const own = st.runList.find((r) => r.id === s.runId)
  if (own) return own.project_id
  const parent = session.conductorStore.state.parentOf[s.runId]
  return (parent && st.runList.find((r) => r.id === parent)?.project_id) || null
})
const project = computed(() => st.projectList.find((p) => p.id === projectId.value) ?? null)
const projectName = computed(
  () => project.value?.name ?? st.runList.find((r) => r.project_id === projectId.value)?.project_name ?? null,
)
const active = computed(() => props.focused || !router.isSplit.value)

function show(id: string | null, inProject?: string | null): void {
  if (props.surface.kind === 'run' && id) {
    router.open({ kind: 'run', runId: id }, props.pane)
    return
  }
  const pid = inProject || projectId.value
  if (pid) router.open({ kind: 'project', projectId: pid, runId: id }, props.pane)
  else if (id) emit('open-session', id)
}

const source = createRunSource(session, {
  runId,
  projectId,
  active,
  onStarted: (id) => show(id),
  onLeft: (id) => {
    // Stop streaming a run nothing shows any more (its prompts still arrive).
    if (!runPaneRunIds().includes(id) && session.conn.value?.isActive) session.conn.value.closeRun(id)
  },
})

const offPane = registerRunPane({
  runId: () => runId.value,
  markSeen: () => source.markSeen(),
  composer: () => ({
    engine: source.selection.value.engine,
    model: source.selection.value.model,
    permissionMode: source.selection.value.permissionMode,
    running: source.running.value,
  }),
})
onBeforeUnmount(() => {
  offPane()
  source.dispose()
})

const has = (f: Parameters<typeof hostHas>[1]) => hostHas(session.hostFeatures.value, f)

// ── size: History docks beside the chat from 640px of pane width ─────────────
const NARROW_BODY_PX = 640
const rootEl = ref<HTMLElement | null>(null)
const rootWidth = ref(0)
let rootRO: ResizeObserver | null = null
onMounted(() => {
  if (!rootEl.value || typeof ResizeObserver === 'undefined') return
  rootRO = new ResizeObserver(([e]) => (rootWidth.value = Math.round(e.contentRect.width)))
  rootRO.observe(rootEl.value)
})
onBeforeUnmount(() => rootRO?.disconnect())
const bodyNarrow = computed(() => rootWidth.value > 0 && rootWidth.value < NARROW_BODY_PX)
// History while narrow: an overlay opened by the toggle in the title bar,
// independent of the user's remembered hide (⌘B) choice.
const historyOverlay = ref(false)
// The History column hides per screen (⌘B, the header's list buttons) and with
// Focus mode, as on the desktop; while the body is narrow ⌘B peeks instead.
const runListPane = provideListPane('run', {
  narrow: bodyNarrow,
  peekNarrow: () => {
    historyOverlay.value = !historyOverlay.value
  },
})
const historyEl = ref<HTMLElement | null>(null)
const historyPanel = useListPaneSidebar(historyEl, runListPane)
watch(bodyNarrow, () => {
  historyOverlay.value = false
  runListPane.closePeek()
})
const historyVisible = computed(() => (bodyNarrow.value ? historyOverlay.value : historyPanel.shown.value))
const historyFloating = computed(() => bodyNarrow.value || historyPanel.floating.value)
/** The History column isn't docked beside the chat (narrow, or hidden). */
const historyUndocked = computed(() => bodyNarrow.value || runListPane.hidden.value)
const historyToggleOpen = computed(() => (bodyNarrow.value ? historyOverlay.value : runListPane.peeking.value))
function toggleHistory(): void {
  if (bodyNarrow.value) historyOverlay.value = !historyOverlay.value
  else runListPane.togglePeek()
}
watch(runId, () => {
  historyOverlay.value = false
  runListPane.closePeek()
})

// ── History rail ────────────────────────────────────────────────────────────
const leftTab = ref<'session' | 'files'>('session')
const search = ref('')
const nowTick = ref(Date.now())
const clock = setInterval(() => (nowTick.value = Date.now()), 30_000)
onBeforeUnmount(() => clearInterval(clock))
const density = computed<RunHistoryDensity>(() => uiLayout.listDensity as RunHistoryDensity)
const projectRuns = computed(() => (projectId.value ? webProjectRuns(st.runList, projectId.value, '', t) : []))
// The status filter and density behind the search box's sliders button, and
// the "N waiting" quick filter in the header (lib/runHistoryView), as on the
// desktop. Client-only: the Host lists every session.
const historyStatus = ref<RunHistoryStatus>('')
function historyFlags(r: (typeof st.runList)[number]): RunHistoryFlags {
  const running = isRunning(r)
  return {
    waiting: !!st.pendingByRun[r.id],
    unread: has('seen') && r.id !== runId.value && !running && isUnread(r, true),
    running,
  }
}
const historyCounts = computed(() => runHistoryStatusCounts(projectRuns.value.map(historyFlags)))
/** Statuses of the menu: All and the ones with sessions, plus the picked one. */
const historyStatuses = computed(() =>
  RUN_HISTORY_STATUSES.filter((s) => !s || historyCounts.value[s] > 0 || historyStatus.value === s),
)
const HISTORY_STATUS_DOT: Partial<Record<RunHistoryStatus, string>> = {
  waiting: 'bg-warning',
  unread: 'bg-primary',
  running: 'bg-success',
}
function historyStatusLabel(s: RunHistoryStatus): string {
  return t(`run.historyStatus.${s || 'all'}`)
}
const historyView = computed(() => ({ status: historyStatus.value, density: density.value }))
const historyViewChanged = computed(() => runHistoryViewChanged(historyView.value))
const historyFilterParts = computed(() => runHistoryFilterSummary(historyView.value, historyStatusLabel))
function resetHistoryView(): void {
  const d = defaultRunHistoryView()
  historyStatus.value = d.status
  uiLayout.setListDensity(d.density)
}

const rows = computed(() => {
  const pid = projectId.value
  if (!pid) return []
  const ctx = {
    t,
    now: nowTick.value,
    selectedId: runId.value,
    hasSeenState: has('seen'),
    pendingTool: (id: string) => st.pendingByRun[id]?.tool_name ?? null,
  }
  return webProjectRuns(st.runList, pid, search.value, t)
    .filter((r) => matchesRunHistoryStatus(historyStatus.value, historyFlags(r)))
    .map((r) => webRunRow(r, ctx))
})
const waitingCount = computed(() => projectRuns.value.filter((r) => st.pendingByRun[r.id]).length)

// The rail rows' (and worker rows') session menu, inline rename, ⋯ Clear all.
const rail = useRailMenu(session, {
  projectId,
  rows,
  open: (id, pid) => show(id, pid),
  onDeleted: (id) => {
    if (id === runId.value) show(null)
  },
})
// "Fetch Issue / PR" of the head's split button (host feature `run_fetch`).
const runFetch = useRunFetch(session, rail.api, {
  projectId,
  open: (id) => show(id),
})
const anyWaiting = computed(() => waitingCount.value > 0)

// Files tab: the project's files as the Host lists them (flat → tree in WebFileTree).
const filesReloading = ref(false)
watch(leftTab, (tab) => {
  if (tab === 'files') source.requestFiles()
})
async function reloadFiles() {
  filesReloading.value = true
  source.requestFiles()
  // The Host replies asynchronously; unset the spinner after a short grace period.
  setTimeout(() => { filesReloading.value = false }, 1200)
}

/** One id per file operation: a re-send after a lost ack is applied once. */
let fileOpSeq = 0
function fileOpId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `fs-${Date.now()}-${fileOpSeq++}`
}

function fileOpAck(ok: boolean, reason?: string | null) {
  if (!ok) {
    const code = reason ?? 'io_error'
    st.notice = t(`remoteRun.files.errors.${code}`, t('remoteRun.files.errors.io_error'))
    return
  }
  // Reload the file list so the tree reflects the change.
  const id = runId.value
  if (id) session.send(listProjectFilesCmd(id))
}

function onFileCreate(path: string) {
  const pid = projectId.value
  if (!pid) return
  session.send(fsCreateFileCmd(pid, path, fileOpId()), fileOpAck)
}

function onDirCreate(path: string) {
  const pid = projectId.value
  if (!pid) return
  session.send(fsCreateDirCmd(pid, path, fileOpId()), fileOpAck)
}

function onFileRename(from: string, to: string) {
  const pid = projectId.value
  if (!pid) return
  session.send(fsRenameCmd(pid, from, to, fileOpId()), fileOpAck)
}

function onFileDelete(path: string) {
  const pid = projectId.value
  if (!pid) return
  session.send(fsDeleteCmd(pid, path, fileOpId()), fileOpAck)
}

// ── conversation ─────────────────────────────────────────────────────────────
const title = computed(() => {
  const id = runId.value
  if (!id) return null
  const row = st.runList.find((r) => r.id === id)
  return row ? webRunLabel(row, t) : source.title.value
})
const runRow = computed(() => (runId.value ? (st.runList.find((r) => r.id === runId.value) ?? null) : null))
/** "#42" for an issue / PR run, in the title bar as on the desktop. */
const refText = computed(() => {
  const row = runRow.value
  return row ? runRefLine({ run_type: row.type, ref_number: row.ref_number ?? null }, null, title.value ?? '') : null
})

// "+ Todo" of an issue run (Focus §3.1): the todo is filed under this run's
// project, carries the issue's link (`RunInfo.web_url`, from a Host with
// `run_menu`), and comes back as a `captured` link of this run.
const todoOpen = ref(false)
/** What the todo dialog opens with: the issue's "+ Todo", or a new todo of
 * the linked-todos menu / a selection (filed under this run). */
const todoDraft = ref<TodoPrefill | null>(null)
const issueTodo = computed<TodoPrefill | null>(() => {
  const row = runRow.value
  if (!row || row.type !== 'analyze_issue' || !has('data')) return null
  return {
    text: row.title ?? `#${row.ref_number ?? ''}`,
    projectId: row.project_id,
    runId: row.id,
    sourceUrl: row.web_url ?? null,
  }
})
function openTodo(prefill: TodoPrefill | null): void {
  todoDraft.value = prefill
  todoOpen.value = true
}
/** "+ New todo" of the linked-todos menu: a todo of this run's project. */
function newLinkedTodo(): void {
  openTodo({ projectId: projectId.value, runId: runId.value })
}
function onTodoAdded(id: string | null): void {
  if (id && runId.value) void capture.link('todo', id, 'captured')
}
/** "+ New note" of the linked-notes menu: the Notes screen of this project.
 * (The desktop opens its create form filed under the run; the web Notes pane
 * takes no such request yet.) */
function newLinkedNote(): void {
  router.openSurface('notes', projectId.value ? { projectId: projectId.value } : {})
}
/** A linked Slack thread / todo / note opens in its own screen. */
function openLinked(kind: 'slack' | 'todos' | 'notes', id: string): void {
  router.openSurface(kind, { id })
}
/** Settings button: open the project's settings view on the web. */
function openProjectSettings(): void {
  if (!projectId.value) return
  router.openSurface('projects', { settings: projectId.value })
}

// ── account / server chips for the RunHeader #accounts slot ─────────────────
// Built from the ProjectLinksWire sent in the project_list frame; labels only,
// no tokens, host names or regions (the wire never carries them).
const webAccounts = computed<RunAccountBadge[]>(() => {
  const links = project.value?.links
  if (!links) return []
  const badges: RunAccountBadge[] = []
  if (links.github) {
    const label = links.github.label ?? null
    if (label) {
      badges.push({
        key: 'github',
        icon: markRaw(Github),
        tone: 'info',
        username: label.startsWith('@') ? label : `@${label}`,
        title: t('remoteRun.accountChip.github', { label }),
        count: links.github.count,
        tag: links.github.count > 1 ? `+${links.github.count - 1}` : undefined,
      })
    }
  }
  if (links.gitlab) {
    const label = links.gitlab.label ?? null
    if (label) {
      badges.push({
        key: 'gitlab',
        icon: markRaw(Gitlab),
        tone: 'warning',
        username: label.startsWith('@') ? label : `@${label}`,
        title: t('remoteRun.accountChip.gitlab', { label }),
        count: links.gitlab.count,
        tag: links.gitlab.count > 1 ? `+${links.gitlab.count - 1}` : undefined,
      })
    }
  }
  return badges
})
const webServers = computed<RunServerChip[]>(() => {
  const servers = project.value?.links?.servers ?? []
  return servers.map((s) => {
    const tone: RunServerTone = s.status === 'online' ? 'success' : s.status === 'offline' ? 'error' : 'neutral'
    return { key: `${s.id}-${s.role}`, label: s.label, tone, title: serverChipTitle(s.role, s.status ?? null), host: '' }
  })
})
const webServersTone = computed<RunServerTone>(() => {
  const chips = webServers.value
  if (chips.some((c) => c.tone === 'error')) return 'error'
  return chips.length && chips.every((c) => c.tone === 'success') ? 'success' : 'neutral'
})
const webServersTitle = computed(() => webServers.value.map((c) => `${c.label} — ${c.title}`).join('\n'))
const webAws = computed<RunAwsChip | null>(() => {
  const a = project.value?.links?.aws
  if (!a?.label) return null
  return { label: a.label, region: '', title: t('remoteRun.accountChip.aws', { label: a.label }), count: a.count, tag: a.count > 1 ? `+${a.count - 1}` : undefined }
})
const webAzure = computed<RunAzureChip | null>(() => {
  const a = project.value?.links?.azure
  if (!a?.label) return null
  return { label: a.label, subscription: '', title: t('remoteRun.accountChip.azure', { label: a.label }), count: a.count, tag: a.count > 1 ? `+${a.count - 1}` : undefined }
})
const webCloudflare = computed<RunCloudflareChip | null>(() => {
  const a = project.value?.links?.cloudflare
  if (!a?.label) return null
  return { label: a.label, cfAccount: '', title: t('remoteRun.accountChip.cloudflare', { label: a.label }), count: a.count, tag: a.count > 1 ? `+${a.count - 1}` : undefined }
})
const webHasAccounts = computed(
  () => webAccounts.value.length > 0 || webServers.value.length > 0 || !!webAws.value || !!webAzure.value || !!webCloudflare.value,
)

// The store's own (shallow-reactive) array: StreamLog follows it as it grows.
// Taken over in the pre-render flush rather than read through: a run switch
// changes `source.entries` at once, but the scroll memory captures the run
// being left synchronously on that switch (while the DOM still shows it), and
// its prompt list and readiness must still describe that run then.
const logEntries = shallowRef(source.entries.value as StreamEntry[])
/** The latest window's entries, taken over alike. */
const tailEntries = shallowRef(source.latestEntries.value as StreamEntry[])
watch(
  () => [source.entries.value, source.latestEntries.value] as const,
  ([entries, latest]) => {
    logEntries.value = entries as StreamEntry[]
    tailEntries.value = latest as StreamEntry[]
  },
  { flush: 'pre' },
)
const projectFileSet = computed(() => new Set(source.projectFiles.value))
const fileMatcher = computed(() => {
  const set = projectFileSet.value
  return (raw: string): string | null => matchProjectFile(raw, set)
})

const viewer = ref<{ path: string; line: number | null } | null>(null)
function openFile(path: string, line?: number | null): void {
  if (!has('file_read') || !runId.value) return
  viewer.value = { path, line: line ?? null }
}

const convRef = ref<InstanceType<typeof RunConversation> | null>(null)
const scroller = computed(() => convRef.value?.el ?? null)
// Suppress reached-bottom re-follow while in a jump window or when newer pages
// exist — the bottom of the current view is not the actual end of the conversation.
const followBlocked = computed(() => source.jumped.value || source.hasNewer.value)
const follow = useFollowAfterSend(scroller, followBlocked)
// Older entries landing above: keep the reader where they were.
let anchor: { height: number; top: number } | null = null

// Several scroll events land per frame; the scroll memory read reads layout,
// so it runs once per frame, like the desktop's.
const HISTORY_SCROLL_MARGIN = 400
// Right after a jump the view sits at the new window's edge: hold the paging
// its own (smooth) scroll would start, as the desktop does.
const JUMP_SETTLE_MS = 1000
let autoLoadBlockedUntil = 0
let scrollFrame = 0
function onScroll(): void {
  selectionTrigger.value = null
  if (scrollFrame) return
  scrollFrame = requestAnimationFrame(() => {
    scrollFrame = 0
    scrollMemory.schedule()
    const el = scroller.value
    if (!el || performance.now() < autoLoadBlockedUntil) return
    if (source.hasOlder.value && el.scrollTop < HISTORY_SCROLL_MARGIN) loadOlder()
    if (source.hasNewer.value && el.scrollHeight - el.scrollTop - el.clientHeight < HISTORY_SCROLL_MARGIN) loadNewer()
  })
}
onBeforeUnmount(() => {
  cancelAnimationFrame(scrollFrame)
})
function loadOlder(): void {
  if (!source.hasOlder.value || source.loadingOlder.value) return
  const el = scroller.value
  if (el) anchor = { height: el.scrollHeight, top: el.scrollTop }
  source.loadOlder()
}
// Newer entries land below the reader (or the window joins the latest one):
// the view stays where it is.
let keepPosition = false
function loadNewer(): void {
  if (!source.hasNewer.value || source.loadingNewer.value) return
  follow.onUserScrollUp()
  keepPosition = true
  source.loadNewer()
}
function pinToBottom(): void {
  follow.onLatestClick()
}
watch(
  () => source.entries.value.length,
  (len, prev) => {
    const el = scroller.value
    if (anchor && el) {
      const a = anchor
      anchor = null
      void nextTick(() => (el.scrollTop = el.scrollHeight - a.height + a.top))
      return
    }
    if (keepPosition) {
      keepPosition = false
      return
    }
    // A window opened mid-log never follows the bottom.
    if (source.jumped.value) return
    if (len > (prev ?? 0) && source.entries.value[len - 1]?.kind === 'user') pinToBottom()
  },
)
// Per-run reading position (the desktop's scroll memory): the run the memory
// works on switches only once the old run's position is captured, while its
// transcript is still on screen.
const memRunId = ref<string | null>(runId.value)
watch(
  runId,
  (id) => {
    scrollMemory.leave()
    follow.onSwitchRun()
    memRunId.value = id
  },
  { flush: 'sync' },
)
/** Show a run at its latest output, or where the reader just left it (see
 * `lib/sessionLanding.ts`). */
async function land(): Promise<void> {
  const id = memRunId.value
  if (id && source.entries.value.length && scrollMemory.canRestore(id)) {
    follow.onUserScrollUp()
    const back = await scrollMemory.restore(id)
    if (back || memRunId.value !== id) return
  }
  follow.onOpen()
}
watch(memRunId, () => void land())
// The pane is rebuilt on the way back from another screen, with the transcript
// still in memory: nothing below changes then.
onMounted(() => {
  if (source.entries.value.length) void land()
})
// A reopened run shows its cached copy first: once the Host's catch-up brings
// more, it opens at the latest after all.
watch(tailEntries, () => {
  const id = memRunId.value
  if (id && scrollMemory.outdated(id)) follow.onOpen()
})
watch(
  () => source.entries.value,
  (next, prev) => {
    if (!prev?.length && next.length) void land()
  },
)

// ── a text selection in the transcript ──────────────────────────────────────
// Drag-selecting text in the conversation floats the desktop's selection bar:
// keep it as a todo filed under this run. (The desktop also translates it and
// keeps it as a note: the web has no translation turn on the Host, and its
// Notes pane takes no run-filed create request yet.)
const selectionTrigger = ref<{ text: string; x: number; y: number } | null>(null)
function onSelectionMouseUp(): void {
  const sel = window.getSelection()
  const el = scroller.value
  const inside = (n: Node | null) => !!n && !!el?.contains(n)
  const text = sel && !sel.isCollapsed ? sel.toString().trim() : ''
  if (!sel || text.length < 2 || !has('data') || (!inside(sel.anchorNode) && !inside(sel.focusNode))) {
    selectionTrigger.value = null
    return
  }
  let rect: DOMRect | null = null
  try {
    rect = sel.getRangeAt(0).getBoundingClientRect()
  } catch {
    rect = null
  }
  if (!rect || (rect.width === 0 && rect.height === 0)) {
    selectionTrigger.value = null
    return
  }
  selectionTrigger.value = { text, x: rect.left, y: rect.bottom + 6 }
}
function captureSelectionAsTodo(): void {
  const trigger = selectionTrigger.value
  if (!trigger) return
  openTodo({ text: trigger.text, projectId: projectId.value, runId: runId.value })
  selectionTrigger.value = null
}
onMounted(() => window.addEventListener('mouseup', onSelectionMouseUp))
onBeforeUnmount(() => window.removeEventListener('mouseup', onSelectionMouseUp))
watch(runId, () => (selectionTrigger.value = null))

// ── prompts: docked here while split, else in the corner stack ───────────────
const pending = computed<PermissionRequest | null>(() => source.permissionQueue.value[0] ?? null)
const docked = computed(() => (router.isSplit.value ? pending.value : null))
const dockRef = ref<InstanceType<typeof RunDock> | null>(null)
watch(
  () => docked.value?.request_id ?? null,
  (id, prev) => {
    if (!id || id === prev) return
    const el = document.activeElement as HTMLElement | null
    const typing = !!el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable)
    if (!typing) void nextTick(() => dockRef.value?.focus())
  },
)
function onDockDecide(decision: 'allow' | 'deny', remember: boolean): void {
  const req = docked.value
  if (req) source.respond(req, wireDecision(decision, remember))
}
function onDockAnswer(answers: Record<string, string>): void {
  const req = docked.value
  if (req) source.respond(req, 'allow_once', answers)
}

// ── composer ─────────────────────────────────────────────────────────────────
const composerRef = ref<InstanceType<typeof RunComposer> | null>(null)
const fileInput = ref<HTMLInputElement | null>(null)
const draftKey = computed(() => `remote:${runId.value ?? `new:${projectId.value ?? ''}`}`)
const composer = useWebComposer({
  source,
  draftKey,
  textarea: () => composerRef.value?.textareaEl ?? null,
  notice: (msg) => (st.notice = msg),
  upload: (name, data) => (has('file_upload') ? uploadFile(name, data) : undefined),
})
/** A non-image file goes to the Host first (host feature `file_upload`): its
 * path there is attached as the desktop attaches a file. */
function uploadFile(name: string, data: string): Promise<string | null> {
  const target = runId.value ? { runId: runId.value } : projectId.value ? { projectId: projectId.value } : null
  if (!target) return Promise.resolve(null)
  const msgId =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID()
      : `${Date.now()}-${Math.random().toString(36).slice(2)}`
  return new Promise((resolve) => {
    const sent = session.send(runUploadFileCmd(target, name, data, msgId), (ok, reason, _run, path) => {
      if (ok && path) return resolve(path)
      st.notice = t('remoteRun.attach.uploadFailed', { name, error: session.friendlyNotice(reason ?? 'rejected') })
      resolve(null)
    })
    if (!sent) {
      st.notice = t('controller.app.notConnected')
      resolve(null)
    }
  })
}
/** The attach button names the limits (images go with the turn, other files
 * are uploaded to the Host first). */
const attachTitle = computed(() =>
  has('file_upload')
    ? t('remoteRun.attach.limits', { image: MAX_ATTACHMENT_BYTES / 1024 / 1024, file: MAX_UPLOAD_BYTES / 1024 / 1024 })
    : undefined,
)
composer.bindSettingsRoot(() => composerRef.value?.settingsRoot ?? null)

const status = computed(() => source.status.value ?? (runId.value ? '' : 'fetched'))
const running = computed(() => source.running.value)
const placeholder = computed(() =>
  !runId.value
    ? t('remoteRun.placeholder.new')
    : running.value
      ? t('remoteRun.placeholder.running')
      : t('remoteRun.placeholder.idle'),
)
const sendLabel = computed(() => {
  if (source.sending.value) return t('run.sendLabelSending')
  if (running.value) return t('run.sendLabelSend')
  if (!runId.value || status.value === 'fetched') return t('run.sendLabelRun')
  return t('run.sendLabelResume')
})
const primaryDisabled = computed(() => {
  if (source.sending.value || composer.uploading.value > 0) return true
  // An issue / PR run not started yet runs on its default prompt.
  if (runId.value && status.value === 'fetched') return false
  return !composer.hasContent.value
})
const { confirm } = useConfirm()
/** The desktop's `preflightBudget`, from the quota the Host pushed: the
 * override flag to send (false = under budget), or null when the user declined.
 * An older Host can't take an override: it refuses on its own. */
async function preflightBudget(runEngine = engine.value): Promise<boolean | null> {
  if (!has('budget_override')) return false
  const over = runOverBudget(session.quotaCtx.accounts.value, runEngine, source.selection.value.claudeAccountId)
  if (!over) return false
  const proceed = await confirm({
    title: t('run.budgetExceededTitle'),
    message: t('run.budgetConfirmMessage'),
    confirmLabel: t('run.continue'),
    variant: 'primary',
  })
  return proceed ? true : null
}
let submitting = false
async function send(): Promise<void> {
  if (primaryDisabled.value || submitting) return
  submitting = true
  try {
    const override = await preflightBudget()
    if (override === null) return
    const sent = await composer.submit({ overrideBudget: override })
    if (sent) follow.onSend()
  } finally {
    submitting = false
  }
}

// Engine comes from the host's run_meta (via source.selection), falling back to
// the run list entry. Model options are filtered to the current engine so the
// pin picker only shows models that are valid for this run.
const engine = computed(() => source.selection.value.engine || 'claude')
const engineLabel = computed(() => (engine.value === 'codex' ? 'Codex' : 'Claude'))
// source.modelPin is optional in the port but always present on the web source.
const runModelPin = computed(() => source.modelPin?.value ?? null)
const permissionMode = computed({
  get: () => source.selection.value.permissionMode,
  set: (v: string) => source.select({ permissionMode: v }),
})
// The pane the user works in drives the quota: its engine marks the account in
// use, and the quota sheet shows its context window on top (as the phone's
// status line does).
let offQuotaEngine: (() => void) | null = null
watch(
  active,
  (on) => {
    offQuotaEngine?.()
    offQuotaEngine = on ? session.setQuotaEngine(() => (runId.value ? engine.value : null)) : null
  },
  { immediate: true },
)
const contextInfo = computed(() => {
  const tokens = source.contextTokens.value
  if (!runId.value || tokens <= 0) return null
  const limit = resolveContextLimit(source.contextModel.value, null)
  const pct = contextPercent(tokens, limit)
  return { used: formatTokensShort(tokens), limit: formatTokensShort(limit), pct, tone: contextTone(pct) }
})
watch(
  [active, contextInfo] as const,
  ([on, info]) => {
    if (on) session.quotaCtx.sessionContext.value = info
  },
  { immediate: true },
)
onBeforeUnmount(() => {
  offQuotaEngine?.()
  if (active.value) session.quotaCtx.sessionContext.value = null
})

// Cross-engine handoff: triggered by the composer's @handoff event (a dedicated
// switch-engine button). Model selection now pins the model for this run rather
// than switching engine.
const runEngine = computed(() => st.runList.find((r) => r.id === runId.value)?.engine || source.selection.value.engine || '')
const handoffTarget = ref<string | null>(null)
const handingOff = ref(false)
function onModelSelect(value: string): void {
  source.selectModelPin?.(value === '' ? null : value)
}
// Short label shown in the trigger button: live model when no pin, else pin's
// short label. Use selectContextModel (like RunView) so a running session shows
// its live model, not the Settings default; apply mergeContextModel so 1M-context
// models show "… 1M" even when the transcript hasn't dropped the [1m] suffix.
const composerModelShortLabel = computed(() => {
  const pin = runModelPin.value
  const reported = source.selection.value.model
  const dm = source.defaultModel?.value ?? null
  const sel = selectContextModel(status.value, reported, pin, dm)
  const merged = mergeContextModel(reported, sel)
  return shortModelLabel(merged ?? '') || merged || ''
})
// Short label of the Settings default for this engine (shown inside the Default chip).
// Use the Host-supplied default_model when available; otherwise approximate with
// the last-known model (only when there is no pin active).
const defaultModelShortLabel = computed(() => {
  const dm = source.defaultModel?.value
  if (dm) return shortModelLabel(dm) || dm
  return runModelPin.value ? '' : shortModelLabel(source.selection.value.model)
})
// Per-engine chips without the Default entry.
const modelOptionsForChips = computed<RunSelectOption[]>(() =>
  effectiveModelOptions(engine.value, st.discoveredModels)
    .filter((o) => o.value !== '')
    .map((o) => ({ value: o.value, label: shortModelLabel(o.value) || o.label })),
)
// Engine is locked when the Host doesn't support pre_start_engine, or once the
// run has started (fetched = ready to send first message).
const engineLocked = computed(() => !has(FEATURE_PRE_START_ENGINE) || status.value !== 'fetched')
const isCustom = computed(() => {
  if (runModelPin.value) return true
  if (source.selection.value.permissionMode) return true
  if (engineLocked.value) return false // engine can't change once locked
  if (!source.hasSettingsDriven.value) return false
  const selEngine = source.selection.value.engine
  if (!selEngine) return false
  // Use the Host-supplied default_engine as the baseline when available,
  // otherwise fall back to 'claude' (the common default).
  const baseline = source.defaultEngine?.value ?? 'claude'
  return selEngine !== baseline
})
// Offer a handoff to the other engine once the run is locked (and Host supports it).
const handoffEngineLabel = computed(() =>
  engineLocked.value && has('handoff')
    ? (engine.value === 'codex' ? 'Claude' : 'Codex')
    : null,
)
function onSelectEngine(eng: string): void {
  if (!has(FEATURE_PRE_START_ENGINE)) return
  if (eng === engine.value) return // no-op when already selected
  source.selectEngine?.(eng || null)
}
function onResetSettings(): void {
  if (runModelPin.value) source.selectModelPin?.(null)
  if (source.selection.value.permissionMode) source.select({ permissionMode: '' })
  if (!engineLocked.value) {
    const baseline = source.defaultEngine?.value ?? 'claude'
    if (source.selection.value.engine !== baseline) source.selectEngine?.(null)
  }
}
function closeHandoffDialog(): void {
  if (handingOff.value) return
  handoffTarget.value = null
}
/** Resolves once the run is no longer running (false after `ms`). */
function stopped(ms: number): Promise<boolean> {
  if (!running.value) return Promise.resolve(true)
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      off()
      resolve(false)
    }, ms)
    const off = watch(running, (r) => {
      if (r) return
      clearTimeout(timer)
      off()
      resolve(true)
    })
  })
}
async function doHandoff(target: string): Promise<void> {
  const id = runId.value
  if (!id || handingOff.value) return
  handingOff.value = true
  try {
    // A live session can't be handed over: stop it first, as the desktop does.
    if (running.value) {
      source.cancel()
      if (!(await stopped(15_000))) {
        st.notice = t('run.handoffFailed', { error: session.friendlyNotice('run_active') })
        return
      }
    }
    const override = await preflightBudget(target)
    if (override === null) return
    // The Host builds the transcript from the whole run log, then starts the
    // new run with this seed ({engine} / {path} filled in there).
    const seed = t('run.handoffSeed', { engine: '{engine}', path: '{path}' })
    const cmd = handoffRunCmd(id, target, seed, {
      permissionMode: source.selection.value.permissionMode || undefined,
      overrideBudget: override,
    })
    const newRunId = await new Promise<string | null>((resolve) => {
      const sent = session.send(cmd, (ok, reason, newId) => {
        if (!ok || !newId) st.notice = t('run.handoffFailed', { error: session.friendlyNotice(reason ?? 'rejected') })
        resolve(ok ? (newId ?? null) : null)
      })
      if (!sent) {
        st.notice = t('controller.app.notConnected')
        resolve(null)
      }
    })
    if (!newRunId) return
    session.refreshRuns()
    show(newRunId)
  } finally {
    handingOff.value = false
    handoffTarget.value = null
  }
}

// The saved prompt library (Settings → Prompt Templates on the Host); asked
// for again on every show so an edit on the desktop is picked up.
onMounted(() => {
  if (session.conn.value?.isActive) session.send(listSavedPromptsCmd())
})

// Slack threads / notes / todos: the picker inserts a reference and links the
// item to this session (best effort: the reference is in already), as the
// desktop's CapturePicker + linkPicked.
const capture = createCaptureSource(session, { runId })
function onCaptureOpen(open: boolean): void {
  if (open) capture.refresh()
}
function linkPicked(target: { kind: 'slack' | 'note' | 'todo'; id: string }): void {
  void capture.link(target.kind, target.id).then((code) => {
    if (code) st.notice = t('sessionLink.pickerLinkFailed', { error: session.friendlyNotice(code) })
  })
}

// "Edit & resend" on a past message: its text and images go back in the
// composer to be sent as a new message. An unsent draft is only replaced after
// asking, as on the desktop.
async function editAndResend(text: string, images: { media_type: string; data: string }[]): Promise<void> {
  if (
    composer.hasDraft.value &&
    !(await confirm({
      title: t('run.replaceDraftTitle'),
      message: t('run.replaceDraftMessage'),
      confirmLabel: t('run.replaceDraftConfirm'),
      variant: 'primary',
    }))
  ) {
    return
  }
  composer.replaceDraft(text, images)
}

function onComposerKeydown(e: KeyboardEvent): void {
  composer.onKeydown(e, send)
}
function onPickFiles(): void {
  fileInput.value?.click()
}
function onFileInput(e: Event): void {
  const input = e.target as HTMLInputElement
  composer.addFiles(input.files)
  input.value = ''
}
// Drag & drop of files onto the pane. dragenter / dragleave fire for every
// child crossed, so a depth counter (not `.self`) tells when the drag left.
// While a prompt is docked the composer is hidden: nothing to drop into.
const dragging = ref(false)
let dragDepth = 0
const canDrop = computed(() => !!projectId.value && !docked.value)
function isFileDrag(e: DragEvent): boolean {
  return !!e.dataTransfer && Array.from(e.dataTransfer.types).includes('Files')
}
function onDragEnter(e: DragEvent): void {
  if (!isFileDrag(e) || !canDrop.value) return
  dragDepth++
  dragging.value = true
}
function onDragLeave(e: DragEvent): void {
  if (!isFileDrag(e) || !dragDepth) return
  dragDepth--
  if (!dragDepth) dragging.value = false
}
function onDrop(e: DragEvent): void {
  dragDepth = 0
  dragging.value = false
  if (!canDrop.value) return
  if (e.dataTransfer?.files.length) composer.addFiles(e.dataTransfer.files)
}
watch(canDrop, (ok) => {
  if (!ok) {
    dragDepth = 0
    dragging.value = false
  }
})

// ── side panels: workers (the wire's conductor list), then messages, changed
// files and Bash commands from the transcript ────────────────────────────────
const workers = createWorkerSource(session, { runId })
/** Open a worker (or back to its conductor) in this pane: a worker of another
 * project opens under that project, as the desktop routes it. */
function openWorker(id: string): void {
  if (!id) return
  const own = session.conductorStore.worker(id)?.project_id ?? st.runList.find((r) => r.id === id)?.project_id
  show(id, own ?? null)
}
function stopWorker(id: string): void {
  const conductor = workers.anchorId.value
  if (!conductor) return
  void session.conductorStore.cancel(conductor, id).then((ok) => {
    if (!ok) st.notice = session.friendlyNotice(session.conductorStore.state.error ?? 'rejected')
  })
}

// Messages: the prompts of the loaded transcript, as landmarks to jump to.
const { turns: promptTurns, scrollToTurn, activeEntryIndex } = useTurnNavigator(scroller, logEntries)
const scrollMemory = useScrollMemory({
  runId: memRunId,
  projectId: computed(() => projectId.value ?? ''),
  scrollEl: scroller,
  turns: promptTurns,
  // The web loads the log's tail and pages older entries in above: prompts
  // are found again by label.
  loadedTurnOffset: ref(0),
  navTurns: computed(() => promptTurns.value.map((turn) => ({ label: turn.label }))),
  activeEntryIndex,
  turnTs: (entryIndex) => {
    const e = logEntries.value[entryIndex]
    return e?.kind === 'user' ? e.ts : undefined
  },
  reachesEnd: () => !source.hasNewer.value,
  isNearBottom: (el) => el.scrollHeight - el.scrollTop - el.clientHeight < 80,
  isReady: () => logEntries.value.length > 0,
  tail: () => tailMark(tailEntries.value),
  isWaiting: () => !!pending.value,
  jumpTo: async () => {},
})
onBeforeUnmount(() => {
  scrollMemory.leave()
  scrollMemory.dispose()
})
// The whole session's prompts (the Host's index), else the loaded ones; the
// loaded window's prompts sit at `shownRange` in that list. While a window
// opened mid-log is shown, the latest one's prompts are at `latestRange`.
const loadedNav = computed(() =>
  promptTurns.value.map((turn) => {
    const e = logEntries.value[turn.entryIndex]
    return { label: turn.label, ts: e?.kind === 'user' ? e.ts : undefined }
  }),
)
const indexPrompts = computed(() => source.promptIndex.value?.prompts ?? null)
const shownRange = computed<LoadedRange>(() => ({
  offset: loadedOffset(indexPrompts.value, source.shownStart.value, promptTurns.value.length),
  count: promptTurns.value.length,
}))
// Kept by identity while the prompts are the same: the latest window streams
// on while a mid-log one is shown.
const latestNav = computed<{ label: string; ts?: number }[]>((prev) =>
  source.jumped.value
    ? stableList(
        prev,
        source.latestEntries.value.flatMap((e) => (e.kind === 'user' ? [{ label: turnLabel(e.text), ts: e.ts }] : [])),
        (a, b) => a.label === b.label && a.ts === b.ts,
      )
    : loadedNav.value,
)
const latestRange = computed<LoadedRange | null>(() => {
  if (!source.jumped.value) return null
  const count = latestNav.value.length
  return { offset: loadedOffset(indexPrompts.value, source.latestStart.value, count), count }
})
// Prompts sent since the index was read come from the latest window.
const navTurns = computed(() =>
  sessionNavTurns(indexPrompts.value, latestNav.value, (latestRange.value ?? shownRange.value).offset, turnLabel),
)
const activeTurnSeq = ref(-1)
/** Session index of the prompt at the top of the view (-1: above the first
 * loaded one). */
function activeSeq(): number {
  const at = activeEntryIndex()
  const local = promptTurns.value.findIndex((turn) => turn.entryIndex === at)
  return local < 0 ? -1 : shownRange.value.offset + local
}
function refreshActiveTurn(): void {
  activeTurnSeq.value = activeSeq()
}
function scrollToLoaded(local: number, smooth: boolean): boolean {
  const turn = promptTurns.value[local]
  if (!turn) return false
  scrollToTurn(turn.entryIndex, smooth)
  // Off the bottom now: the next streamed chunk must not pull the reader back.
  follow.onUserScrollUp()
  return true
}
async function settle(): Promise<void> {
  await nextTick()
  await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()))
}
/** Jump to a prompt by its place in the whole session (RunView's
 * `jumpToSessionTurn`): scroll when loaded, else open a window at its record. */
async function jumpToTurn(seq: number, smooth = false): Promise<void> {
  const target = locatePrompt(seq, navTurns.value, shownRange.value, latestRange.value)
  if (!target) return
  if (target.kind === 'shown') {
    if (scrollToLoaded(target.local, smooth)) activeTurnSeq.value = seq
    return
  }
  follow.onUserScrollUp()
  if (target.kind === 'latest') source.leaveJump()
  else if (!(await source.jumpTo(target.offset))) return
  autoLoadBlockedUntil = performance.now() + JUMP_SETTLE_MS
  await settle()
  // Landed: in the opened window, or (joined) back in the latest one.
  const again = locatePrompt(seq, navTurns.value, shownRange.value, latestRange.value)
  if (again?.kind === 'shown' && scrollToLoaded(again.local, smooth)) activeTurnSeq.value = seq
}
const showTurnNav = computed(() => navTurns.value.length > 1 && !!scroller.value)
function prevTurn(): void {
  const target = prevPromptTarget(activeSeq(), shownRange.value.offset)
  if (target >= 0) void jumpToTurn(target)
}
function nextTurn(): void {
  const target = nextPromptTarget(activeSeq(), shownRange.value.offset)
  if (target < navTurns.value.length) void jumpToTurn(target)
}
/** Latest: back to the live tail (leaving a window opened mid-log). */
function toLatest(): void {
  if (source.jumped.value) source.leaveJump()
  follow.onLatestClick()
}
// ⌘/Ctrl+⌥+↑/↓ steps between prompts, as on the desktop.
function onTurnNavKey(e: KeyboardEvent): void {
  if (!(e.metaKey || e.ctrlKey) || !e.altKey) return
  if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return
  if (!showTurnNav.value) return
  e.preventDefault()
  if (e.key === 'ArrowUp') prevTurn()
  else nextTurn()
}

// ⌘⇧. stops the running turn of the session in view (the desktop's
// Session → Stop; ⌘. alone is Focus mode).
const mac = isMacPlatform()
function onStopKey(e: KeyboardEvent): void {
  if (e.defaultPrevented || !active.value || !running.value) return
  if (!(mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey) || !e.shiftKey || e.altKey) return
  if (e.code !== 'Period' && e.key !== '.' && e.key !== '>') return
  e.preventDefault()
  source.cancel()
}
onMounted(() => window.addEventListener('keydown', onStopKey))
onBeforeUnmount(() => window.removeEventListener('keydown', onStopKey))

// Bash panel: "Show in chat" scrolls the transcript to the call; "full output"
// of a result cut short reads it back from the run log on the Host
// (`run_tool_result`, host feature `tool_result`).
const TOOL_FLASH = ['ring-2', 'ring-primary/40', 'rounded-md']
function showToolInChat(toolId: string): void {
  const el = scroller.value?.querySelector<HTMLElement>(`[data-tool-id="${CSS.escape(toolId)}"]`) ?? null
  if (!el) {
    st.notice = t('sidePanels.bash.notInChat')
    return
  }
  const reduce = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
  el.scrollIntoView({ block: 'center', behavior: reduce ? 'auto' : 'smooth' })
  follow.onUserScrollUp()
  el.classList.add(...TOOL_FLASH)
  setTimeout(() => el.classList.remove(...TOOL_FLASH), 1200)
}
function fetchToolResult(run: string, toolId: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const off = session.onFrame('tool_result', (p) => {
      if (p.run_id !== run || p.tool_use_id !== toolId) return
      done()
      if (p.text !== null) resolve(p.text)
      else reject(new Error(p.error ?? 'failed'))
    })
    const timer = setTimeout(() => {
      done()
      reject(new Error('host_ack_timeout'))
    }, 20_000)
    function done(): void {
      off()
      clearTimeout(timer)
    }
    const sent = session.send(runToolResultCmd(run, toolId), (ok, reason) => {
      if (ok) return
      done()
      reject(new Error(reason ?? 'rejected'))
    })
    if (!sent) {
      done()
      reject(new Error('not_connected'))
    }
  })
}

const WORKER_PANEL = markRaw(WebWorkerSidePanel)
const MESSAGES_PANEL = markRaw(MessagesSidePanel)
const FILES_PANEL = markRaw(FilesSidePanel)
const BASH_PANEL = markRaw(BashSidePanel)
const sideOverlay = ref<string | null>(null)
watch(bodyNarrow, () => (sideOverlay.value = null))
// Tool-only derivations: re-run when a tool entry changed, not per streamed
// text delta, so the panel props keep their identity in between.
const changedFilesOf = memoOnTools(changedFiles)
const bashHistoryOf = memoOnTools((entries: readonly StreamEntry[]) => bashHistory(entries))
const sidePanels = computed<SidePanelDef[]>(() => {
  // The latest window's, also while one opened mid-log is shown.
  const entries = source.latestEntries.value
  const files = changedFilesOf(entries)
  const bash = bashHistoryOf(entries)
  const panels: SidePanelDef[] = []
  if (workers.show.value) {
    const items = workers.items.value
    panels.push({
      id: 'workers',
      labelKey: 'sidePanels.workers.name',
      icon: Network,
      count: items.length,
      alert: workers.failed.value,
      component: WORKER_PANEL,
      props: {
        items,
        activeWorkerId: runId.value,
        conductorRunId: workers.anchorId.value,
        density: uiLayout.listDensity,
        cap: workers.cap.value,
        savingCap: workers.savingCap.value,
        stopping: session.conductorStore.state.busy,
        sharedMenu: rail.api.hasMenu.value,
      },
      on: {
        openSession: openWorker,
        backToConductor: () => openWorker(workers.anchorId.value ?? ''),
        stepCap: workers.stepCap,
        stop: stopWorker,
        menu: (id: string, e: MouseEvent) => {
          const w = items.find((x) => x.id === id)
          if (w) rail.onWorkerMenu(w, e)
        },
      },
    })
  }
  const turns = navTurns.value
  panels.push({
    id: 'messages',
    labelKey: 'sidePanels.messages.name',
    icon: MessageSquare,
    count: turns.length,
    component: MESSAGES_PANEL,
    props: {
      turns,
      activeSeq: activeTurnSeq.value,
      canPrev: showTurnNav.value && prevPromptTarget(activeTurnSeq.value, shownRange.value.offset) >= 0,
      canNext: showTurnNav.value && nextPromptTarget(activeTurnSeq.value, shownRange.value.offset) < turns.length,
      session: title.value,
    },
    on: {
      jump: (seq: number) => void jumpToTurn(seq, true),
      prev: prevTurn,
      next: nextTurn,
    },
  })
  panels.push(
    {
      id: 'files',
      labelKey: 'sidePanels.files.name',
      icon: FilePen,
      count: files.length,
      component: FILES_PANEL,
      props: { files, session: title.value },
      on: { openFile: (path: string) => openFile(path) },
    },
    {
      id: 'bash',
      labelKey: 'sidePanels.bash.name',
      icon: SquareTerminal,
      count: bash.length,
      alert: bash.some((c) => c.status === 'failed'),
      component: BASH_PANEL,
      props: { commands: bash, runId: runId.value, persisted: has('tool_result'), fetchToolResult },
      on: { openFile: (path: string, line: number) => openFile(path, line), showInChat: showToolInChat },
    },
  )
  return panels
})
// Before the user ever picks a panel, Worker opens for a session with workers.
const sidePanelOpenId = computed<string | null>(() => {
  let id: string | null
  if (bodyNarrow.value) id = sideOverlay.value
  else {
    const chosen = uiLayout.sidePanel
    if (chosen === undefined) id = workers.show.value && workers.items.value.length > 0 ? 'workers' : null
    else id = chosen === 'none' ? null : chosen
  }
  return id && sidePanels.value.some((p) => p.id === id) ? id : null
})

// Keep the Messages highlight on the prompt in view: on open, when the prompt
// list changes, and once scrolling settles.
watch(
  () => [sidePanelOpenId.value === 'messages', navTurns.value.length, scroller.value] as const,
  async ([open]) => {
    if (!open) return
    await nextTick()
    refreshActiveTurn()
  },
)
let turnScrollTimer: ReturnType<typeof setTimeout> | null = null
function onTurnScrollSettle(): void {
  if (sidePanelOpenId.value !== 'messages') return
  if (turnScrollTimer) clearTimeout(turnScrollTimer)
  turnScrollTimer = setTimeout(() => {
    turnScrollTimer = null
    refreshActiveTurn()
  }, 150)
}
watch(
  scroller,
  (el, prev) => {
    prev?.removeEventListener('scroll', onTurnScrollSettle)
    el?.addEventListener('scroll', onTurnScrollSettle, { passive: true })
  },
  { immediate: true },
)
onBeforeUnmount(() => {
  scroller.value?.removeEventListener('scroll', onTurnScrollSettle)
  if (turnScrollTimer) clearTimeout(turnScrollTimer)
})
function setSidePanel(id: string | null): void {
  if (bodyNarrow.value) sideOverlay.value = id
  else uiLayout.setSidePanel(id)
}

function newSession(): void {
  show(null)
  void nextTick(() => composerRef.value?.textareaEl?.focus())
}
</script>

<template>
  <div
    ref="rootEl"
    class="run-pane @container/run flex h-full min-w-0 flex-col overflow-hidden"
    data-pane-key="run"
    @dragenter="onDragEnter"
    @dragover.prevent
    @dragleave="onDragLeave"
    @drop.prevent="onDrop"
    @keydown="onTurnNavKey"
  >
    <RunHeader
      :project-name="projectName"
      :can-open-in="false"
      :show-settings="!!projectId"
      :has-accounts="webHasAccounts"
      :focus-mode="uiLayout.focusMode"
      @toggle-focus="uiLayout.toggleFocus()"
      @settings="openProjectSettings"
    >
      <template #leading>
        <ListPaneButtons v-if="!bodyNarrow && projectId" mode="show" />
      </template>
      <template v-if="webHasAccounts" #accounts>
        <RunAccountsMenu
          :accounts="webAccounts"
          :servers="webServers"
          :servers-tone="webServersTone"
          :servers-title="webServersTitle"
          :aws="webAws"
          :azure="webAzure"
          :cloudflare="webCloudflare"
        />
      </template>
      <template v-if="runId && (capture.canLink.value || issueTodo)" #linked>
        <!-- What this session is linked to (Slack threads only when there are
             some); the todo menu ends with "+ New todo", filed under this run. -->
        <template v-if="capture.canLink.value">
          <RunLinkedKindMenu kind="slack" :threads="capture.linkedThreads.value" @open="(id) => openLinked('slack', id)" />
          <RunLinkedKindMenu
            kind="todo"
            :items="capture.linkedTodos.value"
            @create="newLinkedTodo"
            @open="(id) => openLinked('todos', id)"
          />
          <RunLinkedKindMenu
            kind="note"
            :items="capture.linkedNotes.value"
            @create="newLinkedNote"
            @open="(id) => openLinked('notes', id)"
          />
        </template>
        <!-- A run made from an issue: "+ Todo" for that issue, linked to this run. -->
        <Button
          v-if="issueTodo"
          variant="outline"
          size="icon"
          class="shrink-0"
          :title="t('focus.addTodoHint')"
          :aria-label="t('focus.addTodoHint')"
          @click.stop="openTodo(issueTodo)"
        >
          <ListPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
        </Button>
      </template>
    </RunHeader>

    <div class="run-body relative flex flex-1 overflow-hidden">
      <div
        v-if="historyVisible && projectId"
        ref="historyEl"
        class="run-history w-72 max-w-[85%] shrink-0 border-r border-border/60 flex flex-col overflow-hidden"
        :class="historyFloating ? 'is-floating absolute inset-y-0 left-0 z-30 bg-card shadow-2xl shadow-black/20' : 'bg-card/20'"
        @keydown.esc="historyOverlay = false; runListPane.closePeek()"
      >
        <RunHistoryRail
          v-model:tab="leftTab"
          :rows="rows"
          :density="density"
          v-model:rename-draft="rail.renameDraft.value"
          :total="projectRuns.length"
          :selected-id="runId"
          :menu-run-id="rail.menuRunId.value"
          :renaming-id="rail.renamingId.value"
          :rename-input-ref="rail.renameInputRef"
          @select="show"
          @menu="rail.onRowMenu"
          @rename-commit="rail.commitRename"
          @rename-cancel="rail.cancelRename"
        >
          <template #head>
            <!-- The desktop's head: "+ New session" split button whose ▾ holds
                 Create (New session, Fetch Issue / PR) and List (Re-sort, Hide
                 the list), then Clear all. The web list always sorts live, so
                 Re-sort stays disabled (the desktop's "nothing to re-sort"). -->
            <ListSidebarHeader
              :title="t('run.history')"
              :count="rows.length"
              :new-label="t('run.newSession')"
              :new-title="t('remoteRun.newSessionTitle')"
              :new-item-label="t('run.newSession')"
              :new-kbd="isMacPlatform() ? '⌥N' : 'Alt+N'"
              :closable="bodyNarrow"
              @new="newSession"
              @close="historyOverlay = false"
            >
              <template v-if="waitingCount || historyStatus === 'waiting'" #badge>
                <button
                  type="button"
                  class="h-5 shrink-0 cursor-pointer rounded-full px-2 text-meta font-semibold tabular-nums transition-colors"
                  :class="historyStatus === 'waiting' ? 'bg-warning text-warning-foreground' : 'bg-warning/15 text-warning hover:bg-warning/25'"
                  :aria-pressed="historyStatus === 'waiting'"
                  :title="t('run.waitingBadgeTitle')"
                  @click="historyStatus = historyStatus === 'waiting' ? '' : 'waiting'"
                >{{ t('run.waitingCount', { n: waitingCount }) }}</button>
              </template>
              <template v-if="rail.api.canFetch.value" #create>
                <DropdownItem @click="runFetch.open()">
                  <GitPullRequest class="h-3.5 w-3.5" :stroke-width="1.75" />
                  {{ t('run.fetchIssuePr') }}
                </DropdownItem>
              </template>
              <template #menu>
                <DropdownItem disabled :title="t('run.resortSessionsTitle')">
                  <ArrowUpDown class="h-3.5 w-3.5" :stroke-width="1.75" />
                  {{ t('run.resortSessions') }}
                </DropdownItem>
              </template>
              <template v-if="rail.api.hasMenu.value" #danger>
                <DropdownItem
                  variant="destructive"
                  :disabled="rail.clearingAll.value || projectRuns.length === 0"
                  :title="t('run.clearAllRunsTitle')"
                  @click="rail.clearAll"
                >
                  <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                  {{ rail.clearingAll.value ? t('run.clearing') : t('run.clearAll') }}
                </DropdownItem>
              </template>
            </ListSidebarHeader>
            <div class="px-2.5 pb-1.5 pt-0.5">
              <!-- ⌘F focuses it while History is on screen (in the focused half). -->
              <ListSearchBox
                v-model="search"
                :autofocus="false"
                :placeholder="t('run.searchSessionsPlaceholder')"
                :filter-active="historyViewChanged"
              >
                <template #filters>
                  <ListMenuLabel>{{ t('run.historyStatusTitle') }}</ListMenuLabel>
                  <ListMenuCheck
                    v-for="hs in historyStatuses"
                    :key="hs || 'all'"
                    radio
                    :checked="historyStatus === hs"
                    :dot="HISTORY_STATUS_DOT[hs]"
                    :count="historyCounts[hs]"
                    @click="historyStatus = hs"
                  >
                    {{ historyStatusLabel(hs) }}
                  </ListMenuCheck>
                  <DropdownSeparator />
                  <ListMenuLabel>{{ t('run.density.title') }}</ListMenuLabel>
                  <ListMenuCheck
                    v-for="d in RUN_HISTORY_DENSITIES"
                    :key="d"
                    radio
                    :checked="density === d"
                    @click="uiLayout.setListDensity(d)"
                  >
                    {{ t(`run.density.${d}`) }}
                  </ListMenuCheck>
                  <DropdownSeparator />
                  <DropdownItem :disabled="!historyViewChanged" @click="resetHistoryView">
                    <span class="w-3.5 shrink-0" aria-hidden="true" />
                    {{ t('listPane.resetView') }}
                  </DropdownItem>
                </template>
              </ListSearchBox>
            </div>
            <ListFilterSummary :parts="historyFilterParts" @clear="historyStatus = ''" />

            <RunFetchPanel
              v-if="runFetch.fetchOpen.value"
              :ref-input="runFetch.refInput.value"
              v-model:linked-issue="runFetch.linkedIssueInput.value"
              :no-repos="runFetch.reposLoaded.value && runFetch.repos.value.length === 0"
              :error="runFetch.fetchError.value"
              :detected="runFetch.detectedRef.value"
              :needs-linked-issue="runFetch.needsLinkedIssue.value"
              :fetching="runFetch.fetching.value"
              @update:ref-input="runFetch.handleRefInput"
              @fetch="runFetch.handleFetch()"
              @submit-linked="runFetch.handleSubmitLinkedIssue"
              @close="runFetch.fetchOpen.value = false"
            />
          </template>
          <template #files>
            <div v-show="leftTab === 'files'" class="flex min-h-0 flex-1 flex-col">
              <p v-if="!runId" class="px-4 py-6 text-center text-xs text-muted-foreground">{{ t('remoteRun.files.noRun') }}</p>
              <WebFileTree
                v-else
                :paths="source.projectFiles.value as string[]"
                :dirs="source.projectDirs.value"
                :statuses="has(FEATURE_FILE_GIT_STATUS) ? source.fileStatuses.value : undefined"
                :active-path="viewer?.path ?? null"
                :title="t('run.files')"
                :can-open-file="has('file_read')"
                :can-file-ops="has(FEATURE_FILE_OPS)"
                :reloading="filesReloading"
                @open-file="openFile"
                @reload="reloadFiles"
                @create-file="onFileCreate"
                @create-dir="onDirCreate"
                @rename="onFileRename"
                @delete="onFileDelete"
              />
            </div>
          </template>
        </RunHistoryRail>
      </div>

      <div class="run-main flex-1 min-w-0 flex flex-col overflow-hidden bg-background">
        <div class="run-column relative flex flex-1 min-h-0 min-w-0 flex-col overflow-hidden bg-background">
          <RunTitlebar
            :title="title"
            :ref-text="refText"
            :history-toggle="historyUndocked && !!projectId"
            :history-open="historyToggleOpen"
            :any-waiting="anyWaiting"
            @toggle-history="toggleHistory"
          />
          <RunConversation
            v-if="runId"
            ref="convRef"
            :entries="logEntries"
            :reset-key="runId"
            :running="running"
            :awaiting-input="!!pending"
            :render-text="renderText"
            :file-matcher="fileMatcher"
            :can-edit-messages="!docked"
            :loading="source.historyLoading.value"
            :loading-text="t('controller.session.loadingHistory')"
            has-stream
            :has-older="source.hasOlder.value"
            :has-newer="source.hasNewer.value"
            :loading-more="source.loadingOlder.value || source.loadingNewer.value || source.jumping.value"
            :older-label="t('controller.session.loadOlder')"
            :newer-label="t('controller.session.loadNewer')"
            @scroll="onScroll"
            @older="loadOlder"
            @newer="loadNewer"
            @open-file="openFile"
            @open-url="platform.openExternal"
            @edit-message="editAndResend"
          />
          <div v-else class="flex flex-1 items-center justify-center p-6">
            <div class="max-w-xs text-center">
              <MessageSquare class="mx-auto mb-4 h-10 w-10 text-foreground/20" :stroke-width="1" />
              <p class="mb-1.5 text-sm font-medium text-foreground/70">
                {{ projectId ? t('remoteRun.noSession.title') : t('remoteRun.noProject.title') }}
              </p>
              <p class="text-xs leading-relaxed text-subtle-foreground">
                {{ projectId ? t('remoteRun.noSession.body') : t('remoteRun.noProject.body') }}
              </p>
            </div>
          </div>
          <RunLatestButton
            v-if="runId && (source.jumped.value || follow.awayFromBottom.value || source.hasNewer.value) && source.entries.value.length"
            @click="toLatest"
          />
        </div>

        <RunDock
          v-if="docked"
          ref="dockRef"
          :request="docked"
          :allowed-tools="source.allowedTools?.value ?? []"
          :render-text="renderText"
          :allow-always="source.allowAlways(docked)"
          @decide="onDockDecide"
          @answer="onDockAnswer"
        />
        <RunComposer
          v-else-if="projectId"
          ref="composerRef"
          v-model="composer.text.value"
          v-model:slash-index="composer.slashIndex.value"
          v-model:mention-index="composer.mentionIndex.value"
          v-model:permission-mode="permissionMode"
          :attach-title="attachTitle"
          :placeholder="placeholder"
          :sending="source.sending.value"
          :status="status"
          :chat-eligible="true"
          :send-label="sendLabel"
          :send-is-run="sendLabel === t('run.sendLabelRun')"
          :primary-disabled="primaryDisabled"
          can-attach
          :dragging="dragging"
          :expanded="composer.expanded.value"
          :slash-open="composer.slashOpen.value"
          :slash-items="composer.slashItems.value"
          :mention-open="composer.mentionOpen.value"
          :mention-items="composer.mentionItems.value"
          :images="composer.images.value"
          :files="composer.files.value"
          :engine="engine"
          :engine-label="engineLabel"
          :model-label="composerModelShortLabel"
          :model-pin="runModelPin"
          :model-options="modelOptionsForChips"
          :default-model-label="defaultModelShortLabel"
          :is-custom="isCustom"
          :engine-locked="engineLocked"
          :other-engine="handoffEngineLabel"
          :settings-title="t('run.runSettingsTitle', { engine: engineLabel })"
          :settings-open="composer.settingsOpen.value"
          :permission-options="PERMISSION_MODE_OPTIONS"
          @keydown="onComposerKeydown"
          @input="composer.detect"
          @paste="composer.onPaste"
          @blur="composer.closePalettes"
          @select-slash="composer.selectSlash"
          @select-mention="composer.selectMention"
          @remove-image="composer.removeImage"
          @remove-file="composer.removeFile"
          @attach="onPickFiles"
          @toggle-expand="composer.toggleExpand"
          @toggle-settings="composer.settingsOpen.value = !composer.settingsOpen.value"
          @close-settings="composer.settingsOpen.value = false"
          @select-model="onModelSelect"
          @select-engine="onSelectEngine"
          @reset-settings="onResetSettings"
          @open-settings="() => router.openSurface('settings')"
          @switch-engine="handoffTarget = engine === 'codex' ? 'claude' : 'codex'; composer.settingsOpen.value = false"
          @cancel="source.cancel"
          @primary="send"
        >
          <template #banner>
            <RunAttentionBanner
              v-if="running && source.attention.value.length"
              :notices="[...source.attention.value]"
              @stop="source.cancel"
            />
          </template>
          <template #tools>
            <SavedPromptPicker
              v-if="st.savedPrompts.length"
              :prompts="st.savedPrompts"
              :disabled="source.sending.value || composer.uploading.value > 0"
              @insert="(p) => composer.insertBlock(p.body)"
            />
            <CapturePickerMenu
              v-if="capture.available.value"
              :threads="capture.threads.value"
              :notes="capture.notes.value"
              :todos="capture.todos.value"
              :project-id="projectId"
              :disabled="source.sending.value"
              @update:open="onCaptureOpen"
              @insert="composer.insertBlock"
              @picked="linkPicked"
            />
          </template>
          <template #usage>
            <RunContextMeter
              :tokens="source.contextTokens.value"
              :model="source.contextModel.value"
              :rate-limit="source.rateLimit.value"
              @compact="composer.setText('/compact')"
            />
            <span v-if="source.contextTokens.value > 0 && session.quotaCtx.hasData.value" class="shrink-0 text-2xs text-subtle-foreground">·</span>
            <WebBudgetChip />
          </template>
        </RunComposer>
        <input
          ref="fileInput"
          type="file"
          multiple
          :accept="has('file_upload') ? undefined : SENDABLE_IMAGE_TYPES.join(',')"
          class="hidden"
          :aria-label="t('remoteRun.attach.label')"
          @change="onFileInput"
        />
      </div>

      <SidePanelStrip
        v-if="runId"
        :panels="sidePanels"
        :open-id="sidePanelOpenId"
        :floating="bodyNarrow"
        @update:open-id="setSidePanel"
      />
    </div>

    <WebFileViewer :target="viewer" :read="session.fileStore.read" @close="viewer = null" />
    <WebSessionMenu
      :open="rail.menu.value.open"
      :x="rail.menu.value.x"
      :y="rail.menu.value.y"
      :target="rail.menu.value.target"
      :api="rail.api"
      :rename-inline="!rail.menu.value.worker"
      @close="rail.close"
      @open="rail.onOpen"
      @rename="rail.startRename"
      @changed="workers.show.value && workers.anchorId.value && session.conductorStore.list(workers.anchorId.value)"
      @deleted="rail.onDeleted"
    />
    <!-- Floating action for a text selection in the conversation.
         `mousedown.prevent` keeps the selection alive through the click. -->
    <Teleport to="body">
      <div
        v-if="selectionTrigger"
        class="fixed z-[65] flex items-center gap-px overflow-hidden rounded-md border border-border bg-card shadow-lg shadow-black/30"
        :style="{ left: selectionTrigger.x + 'px', top: selectionTrigger.y + 'px' }"
      >
        <button
          type="button"
          class="inline-flex items-center gap-1 px-2 py-1 text-meta font-medium text-foreground/80 hover:bg-accent/60 transition-colors cursor-pointer"
          :title="t('run.saveSelectionAsTodoTitle')"
          @mousedown.prevent
          @click="captureSelectionAsTodo"
        >
          <ListTodo class="h-3 w-3" :stroke-width="1.75" />
          {{ t('run.saveSelectionAsTodo') }}
        </button>
      </div>
    </Teleport>
    <Teleport to="body">
      <WebTodoCaptureModal :open="todoOpen" :prefill="todoDraft" @added="onTodoAdded" @close="todoOpen = false" />
    </Teleport>

    <!-- Engine-switch dialog: new session vs. continue (carry context) -->
    <Modal :open="!!handoffTarget" size="sm" :closable="!handingOff" @close="closeHandoffDialog">
      <template #header>
        <Cpu class="h-4 w-4 text-primary shrink-0" :stroke-width="2" />
        <h3 class="text-sm font-semibold flex-1">
          {{ t('run.switchTo') }} <span class="font-mono">{{ handoffTarget }}</span>
        </h3>
      </template>
      <div class="px-4 py-3 text-xs text-foreground/80 space-y-1.5">
        <p>
          {{ t('run.handoffIntro') }}
          <span class="font-mono">{{ runEngine || t('run.currentEngine') }}</span>.
          {{ t('run.handoffQuestion') }}
        </p>
        <ul class="list-disc pl-4 text-subtle-foreground space-y-0.5">
          <li>{{ t('run.handoffContinueBullet', { engine: handoffTarget }) }}</li>
          <li>{{ t('run.handoffNewBullet') }}</li>
        </ul>
      </div>
      <template #footer>
        <Button variant="outline" :disabled="handingOff" @click="closeHandoffDialog">
          {{ t('run.cancel') }}
        </Button>
        <Button :disabled="handingOff" @click="doHandoff(handoffTarget!)">
          <RotateCcw v-if="handingOff" class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
          {{ handingOff ? t('run.loadingContext') : t('run.continueCurrentSession') }}
        </Button>
      </template>
    </Modal>
  </div>
</template>
