<script setup lang="ts">
import { ref, shallowRef, markRaw, computed, onMounted, onBeforeUnmount, onUnmounted, onActivated, onDeactivated, watch, nextTick, type ComponentPublicInstance } from 'vue'
import { useI18n } from 'vue-i18n'
import { useRoute, useRouter } from 'vue-router'
import { useProjectsStore, type Repo } from '@/stores/projects'
import {
  useRunsStore,
  runActivityAt,
  type RunRecord,
  type ProjectEntry,
} from '@/stores/runs'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import { useChatDraftsStore } from '@/stores/chatDrafts'
import { useGithubAccountsStore } from '@/stores/githubAccounts'
import { useGitlabAccountsStore } from '@/stores/gitlabAccounts'
import { useServersStore, type ProjectServer } from '@/stores/servers'
import { useAwsAccountsStore } from '@/stores/awsAccounts'
import { useAzureAccountsStore } from '@/stores/azureAccounts'
import { useCloudflareAccountsStore } from '@/stores/cloudflareAccounts'
import { useClaudeAccountsStore } from '@/stores/claudeAccounts'
import { useCodexAccountsStore } from '@/stores/codexAccounts'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useModelCatalogStore } from '@/stores/modelCatalog'
import { useUILayoutStore } from '@/stores/uiLayout'
import { IS_MAC, registerMenuAction } from '@/lib/appMenu'
import { invoke } from '@/lib/tauri'
import { useScrollJumpDiag } from '@/composables/useScrollJumpDiag'
import { useFollowAfterSend } from '@/composables/useFollowAfterSend'
import { useScrollJumpGuard } from '@/composables/useScrollJumpGuard'
import { useScrollMemory } from '@/composables/useScrollMemory'
import { tailMark } from '@/lib/sessionLanding'
import { useRunTranscript, TRANSCRIPT_PAGE_STEP } from '@/composables/useRunTranscript'
import { openUrl, revealItemInDir } from '@tauri-apps/plugin-opener'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { open as openFileDialog } from '@tauri-apps/plugin-dialog'
import {
  GitPullRequest, Cpu, Terminal, FileText, RotateCcw, MessageSquare,
  Trash2, Github, Gitlab, Languages, StickyNote, ListTodo, Loader2, Network,
  FilePen, SquareTerminal, Plus, ArrowUpDown, SquareArrowOutUpRight
} from 'lucide-vue-next'
import { type SavedPrompt, parseSavedPrompts } from '@/lib/savedPrompts'
import CapturePicker from '@/components/CapturePicker.vue'
import RunActionItems from '@/components/RunActionItems.vue'
import { useInterruptedRunsStore } from '@/stores/interruptedRuns'
import RunLinkedKindMenu from '@/components/sessions/RunLinkedKindMenu.vue'
import { useRunLinkedItems } from '@/composables/useRunLinkedItems'
import { linkTargetRun, type LinkTarget } from '@/lib/sessionLinks'
import SavedPromptPicker from '@/components/SavedPromptPicker.vue'
import TranslatePopover from '@/components/TranslatePopover.vue'
import ContextMeter from '@/components/ContextMeter.vue'
import RunHeader from '@/components/run/RunHeader.vue'
import RunAccountsMenu from '@/components/run/RunAccountsMenu.vue'
import RunHistoryRail from '@/components/run/RunHistoryRail.vue'
import RunTitlebar from '@/components/run/RunTitlebar.vue'
import RunConversation from '@/components/run/RunConversation.vue'
import RunLatestButton from '@/components/run/RunLatestButton.vue'
import RunDock from '@/components/run/RunDock.vue'
import RunComposer from '@/components/run/RunComposer.vue'
import RunFetchPanel from '@/components/run/RunFetchPanel.vue'
import { findRepoBySlug, parseIssueOrPrUrl, repoSlug } from '@/lib/issueRefUrl'
import type { RunCloudflareChip, RunHistoryRowView } from '@/components/run/types'
import BudgetBadge from '@/components/BudgetBadge.vue'
import RunAttentionBanner from '@/components/RunAttentionBanner.vue'
import EngineBanner from '@/components/run/EngineBanner.vue'
import CodexNotLoggedInBanner from '@/components/run/CodexNotLoggedInBanner.vue'
import { useEnginesStore } from '@/stores/engines'
import type { EngineId } from '@/stores/engines'
import { mergeContextModel, selectContextModel } from '@/lib/contextLimits'
import { settingsModelForEngine } from '@/lib/runSettings'
import {
  formatRunTimestamp,
  relativeAge,
  shortModelId,
} from '@/lib/runDisplay'
import { runRefLine } from '@/lib/runRef'
import FileTree from '@/components/FileTree.vue'
import { nativeDropPoint, treeDropTargetAt } from '@/lib/fileTreeDnd'
import SidePanelStrip from '@/components/sidePanels/SidePanelStrip.vue'
import WorkerSidePanel from '@/components/sidePanels/WorkerSidePanel.vue'
import MessagesSidePanel from '@/components/sidePanels/MessagesSidePanel.vue'
import FilesSidePanel from '@/components/sidePanels/FilesSidePanel.vue'
import BashSidePanel from '@/components/sidePanels/BashSidePanel.vue'
import type { SidePanelDef } from '@/components/sidePanels/types'
import { changedFiles } from '@/lib/toolFiles'
import { bashHistory } from '@/lib/bashHistory'
import { memoOnTools, stableList } from '@/lib/entryCache'
import WorkerBulkSettingsModal from '@/components/conductor/WorkerBulkSettingsModal.vue'
import { useConductorStore } from '@/stores/conductor'
import { useClaudeConnectorsStore } from '@/stores/claudeConnectors'
import { CLAUDE_CONNECTORS_URL } from '@/lib/claudeConnectors'
import ConnectorWarningBanner from '@/components/run/ConnectorWarningBanner.vue'
import BrowserConsentBanner from '@/components/devdyBrowser/BrowserConsentBanner.vue'
import BrowserTabsChip from '@/components/devdyBrowser/BrowserTabsChip.vue'
import { Button, Modal, ContextMenu, DropdownItem, DropdownSeparator } from '@/components/ui'
import { menuPoint } from '@/components/dashboard/SessionMenu.vue'
import { historyAgo, historyType } from '@/lib/runHistory'
import AddTodoButton from '@/components/focus/AddTodoButton.vue'
import { useTurnNavigator, turnLabel } from '@/composables/useTurnNavigator'
import { promptsBefore } from '@/lib/remoteDesktop/promptNav'
import { useConfirm } from '@/composables/useConfirm'
import { usePrompt } from '@/composables/usePrompt'
import { useToast } from '@/composables/useToast'
import { openItemCreate, type ItemKind } from '@/lib/itemWindow'
import { vMermaid } from '@/lib/mermaid'
import { vCopyCode } from '@/lib/copyCode'
import { matchProjectFile, parseLineRef, decorateFileLinks } from '@/lib/fileLinks'
import { topKByScore } from '@/lib/topK'
import { provideListPane, useListPaneSidebar } from '@/composables/useListPane'
import ListPaneButtons from '@/components/listDetail/ListPaneButtons.vue'
import ListSidebarHeader from '@/components/listDetail/ListSidebarHeader.vue'
import ListSearchBox from '@/components/listDetail/ListSearchBox.vue'
import ListFilterSummary from '@/components/listDetail/ListFilterSummary.vue'
import ListMenuLabel from '@/components/listDetail/ListMenuLabel.vue'
import ListMenuCheck from '@/components/listDetail/ListMenuCheck.vue'
import {
  RUN_HISTORY_DENSITIES,
  RUN_HISTORY_STATUSES,
  defaultRunHistoryView,
  matchesRunHistoryStatus,
  matchesRunSearch,
  runHistoryFilterSummary,
  runHistoryStatusCounts,
  runHistoryViewChanged,
  type RunHistoryFlags,
  type RunHistoryStatus,
} from '@/lib/runHistoryView'
import { setDockedRun, usePermissionDecisions } from '@/composables/usePermissionDecisions'
import { openSurface } from '@/lib/surfaceOpen'
import { openSessionWindow } from '@/lib/sessionWindow'
import { IS_SESSION_WINDOW } from '@/lib/windowMode'
import { FILE_MENTION_EVENT } from '@/lib/fileEvents'
import { useMarkdown } from '@/lib/markdown'
import {
  parseStreamLogWindow,
  createStreamState,
  applyStreamEvent,
  type StreamEntry,
  type ImageAttachment,
} from '@/lib/streamEvents'
import { MODEL_OPTIONS, PERMISSION_MODE_OPTIONS, resolvePermissionMode, withCurrentModel } from '@/lib/engineOptions'
import { shortModelLabel } from '@/lib/modelShortLabel'
import { insertAtCaret } from '@/lib/insertAtCaret'
import { visibleInterval } from '@/lib/visibleInterval'

const { t } = useI18n()
const route = useRoute()
const router = useRouter()
const projectStore = useProjectsStore()
const runsStore = useRunsStore()
const interruptedRuns = useInterruptedRunsStore()
const live = useLiveRunsStore()
const conductorStore = useConductorStore()
const tabsStore = useWorkspaceTabsStore()
const draftsStore = useChatDraftsStore()
const ghStore = useGithubAccountsStore()
const glStore = useGitlabAccountsStore()
const serversStore = useServersStore()
const awsStore = useAwsAccountsStore()
const azureStore = useAzureAccountsStore()
const cloudflareStore = useCloudflareAccountsStore()
const claudeStore = useClaudeAccountsStore()
const codexAccounts = useCodexAccountsStore()
const appSettings = useAppSettingsStore()
const enginesStore = useEnginesStore()
const modelCatalog = useModelCatalogStore()
const uiLayout = useUILayoutStore()
// RunView can sit in the left half of a split, so it adapts to its OWN width (not
// the window's). The header collapses through CSS container queries; the body
// needs the width in JS: below NARROW_BODY_PX the History column stops taking
// room and floats over the conversation instead (and the conductor worker panel
// floats too), so nothing ever scrolls sideways.
const NARROW_BODY_PX = 640
const rootEl = ref<HTMLElement | null>(null)
const rootWidth = ref(0)
let rootRO: ResizeObserver | null = null
onMounted(() => {
  if (!rootEl.value || typeof ResizeObserver === 'undefined') return
  rootRO = new ResizeObserver(([entry]) => {
    rootWidth.value = Math.round(entry.contentRect.width)
  })
  rootRO.observe(rootEl.value)
})
onBeforeUnmount(() => rootRO?.disconnect())
const bodyNarrow = computed(() => rootWidth.value > 0 && rootWidth.value < NARROW_BODY_PX)

// History while narrow: an overlay opened by the toggle in the conversation
// header, independent of the user's remembered hide (⌘B) choice.
const historyOverlay = ref(false)

// The left column (History / Files) hides per screen (⌘B) and with Focus (⌘.).
// While the body is narrow the pane is `narrow`: ⌘B then peeks — opening the
// History overlay above — and never saves a hide choice nothing on screen shows.
const runPane = provideListPane('run', {
  narrow: bodyNarrow,
  peekNarrow: () => {
    historyOverlay.value = !historyOverlay.value
  },
})
const leftPanelEl = ref<HTMLElement | null>(null)
const leftPanel = useListPaneSidebar(leftPanelEl, runPane)
watch(bodyNarrow, () => {
  historyOverlay.value = false
  runPane.closePeek()
})
const historyVisible = computed(() =>
  !isSessionWindow && (bodyNarrow.value ? historyOverlay.value : leftPanel.shown.value),
)
const historyFloating = computed(() => bodyNarrow.value || leftPanel.floating.value)
/** The History column isn't docked beside the chat (narrow, or hidden by the user). */
const historyUndocked = computed(() => !isSessionWindow && (bodyNarrow.value || runPane.hidden.value))
const historyToggleOpen = computed(() => (bodyNarrow.value ? historyOverlay.value : runPane.peeking.value))
function toggleHistory() {
  if (bodyNarrow.value) historyOverlay.value = !historyOverlay.value
  else runPane.togglePeek()
}
function onHistoryOverlayPointerDown(e: PointerEvent) {
  const target = e.target as Node | null
  // Menus / dialogs opened from the list (teleported) and the toggle itself stay.
  if (target instanceof Element && target.closest('[role="dialog"], [role="menu"], .ui-menu-item, .ui-popover, [data-list-peek]')) return
  if (leftPanelEl.value && target && !leftPanelEl.value.contains(target)) historyOverlay.value = false
}
function onHistoryOverlayKeyDown(e: KeyboardEvent) {
  if (e.key !== 'Escape') return
  e.stopPropagation()
  historyOverlay.value = false
}
const historyOverlayOpen = computed(() => bodyNarrow.value && historyOverlay.value)
watch(historyOverlayOpen, (on) => {
  if (on) {
    document.addEventListener('pointerdown', onHistoryOverlayPointerDown, true)
    document.addEventListener('keydown', onHistoryOverlayKeyDown, true)
  } else {
    document.removeEventListener('pointerdown', onHistoryOverlayPointerDown, true)
    document.removeEventListener('keydown', onHistoryOverlayKeyDown, true)
  }
})
onBeforeUnmount(() => {
  document.removeEventListener('pointerdown', onHistoryOverlayPointerDown, true)
  document.removeEventListener('keydown', onHistoryOverlayKeyDown, true)
})
const { confirm } = useConfirm()
const { prompt } = usePrompt()
const { toast } = useToast()

const projectId = computed(() => route.params.projectId as string)
const project = computed(() => projectStore.projects.find(p => p.id === projectId.value))

// True when THIS webview is a standalone session pop-out (see lib/sessionWindow).
// Such a window is locked to its one run: the session-switching chrome (left rail
// + the navigation buttons in the toolbar) is hidden so it stays a single
// conversation, and its own "pop out" button is suppressed. Read from windowMode
// (captured at module load) rather than the live URL, which the router rewrites
// once it navigates this window to the run.
const isSessionWindow = IS_SESSION_WINDOW

// GĐ6 (AC3): the project's active git account(s). Shows one badge per linked
// provider (GitHub first, then GitLab) so both attached accounts are visible.
// GitHub accounts the open session uses: `default` for commands that name no
// account (a pinned PR-inbox review differs from the project default) and every
// `enabled` account the agent may pick. Null until resolved.
interface RunGithubAccounts { default: string | null; pinned: boolean; enabled: string[] }
const runGithubAccounts = ref<RunGithubAccounts | null>(null)
let runGithubAccountsSeq = 0
async function loadRunGithubAccounts() {
  // Drop late replies so a fast session/project switch never shows the old
  // session's account.
  const seq = ++runGithubAccountsSeq
  let next: RunGithubAccounts | null = null
  try {
    next = await invoke<RunGithubAccounts>('get_run_github_accounts', {
      projectId: projectId.value,
      runId: currentRunId.value,
    })
  } catch {
    next = null
  }
  if (seq === runGithubAccountsSeq) runGithubAccounts.value = next
}

const activeAccounts = computed(() => {
  // Tone per provider is kept in sync with the Projects list: GitHub=info,
  // GitLab=warning (server chips use status tones, AWS uses primary).
  const badges: { key: string; icon: typeof Github; tone: 'info' | 'warning'; username: string; title: string; tag?: string; count: number }[] = []
  // One chip per provider: the default account of this session. Other enabled
  // accounts (the agent may pick them per command) show as "+N" and in the tooltip.
  const ghLabel = (id: string | null | undefined) => {
    const acc = id ? ghStore.accounts.find(a => a.id === id) : undefined
    return acc ? (acc.username ? `@${acc.username}` : acc.label) : null
  }
  const ghId = runGithubAccounts.value?.default ?? project.value?.github_account_id
  const ghName = ghLabel(ghId)
  if (ghId && ghName) {
    const others = (runGithubAccounts.value?.enabled ?? project.value?.github_account_ids ?? [])
      .filter(id => id !== ghId)
      .map(ghLabel)
      .filter((n): n is string => !!n)
    const lines = [runGithubAccounts.value?.pinned ? `Review session — GitHub runs as ${ghName}` : `GitHub account: ${ghName} (default)`]
    if (others.length) lines.push(`Also enabled: ${others.join(', ')}`)
    badges.push({
      key: 'github',
      icon: Github,
      tone: 'info',
      username: ghName,
      title: lines.join('\n'),
      tag: runGithubAccounts.value?.pinned ? 'review' : others.length ? `+${others.length}` : undefined,
      count: 1 + others.length,
    })
  }
  const glId = project.value?.gitlab_account_id
  if (glId) {
    const acc = glStore.accounts.find(a => a.id === glId)
    if (acc) {
      const others = (project.value?.gitlab_account_ids ?? [])
        .filter(id => id !== glId)
        .map(id => glStore.accounts.find(a => a.id === id))
        .filter((a): a is NonNullable<typeof a> => !!a)
        .map(a => (a.username ? `@${a.username}` : a.label))
      const lines = [`GitLab account: ${acc.label}${acc.username ? ` (@${acc.username})` : ''}${acc.host ? ` on ${acc.host}` : ''} (default)`]
      if (others.length) lines.push(`Also enabled: ${others.join(', ')}`)
      badges.push({
        key: 'gitlab',
        icon: Gitlab,
        tone: 'warning',
        username: acc.username ? `@${acc.username}` : acc.label,
        title: lines.join('\n'),
        tag: others.length ? `+${others.length}` : undefined,
        count: 1 + others.length,
      })
    }
  }
  return badges
})

// VPS servers mapped to this project — pre-wired for transparent SSH on each run.
// Loaded per-project (list_project_servers); the header surfaces which hosts the
// AI can reach, mirroring the git-account badges above.
const projectServers = ref<ProjectServer[]>([])
async function loadProjectServers() {
  try {
    projectServers.value = await serversStore.listForProject(projectId.value)
  } catch {
    projectServers.value = []
  }
}

// Tone follows connection status (the dot beside the VPS count and the menu icons).
type ServerTone = 'success' | 'error' | 'neutral'
type ServerChip = { key: string; label: string; tone: ServerTone; title: string; host: string }
const serverChips = computed<ServerChip[]>(() =>
  projectServers.value.map((s) => {
    const tone: ServerTone = s.status === 'online' ? 'success' : s.status === 'offline' ? 'error' : 'neutral'
    const auth = s.auth_method === 'key' ? 'key' : 'ssh-agent'
    const status = s.status ? ` · ${s.status}` : ''
    return {
      key: `${s.id}-${s.role}`,
      label: s.label,
      tone,
      title: `${s.role}: ${s.username}@${s.host}:${s.port} · auth ${auth}${status}`,
      host: s.host,
    }
  }),
)
// One status for the VPS group: any server offline → error, all online → success.
const serversTone = computed<ServerTone>(() => {
  const chips = serverChips.value
  if (chips.some((c) => c.tone === 'error')) return 'error'
  return chips.length && chips.every((c) => c.tone === 'success') ? 'success' : 'neutral'
})
const serversTitle = computed(() => serverChips.value.map((c) => `${c.label} — ${c.title}`).join('\n'))

// Labels of the enabled cloud accounts other than the default, for the "+N" tag
// and the "Also enabled" tooltip line (like the GitHub / GitLab chips).
function otherCloudLabels(ids: string[] | undefined, defaultId: string, accounts: { id: string; label: string }[]) {
  return (ids ?? [])
    .filter((id) => id !== defaultId)
    .map((id) => accounts.find((a) => a.id === id)?.label)
    .filter((l): l is string => !!l)
}

// The project's default AWS account (credentials brokered per run). Label + region
// on the chip; account id + ARN and other enabled accounts in the tooltip.
const awsChip = computed(() => {
  const id = project.value?.aws_account_id
  if (!id) return null
  const acc = awsStore.accounts.find((a) => a.id === id)
  if (!acc) return null
  const parts = [`AWS: ${acc.label} (default)`]
  if (acc.account_id) parts.push(`account ${acc.account_id}`)
  parts.push(`region ${acc.region}`)
  const others = otherCloudLabels(project.value?.aws_account_ids, id, awsStore.accounts)
  const title = parts.join(' · ') + (acc.arn ? `\n${acc.arn}` : '')
    + (others.length ? `\nAlso enabled: ${others.join(', ')}` : '')
  return { label: acc.label, region: acc.region, title, tag: others.length ? `+${others.length}` : undefined, count: 1 + others.length }
})

// The project's default Azure account (isolated az login per account). Label +
// subscription name on the chip; subscription/tenant ids + user and other
// enabled accounts in the tooltip.
const azureChip = computed(() => {
  const id = project.value?.azure_account_id
  if (!id) return null
  const acc = azureStore.accounts.find((a) => a.id === id)
  if (!acc) return null
  const parts = [`Azure: ${acc.label} (default)`]
  if (acc.subscription_name) parts.push(`subscription ${acc.subscription_name}`)
  if (acc.subscription_id) parts.push(acc.subscription_id)
  if (acc.tenant_id) parts.push(`tenant ${acc.tenant_id}`)
  const others = otherCloudLabels(project.value?.azure_account_ids, id, azureStore.accounts)
  const title = parts.join(' · ') + (acc.user_name ? `\n${acc.user_name}` : '')
    + (others.length ? `\nAlso enabled: ${others.join(', ')}` : '')
  return { label: acc.label, subscription: acc.subscription_name ?? '', title, tag: others.length ? `+${others.length}` : undefined, count: 1 + others.length }
})

// The project's default Cloudflare account (isolated wrangler login per account).
// Label + Cloudflare account name on the chip; account id, user and other
// enabled accounts in the tooltip.
const cloudflareChip = computed<RunCloudflareChip | null>(() => {
  const id = project.value?.cloudflare_account_id
  if (!id) return null
  const acc = cloudflareStore.accounts.find((a) => a.id === id)
  if (!acc) return null
  const parts = [`Cloudflare: ${acc.label} (default)`]
  if (acc.cfAccountName) parts.push(`account ${acc.cfAccountName}`)
  if (acc.cfAccountId) parts.push(acc.cfAccountId)
  if (!acc.loggedIn) parts.push('not signed in')
  const others = otherCloudLabels(project.value?.cloudflare_account_ids, id, cloudflareStore.accounts)
  const title = parts.join(' · ') + (acc.userEmail ? `\n${acc.userEmail}` : '')
    + (others.length ? `\nAlso enabled: ${others.join(', ')}` : '')
  return { label: acc.label, cfAccount: acc.cfAccountName ?? acc.cfAccountId ?? '', title, tag: others.length ? `+${others.length}` : undefined, count: 1 + others.length }
})

// The header shows the accounts / servers / cloud accounts above as bare icons
// with a count (one per kind); a click opens a menu listing them by group.
const accountCount = computed(() =>
  activeAccounts.value.length + serverChips.value.length + (awsChip.value ? 1 : 0) + (azureChip.value ? 1 : 0) + (cloudflareChip.value ? 1 : 0),
)

const activeRunId = computed(() => route.params.runId as string | undefined)
// Picking a session from the peeked History closes the peek.
watch(activeRunId, () => {
  leftPanel.picked()
  historyOverlay.value = false
})

const repos = ref<Repo[]>([])

// Fetch takes a URL and nothing else: the URL is the only input that states all
// three things a fetch needs — which repo, issue vs PR, and the number. A bare
// number is ambiguous on both the repo and the kind (GitHub shares one number
// space between issues and PRs), so it is rejected rather than guessed at.
const refInput = ref('')
const detectedRef = ref<
  { kind: 'issue' | 'pr'; number: number; repoId: string; repoName: string } | null
>(null)
const fetching = ref(false)
// The fetch form lives in a panel opened from the History header's ⋯ menu, so
// the run History gets the space. Closes on outside click, ✕ / Esc and after a
// successful fetch.
const fetchOpen = ref(false)

// Row density (persisted in the uiLayout store; shared with the worker panel),
// set from the History search box's filter menu.
const historyDensity = computed(() => uiLayout.listDensity)
// Left rail view: session controls/history, or the project file tree.
const leftTab = ref<'session' | 'files'>('session')

// Open a worker session (from the conductor sidebar) IN-PLACE, replacing the main
// view in the current window — the worker panel stays visible (anchored to the
// conductor, see conductorAnchorId) so the user can hop between workers or back to
// the conductor without a forest of OS windows.
async function openSession(runId: string) {
  if (!runId) return
  // A worker may run in another project than its conductor (and vice versa when
  // hopping back): route to the run's own project so the header, accounts and
  // file list follow it. The project change remounts RunView, which loads the run.
  const owner = runOwnerProjectId(runId)
  if (owner && owner !== projectId.value) {
    await router.replace({ name: 'project-run-detail', params: { projectId: owner, runId } }).catch(() => {})
    return
  }
  await selectRun(runId)
}

// Open a run picked from a list. The one already on screen is left as it is:
// loading it again blanks the transcript and drops the reader at the top.
async function selectRun(runId: string) {
  if (runId === currentRunId.value && transcriptRef.value?.runId === runId) return
  await loadRunLog(runId)
}
// The project a run belongs to, from whatever already knows it: the run list,
// the open conductor's worker rows, or the conductor session itself.
function runOwnerProjectId(runId: string): string | undefined {
  const detail = conductorStore.detail
  return (
    runsStore.runMeta.get(runId)?.project_id ??
    detail?.workers.find((w) => w.worker_id === runId)?.project_id ??
    (detail?.session?.id === runId ? detail.session.project_id : undefined)
  )
}
// Secondary action: pop a worker out into its OWN OS window (one window per run),
// for watching several workers side by side. Clicking the same worker again just
// focuses the window already showing it.
async function popoutSession(runId: string) {
  if (!runId) return
  // The new window restores the draft from localStorage; write any pending one.
  draftsStore.flush()
  await openSessionWindow(projectId.value, runId)
}
const fetchError = ref<string | null>(null)
const needsLinkedIssue = ref(false)
const linkedIssueInput = ref('')

// Engine comes from the loaded run; falls back to the global settings default.
const effectiveEngine = computed(() =>
  currentRun.value?.engine || appSettings.settings?.default_engine || 'claude',
)

// Engine banner: show when the run's engine is not ready. Only meaningful
// once a run is loaded (fetched); before that the composer isn't visible.
const engineBannerStatus = computed(() => {
  if (!currentRunId.value) return null
  // Node is required for every run regardless of engine.
  const nodeSt = enginesStore.statusForEngine('node')
  if (nodeSt && nodeSt.state !== 'ok' && nodeSt.state !== 'checking') return nodeSt
  const eng = effectiveEngine.value as EngineId
  const st = enginesStore.statusForEngine(eng)
  if (!st || st.state === 'ok' || st.state === 'checking') return null
  return st
})
// Codex not-logged-in banner: show when a Codex run failed and the run's
// specific account needs login. W2 marks the account needs_login after detecting
// codex_not_logged_in from the sidecar. Fields are optional (W2/G1 may not have
// shipped yet) — fall back to the default account safely.
// codexNeedsLoginAccountId holds the account_id from the codex_account_needs_login
// event so the banner can resolve before fetchRuns completes. Reset when run changes.
const codexNeedsLoginAccountId = ref<string | null>(null)
const runCodexAccountId = computed(() => currentRun.value?.codex_account_origin ?? currentRun.value?.codex_account_id ?? codexNeedsLoginAccountId.value ?? null)
const runCodexAccount = computed(() => {
  const id = runCodexAccountId.value
  if (id) return codexAccounts.accounts.find(a => a.id === id) ?? null
  return codexAccounts.defaultAccount
})
const codexNotLoggedIn = computed(() =>
  effectiveEngine.value === 'codex' &&
  currentStatus.value === 'failed' &&
  runCodexAccount.value?.status === 'needs_login',
)
const codexNotLoggedInLabel = computed(() => runCodexAccount.value?.label ?? null)
// Model pinned on the current run (null = follow Settings).
const pinnedModel = computed(() => currentRun.value?.model_pin ?? null)
const runSettingsOpen = ref(false)
// The composer (components/run/RunComposer) holds the textarea and the run
// settings menu; both are read through its ref.
const composerRef = ref<InstanceType<typeof RunComposer> | null>(null)
const runSettingsRoot = computed(() => composerRef.value?.settingsRoot ?? null)
const engineBadgeLabel = computed(() => effectiveEngine.value === 'codex' ? 'Codex' : 'Claude')
const runSettingsTitle = computed(() => t('run.runSettingsTitle', { engine: engineBadgeLabel.value }))
function openAppSettings(section = 'ai') {
  router.push({ path: '/settings', query: { section } }).catch(() => {})
}
function toggleRunSettingsMenu() {
  runSettingsOpen.value = !runSettingsOpen.value
}
function closeRunSettingsMenu() {
  runSettingsOpen.value = false
}
function onRunSettingsPointerDown(e: MouseEvent) {
  if (!runSettingsOpen.value) return
  const target = e.target
  if (!(target instanceof Element)) return
  if (runSettingsRoot.value?.contains(target)) return
  if (target.closest('[data-app-select-dropdown]')) return
  closeRunSettingsMenu()
}
// One unified picker: Claude + Codex models in a single grouped list, so the
// chosen model implies the engine and no separate engine selector is needed.
// Option tables live in @/lib/engineOptions (shared with the remote controller):
// Claude's is curated + annotated with the last validation sweep; Codex's is
// whatever `codex debug models` last reported.
//
// The model that an empty (Default) pick resolves to, read reactively from the
// global settings so changing the default in Settings is reflected here at once.
const globalDefaultModel = computed(() =>
  settingsModelForEngine(effectiveEngine.value, appSettings.settings),
)
const modelOptions = computed(() => {
  const eng = effectiveEngine.value
  const def = globalDefaultModel.value
  const defLabel = def ? t('run.modelDefaultWith', { model: def }) : t('run.modelDefault')
  // Only include models for the current engine — engine switching goes through handoff.
  let opts = eng === 'codex'
    ? modelCatalog.codexOptions(MODEL_OPTIONS.codex)
    : modelCatalog.withValidation(MODEL_OPTIONS.claude)
  // Keep an off-table pinned id selectable (a dropped/aliased model id).
  const cur = pinnedModel.value
  if (cur && !opts.some(o => o.value === cur)) opts = withCurrentModel(opts, cur)
  return [
    { value: '', label: defLabel },
    ...opts.filter(o => o.value !== ''),
  ]
})
// Chip-style model options for the new popover: exclude the Default entry
// (always shown as a separate chip) and map labels to short names.
const modelOptionsForChips = computed(() =>
  modelOptions.value
    .filter(o => o.value !== '')
    .map(o => ({ value: o.value, label: shortModelLabel(o.value) || o.label })),
)
const composerModelShortLabel = computed(() => shortModelLabel(composerModelLabel.value))
const defaultModelShortLabel = computed(() => shortModelLabel(globalDefaultModel.value))
// Engine is locked once the run has started (fetched = ready to send first msg).
const engineLocked = computed(() => currentStatus.value !== 'fetched')
const isCustom = computed(() => {
  if (pinnedModel.value) return true
  if (permissionMode.value) return true
  if (engineLocked.value) return false // engine can't change once locked
  return effectiveEngine.value !== (appSettings.settings?.default_engine || 'claude')
})
async function onModelSelect(value: string) {
  const id = currentRunId.value
  if (!id) return // picker disabled when no run is selected
  try {
    await runsStore.setRunModelPin(id, value || null)
  } catch (e) {
    toast.error(String(e))
  }
}
function friendlyEngineError(e: unknown): string {
  const msg = String(e)
  if (msg.includes('engine_locked')) return t('run.engineLocked')
  if (msg.includes('invalid_engine')) return t('run.invalidEngine')
  if (msg.includes('model_rejected')) return t('run.modelRejected')
  return msg
}
async function onSelectEngine(newEngine: string) {
  const id = currentRunId.value
  if (!id || engineLocked.value) return
  if (newEngine === effectiveEngine.value) return // no-op when already selected
  try {
    await invoke('set_run_engine', { runId: id, engine: newEngine })
  } catch (e) {
    toast.error(friendlyEngineError(e))
  }
}
async function onResetSettings() {
  const id = currentRunId.value
  if (!id) return
  permissionMode.value = ''
  const defaultEngine = appSettings.settings?.default_engine || 'claude'
  const tasks: Promise<unknown>[] = []
  if (pinnedModel.value) tasks.push(runsStore.setRunModelPin(id, null))
  if (!engineLocked.value && effectiveEngine.value !== defaultEngine) {
    tasks.push(invoke('set_run_engine', { runId: id, engine: null }))
  }
  try {
    await Promise.all(tasks)
  } catch (e) {
    toast.error(friendlyEngineError(e))
  }
}
const permissionMode = ref('')

// ── Run selectors: two levels only — global default, or per-session ────────
// Engine, model and permission have exactly two tiers: an empty selector value
// means "follow the global setting" (reactive), and any explicit pick applies
// to THIS run only. Per-run choices are persisted in the run's own meta
// (`set_run_meta` / the `run:meta:<id>` listener below), never project-wide, so
// one run's override never leaks into another session.

// The transcript scroller and the History list live in shared leaves
// (components/run); their elements are read through the leaves' refs.
const convRef = ref<InstanceType<typeof RunConversation> | null>(null)
const historyRailRef = ref<InstanceType<typeof RunHistoryRail> | null>(null)
const convEl = computed(() => convRef.value?.el ?? null)
const follow = useFollowAfterSend(convEl)
// The transcript jumping to the top on its own (WebKit, around turn ends):
// put the reader back. Programmatic moves call `jumpGuard.allow()` first.
const jumpGuard = useScrollJumpGuard({
  scrollEl: convEl,
  following: () => follow.following.value,
  onJump: (info) => scrollDiag.caught({ ...info }),
})
// Temporary: logs the transcript jumping to the top on its own (see the composable).
const scrollDiag = useScrollJumpDiag({
  scrollers: () => [convEl.value],
  context: () => ({
    run: currentRunId.value,
    live: tLive.value,
    status: currentStatus.value,
    stream: tHasStream.value,
    loading: tLoading.value,
    olderToLoad: tHasOlder.value,
    newerToLoad: tHasNewer.value,
    entries: tEntries.value.length,
    split: isSplit.value,
    // Window replacements (each re-mounts the transcript), newest last.
    replaces: (transcriptRef.value?.replaces ?? []).map((r) => `-${Date.now() - r.at}ms ${r.why}`),
  }),
})
const sessionListEl = computed(() => historyRailRef.value?.listEl ?? null)
const connectorStore = useClaudeConnectorsStore()
const currentRunId = ref<string | null>(null)
watch(currentRunId, () => { codexNeedsLoginAccountId.value = null })
// Keep the reading position of the run being left. Registered before
// `useRunTranscript` lets its transcript go: the position is read against it.
const memRunId = ref<string | null>(null)
// Its project as of opening: the route has moved on by the time the view is left.
const memProjectId = ref('')
watch(
  currentRunId,
  (id) => {
    scrollMemory.leave()
    memRunId.value = id
    memProjectId.value = projectId.value
  },
  { flush: 'sync' },
)
onDeactivated(() => scrollMemory.leave())
onBeforeUnmount(() => {
  scrollMemory.leave()
  scrollMemory.dispose()
})
// Connectors this run can't use; kept per run by the store.
const connectorWarning = computed(() => {
  const w = currentRunId.value ? connectorStore.runWarnings[currentRunId.value] : undefined
  return w && !w.hidden ? w : null
})

// Scroll the session-history list so the currently open session is visible.
// Called whenever the active run changes (click, deep link, back/forward).
function scrollActiveSessionIntoView() {
  const id = currentRunId.value
  if (!id) return
  nextTick(() => {
    const container = sessionListEl.value
    if (!container) return
    const el = container.querySelector<HTMLElement>(`[data-run-id="${CSS.escape(id)}"]`)
    if (el) el.scrollIntoView({ block: 'nearest' })
  })
}
// ── Remote meta sync ────────────────────────────────────────────────────────
// The composer's engine / model / permission-mode selection is the single source
// of truth shared with a remote controller. Local edits are pushed to the backend
// store (which fans them out to the controller); controller-originated edits are
// applied back onto these selectors. `applyingRemoteMeta` guards the echo so an
// applied value doesn't bounce straight back out.
let applyingRemoteMeta = false
let metaUnlisten: UnlistenFn | null = null
function pushRunMeta(): void {
  if (applyingRemoteMeta) return
  const id = currentRunId.value
  if (!id) return
  void invoke('set_run_meta', {
    runId: id,
    permissionMode: permissionMode.value,
  })
}
watch([permissionMode], () => pushRunMeta())
watch(
  currentRunId,
  async (id, _prev, onCleanup) => {
    if (metaUnlisten) {
      metaUnlisten()
      metaUnlisten = null
    }
    if (!id) return
    // A quick switch (or unmount) while `listen` is pending makes this call
    // stale: its listener would apply run A's selection to run B. Drop it.
    let stale = false
    onCleanup(() => { stale = true })
    const unlisten = await listen<{
      engine?: string | null
      model?: string | null
      model_pin?: string | null
      permission_mode?: string | null
      default_engine?: string | null
      default_model?: string | null
    }>(`run:meta:${id}`, (e) => {
      const m = e.payload
      applyingRemoteMeta = true
      // Engine change: set_run_engine sends back the confirmed engine.
      if (typeof m.engine === 'string' && m.engine) {
        const run = runsStore.runs.find(r => r.id === id)
        if (run) run.engine = m.engine
      }
      // Model-pin change: backend sends { engine, model, model_pin }.
      // Only update model_pin — run.model is set by system.init in the transcript,
      // not by the meta event (which only reflects the *next* turn's intent).
      if (typeof m.model_pin === 'string') {
        const pin = m.model_pin || null
        const run = runsStore.runs.find(r => r.id === id)
        if (run) run.model_pin = pin
        const cached = runsStore.runMeta.get(id)
        if (cached) cached.model_pin = pin
      }
      // Permission-mode change: backend sends { permission_mode } only.
      if (typeof m.permission_mode === 'string') permissionMode.value = m.permission_mode
      void nextTick(() => {
        applyingRemoteMeta = false
      })
    })
    if (stale) {
      unlisten()
      return
    }
    metaUnlisten = unlisten
    // Seed the store with the current selection so a controller pairing right now
    // lands on the correct permission mode instead of a blank/default.
    pushRunMeta()
  },
  { immediate: true },
)

// ── Transcript ──────────────────────────────────────────────────────────────
// ONE model for the run on screen, finished or live (see useRunTranscript): a
// window of its log, paged older / newer or re-read at a jumped-to prompt,
// continued by its live events while it runs and the window reaches the end.
// Only runs on screen follow their stream; a run in a background tab doesn't.
const transcriptRef = useRunTranscript(currentRunId, {
  // A never-started run has no log yet; its row may point at its issue / PR input.
  skipDisk: (id) => runsStore.runs.find((r) => r.id === id)?.status === 'fetched',
})
const EMPTY_ENTRIES: StreamEntry[] = []
const tEntries = computed(() => transcriptRef.value?.entries.value ?? EMPTY_ENTRIES)
// A window replaced (re-read) re-mounts every entry in one patch: the content
// collapses for a moment without a size change or scroll event, which drops
// the position. Look right after the patch, before it is painted.
watch(tEntries, () => { jumpGuard.checkNow() }, { flush: 'post' })
const tHasStream = computed(() => transcriptRef.value?.hasStream.value ?? false)
const tLegacyText = computed(() => transcriptRef.value?.legacyText.value ?? '')
const tLoading = computed(() => transcriptRef.value?.loading.value ?? false)
const tLoadingMore = computed(() => transcriptRef.value?.loadingMore.value ?? false)
const tHasOlder = computed(() => transcriptRef.value?.hasOlder.value ?? false)
const tHasNewer = computed(() => transcriptRef.value?.hasNewer.value ?? false)
const tLive = computed(() => transcriptRef.value?.live.value ?? false)
const tMeta = computed(() => transcriptRef.value?.meta ?? null)
const HISTORY_PAGE_STEP = TRANSCRIPT_PAGE_STEP
// Briefly after a jump, ignore scroll-driven auto-loading: the programmatic
// scroll-to-top would otherwise instantly trigger a prepend and shove the landing
// out of view.
let historyAutoLoadBlockedUntil = 0
// Tool entries covering the WHOLE run (not just the loaded window), used only
// to build the "files changed" list. shallowRef + a pruned payload keeps this
// small: the backend strips file bodies and tool output before sending. Tool
// calls that came in live since are added from the transcript.
const toolScanEntries = shallowRef<StreamEntry[]>([])

/**
 * Populate `toolScanEntries` for the run on screen.
 *
 * Fire-and-forget on purpose: the run view paints from its own page load, and
 * the "files changed" button simply appears once this resolves. Failing is
 * non-fatal — the button stays hidden rather than blocking the view.
 */
async function loadToolScan(runId: string) {
  try {
    const records = await runsStore.getRunToolRecords(runId)
    if (currentRunId.value !== runId) return
    toolScanEntries.value = parseStreamLogWindow(records).entries
  } catch {
    if (currentRunId.value === runId) toolScanEntries.value = []
  }
}

// Bash / BashOutput entries covering the whole run, WITH their output (capped
// by the backend) and result timestamps — the Bash commands panel's source.
// Same fire-and-forget contract as `loadToolScan`.
const bashScanEntries = shallowRef<StreamEntry[]>([])
const historyBashOffsets = new Map<string, number>()
async function loadBashScan(runId: string) {
  try {
    const records = await runsStore.getRunBashRecords(runId)
    if (currentRunId.value !== runId) return
    historyBashOffsets.clear()
    for (const record of records) {
      const parsed = parseStreamLogWindow([record.json])
      for (const entry of parsed.entries) if (entry.kind === 'tool') historyBashOffsets.set(entry.id, record.offset)
    }
    bashScanEntries.value = parseStreamLogWindow(records.map((r) => r.json)).entries
  } catch {
    if (currentRunId.value === runId) bashScanEntries.value = []
  }
}

// Whole-run scans per run, refreshed when a turn ends (what came in live is
// then on disk). A never-started run has nothing to scan.
watch(
  [currentRunId, () => transcriptRef.value?.turnsEnded.value ?? 0],
  ([id], prev) => {
    if (!prev || id !== prev[0]) {
      toolScanEntries.value = []
      bashScanEntries.value = []
      historyBashOffsets.clear()
    }
    if (!id || runsStore.runs.find((r) => r.id === id)?.status === 'fetched') return
    void loadToolScan(id)
    void loadBashScan(id)
  },
  { immediate: true },
)

/** Whole-run tool entries: the scan, with the calls that came in live since. */
function withLiveTools(scan: StreamEntry[]): StreamEntry[] {
  const live = transcriptRef.value?.liveTools() ?? []
  if (!live.length) return scan
  const ids = new Set(live.map((e) => (e.kind === 'tool' ? e.id : '')))
  return [...scan.filter((e) => e.kind !== 'tool' || !ids.has(e.id)), ...live]
}

// Load the window just older than what's on screen and prepend it, preserving
// the viewport: older entries push everything down, so bump scrollTop by exactly
// the height they added (measured across the next frame) and the content the
// user was reading stays put. The bump applies to the scrollTop of THAT frame,
// not the one read before the fetch: a position restored meanwhile (reopening
// the session starts at the top, which kicks off this load) must not be undone.
// Resolves once the bump has been applied.
async function showEarlierHistory() {
  const tr = transcriptRef.value
  if (!tr || !tr.hasOlder.value || tr.loadingMore.value) return
  const beforeHeight = convEl.value?.scrollHeight ?? 0
  const before = tr.entries.value.length
  await tr.loadOlder()
  if (transcriptRef.value !== tr || tr.entries.value.length === before) return
  await nextTick()
  await new Promise<void>((resolve) => requestAnimationFrame(() => {
    const e = convEl.value
    if (e) e.scrollTop += e.scrollHeight - beforeHeight
    resolve()
  }))
}

// Append the next window of newer records below the loaded ones — the mirror of
// `showEarlierHistory`, once the window sits mid-log (after a jump). New
// content lands below the viewport, so no scroll compensation is required.
async function showLaterHistory() {
  await transcriptRef.value?.loadNewer()
}

// Replace the loaded window with a fresh one starting at a byte offset (the start
// of a prompt record, from the whole-session scan): one forward read instead of
// paging back from the tail. `seq` is that prompt's index in the session.
async function jumpToHistoryOffset(offset: number, seq = 0) {
  follow.onUserScrollUp() // navigating to a specific offset ends follow
  jumpGuard.allow()
  scrollMemory.noteTail() // the window opened there may not hold the end
  const tr = transcriptRef.value
  if (!tr) return
  await tr.jumpTo(offset, seq)
  // The programmatic scroll that follows sits at the very top → would trip the
  // scroll-up auto-loader; hold it off briefly.
  historyAutoLoadBlockedUntil = Date.now() + 500
}

const inputContent = ref<string>('')
const inputContentRunId = ref<string | null>(null)
const inputContentError = ref<string | null>(null)
const inputContentLoading = ref(false)

const currentRun = computed(() => runsStore.runs.find(r => r.id === currentRunId.value))

const currentIsSession = computed(() => currentRun.value?.run_type === 'session')

// effectiveEngine is now a computed from currentRun.engine — no extra sync needed.

// The focused run's light live state (status, prompts, unread mark) is owned
// by the liveRuns store, which follows every run app-wide.
const session = computed(() => currentRunId.value ? live.get(currentRunId.value) : undefined)
// Viewing a run acknowledges its "run finished" (unread) mark on the Dashboard.
// Fires when the focused run changes and when it finishes while on screen.
watch(
  [currentRunId, () => session.value?.notifyDone],
  () => {
    if (currentRunId.value && session.value?.notifyDone) live.markSeen(currentRunId.value)
  },
  { immediate: true },
)
// Context-window meter state for the focused run, as its transcript knows it
// (its log, then its live events).
const contextTokens = computed(() => tMeta.value?.contextTokens ?? 0)
const contextModel = computed(() =>
  // `system.init` drops the `[1m]` suffix; re-attach it from the effective model
  // so 1M-context runs resolve to 1M rather than 200K.
  mergeContextModel(
    tMeta.value?.model ?? currentRun.value?.engine ?? null,
    selectContextModel(currentStatus.value, currentRun.value?.model, pinnedModel.value, globalDefaultModel.value),
  ),
)
// Model shown on the composer's run-settings badge: the live model when known,
// else the pinned model, else the run's last-used model, else the settings default.
// Apply mergeContextModel so a 1M-context run shows "… 1M" instead of the base name.
const composerModelLabel = computed(() => {
  const reported = tMeta.value?.model || pinnedModel.value || currentRun.value?.model || globalDefaultModel.value || null
  const selected = selectContextModel(currentStatus.value, currentRun.value?.model, pinnedModel.value, globalDefaultModel.value)
  return mergeContextModel(reported, selected) || ''
})
const contextRateLimit = computed(() => tMeta.value?.rateLimit ?? null)
// Prefer the live session's status, fall back to the persisted run row.
const currentStatus = computed(() => (currentRunId.value ? live.statusOf(currentRunId.value) : undefined) ?? currentRun.value?.status ?? 'idle')
const currentSessionId = computed(() => tMeta.value?.sessionId || currentRun.value?.session_id || null)

// A finished run on screen has been seen: the Host's read state clears its
// unread dot on the Remote Control Inbox (every device). The backend only
// counts it while the user is actually at the desktop. Checked when the run
// finishes (after a beat, so its finish is stored first), when another run
// opens, and when the window comes back to the front.
const SEEN_DELAY_MS = 1500
let seenTimer: ReturnType<typeof setTimeout> | null = null
function markSeenSoon() {
  if (seenTimer) clearTimeout(seenTimer)
  seenTimer = setTimeout(() => {
    seenTimer = null
    const runId = currentRunId.value
    if (!runId || currentStatus.value === 'running' || document.visibilityState !== 'visible') return
    invoke('mark_run_seen', { runId })
      .then(() => {
        // Its History row stops reading as unread once it is off screen.
        const row = runsStore.runs.find((r) => r.id === runId)
        if (row) row.unread = false
      })
      .catch(() => { /* best effort */ })
  }, SEEN_DELAY_MS)
}
watch([currentRunId, currentStatus], markSeenSoon, { immediate: true })
window.addEventListener('focus', markSeenSoon)
onBeforeUnmount(() => {
  window.removeEventListener('focus', markSeenSoon)
  if (seenTimer) clearTimeout(seenTimer)
})

// ── Conductor ──────────────────────────────────────────────────────────────
// A conductor is just this session that also drives worker runs. When the open
// run is one, we show the worker sidebar. The conductor store tracks the worker
// tree event-driven (membership + timeline); per-worker *status* comes live from
// the `liveRuns` store, so a worker flipping running→done updates instantly
// without any backend round-trip.
const isConductor = computed(() => !!conductorStore.detail?.session)
const conductorWorkers = computed(() =>
  (conductorStore.detail?.workers ?? []).map((w) => ({
    ...w,
    // Prefer the live status (from run:activated/run:done events, or the final
    // one remembered once its light state was let go); fall back to the
    // spawn-time snapshot only for workers liveRuns never saw.
    status: live.statusOf(w.worker_id) ?? w.status,
  })),
)
// Bulk engine/model/account for every worker of this conductor (the worker
// panel's ⋯ menu opens WorkerBulkSettingsModal, which applies + reports).
const workerSettingsOpen = ref(false)
async function onWorkerSettingsApplied() {
  await Promise.all([conductorStore.refreshDetail(), runsStore.refreshMeta(projectId.value)])
}
// The conductor's concurrent-worker cap (set at launch, editable live from the
// sidebar header). Shown next to the live worker count so the user sees headroom
// at a glance. (Distinct from `conductorMaxWorkers`, the launch default applied
// when a fresh session sends its first message.)
const conductorWorkerCap = computed(() => conductorStore.detail?.session?.max_workers ?? 0)
// The conductor the worker panel is anchored to for the open run: the run itself
// when it's a conductor, otherwise its parent conductor when the open run is a
// worker (so viewing a worker in-place keeps the panel + its sibling list alive).
// Falls back to the run's own id for ordinary sessions (store self-clears those).
const conductorAnchorId = computed<string | null>(() => {
  const id = currentRunId.value
  if (!id) return null
  const meta = runsStore.runMeta.get(id) ?? runsStore.runs.find((r) => r.id === id)
  return meta?.conductor_run_id ?? id
})
// The worker count also reads the run list (stable across session switches),
// so the side panel's default doesn't flip while the new detail is loading.
const anchorWorkerCount = computed(() => {
  const id = conductorAnchorId.value
  const fromRuns = id ? runsStore.runs.filter((r) => r.conductor_run_id === id).length : 0
  return Math.max(conductorWorkers.value.length, fromRuns)
})

// Conductor ids that currently have at least one worker streaming. A conductor's
// own status can be 'done' (it finished planning) while its workers keep running,
// so we surface the running state on the parent row too — its icon stays the live
// spinner until every worker settles. Worker status comes live from liveRuns,
// falling back to the DB snapshot for workers liveRuns isn't tracking.
const conductorIdsWithRunningWorker = computed(() => {
  const ids = new Set<string>()
  for (const r of runsStore.runs) {
    if (!r.conductor_run_id) continue
    const status = live.statusOf(r.id) ?? r.status
    if (status === 'running') ids.add(r.conductor_run_id)
  }
  return ids
})

// ── Worker-cap editing (sidebar header) ─────────────────────────────────────
// Two states share one editor:
//  • pre-launch (a fresh session / issue / PR not yet started) — the cap edits the
//    local `conductorMaxWorkers` ref that seeds the launch; no backend row exists.
//  • running/finished conductor — the cap is raised/lowered live: the backend
//    clamps to [1,100], persists it, and the next session_spawn enforces it.
// The draft is a separate ref so the 2s detail poll can't clobber it mid-edit.
const savingWorkerCap = ref(false)
/** The ⋯ menu's −/+ stepper: shown at once, applied once the clicks settle. */
const workerCapDraft = ref(0)
const workerCapPending = ref(false)
let workerCapTimer: ReturnType<typeof setTimeout> | null = null
const shownWorkerCap = computed(() => (workerCapPending.value ? workerCapDraft.value : effectiveWorkerCap.value))
function stepWorkerCap(delta: number) {
  workerCapDraft.value = Math.min(100, Math.max(1, (shownWorkerCap.value || 1) + delta))
  workerCapPending.value = true
  if (workerCapTimer) clearTimeout(workerCapTimer)
  workerCapTimer = setTimeout(() => {
    workerCapTimer = null
    void applyWorkerCap(workerCapDraft.value)
  }, 400)
}
async function applyWorkerCap(next: number) {
  try {
    // Pre-launch conductor: no session row yet, so just remember the launch cap.
    if (!isConductor.value) {
      conductorMaxWorkers.value = next
      return
    }
    // Target the anchored conductor — the open run may be one of its workers.
    const id = conductorStore.selectedId
    if (!id || next === conductorWorkerCap.value) return
    savingWorkerCap.value = true
    try {
      await conductorStore.setMaxWorkers(id, next)
    } catch (e) {
      toast.error(t('conductor.setMaxWorkersFailed', { error: String(e) }))
    } finally {
      savingWorkerCap.value = false
    }
  } finally {
    if (!workerCapTimer) workerCapPending.value = false
  }
}

// Every session is a conductor: any fetched (never-started) run — a fresh
// session or a fetched issue/PR — launches through conductorStore.start on its
// first message. `conductorMaxWorkers` is the launch-time cap, editable from the
// worker sidebar before the goal is sent.
const conductorMaxWorkers = ref(10)

// The OPEN run is a pre-launch conductor. We surface the worker sidebar in this
// state too so the user can set the worker limit BEFORE sending the goal.
const pendingConductor = computed(
  () => !!currentRunId.value && !isConductor.value && currentStatus.value === 'fetched',
)
// Show the worker sidebar for a live conductor OR a pending (pre-launch) one.
const showWorkerPanel = computed(() => isConductor.value || pendingConductor.value)
// Cap shown/edited in the header: the persisted live cap once launched, else the
// local launch-time ref.
const effectiveWorkerCap = computed(() =>
  isConductor.value ? conductorWorkerCap.value : conductorMaxWorkers.value,
)

// Point the conductor store at the conductor anchoring the open run (itself if it
// IS a conductor, else its parent conductor when viewing a worker in-place); it
// self-clears when the run is a normal session. Watching the anchor — not the raw
// run id — means hopping between a conductor's workers keeps the same panel.
watch(conductorAnchorId, (id) => {
  void conductorStore.select(id ?? null)
}, { immediate: true })
// Keep worker permission prompts flowing: listen to each running worker so its
// queue populates (and the sidebar's ⚠ flag lights up) even before it's opened.
watch(conductorWorkers, (ws) => {
  for (const w of ws) {
    if (w.status === 'running') {
      void live.startListening(w.worker_id, projectId.value)
    }
  }
}, { immediate: true })

// Sidebar/label text for a run: its title when set (sessions, or a PR inbox
// review titled with its author); otherwise the issue/PR's own title, else "#N".
function runLabel(run: RunRecord): string {
  if (run.title?.trim()) return run.title.trim()
  if (run.run_type === 'session') return t('run.labelSession')
  if (run.ref_title?.trim()) return run.ref_title.trim()
  return `${run.run_type === 'analyze_issue' ? t('run.labelIssue') : t('run.labelPr')} #${run.ref_number}`
}

// "owner/repo" of an issue/PR run's repository, or null when unknown.
function runRepoSlug(run: RunRecord): string | null {
  const repo = run.repo_id ? repos.value.find(r => r.id === run.repo_id) : undefined
  return repo ? repoSlug(repo) : null
}

// Identity line "owner/repo #N · @author" for issue/PR runs (null for sessions),
// so reviews across many repos are told apart at a glance.
function runRefText(run: RunRecord): string | null {
  return runRefLine(run, runRepoSlug(run), runLabel(run))
}


// A run is "running" for display when it is streaming itself, or when any of
// its workers is still streaming.
function runIsRunning(run: RunRecord): boolean {
  if (run.status === 'running') return true
  return conductorIdsWithRunningWorker.value.has(run.id)
}

// History rows read like the Dashboard's: a tile for the KIND of session on the
// left (session / PR / issue / conductor), the STATUS as a dot on the right.
function runKind(run: RunRecord) {
  return historyType({ runType: run.run_type, workerCount: runWorkerCount(run) })
}

/** The status dot: running (pulsing) · done · failed · cancelled · interrupted · draft (never ran / only fetched). */
function runDot(run: RunRecord): 'running' | 'done' | 'failed' | 'cancelled' | 'interrupted' | 'draft' {
  if (runIsRunning(run)) return 'running'
  if (run.status === 'done' || run.status === 'failed' || run.status === 'cancelled' || run.status === 'interrupted') return run.status
  return 'draft'
}

/** Account of the row's second line: the Claude account, else the engine for Codex. */
function runAccountText(run: RunRecord): string {
  return runClaudeAccountLabel(run) || (run.engine === 'codex' ? t('dashboard.engine.codex') : '')
}

/** Clock for the relative times, ticking every 30 s while the window is visible. */
const nowTick = ref(Date.now())
const stopNowTimer = visibleInterval(() => (nowTick.value = Date.now()), 30_000)
onBeforeUnmount(stopNowTimer)

/** "5 minutes ago" / "yesterday" / a date — the Dashboard History's wording. */
function runAgo(run: RunRecord): string {
  const a = historyAgo(runActivityAt(run), nowTick.value)
  if (!a) return ''
  return a.key === 'date' ? a.date : t(`dashboard.history.ago.${a.key}`, { n: a.n }, a.n)
}

/**
 * Finished since the user last saw it (`seen_at`) — never the run on screen,
 * which `markSeenSoon` is about to mark seen.
 */
function runIsUnread(run: RunRecord): boolean {
  return !!run.unread && !runIsRunning(run) && run.id !== currentRunId.value
}

// Tooltip for the History-row status dot.
function runStatusTitle(run: RunRecord): string {
  if (runIsRunning(run)) return t('common.status.running')
  if (run.status === 'fetched' && run.run_type === 'session') return t('common.status.draft')
  return t(`common.status.${run.status}`)
}

// Worker count per conductor, from the flat run list (workers carry
// conductor_run_id). Drives the "⎇N" badge on History rows; 0 hides it.
const workerCountByConductor = computed(() => {
  const counts = new Map<string, number>()
  for (const r of runsStore.runs) {
    if (!r.conductor_run_id) continue
    counts.set(r.conductor_run_id, (counts.get(r.conductor_run_id) ?? 0) + 1)
  }
  return counts
})
function runWorkerCount(run: RunRecord): number {
  return workerCountByConductor.value.get(run.id) ?? 0
}


// Compact model id for dense rows: drop a leading "claude-" (the account badge
// already implies Claude); the full id stays in the tooltip.
function runModelShort(run: RunRecord): string {
  return shortModelId(runModelLabel(run))
}

// "account · model" line for compact/dense rows ('' for an unstarted session).
function runAccountModelLine(run: RunRecord, short = true): string {
  if (!runStarted(run)) return ''
  const model = short ? runModelShort(run) : runModelLabel(run)
  const acc = runClaudeAccountLabel(run)
  return acc ? `${acc} · ${model}` : model
}

// Relative age for compact/dense rows: "now", "5m", "2h", "3d", "2w", then
// months/years. The full timestamp lives in the tooltip.
function runRelativeTime(iso: string): string {
  return relativeAge(iso, t('run.relNow'))
}

// Dense rows fold everything not on the single line into the row tooltip.
function runDenseTooltip(run: RunRecord): string {
  const parts = [runLabel(run)]
  const ref = runRefText(run)
  if (ref) parts.push(ref)
  const meta = runAccountModelLine(run, false)
  if (meta) parts.push(meta)
  parts.push(runTimestamp(runActivityAt(run)))
  return parts.join('\n')
}

// History row: which Claude account this run used. Only Claude runs record an
// account id (Codex has no per-run account), so we return a label just for
// engine 'claude' with a matching, known account — otherwise '' (no badge).
// Legacy runs with no run-level account fall back to the global ~/.claude, so
// they intentionally show nothing rather than a guessed account.
function runClaudeAccountLabel(run: RunRecord): string {
  if (run.engine !== 'claude' || !run.claude_account_id) return ''
  const acc = claudeStore.accounts.find((a) => a.id === run.claude_account_id)
  return acc ? acc.label : ''
}

// History row: the model this run runs on. Prefer the persisted per-run model
// (resolved at start/resume); fall back to the engine name for runs that never
// started or predate model persistence, so the badge is never empty.
function runModelLabel(run: RunRecord): string {
  return run.model || run.engine
}

// A freshly created session that was never run (status 'fetched', `started_at`
// still null) has no real model/account/activity yet — only `created_at`.
// Showing the engine name as a model and a "last activity" that is really the
// creation time reads as wrong. So for an unstarted session the meta block is
// made `invisible` (kept in the layout, so the row stays the same height as a
// full one) rather than removed. `started_at` is set the moment a run begins,
// so it is the clean signal that there is real info worth showing.
function runStarted(run: RunRecord): boolean {
  return !!run.started_at
}

// History row timestamp: date + time, so runs from the same day stay
// distinguishable. Falls back to the raw string if the date can't be parsed.
// Fed with `runActivityAt(run)` — the same value the list sorts by, so the
// printed time always explains the row's position.
function runTimestamp(iso: string): string {
  return formatRunTimestamp(iso)
}

// ── History search ────────────────────────────────────────────────────────
// Free-text filter over the History list. Matching is done on what the row
// actually shows (title/label, engine, status, issue/PR number) so whatever the
// user reads in the list is also what they can type to find it again.
const sessionSearch = ref('')

// ── History filter menu ──────────────────────────────────────────────────
// The status filter (and the density above) behind the search box's sliders
// button, plus the "N waiting" quick filter in the header (lib/runHistoryView).
const historyStatus = ref<RunHistoryStatus>('')
function runHistoryFlags(run: RunRecord): RunHistoryFlags {
  return { waiting: !!pendingRequest(run.id), unread: runIsUnread(run), running: runIsRunning(run) }
}
/** Per-status counts over the listed (non-worker) sessions. */
const historyCounts = computed(() =>
  runHistoryStatusCounts(runsStore.runs.filter((r) => !r.conductor_run_id).map(runHistoryFlags)),
)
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
const historyView = computed(() => ({ status: historyStatus.value, density: historyDensity.value }))
const historyViewChanged = computed(() => runHistoryViewChanged(historyView.value))
const historyFilterParts = computed(() => runHistoryFilterSummary(historyView.value, historyStatusLabel))
function resetHistoryView() {
  const d = defaultRunHistoryView()
  historyStatus.value = d.status
  uiLayout.setListDensity(d.density)
}

const filteredRuns = computed(() => {
  const q = sessionSearch.value
  const status = historyStatus.value
  return runsStore.runs.filter((run) =>
    matchesRunHistoryStatus(status, runHistoryFlags(run)) &&
    matchesRunSearch(q, [
      runLabel(run),
      run.title,
      runRefText(run),
      run.ref_author,
      run.engine,
      run.status,
      run.run_type,
      run.ref_number != null ? `#${run.ref_number}` : '',
    ]),
  )
})

// ── History list ───────────────────────────────────────────────────────────
// Worker sessions (run.conductor_run_id set) NEVER appear in the History list —
// they live solely in the conductor's right-side worker panel. The History list
// therefore shows only conductors and ordinary sessions/issues/PRs, each row
// acting on its own run.id.
interface DisplayRun {
  run: RunRecord
}

// Flat view of `filteredRuns` with every worker filtered out (both workers
// nested under a listed conductor and orphan workers whose conductor isn't
// listed). Top-level order follows the store's sort.
const displayRuns = computed<DisplayRun[]>(() => {
  const out: DisplayRun[] = []
  for (const run of filteredRuns.value) {
    if (run.conductor_run_id) continue
    out.push({ run })
  }
  return out
})

// Ids of conductors the user has protected. Protection cascades to their
// workers for "Clear all" (the bulk cleanup keeps them), so we badge those
// workers too even though their own `protected` flag stays false — they remain
// individually deletable.
const protectedConductorIds = computed(
  () =>
    new Set(
      runsStore.runs
        .filter((r) => r.role === 'conductor' && r.protected)
        .map((r) => r.id),
    ),
)
function isProtectedByConductor(run: RunRecord): boolean {
  return (
    !run.protected &&
    run.conductor_run_id != null &&
    protectedConductorIds.value.has(run.conductor_run_id)
  )
}

// A run awaiting a permission / question response (front of its live queue), or
// undefined. Drives the animated attention icon in the History list so the user
// knows which run needs them without a floating toast.
function pendingRequest(runId: string) {
  return live.get(runId)?.permissionQueue[0]
}

// What a History row shows (components/run/RunHistoryRow), from the helpers above.
function historyRow(run: RunRecord): RunHistoryRowView {
  const pending = pendingRequest(run.id)
  return {
    id: run.id,
    label: runLabel(run),
    kind: runKind(run),
    unread: runIsUnread(run),
    pinned: !!run.pinned,
    protected: !!run.protected,
    protectedByConductor: isProtectedByConductor(run),
    worktreeBranch: run.worktree_branch ?? null,
    refText: runRefText(run),
    workerCount: runWorkerCount(run),
    started: runStarted(run),
    accountText: runAccountText(run),
    modelShort: runModelShort(run),
    accountModelLine: runAccountModelLine(run, false),
    timestamp: runTimestamp(runActivityAt(run)),
    relativeTime: runRelativeTime(runActivityAt(run)),
    ago: runAgo(run),
    statusTitle: runStatusTitle(run),
    dot: runDot(run),
    pending: pending ? (pending.tool_name === 'AskUserQuestion' ? 'question' : 'permission') : null,
    denseTooltip: runDenseTooltip(run),
  }
}
// One stable array per change of what the rows read (runs, pending prompts, the
// 30 s clock…), so re-renders of the conversation don't re-render the rows.
const historyRows = computed(() => displayRuns.value.map(({ run }) => historyRow(run)))

// Build the GitHub URL for an issue/PR run, or null if we can't resolve the repo.
function runGithubUrl(run: RunRecord): string | null {
  if (run.run_type === 'session' || run.ref_number == null) return null
  const repo = repos.value.find(r => r.id === run.repo_id)
  if (!repo?.github_owner || !repo?.github_repo) return null
  const kind = run.run_type === 'analyze_issue' ? 'issues' : 'pull'
  return `https://github.com/${repo.github_owner}/${repo.github_repo}/${kind}/${run.ref_number}`
}

async function openRunInBrowser(run: RunRecord) {
  const url = runGithubUrl(run)
  if (url) await openUrl(url)
}

const { renderText, loadMarkdown } = useMarkdown()

// Entries the "files changed" list is derived from. It must reflect the WHOLE
// run, not the window currently on screen — otherwise a long conversation
// silently under-reports what it changed: the backend scans the log and
// returns the (pruned) tool records, and calls that came in live are added.
const mentionedFileEntries = computed(() => withLiveTools(toolScanEntries.value))
// Both derivations only read tool entries: re-run them when one changed, not
// on every streamed text delta, and hand the side panels the same array
// (identity) while nothing did.
const changedFilesOf = memoOnTools(changedFiles)
const sessionChangedFiles = computed(() => changedFilesOf(mentionedFileEntries.value))
// The Bash panel's commands: the run's own scan, which keeps the output
// `get_run_tool_records` strips, plus the calls that came in live.
const bashHistoryOf = memoOnTools((entries: readonly StreamEntry[], live: boolean) => bashHistory(entries, { live }))
const sessionBashCommands = computed(() =>
  bashHistoryOf(withLiveTools(bashScanEntries.value), currentStatus.value === 'running'),
)
// Something to show in the transcript pane (else the empty state).
const showConversation = computed(
  () => tHasStream.value || !!tLegacyText.value || tLoading.value || currentStatus.value === 'running',
)
// Split-pane state: percentage of the left (Content) column.
const splitContainerEl = ref<HTMLElement | null>(null)
const leftWidthPct = ref(50)
const isResizing = ref(false)

// Container for the AI Result column (left: AI result, right: optional content).
const resultSplitEl = ref<HTMLElement | null>(null)

// Panel visibility: the AI Result column is always on — issue/PR runs can pull
// the fetched Content in as a left split column via the header toggle. Sessions
// have no issue/PR content, so Content is never available for them.
const showContent = ref(false)
const canToggleContent = computed(() => !uiLayout.focusMode && !currentIsSession.value)
const contentVisible = computed(() => canToggleContent.value && showContent.value)
const showResizeHandle = computed(() => contentVisible.value)
// No run is selected AND the project has none — hide the Content / AI Result
// split entirely and show a single centered "No sessions yet" empty state.
const noSession = computed(() => !currentRunId.value && runsStore.runs.length === 0)
const contentWidth = computed(() => (showResizeHandle.value ? leftWidthPct.value + '%' : '100%'))
const resultWidth = computed(() => (showResizeHandle.value ? 100 - leftWidthPct.value + '%' : '100%'))

function startResize(e: MouseEvent) {
  e.preventDefault()
  isResizing.value = true
  document.body.style.cursor = 'col-resize'
  document.body.style.userSelect = 'none'
  window.addEventListener('mousemove', onResize)
  window.addEventListener('mouseup', stopResize)
}

function onResize(e: MouseEvent) {
  if (!splitContainerEl.value) return
  const rect = splitContainerEl.value.getBoundingClientRect()
  const pct = ((e.clientX - rect.left) / rect.width) * 100
  leftWidthPct.value = Math.max(20, Math.min(80, pct))
}

function stopResize() {
  isResizing.value = false
  document.body.style.cursor = ''
  document.body.style.userSelect = ''
  window.removeEventListener('mousemove', onResize)
  window.removeEventListener('mouseup', stopResize)
}

// Pre-stream logs render as Markdown.
const legacyHtml = computed(() => (tHasStream.value ? '' : renderText(tLegacyText.value)))

// Scroll behaviour: the output follows (stays pinned to the bottom) only while
// the user is in "follow mode" — enabled by opening a run at its latest output,
// sending a message or clicking the jump-to-latest button, disabled the moment
// the user scrolls up.  Switching to a different run resets follow to off.  A
// run ending does NOT stop follow, so the last streamed output stays readable
// without an extra click.
// A run opened where the reader just left it starts with follow off.
// See useFollowAfterSend (composable) + followScroll.ts (pure state machine).
const SCROLL_PIN_THRESHOLD = 80 // px from the bottom counted as "at bottom"

function isNearBottom(el: HTMLElement) {
  return el.scrollHeight - el.scrollTop - el.clientHeight <= SCROLL_PIN_THRESHOLD
}

function scrollOutputToBottom() {
  nextTick(() => {
    if (convEl.value) convEl.value.scrollTop = convEl.value.scrollHeight
  })
}

// The transcript scroller can be re-created while the same run stays on screen
// (the pane re-rendered by a layout branch).
// A new element starts at the top, so put it back where the reader was on the
// old one. In memory only, for the run on screen: this is not a reading
// position remembered across runs.
let lastPosition: { runId: string; top: number; atBottom: boolean } | null = null
function notePosition(el: HTMLElement | null) {
  const runId = currentRunId.value
  if (el && runId && el.scrollHeight > el.clientHeight) {
    lastPosition = { runId, top: el.scrollTop, atBottom: isNearBottom(el) }
  }
}
watch(
  convEl,
  (el, prev) => {
    const pos = lastPosition
    if (!el || el === prev || !pos || pos.runId !== currentRunId.value) return
    requestAnimationFrame(() => {
      // Already placed (opening a run scrolls to its end), or moved on.
      if (!el.isConnected || el.scrollTop > 0 || tLoading.value || currentRunId.value !== pos.runId) return
      el.scrollTop = pos.atBottom ? el.scrollHeight : pos.top
    })
  },
  { flush: 'post' },
)

// ── Jump between user prompts ───────────────────────────────────────────────
// In a long run, scrolling back to "where did I ask for this?" is a long drag
// past tool calls and assistant output. The user's own messages are the
// landmarks worth landing on, so they get their own navigation.
const turnScrollEl = convEl
const turnEntries = tEntries
const {
  turns: promptTurns,
  scrollToTurn,
  activeEntryIndex,
} = useTurnNavigator(turnScrollEl, turnEntries)

// The navigator must list EVERY prompt in the session, but the viewer only
// holds a window (the tail of the log), so `promptTurns` — derived from
// what's on screen — under-reports. `sessionTurns` is the whole-session list,
// scanned from the log in Rust and parsed with the SAME parser (see
// `loadSessionTurns`); empty until that resolves, when we fall back to the
// loaded turns.
type SessionTurn = { label: string; offset: number; ts?: number }
const sessionTurns = shallowRef<SessionTurn[]>([])

async function loadSessionTurns(runId: string) {
  try {
    const records = await runsStore.getRunUserRecords(runId)
    if (currentRunId.value !== runId) return
    // Feed the pruned user records through the SAME parser the main view uses,
    // one at a time, so compaction summaries / slash-command messages are
    // filtered identically — and tag each resulting prompt with the byte offset
    // of the record that produced it (for jump-to-offset). A real user prompt is
    // always the last entry pushed by its record, so identity-compare the tail.
    const state = createStreamState()
    const turns: SessionTurn[] = []
    let lastUser: StreamEntry | null = null
    for (const r of records) {
      try {
        applyStreamEvent(state, JSON.parse(r.json))
      } catch {
        continue
      }
      const last = state.entries[state.entries.length - 1]
      if (last && last.kind === 'user' && last !== lastUser) {
        lastUser = last
        turns.push({ label: turnLabel(last.text), offset: r.offset, ts: last.ts })
      }
    }
    sessionTurns.value = turns
  } catch {
    if (currentRunId.value === runId) sessionTurns.value = []
  }
}

// Rescan whenever the focused run changes (the persisted log; prompts sent
// since come in with the transcript, see `navTurns`).
watch(
  currentRunId,
  (id) => {
    sessionTurns.value = []
    if (id) void loadSessionTurns(id)
  },
  { immediate: true },
)
// A turn ended: its prompt is on disk now, so the scan can list it (and keep
// listing it once the reader jumps to a window that doesn't hold it).
watch(
  () => transcriptRef.value?.turnsEnded.value ?? 0,
  (n, prev) => {
    const id = currentRunId.value
    if (id && n > (prev ?? 0)) void loadSessionTurns(id)
  },
)

// Session-prompt index of the loaded window's first turn, as far as the scan
// knows: the scanned prompts whose record starts before the window's top byte.
// Exact however stale the scan is (prompts sent since it ran all sit below the
// window's top). Null before the scan resolves or while the top is unknown.
const scanTurnOffset = computed<number | null>(() => {
  const scan = sessionTurns.value
  const top = transcriptRef.value?.windowTop.value
  if (!scan.length || top == null) return null
  return promptsBefore(scan, top)
})

// The list that actually drives the navigator: the whole-session scan plus the
// loaded prompts it doesn't have yet (sent since it ran — without them every
// later row would point one prompt too far). Before the scan, the loaded turns.
const loadedNavTurns = computed<{ label: string; offset?: number; ts?: number }[]>((prev) =>
  stableList(
    prev,
    promptTurns.value.map((t) => {
      const e = turnEntries.value[t.entryIndex]
      return { label: t.label, ts: e?.kind === 'user' ? e.ts : undefined }
    }),
    (a, b) => a.label === b.label && a.ts === b.ts && a.offset === b.offset,
  ),
)
const navTurns = computed<{ label: string; offset?: number; ts?: number }[]>(() => {
  const scan = sessionTurns.value
  const loaded = loadedNavTurns.value
  const at = scanTurnOffset.value
  if (at === null) return scan.length > 0 && scan.length >= loaded.length ? scan : loaded
  const known = scan.length - at // loaded prompts the scan already lists
  return known >= loaded.length ? scan : [...scan, ...loaded.slice(Math.max(0, known))]
})

// Session-prompt index of the loaded window's first turn. Placed by byte offset
// against the scan when possible. Otherwise: while more content remains BELOW
// (a mid-file window, i.e. after a jump), that index is tracked explicitly in
// `firstLoadedSeq`; else the window reaches the end, so the loaded turns are the
// tail — a plain suffix of the full list.
const loadedTurnOffset = computed(() => {
  if (scanTurnOffset.value !== null) return scanTurnOffset.value
  return tHasNewer.value
    ? (transcriptRef.value?.firstLoadedSeq.value ?? 0)
    : Math.max(0, navTurns.value.length - promptTurns.value.length)
})

// Where the reader was in each session, for coming back to it shortly after
// (anchored on these same prompt landmarks; see `landRun`).
const scrollMemory = useScrollMemory({
  runId: memRunId,
  projectId: memProjectId,
  scrollEl: turnScrollEl,
  turns: promptTurns,
  loadedTurnOffset,
  navTurns,
  activeEntryIndex,
  turnTs: (entryIndex) => {
    const e = turnEntries.value[entryIndex]
    return e?.kind === 'user' ? e.ts : undefined
  },
  reachesEnd: () => !tHasNewer.value,
  isNearBottom,
  isReady: () => !tLoading.value && (tEntries.value.length > 0 || !!tLegacyText.value),
  tail: () => {
    if (tHasNewer.value) return null
    return tHasStream.value ? tailMark(tEntries.value) : tLegacyText.value ? `legacy:${tLegacyText.value.length}` : null
  },
  isWaiting: () => !!(currentRunId.value && pendingRequest(currentRunId.value)),
  jumpTo: async (seq, offset) => {
    if (tHasStream.value) await jumpToHistoryOffset(offset, seq)
  },
  loadOlder: async () => {
    // An auto-load may already be in flight: let it land first.
    for (let i = 0; i < 100 && tLoadingMore.value; i++) await new Promise((r) => setTimeout(r, 30))
    if (!tHasOlder.value || tLoadingMore.value) return false
    const before = tEntries.value.length
    await showEarlierHistory()
    return tEntries.value.length > before
  },
})

// One landmark is nothing to navigate between, and the legacy (non-stream)
// renderer has no turn markers to walk.
const showTurnNav = computed(
  () =>
    navTurns.value.length > 1 &&
    !!turnScrollEl.value &&
    tHasStream.value,
)

// Which prompt (as an index into the full `navTurns`) the reader is parked on,
// marked in the Messages panel. Resolved when the panel opens, after a jump and
// once scrolling settles while the panel is open — never per scroll frame:
// that would read every turn's layout on every scroll, which is exactly the
// cost the output pane works to avoid.
const activeTurnSeq = ref(-1)
function loadedTurnIndexOf(entryIndex: number): number {
  return promptTurns.value.findIndex((t) => t.entryIndex === entryIndex)
}
// Full-list index of the turn currently at the top, or -1 when above the first
// loaded one.
function activeSessionSeq(): number {
  const li = loadedTurnIndexOf(activeEntryIndex())
  return li < 0 ? -1 : loadedTurnOffset.value + li
}
function refreshActiveTurn() {
  activeTurnSeq.value = activeSessionSeq()
}

function goToTurn(entryIndex: number, smooth = false) {
  scrollToTurn(entryIndex, smooth)
  const li = loadedTurnIndexOf(entryIndex)
  if (li >= 0) activeTurnSeq.value = loadedTurnOffset.value + li
}

// Jump to a prompt by its position in the WHOLE session. `smooth` glides to the
// landing — used for an explicit pick from the list; prev/next step instantly so
// rapid presses stay snappy.
async function jumpToSessionTurn(seq: number, smooth = false) {
  if (seq < 0 || seq >= navTurns.value.length) return
  follow.onUserScrollUp() // navigating to a specific prompt ends follow
  jumpGuard.allow()

  // Already in the loaded window → just scroll, no reload.
  const localIfLoaded = seq - loadedTurnOffset.value
  if (localIfLoaded >= 0 && localIfLoaded < promptTurns.value.length) {
    goToTurn(promptTurns.value[localIfLoaded].entryIndex, smooth)
    return
  }

  // We know the prompt's byte offset → load a fresh window right there in one
  // read, then land on it (now the window's first turn).
  const offset = navTurns.value[seq]?.offset
  if (typeof offset === 'number') {
    await jumpToHistoryOffset(offset, seq)
    await nextTick()
    await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()))
    const turn = promptTurns.value[seq - loadedTurnOffset.value]
    if (turn) goToTurn(turn.entryIndex, smooth)
    return
  }

  // Fallback (offset not scanned yet): page backwards until the target is in,
  // then scroll.
  let guard = 0
  while (seq < loadedTurnOffset.value && tHasOlder.value && !tLoadingMore.value && guard < 500) {
    await showEarlierHistory()
    guard++
  }
  await nextTick()
  await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()))
  const turn = promptTurns.value[seq - loadedTurnOffset.value]
  if (turn) goToTurn(turn.entryIndex, smooth)
}

// -1 means the reader is above the first loaded turn — prev steps to the one
// just before the loaded window, next to its first.
function prevTurnTarget(cur: number): number {
  return cur < 0 ? loadedTurnOffset.value - 1 : cur - 1
}
function nextTurnTarget(cur: number): number {
  return cur < 0 ? loadedTurnOffset.value : cur + 1
}

function prevTurn() {
  const target = prevTurnTarget(activeSessionSeq())
  if (target >= 0) void jumpToSessionTurn(target)
}

function nextTurn() {
  const target = nextTurnTarget(activeSessionSeq())
  if (target < navTurns.value.length) void jumpToSessionTurn(target)
}

// ⌘/Ctrl+⌥+↑/↓. The bare arrows — and their plain ⌘ or ⌥ variants — all move the
// caret inside the composer's textarea, so the shortcut takes the one
// combination both macOS and the text field leave free.
function onTurnNavKey(e: KeyboardEvent) {
  if (!(e.metaKey || e.ctrlKey) || !e.altKey) return
  if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return
  if (!showTurnNav.value) return
  e.preventDefault()
  if (e.key === 'ArrowUp') prevTurn()
  else nextTurn()
}

// ── Side panels ─────────────────────────────────────────────────────────────
// The strip on the run view's right edge: one icon button per panel, ONE panel
// open at a time. The open panel is a global, persisted choice (uiLayout);
// before the user ever picks one, Worker opens for a session that has workers.
// While the body is narrow the panel floats over the chat, starts closed and
// its open state isn't remembered.
const sideOverlay = ref<string | null>(null)
watch(bodyNarrow, () => {
  sideOverlay.value = null
})
const WORKER_PANEL = markRaw(WorkerSidePanel)
const MESSAGES_PANEL = markRaw(MessagesSidePanel)
const FILES_PANEL = markRaw(FilesSidePanel)
const BASH_PANEL = markRaw(BashSidePanel)
// Messages / Changed files / Bash follow the run on screen — the session
// itself or the worker opened in its place.
const sidePanelSession = computed(() => (currentRun.value ? runLabel(currentRun.value) : null))
const sidePanels = computed<SidePanelDef[]>(() => {
  const panels: SidePanelDef[] = []
  if (showWorkerPanel.value) {
    panels.push({
      id: 'workers',
      labelKey: 'sidePanels.workers.name',
      icon: Network,
      count: conductorWorkers.value.length,
      alert: conductorWorkers.value.some((w) => w.status === 'failed' || w.status === 'error' || w.status === 'errored'),
      component: WORKER_PANEL,
      props: {
        workers: conductorWorkers.value,
        activeWorkerId: currentRunId.value,
        conductorRunId: conductorStore.selectedId,
        cap: shownWorkerCap.value,
        savingCap: savingWorkerCap.value,
        preLaunch: pendingConductor.value,
      },
      on: {
        openSession: (id: string) => void openSession(id),
        backToConductor: () => void openSession(conductorStore.selectedId ?? ''),
        menu: openWorkerMenu,
        stepCap: stepWorkerCap,
        openSettings: () => {
          workerSettingsOpen.value = true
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
      canPrev: showTurnNav.value && prevTurnTarget(activeTurnSeq.value) >= 0,
      canNext: showTurnNav.value && nextTurnTarget(activeTurnSeq.value) < turns.length,
      session: sidePanelSession.value,
    },
    on: {
      jump: (seq: number) => void jumpToSessionTurn(seq, true),
      prev: prevTurn,
      next: nextTurn,
    },
  })
  panels.push({
    id: 'files',
    labelKey: 'sidePanels.files.name',
    icon: FilePen,
    count: sessionChangedFiles.value.length,
    component: FILES_PANEL,
    props: { files: sessionChangedFiles.value, session: sidePanelSession.value },
    on: { openFile: (path: string) => openFile(path) },
  })
  const bash = sessionBashCommands.value
  panels.push({
    id: 'bash',
    labelKey: 'sidePanels.bash.name',
    icon: SquareTerminal,
    count: bash.length,
    alert: bash.some((c) => c.status === 'failed'),
    component: BASH_PANEL,
    props: {
      commands: bash,
      runId: currentRunId.value,
      persisted: !tLive.value,
      fetchToolResult: (runId: string, toolId: string) => runsStore.getRunToolResult(runId, toolId),
    },
    on: { openFile: (path: string, line: number) => openFile(path, line), showInChat: (id: string) => void showToolInChat(id) },
  })
  return panels
})
const sidePanelOpenId = computed<string | null>(() => {
  let id: string | null
  if (bodyNarrow.value) id = sideOverlay.value
  else {
    const chosen = uiLayout.sidePanel
    if (chosen === undefined) id = showWorkerPanel.value && anchorWorkerCount.value > 0 ? 'workers' : null
    else id = chosen === 'none' ? null : chosen
  }
  return id && sidePanels.value.some((p) => p.id === id) ? id : null
})
function setSidePanel(id: string | null) {
  if (bodyNarrow.value) sideOverlay.value = id
  else uiLayout.setSidePanel(id)
}

// Keep the Messages panel's highlight on the prompt in view: on open, when the
// prompt list changes, and once scrolling settles.
watch(
  () => [sidePanelOpenId.value === 'messages', navTurns.value.length, turnScrollEl.value] as const,
  async ([open]) => {
    if (!open) return
    await nextTick()
    refreshActiveTurn()
  },
)
let turnScrollTimer: ReturnType<typeof setTimeout> | null = null
function onTurnScrollSettle() {
  if (sidePanelOpenId.value !== 'messages') return
  if (turnScrollTimer) clearTimeout(turnScrollTimer)
  turnScrollTimer = setTimeout(() => {
    turnScrollTimer = null
    refreshActiveTurn()
  }, 150)
}
watch(turnScrollEl, (el, prev) => {
  prev?.removeEventListener('scroll', onTurnScrollSettle)
  el?.addEventListener('scroll', onTurnScrollSettle, { passive: true })
}, { immediate: true })
onBeforeUnmount(() => {
  turnScrollEl.value?.removeEventListener('scroll', onTurnScrollSettle)
  if (turnScrollTimer) clearTimeout(turnScrollTimer)
})

// Bash panel → "Show in chat": scroll the chat to that tool step and flash it.
// A persisted run jumps directly to the tool record outside the loaded window.
const TOOL_FLASH = ['ring-2', 'ring-primary/40', 'rounded-md']
async function showToolInChat(toolId: string) {
  follow.onUserScrollUp() // jumping to a specific tool ends follow
  jumpGuard.allow()
  const find = () =>
    turnScrollEl.value?.querySelector<HTMLElement>(`[data-tool-id="${CSS.escape(toolId)}"]`) ?? null
  const runId = currentRunId.value
  let el = find()
  if (!el) {
    const offset = historyBashOffsets.get(toolId)
    if (offset !== undefined) {
      await jumpToHistoryOffset(offset)
      if (currentRunId.value !== runId) return
      await nextTick()
      if (currentRunId.value !== runId) return
      el = find()
    }
  }
  if (currentRunId.value !== runId) return
  if (!el) {
    toast.info(t('sidePanels.bash.notInChat'))
    return
  }
  const reduce = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
  el.scrollIntoView({ block: 'center', behavior: reduce ? 'auto' : 'smooth' })
  const target = el
  target.classList.add(...TOOL_FLASH)
  setTimeout(() => target.classList.remove(...TOOL_FLASH), 1200)
}

// ── Translate selection ─────────────────────────────────────────────────────
// Drag-selecting text inside the AI-result output (live or history) surfaces a
// small floating "Dịch" button; clicking it opens a TranslatePopover that calls
// the one-shot `translate_text` backend command. Detection is a window mouseup
// listener that checks the selection lands inside the output/history container.
const translateTrigger = ref<{ text: string; x: number; y: number } | null>(null)
const activeTranslation = ref<{ text: string; x: number; y: number } | null>(null)
const defaultTranslateLang = computed(() => appSettings.settings?.translate_target_lang || 'vi')

function clearTranslateTrigger() {
  translateTrigger.value = null
}

// Auto-load the history window as the reader approaches either edge: older
// records when near the top, newer ones when near the bottom. Held off briefly
// right after a jump (the programmatic scroll would otherwise instantly prepend).
const HISTORY_SCROLL_MARGIN = 400
// Whether the transcript is scrolled up from its end — shows the
// jump-to-latest button; also kept as content grows (see useFollowAfterSend).
const { awayFromBottom } = follow
// Where the reader is. One layout read per frame: a trackpad fires several
// scroll events per frame, and each read of `scrollHeight` forces a layout.
let positionCheckFrame = 0
function schedulePositionCheck() {
  if (positionCheckFrame) return
  positionCheckFrame = requestAnimationFrame(() => {
    positionCheckFrame = 0
    notePosition(convEl.value)
    scrollMemory.schedule()
  })
}

// Jump-to-latest. A window loaded mid-log (after a jump) doesn't reach the end,
// so the newest part is read first (and the stream followed again if live).
async function scrollToLatest() {
  const tr = transcriptRef.value
  jumpGuard.allow()
  if (tr && tr.hasNewer.value) {
    const runId = tr.runId
    await tr.openLatest({ why: 'latest' })
    if (currentRunId.value !== runId) return
  }
  scrollOutputToBottom()
  follow.onLatestClick()
}

function onConvScroll() {
  // A jump to the top on its own (being put back): not the reader's position,
  // and must not pull in older pages.
  if (jumpGuard.onScroll()) return
  // The floating translate button is anchored to a viewport rect that scrolling
  // invalidates — hide it (the popover, once open, dismisses on its own).
  clearTranslateTrigger()
  schedulePositionCheck()
  const el = convEl.value
  if (!el || tLoadingMore.value || Date.now() < historyAutoLoadBlockedUntil) return
  if (el.scrollTop < HISTORY_SCROLL_MARGIN && tHasOlder.value) {
    void showEarlierHistory()
  } else if (el.scrollHeight - el.scrollTop - el.clientHeight < HISTORY_SCROLL_MARGIN && tHasNewer.value) {
    void showLaterHistory()
  }
}

function nodeInOutput(node: Node | null): boolean {
  if (!node) return false
  return !!convEl.value?.contains(node)
}

function onSelectionMouseUp() {
  const sel = window.getSelection()
  if (!sel || sel.isCollapsed) { translateTrigger.value = null; return }
  const text = sel.toString().trim()
  if (text.length < 2) { translateTrigger.value = null; return }
  if (!nodeInOutput(sel.anchorNode) && !nodeInOutput(sel.focusNode)) {
    translateTrigger.value = null
    return
  }
  let rect: DOMRect | null = null
  try { rect = sel.getRangeAt(0).getBoundingClientRect() } catch { rect = null }
  if (!rect || (rect.width === 0 && rect.height === 0)) { translateTrigger.value = null; return }
  translateTrigger.value = { text, x: rect.left, y: rect.bottom + 6 }
  // Warm the translation sidecar now, while the user reaches for the button, so
  // the first translation isn't paying Node/SDK cold-start.
  void invoke('prewarm_translate').catch(() => {})
}

function openTranslate() {
  const t = translateTrigger.value
  if (!t) return
  activeTranslation.value = { ...t }
  translateTrigger.value = null
}

function closeTranslate() {
  activeTranslation.value = null
}

// ── Quick capture from a run ────────────────────────────────────────────────
// Jotting a thought down mid-run must not cost the user this screen: the capture
// opens in the standalone item window (its own OS window, so no route change and
// no overlay — the stream keeps its scroll and every open panel survives),
// pre-filed under this project and run.
function captureContext() {
  return { projectId: projectId.value, runId: currentRunId.value }
}

function openQuickCapture(kind: ItemKind) {
  openItemCreate(kind, captureContext())
}

// Slack threads / todos / notes linked to this session, for the header menus.
const linked = useRunLinkedItems(currentRunId)

/** Turn the current output selection into a pre-filled note. */
function captureSelectionAsNote() {
  const trigger = translateTrigger.value
  if (!trigger) return
  openItemCreate('note', captureContext(), {
    title: currentRun.value?.title ?? project.value?.name ?? '',
    content: trigger.text,
  })
  translateTrigger.value = null
}

/** Turn the current output selection into a pre-filled todo. */
function captureSelectionAsTodo() {
  const trigger = translateTrigger.value
  if (!trigger) return
  openItemCreate('todo', captureContext(), { content: trigger.text })
  translateTrigger.value = null
}

/** Show a run just opened at its latest output and follow it, or where the
 * reader just left it (see `lib/sessionLanding.ts`). */
async function landRun(id: string, tr: object) {
  jumpGuard.allow()
  if (scrollMemory.canRestore(id)) {
    follow.onUserScrollUp()
    const back = await scrollMemory.restore(id)
    if (back || transcriptRef.value !== tr) return
    // Looking for the spot may have left a window opened mid-log.
    if (tHasNewer.value) await scrollToLatest()
  }
  if (transcriptRef.value !== tr) return
  scrollOutputToBottom()
  follow.onOpen()
}

// Opening a run lands once, when its first window is in.
// The same transcript put back on screen (this view returning from a
// background tab, its pane rebuilt) is not an opening: the reader's place is
// restored instead (see `notePosition`).
let lastShown: { runId: string; tr: object } | null = null
watch([currentRunId, transcriptRef], ([id, tr]) => {
  if (!id || !tr) return
  const back = lastShown?.tr === tr && lastShown.runId === id
  lastShown = { runId: id, tr }
  if (back) return
  awayFromBottom.value = false
  void tr.ready.then(() => {
    if (transcriptRef.value === tr) void landRun(id, tr)
  })
})
watch(currentRunId, (id) => {
  follow.onSwitchRun()
  jumpGuard.reset()
  scrollActiveSessionIntoView()
  closeRunSettingsMenu()
  clearTranslateTrigger()
  closeTranslate()
  // run:meta events keep model_pin (and other per-run meta) up to date reactively;
  // a full O(project-size) refresh on every run switch is unnecessary overhead on
  // large projects, so we rely on the event stream instead.
  // Keep the URL in sync with the selected run. Selecting a run from the History
  // list sets `currentRunId` locally but the route would otherwise stay at
  // `/projects/:projectId` with no runId — so a reload/remount (app backgrounding
  // for a notification, focus/resume, HMR) lands on the "no run selected" empty
  // state, and PermissionNotifier mistakes the on-screen run for a background one.
  // Mirroring it into the URL makes the selection survive remounts and lets
  // app-wide components tell which run is actually open.
  const current = typeof route.params.runId === 'string' ? route.params.runId : undefined
  if (current === (id ?? undefined)) return
  const target = id
    ? { name: 'project-run-detail', params: { projectId: projectId.value, runId: id } }
    : { name: 'project-run', params: { projectId: projectId.value } }
  router.replace(target).catch(() => {})
})

// Follow route-driven run changes (the OS-notification deep link in
// PermissionNotifier, browser back/forward). onMounted handles the first load;
// this keeps the view in sync for later route changes without a remount.
watch(activeRunId, (id) => {
  if (id && id !== currentRunId.value) loadRunLog(id)
})

// Keep the server chips in sync if the active project changes without a remount.
watch(projectId, () => {
  loadProjectServers()
})

// Re-resolve the session's GitHub accounts when the project, the open session,
// or the project's account links change.
watch(
  [projectId, currentRunId, () => project.value?.github_account_id, () => project.value?.github_account_ids.join(',')],
  () => { void loadRunGithubAccounts() },
  { immediate: true },
)

// Set on unmount. onMounted awaits several loads before it registers its
// listeners; one that resolves after the view is gone must not attach a
// listener nothing will ever remove.
let disposed = false

onMounted(async () => {
  loadMarkdown()
  nextTick(autoResizeComposer)
  document.addEventListener('mousedown', onRunSettingsPointerDown)
  // Hydrate the persisted model caches so the composer's picker shows the last
  // refreshed lists (no discovery here — refresh is manual in Settings).
  modelCatalog.ensureLoaded().catch(() => {})
  // Needed for the composer's saved-prompt dropdown (and the engine default).
  appSettings.ensureLoaded().catch(() => {})
  if (projectStore.projects.length === 0) {
    await projectStore.fetchProjects()
  }
  // GĐ6 (AC3): ensure account metadata is available for the header badge.
  if (ghStore.accounts.length === 0) ghStore.fetch().catch(() => {})
  if (glStore.accounts.length === 0) glStore.fetch().catch(() => {})
  if (claudeStore.accounts.length === 0) claudeStore.fetch().catch(() => {})
  // Codex accounts needed for the not-logged-in banner (status per account).
  if (codexAccounts.accounts.length === 0) codexAccounts.fetch().catch(() => {})
  // Header chips: which VPS servers + AWS account this project is wired to.
  if (awsStore.accounts.length === 0) awsStore.fetch().catch(() => {})
  if (azureStore.accounts.length === 0) azureStore.fetch().catch(() => {})
  if (cloudflareStore.accounts.length === 0) cloudflareStore.fetch().catch(() => {})
  loadProjectServers()
  repos.value = await projectStore.listRepos(projectId.value)
  // Opening the view is the one point where History takes the fresh activity
  // order; later background refetches keep the rows where they are.
  await runsStore.fetchRuns(projectId.value, { keepOrder: false })
  // Preload the project file list so inline-code mentions resolve to links.
  ensureProjectFiles().catch(() => {})
  if (activeRunId.value) {
    await loadRunLog(activeRunId.value)
  } else {
    // Bare project route (no runId): reopen the most recent session so the user
    // lands back on their last conversation instead of an empty screen. Runs are
    // sorted pinned-first then last-activity desc, so the first one is the one
    // the user worked on most recently.
    // With no runs at all, the "chưa có session nào" empty state is shown.
    const latest = runsStore.runs[0]
    if (latest) await loadRunLog(latest.id)
  }
  if (disposed) return
  window.addEventListener('focus', onAppFocus)
  window.addEventListener('mouseup', onSelectionMouseUp)
  window.addEventListener('keydown', onTurnNavKey)
  setupMentionBridge()

  // Drag-and-drop files into the composer. Tauri intercepts OS file drops at the
  // native layer (dragDropEnabled defaults on), so the webview's HTML5 `drop`
  // carries no paths — we must use the native event, which gives absolute paths.
  // Drops landing on the file explorer belong to it (copied into the folder
  // under the cursor), so the composer ignores those positions.
  const unlistenDragDrop = await getCurrentWebview().onDragDropEvent((event) => {
    if (!composerVisible.value) return
    const p = event.payload
    const overTree = p.type !== 'leave' && (() => {
      const { x, y } = nativeDropPoint(p.position)
      return treeDropTargetAt(x, y) !== null
    })()
    if (p.type === 'enter' || p.type === 'over') {
      isDraggingFile.value = !overTree
    } else if (p.type === 'leave') {
      isDraggingFile.value = false
    } else if (p.type === 'drop') {
      isDraggingFile.value = false
      if (!overTree) void addDroppedPaths(p.paths)
    }
  })
  if (disposed) {
    unlistenDragDrop()
    return
  }
  dragDropUnlisten = unlistenDragDrop

  // Mirror in any sessions created/continued outside Devdy while it was closed
  // (both engines), then surface them in the sidebar.
  Promise.all([
    runsStore.reconcileClaudeSessions(projectId.value).catch(() => 0),
    runsStore.reconcileCodexSessions(projectId.value).catch(() => 0),
  ]).then(([a, b]) => { if (a + b > 0) runsStore.fetchRuns(projectId.value) })

  // Live mirror: the backend watches the shared Claude transcript store and
  // emits this when a session changes (new turns from the CLI / VS Code, or a
  // brand-new external session). Refetch the list and reload the viewed run.
  const unlistenSessions = await listen<{ project_id: string; run_id?: string }>(
    'sessions:changed',
    (event) => {
      if (event.payload?.project_id !== projectId.value) return
      // Always refresh the sidebar list. Only reload the on-screen log when the
      // run that changed is the one being viewed — other sessions in the project
      // changing shouldn't force a reload of the open conversation.
      runsStore.fetchRuns(projectId.value)
      if (event.payload.run_id && event.payload.run_id === currentRunId.value) {
        refreshViewedRunOnFocus(true)
      }
    },
  )
  if (disposed) unlistenSessions()
  else sessionsChangedUnlisten = unlistenSessions

  // When a Codex run encounters codex_not_logged_in, the backend marks the
  // account needs_login and fires this event. Re-fetch to get the updated status.
  const unlistenCodexNeedsLogin = await listen<{ run_id: string; account_id?: string | null }>(
    'codex_account_needs_login',
    (event) => {
      if (event.payload.run_id !== currentRunId.value) return
      if (event.payload.account_id) codexNeedsLoginAccountId.value = event.payload.account_id
      codexAccounts.fetch().catch(() => {})
      runsStore.fetchRuns(projectId.value).catch(() => {})
    },
  )
  if (disposed) unlistenCodexNeedsLogin()
  else codexNeedsLoginUnlisten = unlistenCodexNeedsLogin
})

// When the window regains focus, the run on screen may have been continued
// outside Devdy (claude CLI / VS Code extension write to the same session
// transcript). Re-read its on-disk log so those external turns show up.
// Skip live sessions — those stream their own updates in real time.
let sessionsChangedUnlisten: UnlistenFn | null = null
let dragDropUnlisten: UnlistenFn | null = null
let codexNeedsLoginUnlisten: UnlistenFn | null = null

// `force` = the on-disk transcript actually changed (the sessions:changed file
// watcher fired). Either way a live run is left alone (it streams its own
// updates), and an unchanged log costs a stat.
async function refreshViewedRunOnFocus(_force = false) {
  // Never moves what's on screen: changed records are offered below.
  await transcriptRef.value?.refreshFromDisk()
}

// Wrapper for the window 'focus' event: the DOM passes an Event as the first
// arg, which must not be read as `force` (it's truthy).
function onAppFocus() {
  void refreshViewedRunOnFocus(false)
  // Safety-net for the event-driven conductor panel: catch any `conductor:changed`
  // event that may have been missed while the window was in the background.
  if (conductorStore.selectedId) void conductorStore.refreshDetail()
}

onUnmounted(() => {
  disposed = true
  // The light run listeners live in the liveRuns store and survive this view;
  // the transcript's are let go with it (see useRunTranscript).
  conductorStore.stopPolling()
  if (isResizing.value) stopResize()
  if (positionCheckFrame) {
    cancelAnimationFrame(positionCheckFrame)
    positionCheckFrame = 0
  }
  window.removeEventListener('focus', onAppFocus)
  document.removeEventListener('mousedown', onRunSettingsPointerDown)
  window.removeEventListener('mouseup', onSelectionMouseUp)
  window.removeEventListener('keydown', onTurnNavKey)
  sessionsChangedUnlisten?.()
  sessionsChangedUnlisten = null
  codexNeedsLoginUnlisten?.()
  codexNeedsLoginUnlisten = null
  dragDropUnlisten?.()
  dragDropUnlisten = null
  metaUnlisten?.()
  metaUnlisten = null
  mentionUnlisten?.()
  mentionUnlisten = null
})

async function loadInputContent(runId: string) {
  if (inputContentRunId.value === runId && inputContent.value) return
  inputContentRunId.value = runId
  inputContentLoading.value = true
  inputContentError.value = null
  inputContent.value = ''
  try {
    const content = await runsStore.readRunInput(runId)
    // Another run's content may have been requested meanwhile — keep that one.
    if (inputContentRunId.value === runId) inputContent.value = content
  } catch (e) {
    if (inputContentRunId.value === runId) inputContentError.value = String(e)
  } finally {
    if (inputContentRunId.value === runId) inputContentLoading.value = false
  }
}

async function handleFetch(linkedIssueOverride?: number) {
  const target = detectedRef.value
  if (!target) {
    // fetchError may already name the unmapped repo — don't overwrite that.
    if (!fetchError.value) fetchError.value = t('run.refMustBeUrl')
    return
  }

  fetchError.value = null
  fetching.value = true
  try {
    let run: RunRecord
    if (target.kind === 'issue') {
      run = await runsStore.fetchIssue(projectId.value, target.repoId, target.number)
    } else {
      run = await runsStore.fetchPr(projectId.value, target.repoId, target.number, linkedIssueOverride)
    }
    await runsStore.fetchRuns(projectId.value)
    currentRunId.value = run.id
    needsLinkedIssue.value = false
    linkedIssueInput.value = ''
    fetchOpen.value = false
    await loadInputContent(run.id)
  } catch (e) {
    const msg = String(e)
    if (target.kind === 'pr' && msg.includes('NO_LINKED_ISSUE')) {
      needsLinkedIssue.value = true
      fetchError.value = t('run.prNoLinkedIssue')
    } else {
      fetchError.value = msg
    }
  } finally {
    fetching.value = false
  }
}

async function handleSubmitLinkedIssue() {
  const n = parseInt(linkedIssueInput.value.trim())
  if (isNaN(n) || n <= 0) { fetchError.value = t('run.enterValidIssueNumber'); return }
  await handleFetch(n)
}

function setLocalRunStatus(runId: string, status: RunRecord['status'], engine?: string) {
  const run = runsStore.runs.find(r => r.id === runId)
  if (run) {
    run.status = status
    if (engine) run.engine = engine
  }
}

// Preflight the run-blocking guardrail for `engine` BEFORE the UI echoes the
// user's message or flips a run into "running". Returns the override flag to
// pass to the backend (false = under budget, true = user chose to proceed
// anyway), or `null` when the user declines — in which case the caller must
// abort without touching the timeline.
async function preflightBudget(engine: string): Promise<boolean | null> {
  let isOver = false
  try {
    const status = await invoke<{ is_over: boolean }>('get_run_budget', {
      engine,
      runId: currentRunId.value,
      projectId: projectId.value,
    })
    isOver = status.is_over
  } catch {
    return false // can't determine the verdict → don't block the user
  }
  if (!isOver) return false
  const proceed = await confirm({
    title: t('run.budgetExceededTitle'),
    message: t('run.budgetConfirmMessage'),
    confirmLabel: t('run.continue'),
    variant: 'primary',
  })
  return proceed ? true : null
}

// A second click while the first start is still awaiting (budget check, launch)
// would be refused by the backend as "already active" — and reset the live view.
let startingRun = false
async function handleStartRun() {
  if (!currentRunId.value || startingRun) return
  startingRun = true
  try {
    await startRunOnce(currentRunId.value)
  } finally {
    startingRun = false
  }
}

async function startRunOnce(id: string) {
  const engine = effectiveEngine.value

  const override = await preflightBudget(engine)
  if (override === null) return // over budget and declined — start nothing

  // A never-started issue/PR run launches as a conductor on its default
  // issue/PR prompt (empty goal). A fresh session can't get here without a goal
  // — primaryDisabled blocks the empty Run.
  if (currentStatus.value === 'fetched') {
    await launchConductor(id, '', [], override)
    return
  }

  // A fresh start rewrites the run's log: the transcript begins again.
  transcriptRef.value?.restart()
  setLocalRunStatus(id, 'running', engine)
  follow.onSend() // follow the response as it streams in
  await live.activate(id, projectId.value)

  try {
    await runsStore.startRun(
      id,
      permissionMode.value || undefined,
      undefined,
      undefined,
      override,
    )
  } catch (e) {
    // Another surface (phone, conductor) launched it first: that turn is live.
    if (String(e).includes('Run is already active')) {
      setLocalRunStatus(id, 'running', engine)
      return
    }
    live.setStatus(id, 'failed')
    setLocalRunStatus(id, 'failed')
    void reportLocalLine(id, `Error: ${String(e)}`)
  }
}

// Create a standalone work session (not tied to a GitHub issue/PR) and focus
// the composer so the user can type the first instruction right away.
const creatingSession = ref(false)
async function createSessionWithEngine() {
  if (creatingSession.value) return
  creatingSession.value = true
  try {
    const run = await runsStore.createSessionRun(projectId.value)
    await runsStore.fetchRuns(projectId.value)
    await loadRunLog(run.id)
    focusComposer()
  } catch (e) {
    toast.error(t('run.createSessionFailed', { error: String(e) }))
  } finally {
    creatingSession.value = false
  }
}

// The single creation path: a fresh session is a pre-launch conductor (the
// worker sidebar opens so the cap can be set); its first message becomes the
// goal and launches it via conductorStore.start (see launchConductor).
async function handleNewSession() {
  await createSessionWithEngine()
}

/** Returns a reason key when the required engine for a new session is not ready. */
const newSessionBlockedByEngine = computed((): string | null => {
  const eng = (appSettings.settings?.default_engine ?? 'claude') as EngineId
  if (eng === 'claude' && !enginesStore.canRunClaude) return 'engines.tooltip.needsEngine'
  if (eng === 'codex' && !enginesStore.canRunCodex) return 'engines.tooltip.needsCodex'
  return null
})

// Launch a fetched run (fresh session, issue/PR or engine handoff) as a
// conductor with `goal` as its first message — the only first-run path, since
// every session is a conductor. It then streams here like any session; the
// worker sidebar follows once its tree is selected. Callers MUST preflight the
// budget (see `preflightBudget`) — this echoes the goal immediately.
async function launchConductor(
  runId: string,
  goal: string,
  images: ImageAttachment[] = [],
  overrideBudget = false,
) {
  const engine = runsStore.runs.find(r => r.id === runId)?.engine || appSettings.settings?.default_engine || 'claude'
  currentRunId.value = runId
  const tr = transcriptRef.value
  tr?.restart()
  // Shown at once; the run's own record of it replaces it when it comes in.
  if (goal) {
    tr?.echoUser(goal, images)
    scrollOutputToBottom()
  }
  follow.onSend() // scroll to bottom and follow the conductor's response
  // effectiveEngine is a computed from currentRun.engine — no explicit sync needed.
  setLocalRunStatus(runId, 'running', engine)
  await live.activate(runId, projectId.value)
  try {
    await conductorStore.start(runId, goal, {
      maxWorkers: conductorMaxWorkers.value,
      permissionModeOverride: resolvePermissionMode(
        permissionMode.value,
        appSettings.settings?.default_permission_mode,
      ),
      images,
      overrideBudget,
    })
  } catch (e) {
    // The launch never happened, so the DB row is still 'fetched'. Re-sync the
    // local status from the DB (not a guessed 'failed') so the next send takes
    // the launch path again instead of trying to resume a run that never ran.
    void reportLocalLine(runId, `Error: ${String(e)}`)
    try {
      await runsStore.refreshMeta(projectId.value)
    } catch { /* keep the local row; fall back to 'fetched' below */ }
    const dbStatus = runsStore.runs.find((r) => r.id === runId)?.status ?? 'fetched'
    live.setStatus(runId, dbStatus)
    setLocalRunStatus(runId, dbStatus)
    return
  }
  // start_conductor marked role='conductor' and derived the title from the goal.
  // Refresh in place (no `loading` flash) so History shows both immediately.
  await runsStore.refreshMeta(projectId.value)
  void conductorStore.select(runId)
}

// ── Cross-engine handoff (Claude ↔ Codex) ────────────────────────────────
const handoffTarget = ref<string | null>(null)
const handingOff = ref(false)
// The engine to hand off to: shown only when the run has a conversation (started).
const handoffEngine = computed(() => {
  if (!currentRun.value || currentStatus.value === 'fetched') return null
  return currentRun.value.engine === 'codex' ? 'claude' : 'codex'
})

function closeHandoffDialog() {
  handoffTarget.value = null
}

async function doHandoff(targetEngine: string) {
  if (!currentRunId.value || handingOff.value) return
  handingOff.value = true
  const sourceId = currentRunId.value
  const sourceEngine = currentRun.value?.engine || 'claude'
  try {
    // A live session can't be forked — stop it first, then continue on the new engine.
    if (currentStatus.value === 'running') {
      try { await runsStore.cancelRun(sourceId) } catch { /* best effort */ }
    }
    const override = await preflightBudget(targetEngine)
    if (override === null) return // over budget on the target engine — abort handoff start
    // Transcript is built server-side from the full run log (create_handoff_run_inner)
    // so the complete conversation history is always carried over, not just the
    // in-memory window the frontend has paged in.
    const { run, context_path } = await runsStore.createHandoffRun(sourceId, targetEngine)
    await runsStore.fetchRuns(projectId.value) // surface the new run in the sidebar
    const seed = t('run.handoffSeed', { engine: sourceEngine, path: context_path })
    await launchConductor(run.id, seed, [], override)
  } catch (e) {
    toast.error(t('run.handoffFailed', { error: String(e) }))
  } finally {
    handingOff.value = false
    handoffTarget.value = null
  }
}

const followUpInput = ref('')
const sendingFollowUp = ref(false)

// ── Pasted / attached images in the composer ──────────────────────────────
interface PendingImage extends ImageAttachment {
  id: string
  url: string // data URL for the thumbnail preview
}
const pendingImages = ref<PendingImage[]>([])
let imageSeq = 0

const MAX_IMAGE_BYTES = 10 * 1024 * 1024 // ~10MB per image, matches engine limits

// ── Dragged-in files referenced by path ───────────────────────────────────
// Non-image files are attached by absolute path (not embedded); the agent opens
// them via its Read/Edit tools. See SRS FR-002/FR-004.
interface PendingFile {
  id: string
  name: string
  path: string
}
const pendingFiles = ref<PendingFile[]>([])
let fileSeq = 0
// Whether an OS file is being dragged over the window (drives the dropzone hint).
const isDraggingFile = ref(false)

// ── Draft persistence ─────────────────────────────────────────────────────
// The composer's unsent draft (text, pasted images and attached files) is kept
// PER SESSION, keyed by run id: switching between sessions — or leaving the
// screen and coming back (the run reopens from the route / most-recent) —
// restores exactly that session's draft instead of a shared, easily-clobbered
// project-wide one. Mirrored to localStorage so it also survives app reloads.
// `restoringDraft` guards the persist watcher while we swap a session's draft in.
let restoringDraft = false

function restoreDraftFor(runId: string | null) {
  restoringDraft = true
  pendingImages.value = []
  pendingFiles.value = []
  followUpInput.value = ''
  if (runId) {
    const draft = draftsStore.get(runId)
    followUpInput.value = draft.text
    for (const img of draft.images) pushPendingImage(img.media_type, img.data)
    for (const f of draft.files) addPendingFile(f.path)
  }
  nextTick(() => { restoringDraft = false })
}

// Load the focused session's draft whenever it changes (initial open, session
// switch, new session). The persist watcher below then tracks edits for it.
// The previous session's draft is already in memory; flush its debounced disk
// write now so a reload right after switching can't lose it.
watch(currentRunId, (id) => { draftsStore.flush(); restoreDraftFor(id) }, { immediate: true })

// Shallow sources: the spread getters track the arrays' membership (push /
// splice / replace) without deep-walking every pending image object.
watch(
  [followUpInput, () => [...pendingImages.value], () => [...pendingFiles.value]],
  () => {
    if (restoringDraft || !currentRunId.value) return
    draftsStore.set(currentRunId.value, {
      text: followUpInput.value,
      images: pendingImages.value.map(({ media_type, data }) => ({ media_type, data })),
      files: pendingFiles.value.map(({ name, path }) => ({ name, path })),
    })
  },
)
onBeforeUnmount(() => draftsStore.flush())

// Extensions we treat as inline images (base64 + thumbnail). Everything else is
// attached by path.
const IMAGE_EXT_RE = /\.(png|jpe?g|gif|webp)$/i

// Push a raw-base64 image onto the pending strip, rebuilding the data URL used
// for the thumbnail preview. Shared by paste, file-picker and drag-drop paths.
function pushPendingImage(media_type: string, data: string) {
  pendingImages.value.push({
    id: `img-${imageSeq++}`,
    media_type,
    data,
    url: `data:${media_type};base64,${data}`,
  })
}

// Read a File/Blob into a base64 attachment and add it to the pending strip.
function addImageFile(file: File | null) {
  if (!file || !file.type.startsWith('image/')) return
  if (file.size > MAX_IMAGE_BYTES) {
    toast.error(t('run.imageTooLarge', { size: MAX_IMAGE_BYTES / 1024 / 1024 }))
    return
  }
  const reader = new FileReader()
  reader.onload = () => {
    const url = String(reader.result || '')
    const comma = url.indexOf(',')
    if (comma < 0) return
    pushPendingImage(file.type, url.slice(comma + 1))
  }
  reader.readAsDataURL(file)
}

// Handle a batch of absolute paths from a drag-drop (or the file picker): images
// are read to base64 through the backend (frontend fs scope can't reach arbitrary
// paths); other files are attached by reference. An image that can't be inlined
// (e.g. over the size limit) falls back to a path reference so it isn't lost.
async function addDroppedPaths(paths: string[]) {
  for (const path of paths) {
    if (IMAGE_EXT_RE.test(path)) {
      try {
        const img = await invoke<{ media_type: string; data: string }>('read_file_base64', { path })
        pushPendingImage(img.media_type, img.data)
      } catch (e) {
        toast.info(t('run.imageAttachedByPath', { error: String(e) }))
        addPendingFile(path)
      }
    } else {
      addPendingFile(path)
    }
  }
}

function addPendingFile(path: string) {
  if (pendingFiles.value.some((f) => f.path === path)) return // dedupe (BR-004)
  const name = path.split(/[/\\]/).pop() || path
  pendingFiles.value.push({ id: `file-${fileSeq++}`, name, path })
}

function removePendingFile(id: string) {
  pendingFiles.value = pendingFiles.value.filter((f) => f.id !== id)
}

// Attach files via the native picker (second entry point alongside drag-drop).
// Returns absolute paths, consistent with the drag-drop flow.
async function onPickFiles() {
  const selected = await openFileDialog({ multiple: true, directory: false })
  if (!selected) return
  const paths = Array.isArray(selected) ? selected : [selected]
  await addDroppedPaths(paths)
}

function takePendingFilePaths(): string[] {
  const paths = pendingFiles.value.map((f) => f.path)
  pendingFiles.value = []
  return paths
}

// Append dropped file references to the outgoing prompt as absolute paths so the
// agent can Read/Edit them. Literal backticked paths (not `@mentions`) — the
// sidecar stream mode doesn't expand `@`, and both engines accept absolute paths.
function composePrompt(text: string, paths: string[]): string {
  if (!paths.length) return text
  const list = paths.map((p) => `- \`${p}\``).join('\n')
  const block = `${t('run.attachFileLabel')}\n${list}`
  return text ? `${text}\n\n${block}` : block
}

// Capture images pasted into the textarea (Cmd+V from a screenshot, etc.).
function onComposerPaste(e: ClipboardEvent) {
  const items = e.clipboardData?.items
  if (!items) return
  let handled = false
  for (const item of items) {
    if (item.kind === 'file' && item.type.startsWith('image/')) {
      const file = item.getAsFile()
      if (file) { addImageFile(file); handled = true }
    }
  }
  // Only swallow the paste when it actually carried an image, so text pastes
  // (and mixed paste) still land in the textarea.
  if (handled) e.preventDefault()
}

function removePendingImage(id: string) {
  pendingImages.value = pendingImages.value.filter((img) => img.id !== id)
}

function takePendingImages(): ImageAttachment[] {
  const imgs = pendingImages.value.map(({ media_type, data }) => ({ media_type, data }))
  pendingImages.value = []
  return imgs
}
const chatEligible = computed(() => {
  if (!currentRunId.value) return false
  // Both Claude and Codex run through a sidecar now (streaming + permission +
  // multi-turn), so the composer is available for both engines.
  if (currentStatus.value === 'running') return true
  // Allow starting the run with a custom prompt when nothing has run yet.
  if (currentStatus.value === 'fetched') return true
  // Allow resume when this run captured a session id (thread id for Codex).
  if (!currentSessionId.value) return false
  return ['done', 'cancelled', 'failed', 'interrupted'].includes(currentStatus.value)
})

const engineLabel = computed(() => currentRun.value?.engine || effectiveEngine.value || t('run.engineFallback'))

const chatPlaceholder = computed(() => {
  if (currentStatus.value === 'running') {
    return t('run.chatPlaceholderRunning', { engine: engineLabel.value })
  }
  if (currentStatus.value === 'fetched') {
    return currentIsSession.value
      ? t('run.chatPlaceholderFetchedSession')
      : t('run.chatPlaceholderFetchedIssue')
  }
  if (currentSessionId.value) {
    return t('run.chatPlaceholderResume', { engine: engineLabel.value })
  }
  return t('run.chatPlaceholderUnavailable')
})

const chatSendLabel = computed(() => {
  if (sendingFollowUp.value) return t('run.sendLabelSending')
  if (currentStatus.value === 'running') return t('run.sendLabelSend')
  if (currentStatus.value === 'fetched') return t('run.sendLabelRun')
  if (!chatEligible.value) return t('run.sendLabelRun')
  return t('run.sendLabelResume')
})

// Whether the composer footer should be shown at all — any loaded run, so the
// engine/model/permission controls and the primary action live in one place.
const composerVisible = computed(() => !!currentRunId.value)

// The primary footer button is disabled when there's nothing to do. A default
// "Run" (fetched record, or a finished run we can't resume) needs no input;
// sending a follow-up / resuming does.
const primaryDisabled = computed(() => {
  if (sendingFollowUp.value) return true
  // Block Send when the run's engine is not ready (installing / missing / error).
  if (engineBannerStatus.value) return true
  // Block Send when the Codex account needs login.
  if (codexNotLoggedIn.value) return true
  // A fresh session launches as a conductor, which needs a goal to start.
  if (currentStatus.value === 'fetched' && currentRun.value?.run_type === 'session') {
    return !followUpInput.value.trim() && !pendingImages.value.length && !pendingFiles.value.length
  }
  if (currentStatus.value === 'fetched' || !chatEligible.value) return false
  return !followUpInput.value.trim() && !pendingImages.value.length && !pendingFiles.value.length
})

// One entry point for the footer's primary button: cancel while running is a
// separate button, so here we either send a typed message/resume, or kick off
// the default-prompt run when nothing was typed.
function handlePrimaryAction() {
  if (currentStatus.value === 'running') { handleSendFollowUp(); return }
  const hasInput = followUpInput.value.trim().length > 0 || pendingImages.value.length > 0 || pendingFiles.value.length > 0
  if (!hasInput && (currentStatus.value === 'fetched' || !chatEligible.value)) {
    handleStartRun()
    return
  }
  handleSendFollowUp()
}

// Send a slash command (e.g. /compact, /clear) as a message. Routes through the
// normal primary action so it respects running / resume / start state.
function sendSlashCommand(cmd: string) {
  followUpInput.value = cmd
  handlePrimaryAction()
}

// ── Composer auto-resize / expand ─────────────────────────────────────────
// The composer grows with its content (great for pasted long text) up to a
// cap, then scrolls internally. "Expanded" raises that cap to most of the
// viewport so long text is comfortable to read and edit.
const composerExpanded = ref(false)

function autoResizeComposer() {
  const el = composerEl.value
  if (!el) return
  // Expanded: pin the textarea to a large fixed height so "maximize" is
  // immediately visible even when there's little/no content to grow into.
  if (composerExpanded.value) {
    const expandedPx = Math.round(window.innerHeight * 0.6)
    el.style.height = `${expandedPx}px`
    el.style.overflowY = 'auto'
    return
  }
  // Collapsed: grow with content up to a cap, then scroll internally.
  const maxPx = 180
  el.style.height = 'auto'
  const next = Math.min(el.scrollHeight, maxPx)
  el.style.height = `${next}px`
  el.style.overflowY = el.scrollHeight > maxPx ? 'auto' : 'hidden'
}

function toggleComposerExpand() {
  composerExpanded.value = !composerExpanded.value
  nextTick(() => {
    autoResizeComposer()
    composerEl.value?.focus()
  })
}

// Reliably move focus into the composer. A single `nextTick` is not enough when
// the composer is mounting for the first time (e.g. right after a new session is
// created, `currentRunId` also drives a concurrent `router.replace`): the
// textarea may not be in the DOM yet, or focus gets stolen as the route settles.
// Retry across a few animation frames until it takes.
function focusComposer(attempts = 8) {
  nextTick(() => {
    const el = composerEl.value
    if (el) {
      el.focus({ preventScroll: true })
      if (document.activeElement === el) return
    }
    if (attempts > 0) requestAnimationFrame(() => focusComposer(attempts - 1))
  })
}

// "Edit & resend" on a past user message: put its text (and images) back in
// the composer to be edited and sent as a NEW message — the session is not
// rewound. Offered only while the composer is on screen (not behind a docked
// permission prompt). An unsent draft is only replaced after asking.
const canEditMessages = computed(() => composerVisible.value && !dockedRequest.value)

async function editAndResend(text: string, images: ImageAttachment[]) {
  const hasDraft = !!followUpInput.value.trim() || pendingImages.value.length > 0 || pendingFiles.value.length > 0
  if (hasDraft && !(await confirm({
    title: t('run.replaceDraftTitle'),
    message: t('run.replaceDraftMessage'),
    confirmLabel: t('run.replaceDraftConfirm'),
    variant: 'primary',
  }))) return
  pendingImages.value = []
  pendingFiles.value = []
  followUpInput.value = text
  for (const img of images) pushPendingImage(img.media_type, img.data)
  focusComposer()
  // Caret at the end, after the value has rendered and the composer resized.
  nextTick(() => requestAnimationFrame(() => {
    const el = composerEl.value
    if (!el) return
    const end = el.value.length
    el.setSelectionRange(end, end)
    el.scrollTop = el.scrollHeight
  }))
}

// Resize on every value change: typing, paste, programmatic edits
// (slash/mention insert), and clearing after a send.
watch(followUpInput, () => autoResizeComposer(), { flush: 'post' })

// ── @-mention file/folder autocomplete ───────────────────────────────────
const composerEl = computed(() => composerRef.value?.textareaEl ?? null)
// shallowRef: up to ~50k entries that are only ever replaced wholesale, never
// mutated — deep-proxying them made every scan in the mention picker slow.
const projectFiles = shallowRef<ProjectEntry[]>([])
const projectFilesPath = ref<string | null>(null)
const mentionOpen = ref(false)
const mentionQuery = ref('')
const mentionStart = ref(0) // index of the `@` in followUpInput
const mentionIndex = ref(0)
const MENTION_LIMIT = 50

// ── Slash-command palette (Claude advertises commands on system.init) ─────
// Prefer the live session's list; when viewing a finished run from disk the
// live session is gone, so fall back to the commands captured in the history.
const slashCommands = computed(() => {
  const cmds = tMeta.value?.slashCommands
  if (cmds && cmds.length) return cmds
  // Brand-new session (no init event yet): fall back to the last commands this
  // engine advertised in any prior session.
  return live.cachedSlashCommands(effectiveEngine.value)
})
const slashOpen = ref(false)
const slashQuery = ref('')
const slashIndex = ref(0)
const slashItems = computed(() => {
  const q = slashQuery.value.toLowerCase()
  return slashCommands.value.filter((c) => c.toLowerCase().startsWith(q)).slice(0, MENTION_LIMIT)
})

// Open the palette while the whole composer is a bare `/command` token.
function detectSlash() {
  // Read straight from the DOM element rather than the v-model ref: while an IME
  // (e.g. Vietnamese Telex) is composing, Vue defers updating `followUpInput`
  // until `compositionend`, so the ref is stale on every `input` event. The
  // element's own `.value` is always current. Fall back to the ref pre-mount.
  const text = composerEl.value?.value ?? followUpInput.value
  const m = /^\/([a-zA-Z0-9_-]*)$/.exec(text)
  if (!m || !slashCommands.value.length) { slashOpen.value = false; return }
  slashQuery.value = m[1]
  slashIndex.value = 0
  slashOpen.value = true
}

function selectSlash(cmd: string) {
  followUpInput.value = `/${cmd}`
  slashOpen.value = false
  nextTick(() => {
    const el = composerEl.value
    if (el) { el.focus(); const pos = followUpInput.value.length; el.setSelectionRange(pos, pos) }
  })
}

function onComposerInput() {
  detectMention()
  detectSlash()
}

// A forced refresh (each new @-mention session) still reuses a list walked
// within this window: re-walking a big repo on every `@` was a visible stall.
const PROJECT_FILES_TTL_MS = 30_000
let projectFilesFetchedAt = 0
let projectFilesInflight: { path: string; promise: Promise<void> } | null = null

async function ensureProjectFiles(force = false) {
  const path = project.value?.path
  if (!path) return
  // Skip the walk only when the cache is warm AND no refresh was requested.
  // `force` is passed when a new @-mention session starts so newly-added files
  // (e.g. a file just copied into the folder) show up without a reload — unless
  // the list is younger than PROJECT_FILES_TTL_MS.
  const warm = projectFilesPath.value === path && projectFiles.value.length > 0
  if (warm && (!force || Date.now() - projectFilesFetchedAt < PROJECT_FILES_TTL_MS)) return
  if (projectFilesInflight?.path === path) return projectFilesInflight.promise
  const promise = (async () => {
    try {
      const list = await runsStore.listProjectFiles(path)
      if (project.value?.path !== path) return // switched project meanwhile
      // Keep the old array when nothing changed: a new one re-renders every
      // transcript entry (fileMatcher is a StreamLog v-memo dep).
      const prev = projectFiles.value
      const same = projectFilesPath.value === path && prev.length === list.length
        && prev.every((e, i) => e.path === list[i].path && e.is_dir === list[i].is_dir)
      if (!same) projectFiles.value = list
      projectFilesPath.value = path
      projectFilesFetchedAt = Date.now()
    } catch {
      if (project.value?.path === path) projectFiles.value = []
    } finally {
      if (projectFilesInflight?.path === path) projectFilesInflight = null
    }
  })()
  projectFilesInflight = { path, promise }
  return promise
}

// ── Opening a file ────────────────────────────────────────────────────────
// A file opens as a tab, never in a modal over the conversation: full width,
// or beside the session in the right half while split (lib/tabActions). A file
// that already has its own OS window is focused there; ⌘/Ctrl-click opens one.

// Set of known project file paths, for resolving inline-code mentions.
const projectFileSet = computed(() => new Set(projectFiles.value.map(e => !e.is_dir && e.path).filter(Boolean) as string[]))

// Resolve a raw inline-code token (e.g. `src/foo.ts` or just `foo.ts`) to a
// project file path, or null when it doesn't name a real file. A new function
// per file set: the list loads asynchronously, often after the transcript has
// rendered, and the changed identity is what makes StreamLog (v-memo dep) and
// the v-file-links containers re-decorate once it arrives.
const fileMatcher = computed(() => {
  const set = projectFileSet.value
  return (raw: string): string | null => matchProjectFile(raw, set)
})

// Whether the click being handled held ⌘/Ctrl: recorded on the root in the
// capture phase, so every file link below (transcript, tree, mentions…) opens
// its own window on ⌘-click, as in the file viewer, without each one passing
// the event up.
let modifierClick = false
function onRootClickCapture(e: MouseEvent) {
  modifierClick = e.metaKey || e.ctrlKey
  // Only for this click's own handlers (a later keyboard open is a plain one).
  if (modifierClick) setTimeout(() => { modifierClick = false }, 0)
}

/**
 * Show a file (optionally scrolled to `line`): as a tab — full width, or in
 * the right half while split — or in its own window on ⌘/Ctrl-click.
 */
function openFile(path: string, line?: number | null) {
  const projectPath = project.value?.path
  if (!projectPath || !path) return
  void openSurface('file', { projectPath, path, line: line ?? undefined }, modifierClick ? { placement: 'window' } : {})
}

// Directive for RunView's own markdown containers (issue/PR Content, legacy
// HTML). Marks inline `<code>` that names a project file as a clickable link.
const vFileLinks = {
  mounted: (el: HTMLElement) => decorateFileLinks(el, fileMatcher.value),
  // Bound as `v-file-links="fileMatcher"` so the render reads it: a late file
  // list then re-renders the container and lands here.
  updated: (el: HTMLElement) => decorateFileLinks(el, fileMatcher.value),
}
function onProseClick(e: MouseEvent) {
  const target = e.target as HTMLElement
  const code = target.closest('code.file-link') as HTMLElement | null
  const path = code?.getAttribute('data-file-path')
  if (path) { e.preventDefault(); openFile(path); return }
  // Markdown link: prevent the webview from navigating (relative hrefs blank
  // the SPA). Open project files in the viewer, external URLs in the browser.
  const anchor = target.closest('a') as HTMLAnchorElement | null
  if (anchor) {
    e.preventDefault()
    const href = anchor.getAttribute('href') ?? ''
    if (!href) return
    if (/^(https?:|mailto:)/i.test(href)) { onOpenUrl(href); return }
    const fp = fileMatcher.value(href.replace(/#.*$/, ''))
    if (fp) openFile(fp, parseLineRef(href))
  }
}

function onOpenUrl(url: string) {
  openUrl(url).catch(() => { /* opener unavailable */ })
}

// Score an entry against the query. Higher = more relevant; -1 = no match.
// Order of preference: exact basename > basename prefix > basename substring >
// path substring > fuzzy subsequence over the path. This is what lets the file
// you're actually typing surface ahead of alphabetically-earlier paths that
// merely contain the same characters (the old code just took the first 50 in
// alphabetical order, so deep/late matches never showed up).
function scoreMention(path: string, q: string): number {
  const lp = path.toLowerCase()
  const slash = lp.lastIndexOf('/')
  const base = slash >= 0 ? lp.slice(slash + 1) : lp
  if (base === q) return 1000
  if (base.startsWith(q)) return 900 - base.length
  const bi = base.indexOf(q)
  if (bi >= 0) return 700 - bi - base.length * 0.01
  const pi = lp.indexOf(q)
  if (pi >= 0) return 500 - pi - lp.length * 0.01
  // Fuzzy: every query char appears in order somewhere in the path.
  let qi = 0
  for (let i = 0; i < lp.length && qi < q.length; i++) {
    if (lp[i] === q[qi]) qi++
  }
  if (qi === q.length) return 200 - lp.length * 0.01
  return -1
}

// Scoring scans the whole project list, so it runs on a debounced copy of the
// query instead of every keystroke. Opening the picker / clearing the query
// applies at once so the first list never lags.
const MENTION_DEBOUNCE_MS = 80
const mentionQueryDebounced = ref('')
let mentionQueryTimer: ReturnType<typeof setTimeout> | null = null
watch([mentionQuery, mentionOpen], ([q, open], [, wasOpen]) => {
  if (mentionQueryTimer) { clearTimeout(mentionQueryTimer); mentionQueryTimer = null }
  if (!q || (open && !wasOpen)) { mentionQueryDebounced.value = q; return }
  mentionQueryTimer = setTimeout(() => {
    mentionQueryTimer = null
    mentionQueryDebounced.value = mentionQuery.value
  }, MENTION_DEBOUNCE_MS)
})
onBeforeUnmount(() => { if (mentionQueryTimer) clearTimeout(mentionQueryTimer) })
// Apply a pending query now, so a key that acts on the list (Enter/Tab/arrows)
// never targets the list of a query the user already typed past.
function flushMentionQuery() {
  if (!mentionQueryTimer) return
  clearTimeout(mentionQueryTimer)
  mentionQueryTimer = null
  mentionQueryDebounced.value = mentionQuery.value
}

const mentionItems = computed<ProjectEntry[]>(() => {
  const q = mentionQueryDebounced.value.toLowerCase()
  const src = projectFiles.value
  if (!q) return src.slice(0, MENTION_LIMIT)
  // Highest score first; ties keep the (alphabetical) source order.
  return topKByScore(src, (e) => scoreMention(e.path, q), MENTION_LIMIT)
})

// Detect an active `@token` immediately before the caret (no whitespace inside).
function detectMention() {
  const el = composerEl.value
  if (!el) { mentionOpen.value = false; return }
  const caret = el.selectionStart ?? 0
  // Read from the DOM element, not the v-model ref: during IME composition Vue
  // keeps `followUpInput` stale until `compositionend`, which would make the
  // query empty and surface the first-50 (alphabetical) files instead.
  const text = el.value
  let i = caret - 1
  while (i >= 0) {
    const ch = text[i]
    if (ch === '@') break
    if (ch === ' ' || ch === '\n' || ch === '\t') { mentionOpen.value = false; return }
    i--
  }
  if (i < 0 || text[i] !== '@') { mentionOpen.value = false; return }
  // `@` must start a token (preceded by whitespace or be at the very start).
  const prev = i > 0 ? text[i - 1] : ''
  if (prev && !/\s/.test(prev)) { mentionOpen.value = false; return }
  const wasOpen = mentionOpen.value
  mentionStart.value = i
  mentionQuery.value = text.slice(i + 1, caret)
  mentionIndex.value = 0
  mentionOpen.value = true
  // Refresh the file list when a mention session first opens (not on every
  // keystroke) so files added to the folder since the last session appear.
  ensureProjectFiles(!wasOpen)
}

function selectMention(entry: ProjectEntry) {
  const el = composerEl.value
  const caret = el?.selectionStart ?? followUpInput.value.length
  const text = followUpInput.value
  const before = text.slice(0, mentionStart.value)
  const after = text.slice(caret)
  const insert = `@${entry.path}${entry.is_dir ? '/' : ''} `
  followUpInput.value = before + insert + after
  mentionOpen.value = false
  nextTick(() => {
    const pos = before.length + insert.length
    if (el) { el.focus(); el.setSelectionRange(pos, pos) }
  })
}

// Insert a file mention (`@path`) into the composer. Reached from the shared
// file menu — the explorer's right-click AND a file window's ⋯ menu — which
// broadcasts it, because the composer only exists here in the main window.
// Inserts at the caret when the composer is focused, otherwise appends.
function mentionFileInComposer(path: string) {
  const el = composerEl.value
  const cur = followUpInput.value
  const focused = el && document.activeElement === el
  const caret = focused ? (el!.selectionStart ?? cur.length) : cur.length
  const before = cur.slice(0, caret)
  const after = cur.slice(caret)
  const sep = before.length && !/\s$/.test(before) ? ' ' : ''
  const insert = `${sep}@${path} `
  followUpInput.value = before + insert + after
  mentionOpen.value = false
  nextTick(() => {
    const pos = (before + insert).length
    if (el) { el.focus(); el.setSelectionRange(pos, pos) }
  })
}

// ── Saved prompt library (edited in Settings → Prompt Templates) ──────────
const savedPrompts = computed(() => parseSavedPrompts(appSettings.settings?.saved_prompts))

// Insert a saved prompt at the caret, appending when the composer isn't
// focused — same contract as `mentionFileInComposer`. Deliberately does NOT
// send: the user reviews/edits first.
function insertSavedPrompt(p: SavedPrompt) {
  const el = composerEl.value
  const cur = followUpInput.value
  const focused = el && document.activeElement === el
  const caret = focused ? (el!.selectionStart ?? cur.length) : cur.length
  const { value, caret: pos } = insertAtCaret(cur, caret, p.body)
  followUpInput.value = value
  nextTick(() => {
    if (el) { el.focus(); el.setSelectionRange(pos, pos) }
  })
}

// A reference from CapturePicker (Slack / web / note / todo) goes in like a saved prompt.
function insertCaptureRef(text: string) {
  insertSavedPrompt({ id: '', title: '', body: text })
}

// A Slack thread / note / todo picked into this session's composer gets linked
// to the session (best-effort: the reference is already inserted, a failure only
// warns). Every session is a run from the moment it is created, so there is
// always an id here.
function linkPicked(target: LinkTarget) {
  const runId = currentRunId.value
  if (!runId) return
  linkTargetRun(target, runId, 'picker').catch((e) =>
    toast.error(t('sessionLink.pickerLinkFailed', { error: String(e) })),
  )
}

function onComposerKeydown(e: KeyboardEvent) {
  if (slashOpen.value && slashItems.value.length) {
    if (e.key === 'ArrowDown') {
      e.preventDefault()
      slashIndex.value = (slashIndex.value + 1) % slashItems.value.length
      return
    }
    if (e.key === 'ArrowUp') {
      e.preventDefault()
      slashIndex.value = (slashIndex.value - 1 + slashItems.value.length) % slashItems.value.length
      return
    }
    if (e.key === 'Enter' || e.key === 'Tab') {
      e.preventDefault()
      selectSlash(slashItems.value[slashIndex.value])
      return
    }
    if (e.key === 'Escape') {
      e.preventDefault()
      slashOpen.value = false
      return
    }
  }
  if (mentionOpen.value && ['ArrowDown', 'ArrowUp', 'Enter', 'Tab'].includes(e.key)) flushMentionQuery()
  if (mentionOpen.value && mentionItems.value.length) {
    if (mentionIndex.value >= mentionItems.value.length) mentionIndex.value = 0
    if (e.key === 'ArrowDown') {
      e.preventDefault()
      mentionIndex.value = (mentionIndex.value + 1) % mentionItems.value.length
      return
    }
    if (e.key === 'ArrowUp') {
      e.preventDefault()
      mentionIndex.value = (mentionIndex.value - 1 + mentionItems.value.length) % mentionItems.value.length
      return
    }
    if (e.key === 'Enter' || e.key === 'Tab') {
      e.preventDefault()
      selectMention(mentionItems.value[mentionIndex.value])
      return
    }
    if (e.key === 'Escape') {
      e.preventDefault()
      mentionOpen.value = false
      return
    }
  }
  // Enter (no Shift) sends; Shift+Enter inserts a newline.
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault()
    handleSendFollowUp()
  }
}

// A failure only the UI saw goes into the run's log (and from there, or live,
// into its transcript). Only a failed write falls back to a toast.
async function reportLocalLine(runId: string, text: string) {
  const { shown, line } = await live.addLocalLine(runId, text)
  if (!shown) toast.error(line)
}

async function handleSendFollowUp() {
  mentionOpen.value = false
  const text = followUpInput.value.trim()
  const hasImages = pendingImages.value.length > 0
  const hasFiles = pendingFiles.value.length > 0
  if ((!text && !hasImages && !hasFiles) || !currentRunId.value || sendingFollowUp.value) return
  const id = currentRunId.value
  const isFetched = currentStatus.value === 'fetched'
  const wasRunning = currentStatus.value === 'running'
  const runEngine = effectiveEngine.value
  sendingFollowUp.value = true
  try {
    // Always confirm the budget BEFORE echoing anything into the timeline. On
    // decline nothing is pushed and no "thinking" indicator appears.
    const override = await preflightBudget(runEngine)
    if (override === null) return

    const images = takePendingImages()
    const prompt = composePrompt(text, takePendingFilePaths())

    if (isFetched) {
      // First message of a fetched run (fresh session or issue/PR): it becomes
      // the conductor goal.
      await launchConductor(id, prompt, images, override)
      followUpInput.value = ''
      return
    }

    // Show the user message right away, at the end of the conversation (read
    // the newest part first if the window sits mid-log). The run's own record
    // of it — streamed back once sent, or read from its log — replaces it.
    const tr = transcriptRef.value?.runId === id ? transcriptRef.value : null
    if (tr?.hasNewer.value) await tr.openLatest({ quiet: true, why: 'send:hasNewer' })
    tr?.echoUser(prompt, images)
    scrollOutputToBottom() // show the echo immediately
    follow.onSend() // keep following as the reply streams in

    const resumeWith = { permissionMode: permissionMode.value || undefined }
    if (!wasRunning) {
      setLocalRunStatus(id, 'running')
      await live.activate(id, projectId.value)
      await runsStore.resumeRun(id, resumeWith.permissionMode, override)
    }

    // A turn that ends under this send doesn't lose it: the backend resumes the
    // run for it (with the same settings) once that turn is over.
    try {
      await runsStore.sendUserMessage(id, prompt, images, override, resumeWith)
    } catch (e) {
      // Not written yet (the session isn't reading its input), but queued and
      // delivered in order: the echo stays until its record comes in.
      if (!String(e).startsWith('INPUT_QUEUED')) throw e
    }
    followUpInput.value = ''
  } catch (e) {
    // Never sent: take the echo back (the draft stays in the composer); the
    // failure itself goes into the run's log.
    if (transcriptRef.value?.runId === id) transcriptRef.value.dropEcho()
    void reportLocalLine(id, t('run.sendFailed', { error: String(e) }))
  } finally {
    sendingFollowUp.value = false
  }
}

// Permission / question prompts are owned by the global PermissionWindowManager
// (the in-app card stack while the main window is in front, standalone windows
// otherwise) and answered through usePermissionDecisions. One exception: while
// the main window is split, the stack's bottom-right corner and a pop-out window
// would both cover the other pane, so this view docks its own run's request in
// place of the composer. The user can still pop it out into its window.
const perms = usePermissionDecisions()
// The ONE place that decides "split".
const isSplit = computed(() => tabsStore.isSplit)
// KeepAlive keeps a hidden RunView around while other tabs are on screen: only
// the one in view may dock, or the request would vanish from the card stack.
const viewActive = ref(true)
onActivated(() => (viewActive.value = true))
onDeactivated(() => (viewActive.value = false))
const dockedRequest = computed(() => {
  if (isSessionWindow || !isSplit.value || !viewActive.value || perms.surface.value !== 'inline') return null
  const id = currentRunId.value
  const head = id ? perms.headOf(id) : null
  if (!id || !head || perms.poppedOut.value.has(head.request_id)) return null
  return { runId: id, request: head }
})
const dockToken = Symbol('runViewDock')
watch(
  () => dockedRequest.value?.runId ?? null,
  (runId) => setDockedRun(dockToken, runId),
  { immediate: true },
)
onBeforeUnmount(() => setDockedRun(dockToken, null))

const dockPromptRef = ref<InstanceType<typeof RunDock> | null>(null)
// A docked prompt takes the keyboard only when the user wasn't typing: a request
// arriving mid-sentence must not turn their next Enter into "allow".
watch(
  () => dockedRequest.value?.request.request_id ?? null,
  (id, prev) => {
    if (!id || id === prev) return
    const el = document.activeElement as HTMLElement | null
    const typing = !!el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable)
    if (typing) return
    void nextTick(() => dockPromptRef.value?.focus())
  },
  { flush: 'pre' },
)
// The title-bar pill asking to focus this run's request.
watch(perms.focusRequest, async (req) => {
  if (!req || req.runId !== dockedRequest.value?.runId) return
  await nextTick()
  dockPromptRef.value?.focus()
})
function onDockDecide(decision: 'allow' | 'deny', remember: boolean) {
  const d = dockedRequest.value
  if (d) void perms.decide(d.runId, d.request.request_id, decision, remember)
}
function onDockAnswer(answers: Record<string, string>) {
  const d = dockedRequest.value
  if (d) void perms.answerQuestion(d.runId, d.request.request_id, answers)
}
function popOutDocked() {
  const d = dockedRequest.value
  if (d) perms.popOut(d.runId)
}

// ── Native menu: File → New Session and the Session menu (lib/appMenu) ──────
// Only the RunView the user is looking at serves them: not a kept-alive hidden
// tab, not the unfocused half of a split, not a session pop-out (the menu acts
// on the main window). Each Session item is bound only while it applies, which
// is what greys it out in the menu.
const myPane = ref<string | null>(null)
function readPane() {
  myPane.value = rootEl.value?.closest('[data-pane]')?.getAttribute('data-pane') ?? null
}
onMounted(readPane)
onActivated(readPane)
const ownsMenu = computed(
  () => !isSessionWindow && viewActive.value && (!isSplit.value || !myPane.value || myPane.value === tabsStore.focusedPane),
)
/** The head request a menu Approve / Deny would answer (questions need the prompt). */
const menuPermission = computed(() => {
  const id = currentRunId.value
  const head = id ? perms.headOf(id) : null
  return id && head && head.tool_name !== 'AskUserQuestion' ? { runId: id, requestId: head.request_id } : null
})
async function revealRunLog(runId: string) {
  try {
    const path = await runsStore.getRunLogPath(runId)
    if (!path) { toast.info(t('run.noLogFileYet')); return }
    await revealItemInDir(path)
  } catch (e) {
    toast.error(String(e))
  }
}
// Handlers read the state when invoked; only the SET of applicable ids drives
// the (re)binding, so streaming output doesn't churn the menu.
const MENU_HANDLERS: Record<string, () => void> = {
  // File → New Session in this project, over App.vue's project-picker fallback.
  'file.newSession': () => void handleNewSession(),
  'session.stop': () => void handleCancel(),
  'session.approve': () => answerFromMenu('allow'),
  'session.deny': () => answerFromMenu('deny'),
  'session.popOut': () => { if (currentRunId.value) void popoutSession(currentRunId.value) },
  'session.copyId': () => {
    const id = currentRunId.value
    if (!id) return
    navigator.clipboard.writeText(id).then(
      () => toast.success(t('run.sessionIdCopied')),
      (e) => toast.error(String(e)),
    )
  },
  'session.revealLog': () => { if (currentRunId.value) void revealRunLog(currentRunId.value) },
}
function answerFromMenu(decision: 'allow' | 'deny') {
  const p = menuPermission.value
  if (p) void perms.decide(p.runId, p.requestId, decision, false)
}
const menuIds = computed(() => {
  if (!ownsMenu.value) return ''
  const ids = ['file.newSession']
  if (currentRunId.value) {
    if (currentStatus.value === 'running') ids.push('session.stop')
    if (menuPermission.value) ids.push('session.approve', 'session.deny')
    ids.push('session.popOut', 'session.copyId', 'session.revealLog')
  }
  return ids.join(' ')
})
let unbindMenu: (() => void)[] = []
watch(
  menuIds,
  (ids) => {
    unbindMenu.forEach((off) => off())
    unbindMenu = ids ? ids.split(' ').map((id) => registerMenuAction(id, MENU_HANDLERS[id])) : []
  },
  { immediate: true },
)
onBeforeUnmount(() => {
  unbindMenu.forEach((off) => off())
  unbindMenu = []
})

// History toggle dot: some session in the list is waiting for the user while
// the list itself is out of sight.
const anyRunWaiting = computed(() => runsStore.runs.some((r) => !!pendingRequest(r.id)))

// A file menu anywhere (including another webview) asking for an @mention here.
let mentionUnlisten: UnlistenFn | null = null
async function setupMentionBridge() {
  try {
    const unlisten = await listen<{ projectPath: string; path: string }>(
      FILE_MENTION_EVENT,
      (e) => {
        const payload = e.payload
        // Ignore files from a project this screen isn't showing.
        if (!payload?.path || (payload.projectPath && payload.projectPath !== project.value?.path)) return
        mentionFileInComposer(payload.path)
      },
    )
    if (disposed) unlisten()
    else mentionUnlisten = unlisten
  } catch {
    /* running outside the Tauri shell */
  }
}

// Re-fetch fresh PR/issue content from GitHub and overwrite this run's input
// markdown IN PLACE. The existing AI result (output/session) is preserved so
// the user can keep working on it with the refreshed context.
async function handleRefetch(sourceRunId: string) {
  fetchError.value = null
  refetchingRunId.value = sourceRunId
  try {
    await runsStore.refetchRun(sourceRunId)
    // Force-refresh the input markdown shown in the view (output untouched).
    if (inputContentRunId.value === sourceRunId) {
      inputContentRunId.value = null
      await loadInputContent(sourceRunId)
    }
  } catch (e) {
    fetchError.value = String(e)
  } finally {
    refetchingRunId.value = null
  }
}

async function handleCancel() {
  if (!currentRunId.value) return
  const id = currentRunId.value
  try {
    await runsStore.cancelRun(id)
    live.setStatus(id, 'cancelled')
    setLocalRunStatus(id, 'cancelled')
  } catch (e) {
    toast.error(String(e))
  }
}

const deletingRunId = ref<string | null>(null)
const refetchingRunId = ref<string | null>(null)
const clearingAll = ref(false)
const pinningRunId = ref<string | null>(null)
const protectingRunId = ref<string | null>(null)
// The History row's right-click menu (the run it was opened on).
/** `worker`: opened from the conductor's worker panel, not a History row. */
const runMenu = ref<{ open: boolean; x: number; y: number; run: RunRecord | null; worker: boolean }>({
  open: false, x: 0, y: 0, run: null, worker: false,
})
function openRunMenu(run: RunRecord, e: MouseEvent, worker = false) {
  runMenu.value = { open: true, ...menuPoint(e), run, worker }
}
/** A worker row's right-click: the same menu as its History row. A worker in
 * another project isn't in `runs` — its cached meta row stands in. */
function openWorkerMenu(workerId: string, e: MouseEvent) {
  const run = runsStore.runs.find((r) => r.id === workerId) ?? runsStore.runMeta.get(workerId)
  if (run) openRunMenu(run, e, true)
}
function closeRunMenu() {
  runMenu.value = { ...runMenu.value, open: false }
}
// A History row's right-click (the rail emits its id).
function onHistoryRowMenu(runId: string, e: MouseEvent) {
  const run = runsStore.runs.find((r) => r.id === runId)
  if (run) openRunMenu(run, e)
}
const actionsMenuRunId = computed(() => (runMenu.value.open ? runMenu.value.run?.id ?? null : null))
/** The run's action handlers, each closing the menu before it acts. For a
 * worker: rename asks in a dialog (History's inline rename lives on a History
 * row the worker may not have), and the worker panel is re-read afterwards so
 * its title / presence follow the change. */
function runMenuHandlers(run: RunRecord) {
  const worker = runMenu.value.worker
  const handlers: Record<string, (...a: never[]) => unknown> = runActionHandlers(run)
  if (worker) handlers.rename = () => renameWorker(run)
  return Object.fromEntries(
    Object.entries(handlers).map(([k, fn]) => [k, async (...args: unknown[]) => {
      closeRunMenu()
      await (fn as (...a: unknown[]) => unknown)(...args)
      if (worker) void conductorStore.refreshDetail()
    }]),
  )
}
async function renameWorker(run: RunRecord) {
  const title = await prompt({ title: t('run.rename'), label: t('run.runNamePlaceholder'), initialValue: run.title ?? runLabel(run) })
  if (title !== null) await applyRename(run.id, title)
}

// Inline rename state for the History list.
const renamingRunId = ref<string | null>(null)
const renameDraft = ref('')
const renameInputEl = ref<HTMLInputElement | null>(null)
// Only one rename overlay is rendered at a time (v-if on the matching run id),
// so this ref always points at the active input (or null when none is open).
function setRenameInputRef(el: Element | ComponentPublicInstance | null) {
  renameInputEl.value = (el as HTMLInputElement | null) ?? null
}

function startRename(run: RunRecord) {
  renamingRunId.value = run.id
  renameDraft.value = run.title ?? runLabel(run)
  nextTick(() => {
    renameInputEl.value?.focus()
    renameInputEl.value?.select()
  })
}

// Copy the absolute path of this run/session's log file to the clipboard.
async function copyLogPath(run: RunRecord) {
  try {
    const path = await runsStore.getRunLogPath(run.id)
    if (!path) { toast.info(t('run.noLogFileYet')); return }
    await navigator.clipboard.writeText(path)
    toast.success(t('run.logPathCopied'))
  } catch (e) {
    toast.error(String(e))
  }
}

// Copy this run/session's Devdy run ID to the clipboard — the id the devdy MCP
// (session_read) uses to load the session.
async function copySessionId(run: RunRecord) {
  try {
    await navigator.clipboard.writeText(run.id)
    toast.success(t('run.sessionIdCopied'))
  } catch (e) {
    toast.error(String(e))
  }
}

// Open this run/session's log file in a standalone file viewer window.
async function viewLogFile(run: RunRecord) {
  const p = project.value
  if (!p) return
  try {
    const path = await runsStore.getRunLogPath(run.id)
    if (!path) { toast.info(t('run.noLogFileYet')); return }
    await openSurface('file', { projectPath: p.path, path })
  } catch (e) {
    toast.error(String(e))
  }
}

function cancelRename() {
  renamingRunId.value = null
  renameDraft.value = ''
}

async function commitRename(runId: string) {
  if (renamingRunId.value !== runId) return
  try {
    await applyRename(runId, renameDraft.value)
  } finally {
    cancelRename()
  }
}

/** Save a run's title; no change (or empty for a run without one) is a no-op. */
async function applyRename(runId: string, value: string) {
  const title = value.trim()
  const run = runsStore.runs.find(r => r.id === runId)
  if (run && title === (run.title ?? '')) return
  try {
    await runsStore.renameRun(runId, title)
    toast.success(t('run.runRenamed'))
  } catch (err) {
    toast.error(String(err))
  }
}

// ── Run actions (RunActionItems: the History row's right-click menu) ───────

function runActionProps(run: RunRecord) {
  return {
    run,
    isSessionWindow,
    githubUrl: runGithubUrl(run),
    unread: runIsUnread(run),
    stoppable: true,
    resumable: run.status === 'interrupted',
    busy: {
      refetching: refetchingRunId.value === run.id,
      pinning: pinningRunId.value === run.id,
      protecting: protectingRunId.value === run.id,
      deleting: deletingRunId.value === run.id,
    },
  }
}

function runActionHandlers(run: RunRecord) {
  return {
    popout: () => popoutSession(run.id),
    openGithub: () => openRunInBrowser(run),
    refetch: () => handleRefetch(run.id),
    copyLogPath: () => copyLogPath(run),
    copyId: () => copySessionId(run),
    viewLog: () => viewLogFile(run),
    rename: () => startRename(run),
    togglePin: () => handleTogglePin(run),
    toggleProtect: () => handleToggleProtect(run),
    delete: () => handleDeleteRun(run.id),
    markRead: (read: boolean) => handleMarkRead(run, read),
    copyLink: () => copyRunLink(run),
    stop: () => handleStopRun(run),
    resumeInterrupted: () => handleResumeInterrupted(run),
  }
}

/** History menu: mark a finished run read / unread (persisted, shared with the Dashboard). */
async function handleMarkRead(run: RunRecord, read: boolean) {
  run.unread = !read
  try {
    if (read) {
      live.markSeen(run.id)
      await invoke('mark_run_seen', { runId: run.id })
    } else {
      await invoke('mark_run_unread', { runId: run.id })
    }
  } catch (err) {
    run.unread = read
    toast.error(String(err))
  }
}

async function copyRunLink(run: RunRecord) {
  const url = runGithubUrl(run)
  if (!url) return
  try {
    await navigator.clipboard.writeText(url)
    toast.success(t('dashboard.history.menu.linkCopied'))
  } catch (e) {
    toast.error(String(e))
  }
}

/** History menu: resume a session stopped by a crash / power loss, with the
 * recovery follow-up (a conductor brings its interrupted workers). */
async function handleResumeInterrupted(run: RunRecord) {
  try {
    const report = await interruptedRuns.resume([run.id])
    const own = report.results.find((r) => r.run_id === run.id)
    if (own?.outcome === 'not_resumable') toast.error(t('recovery.toast.notResumable'))
    else if (own?.outcome === 'failed') toast.error(own.error ?? t('recovery.toast.partial', { n: 1 }))
  } catch (e) {
    toast.error(String(e))
  }
}

/** History menu: stop a running session (any row, not only the one on screen). */
async function handleStopRun(run: RunRecord) {
  const ok = await confirm({
    title: t('dashboard.history.menu.stopTitle'),
    message: t('dashboard.history.menu.stopMessage', { name: runLabel(run) }),
    confirmLabel: t('dashboard.history.menu.stop'),
  })
  if (!ok) return
  try {
    await runsStore.cancelRun(run.id)
  } catch (e) {
    toast.error(String(e))
  }
}

async function handleTogglePin(run: RunRecord) {
  pinningRunId.value = run.id
  const willPin = !run.pinned
  try {
    await runsStore.setRunPinned(run.id, willPin)
    toast.success(willPin ? t('run.runPinned') : t('run.runUnpinned'))
  } catch (err) {
    toast.error(String(err))
  } finally {
    pinningRunId.value = null
  }
}

// A History row was dragged (RunHistoryRail `pin-move`): pin it at `index`
// among the other pinned rows on screen, or unpin it (`index` null). The
// on-screen rows may be narrowed by search, so the drop is anchored to the
// visible neighbour and applied to the project's full pinned order.
async function handlePinMove(runId: string, index: number | null) {
  try {
    if (index === null) {
      await runsStore.setRunPinned(runId, false)
      toast.success(t('run.runUnpinned'))
      return
    }
    const run = runsStore.runs.find((r) => r.id === runId)
    if (!run) return
    const wasPinned = run.pinned
    const visible = historyRows.value.filter((r) => r.pinned && r.id !== runId).map((r) => r.id)
    const order = runsStore.runs
      .filter((r) => r.pinned && r.project_id === run.project_id && r.id !== runId)
      .map((r) => r.id)
    const before = visible[index]
    const after = visible[visible.length - 1]
    const at = before ? order.indexOf(before) : after ? order.indexOf(after) + 1 : order.length
    order.splice(at < 0 ? order.length : at, 0, runId)
    await runsStore.reorderPinnedRuns(run.project_id, order)
    if (!wasPinned) toast.success(t('run.runPinned'))
  } catch (err) {
    toast.error(String(err))
  }
}

async function handleToggleProtect(run: RunRecord) {
  protectingRunId.value = run.id
  const willProtect = !run.protected
  try {
    await runsStore.setRunProtected(run.id, willProtect)
    toast.success(willProtect ? t('run.runProtected') : t('run.runUnprotected'))
  } catch (err) {
    toast.error(String(err))
  } finally {
    protectingRunId.value = null
  }
}

function clearActiveRunState() {
  if (currentRunId.value) live.discard(currentRunId.value)
  currentRunId.value = null
  inputContent.value = ''
  inputContentRunId.value = null
  inputContentError.value = null
}

async function handleDeleteRun(runId: string) {
  const run = runsStore.runs.find(r => r.id === runId)
  const label = run ? runLabel(run) : t('run.thisRun')
  if (!(await confirm({
    title: t('run.deleteRunTitle'),
    message: t('run.deleteRunMessage', { label }),
    confirmLabel: t('common.delete'),
  }))) return
  deletingRunId.value = runId
  try {
    const leftover = await runsStore.deleteRun(runId)
    if (currentRunId.value === runId) {
      clearActiveRunState()
    } else {
      live.discard(runId)
    }
    // Forget the deleted run so its project tab won't resume onto it, and
    // navigate away from a deep-linked deleted run so the URL stays consistent.
    tabsStore.forgetRun(runId)
    scrollMemory.forget(runId)
    if (activeRunId.value === runId) {
      router.replace(`/projects/${projectId.value}`)
    }
    if (leftover.length) {
      toast.error(t('run.runDeletedWithLeftovers', { count: leftover.length, paths: leftover.join('\n') }))
    } else {
      toast.success(t('run.runDeleted'))
    }
  } catch (err) {
    toast.error(String(err))
  } finally {
    deletingRunId.value = null
  }
}

async function handleClearAllRuns() {
  if (runsStore.runs.length === 0) return
  if (!(await confirm({
    title: t('run.deleteAllRunsTitle'),
    message: t('run.deleteAllRunsMessage'),
    confirmLabel: t('run.deleteAll'),
  }))) return
  clearingAll.value = true
  try {
    await runsStore.deleteAllRuns(projectId.value)
    clearActiveRunState()
    if (activeRunId.value) {
      router.replace(`/projects/${projectId.value}`)
    }
    toast.success(t('run.allRunsDeleted'))
  } catch (err) {
    toast.error(String(err))
  } finally {
    clearingAll.value = false
  }
}

// Open a run in this view: its transcript (see useRunTranscript) follows the
// run on its own — a read of its log, then its live events while it runs.
async function loadRunLog(runId: string) {
  currentRunId.value = runId
  // Kick off loading PR/Issue content in parallel so the Content tab is ready.
  // Standalone sessions have no input markdown — skip.
  const meta = runsStore.runs.find(r => r.id === runId)
  if (meta?.run_type !== 'session') loadInputContent(runId).catch(() => {})
  await transcriptRef.value?.ready
}

async function handleOpenInVscode() {
  if (!project.value) return
  try {
    // Reveal the most recently loaded issue/PR markdown alongside the project folder.
    const run = currentRunId.value
      ? runsStore.runs.find(r => r.id === currentRunId.value)
      : null
    await projectStore.openInVscode(project.value.path, run?.input_path ?? undefined)
  } catch (e) {
    toast.error(String(e))
  }
}

async function handleOpenInFolder() {
  if (!project.value) return
  try {
    await projectStore.openInFolder(project.value.path)
  } catch (e) {
    toast.error(String(e))
  }
}

async function handleOpenInTerminal() {
  if (!project.value) return
  try {
    const settings = await invoke<{ terminal_app: string }>('get_settings')
    await projectStore.openInTerminal(project.value.path, settings.terminal_app)
  } catch (e) {
    toast.error(String(e))
  }
}

function handleRefInput(val: string) {
  refInput.value = val
  needsLinkedIssue.value = false
  linkedIssueInput.value = ''
  fetchError.value = null
  detectedRef.value = null
  if (!val.trim()) return

  // Stay quiet while a URL is still half-typed — `handleFetch` reports the
  // "not a URL" case on submit. An unmapped repo, by contrast, comes from a
  // fully parsed URL, so it is safe to flag live.
  const parsed = parseIssueOrPrUrl(val)
  if (!parsed) return
  // The URL names its own repo — resolve it rather than trusting a selection,
  // so #N is never pulled from a different repo than the one that was pasted.
  const match = findRepoBySlug(repos.value, parsed.slug, repoSlug)
  if (!match) {
    fetchError.value = t('run.repoNotInProject', { slug: parsed.slug })
    return
  }
  detectedRef.value = {
    kind: parsed.kind,
    number: parsed.number,
    repoId: match.id,
    repoName: match.name,
  }
}
</script>

<template>
  <!-- A size container: RunView fits whichever half of a split it is in (down
       to ~360px), so its layout follows its own width, never the window's. -->
  <div ref="rootEl" class="run-pane @container/run flex h-full min-w-0 flex-col overflow-hidden" @click.capture="onRootClickCapture">
    <RunHeader
      :project-name="project?.name ?? null"
      :has-accounts="!!accountCount"
      :show-actions="!isSessionWindow"
      :open-in-disabled="!project"
      :focus-mode="uiLayout.focusMode"
      @open-vscode="handleOpenInVscode"
      @open-folder="handleOpenInFolder"
      @open-terminal="handleOpenInTerminal"
      @toggle-focus="uiLayout.toggleFocus()"
      @settings="router.push(`/projects/${projectId}/settings`)"
    >
      <template #leading>
        <ListPaneButtons v-if="!isSessionWindow && !bodyNarrow" mode="show" />
      </template>
      <template #accounts>
        <RunAccountsMenu
          v-if="accountCount"
          :accounts="activeAccounts"
          :servers="serverChips"
          :servers-tone="serversTone"
          :servers-title="serversTitle"
          :aws="awsChip"
          :azure="azureChip"
          :cloudflare="cloudflareChip"
        />
      </template>
      <!-- What this session is linked to: Slack threads (only when there are
           some), todos, notes. The todo / note menus end with "+ New …", the
           capture filed under this run. Hidden with the rest of the actions in
           a session pop-out (a bare conversation view). -->
      <template #linked>
        <RunLinkedKindMenu kind="slack" :threads="linked.threads.value" @open="(id) => openSurface('slack', { id })" />
        <RunLinkedKindMenu
          kind="todo"
          :items="linked.todos.value"
          @create="openQuickCapture('todo')"
          @open="(id) => openSurface('todos', { id })"
        />
        <RunLinkedKindMenu
          kind="note"
          :items="linked.notes.value"
          @create="openQuickCapture('note')"
          @open="(id) => openSurface('notes', { id })"
        />

        <!-- A run made from an issue: "+ Todo" for that issue, linked to this run (Focus §3.1). -->
        <AddTodoButton
          v-if="currentRun?.run_type === 'analyze_issue' && runGithubUrl(currentRun)"
          :prefill="{
            text: currentRun.title ?? `#${currentRun.ref_number}`,
            projectId: currentRun.project_id,
            runId: currentRun.id,
            sourceUrl: runGithubUrl(currentRun),
          }"
          variant="icon"
        />
      </template>
    </RunHeader>

    <div class="run-body relative flex flex-1 overflow-hidden">
      <!-- Left panel: controls + history (hidden in focus mode, and in a session
           pop-out — that window is locked to its one run, no switcher). Below
           NARROW_BODY_PX it never takes room: it floats over the chat, opened by
           the toggle in the conversation header. -->
      <div
        v-if="historyVisible"
        ref="leftPanelEl"
        class="run-history w-72 max-w-[85%] shrink-0 border-r border-border/60 flex flex-col overflow-hidden"
        :class="historyFloating ? 'is-floating absolute inset-y-0 left-0 z-30 bg-card shadow-2xl shadow-black/20' : 'bg-card/20'"
      >

        <RunHistoryRail
          ref="historyRailRef"
          v-model:tab="leftTab"
          v-model:rename-draft="renameDraft"
          :rows="historyRows"
          :density="historyDensity"
          :loading="runsStore.loading"
          :total="runsStore.runs.length"
          :selected-id="currentRunId"
          :menu-run-id="actionsMenuRunId"
          :renaming-id="renamingRunId"
          :rename-input-ref="setRenameInputRef"
          sortable
          @select="(id) => selectRun(id)"
          @menu="onHistoryRowMenu"
          @rename-commit="commitRename"
          @rename-cancel="cancelRename()"
          @pin-move="handlePinMove"
        >
          <!-- The list head: the shared list-sidebar chrome (components/listDetail).
                 History 12 [2 waiting]               [+ New session] [⋯] [✕]
                 ( 🔍 Search sessions…  (⌘F)                          ⚙︎• )
                 Filtering: Waiting for you                 Clear filters
               ⋯ holds Fetch issue / PR, Re-sort, Clear all and Hide the list;
               the search box's menu holds the status filter and row density
               (lib/runHistoryView). Pinned: only the rows below scroll. -->
          <template #head>
            <ListSidebarHeader
              :title="t('run.history')"
              :count="displayRuns.length"
              :new-label="creatingSession ? t('run.creating') : t('run.newSession')"
              :new-disabled="creatingSession || !!newSessionBlockedByEngine"
              :new-item-label="t('run.newSession')"
              :new-kbd="IS_MAC ? '⌘N' : 'Ctrl+N'"
              :closable="bodyNarrow"
              @new="handleNewSession"
              @close="historyOverlay = false"
            >
              <template v-if="historyCounts.waiting > 0 || historyStatus === 'waiting'" #badge>
                <button
                  type="button"
                  class="h-5 shrink-0 cursor-pointer rounded-full px-2 text-meta font-semibold tabular-nums transition-colors"
                  :class="historyStatus === 'waiting'
                    ? 'bg-warning text-warning-foreground'
                    : 'bg-warning/15 text-warning hover:bg-warning/25'"
                  :aria-pressed="historyStatus === 'waiting'"
                  :title="t('run.waitingBadgeTitle')"
                  @click="historyStatus = historyStatus === 'waiting' ? '' : 'waiting'"
                >
                  {{ t('run.waitingCount', { n: historyCounts.waiting }) }}
                </button>
              </template>
              <template #create>
                <DropdownItem @click="fetchOpen = true">
                  <GitPullRequest class="h-3.5 w-3.5" :stroke-width="1.75" />
                  {{ t('run.fetchIssuePr') }}
                </DropdownItem>
              </template>
              <template #menu>
                <DropdownItem :disabled="!runsStore.orderStale" :title="t('run.resortSessionsTitle')" @click="runsStore.sortRuns()">
                  <ArrowUpDown class="h-3.5 w-3.5" :stroke-width="1.75" />
                  {{ t('run.resortSessions') }}
                </DropdownItem>
              </template>
              <template #danger>
                <DropdownItem
                  variant="destructive"
                  :disabled="clearingAll || runsStore.runs.length === 0"
                  :title="t('run.clearAllRunsTitle')"
                  @click="handleClearAllRuns"
                >
                  <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
                  {{ clearingAll ? t('run.clearing') : t('run.clearAll') }}
                </DropdownItem>
              </template>
            </ListSidebarHeader>

            <div v-if="runsStore.runs.length > 0" class="px-2.5 pb-1.5 pt-0.5">
              <ListSearchBox
                v-model="sessionSearch"
                :autofocus="false"
                :placeholder="t('run.searchSessionsPlaceholder')"
                :filter-active="historyViewChanged"
              >
                <template #filters>
                  <ListMenuLabel>{{ t('run.historyStatusTitle') }}</ListMenuLabel>
                  <ListMenuCheck
                    v-for="s in historyStatuses"
                    :key="s || 'all'"
                    radio
                    :checked="historyStatus === s"
                    :dot="HISTORY_STATUS_DOT[s]"
                    :count="historyCounts[s]"
                    @click="historyStatus = s"
                  >
                    {{ historyStatusLabel(s) }}
                  </ListMenuCheck>
                  <DropdownSeparator />
                  <ListMenuLabel>{{ t('run.density.title') }}</ListMenuLabel>
                  <ListMenuCheck
                    v-for="d in RUN_HISTORY_DENSITIES"
                    :key="d"
                    radio
                    :checked="historyDensity === d"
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

            <!-- Fetch issue / PR (from ⋯): a panel anchored under this head,
                 over the rows (the rail clips overflow). -->
            <RunFetchPanel
              v-if="fetchOpen"
              :ref-input="refInput"
              v-model:linked-issue="linkedIssueInput"
              :no-repos="repos.length === 0"
              :error="fetchError"
              :detected="detectedRef"
              :needs-linked-issue="needsLinkedIssue"
              :fetching="fetching"
              @update:ref-input="handleRefInput"
              @fetch="handleFetch()"
              @submit-linked="handleSubmitLinkedIssue"
              @close="fetchOpen = false"
            />
          </template>

          <!-- Files tab: VSCode-style lazy file tree for this project. -->
          <template #files>
            <FileTree
              v-show="leftTab === 'files'"
              v-if="project?.path"
              :project-path="project.path"
              :active="leftTab === 'files'"
              :title="t('run.files')"
              :closable="bodyNarrow"
              @open-file="openFile"
              @close="historyOverlay = false"
            />
          </template>
        </RunHistoryRail>

      </div>

      <!-- Terminal panel (split-pane: Content | AI Result) -->
      <div class="run-main flex-1 min-w-0 flex flex-col overflow-hidden bg-background">
        <!-- No sessions yet: hide the Content / AI Result panels entirely and
             show a single centered empty state. -->
        <div v-if="noSession" class="flex-1 flex items-center justify-center p-6">
          <div class="text-center max-w-xs">
            <MessageSquare class="h-10 w-10 text-foreground/20 mx-auto mb-4" :stroke-width="1" />
            <p class="text-sm font-medium text-foreground/70 mb-1.5">{{ t('run.noSessionsYet') }}</p>
            <p class="text-xs text-subtle-foreground leading-relaxed mb-4">
              {{ t('run.createNewSessionHint') }}
            </p>
            <Button :disabled="creatingSession || !!newSessionBlockedByEngine" @click="handleNewSession" :title="newSessionBlockedByEngine ? t(newSessionBlockedByEngine) : undefined">
              <Plus class="h-3.5 w-3.5" :stroke-width="2" />
              {{ creatingSession ? t('run.creating') : t('run.newSession') }}
            </Button>
          </div>
        </div>

        <!-- Split container -->
        <div
          v-else
          ref="splitContainerEl"
          class="flex-1 flex overflow-hidden min-h-0"
        >
          <!-- Content column (hidden for sessions or when toggled off) -->
          <div
            v-if="contentVisible"
            class="run-column flex flex-col overflow-hidden bg-background min-w-0 min-h-0"
            :style="{ width: contentWidth }"
          >
            <!-- h-8: same row height as the rail tab bar and the AI Result
                 header, so all three border lines meet up. -->
            <div class="run-titlebar flex items-center gap-2 px-3 h-8 bg-card border-b border-border shrink-0">
              <FileText class="h-3.5 w-3.5 text-subtle-foreground" :stroke-width="1.5" />
              <span class="text-meta font-mono text-subtle-foreground">{{ t('run.content') }}</span>
            </div>
            <div class="flex-1 min-h-0 overflow-auto p-4">
              <template v-if="!currentRunId">
                <div class="flex items-center justify-center h-full">
                  <div class="text-center">
                    <FileText class="h-8 w-8 text-foreground/20 mx-auto mb-3" :stroke-width="1" />
                    <p class="text-xs text-subtle-foreground font-mono">{{ t('run.fetchToBegin') }}</p>
                  </div>
                </div>
              </template>
              <template v-else-if="inputContentLoading">
                <div class="flex items-center gap-2 text-xs text-muted-foreground">
                  <Loader2 class="h-3.5 w-3.5 animate-spin text-primary" :stroke-width="2" />
                  <span>{{ t('run.loadingContent') }}</span>
                </div>
              </template>
              <template v-else-if="inputContentError">
                <div class="text-xs text-destructive">
                  <p class="font-medium mb-1">{{ t('run.couldNotLoadContent') }}</p>
                  <p class="text-subtle-foreground">{{ inputContentError }}</p>
                </div>
              </template>
              <template v-else-if="inputContent">
                <div
                  v-file-links="fileMatcher"
                  v-mermaid
                  v-copy-code
                  v-html="renderText(inputContent)"
                  class="markdown-output text-sm leading-relaxed text-foreground"
                  @click="onProseClick"
                />
              </template>
              <template v-else>
                <p class="text-xs text-subtle-foreground">{{ t('run.noContentAvailable') }}</p>
              </template>
            </div>
          </div>

          <!-- Resize handle (only when both panels are visible) -->
          <div
            v-if="showResizeHandle"
            class="group relative shrink-0 w-px bg-border cursor-col-resize select-none"
            :class="{ 'bg-primary/60': isResizing }"
            @mousedown="startResize"
          >
            <!-- Wider hover hit area for easier grabbing. Extends only to the
                 right so it never overlaps the Content column's scrollbar. -->
            <div
              class="absolute inset-y-0 left-0 -right-2.5 z-10 transition-colors group-hover:bg-primary/30"
              :class="{ 'bg-primary/40': isResizing }"
            />
          </div>

          <!-- AI Result column (always shown; full width when Content is hidden) -->
          <div
            ref="resultSplitEl"
            class="run-column relative flex overflow-hidden bg-background min-w-0 min-h-0"
            :style="{ width: resultWidth }"
          >
            <!-- AI result main content (left; always flex-1 so it fills the
                 space the moment the question panel appears/disappears — no
                 intermediate frame where the column is stuck at a fixed width). -->
            <div class="relative flex-1 flex flex-col overflow-hidden min-w-0 min-h-0">
            <RunTitlebar
              :title="currentRun ? runLabel(currentRun) : null"
              :ref-text="currentRun ? runRefText(currentRun) : null"
              :history-toggle="historyUndocked"
              :history-open="historyToggleOpen"
              :any-waiting="anyRunWaiting"
              :can-toggle-content="canToggleContent"
              :content-visible="contentVisible"
              @toggle-history="toggleHistory"
              @toggle-content="showContent = !showContent"
            />

            <!-- The conversation: a window of the run's log, continued live
                 while it runs (see useRunTranscript). -->
            <RunConversation
              v-if="showConversation"
              ref="convRef"
              :entries="tEntries"
              :reset-key="currentRunId"
              :running="currentStatus === 'running'"
              :awaiting-input="!!(currentRunId && pendingRequest(currentRunId))"
              :render-text="renderText"
              :file-matcher="fileMatcher"
              :can-edit-messages="canEditMessages"
              :loading="tLoading"
              :loading-text="t('run.loadingLog')"
              :has-stream="tHasStream"
              :legacy-html="legacyHtml"
              :has-older="tHasOlder"
              :has-newer="tHasNewer"
              :loading-more="tLoadingMore"
              :older-label="t('run.showEarlier', { count: HISTORY_PAGE_STEP })"
              :newer-label="t('run.showLater', { count: HISTORY_PAGE_STEP })"
              @scroll="onConvScroll"
              @older="showEarlierHistory"
              @newer="showLaterHistory"
              @open-file="openFile"
              @edit-message="editAndResend"
              @open-url="onOpenUrl"
              @prose-click="onProseClick"
            />

            <!-- Empty state -->
            <div v-else class="flex-1 flex items-center justify-center p-4">
              <div class="text-center max-w-xs">
                <Terminal class="h-8 w-8 text-foreground/20 mx-auto mb-3" :stroke-width="1" />
                <template v-if="currentRunId && currentStatus === 'fetched'">
                  <p class="text-xs font-medium text-warning/80 font-mono mb-1">{{ t('run.notRun') }}</p>
                  <!-- A fresh session needs a typed goal; an issue/PR can Run on its
                       default prompt. -->
                  <p class="text-meta text-subtle-foreground leading-relaxed">
                    {{ currentIsSession ? t('run.notRunSessionHint') : t('run.notRunHint') }}
                  </p>
                </template>
                <p v-else class="text-xs text-subtle-foreground font-mono">
                  {{ t('run.fetchIssueOrPrThenRun') }}
                </p>
              </div>
            </div>

            <!-- Jump-to-latest: shown when the reader has scrolled up from the
                 end, or the window sits mid-log (after a jump). -->
            <RunLatestButton
              v-if="showConversation && tHasStream && !tLoading && (awayFromBottom || tHasNewer)"
              @click="scrollToLatest"
            />
            </div>

          </div>
        </div>

        <!-- Split view: this run's permission / question prompt, docked in place
             of the composer. Not split, it is answered in the app-wide card stack
             or its own window instead (PermissionWindowManager). -->
        <RunDock
          v-if="dockedRequest"
          ref="dockPromptRef"
          :request="dockedRequest.request"
          :allowed-tools="live.get(dockedRequest.runId)?.allowedTools ?? []"
          :render-text="renderText"
          @decide="onDockDecide"
          @answer="onDockAnswer"
        >
          <template #actions>
            <Button
              variant="ghost"
              size="icon-sm"
              :title="t('run.popOutPrompt')"
              :aria-label="t('run.popOutPrompt')"
              @click="popOutDocked"
            >
              <SquareArrowOutUpRight class="h-3 w-3" :stroke-width="2" />
            </Button>
          </template>
        </RunDock>

        <!-- Composer: prompt input on top, run controls in the footer below -->
        <RunComposer
          v-else-if="composerVisible"
          ref="composerRef"
          v-model="followUpInput"
          v-model:slash-index="slashIndex"
          v-model:mention-index="mentionIndex"
          v-model:permission-mode="permissionMode"
          :placeholder="chatPlaceholder"
          :sending="sendingFollowUp"
          :status="currentStatus"
          :chat-eligible="chatEligible"
          :send-label="chatSendLabel"
          :send-is-run="chatSendLabel === t('run.sendLabelRun')"
          :primary-disabled="primaryDisabled"
          can-attach
          :dragging="isDraggingFile"
          :expanded="composerExpanded"
          :slash-open="slashOpen"
          :slash-items="slashItems"
          :mention-open="mentionOpen"
          :mention-items="mentionItems"
          :images="pendingImages"
          :files="pendingFiles"
          :engine="effectiveEngine"
          :engine-label="engineBadgeLabel"
          :model-label="composerModelShortLabel"
          :settings-title="runSettingsTitle"
          :settings-open="runSettingsOpen"
          :model-pin="pinnedModel"
          :model-options="modelOptionsForChips"
          :default-model-label="defaultModelShortLabel"
          :is-custom="isCustom"
          :engine-locked="engineLocked"
          :other-engine="handoffEngine"
          :permission-options="PERMISSION_MODE_OPTIONS"
          @keydown="onComposerKeydown"
          @input="onComposerInput"
          @paste="onComposerPaste"
          @blur="mentionOpen = false; slashOpen = false"
          @select-slash="selectSlash"
          @select-mention="(item) => selectMention(item as ProjectEntry)"
          @remove-image="removePendingImage"
          @remove-file="removePendingFile"
          @attach="onPickFiles"
          @toggle-expand="toggleComposerExpand"
          @toggle-settings="toggleRunSettingsMenu"
          @close-settings="closeRunSettingsMenu"
          @select-model="onModelSelect"
          @select-engine="onSelectEngine"
          @reset-settings="onResetSettings"
          @open-settings="openAppSettings()"
          @switch-engine="handoffTarget = handoffEngine; closeRunSettingsMenu()"
          @cancel="handleCancel"
          @primary="handlePrimaryAction"
        >
          <template #banner>
            <EngineBanner
              v-if="engineBannerStatus"
              :engine="effectiveEngine as EngineId"
              :state="engineBannerStatus.state"
              :version="engineBannerStatus.requiredVersion"
              :progress="engineBannerStatus.progress"
              :error-code="engineBannerStatus.error"
              @install="enginesStore.install($event)"
              @retry="enginesStore.install($event)"
              @open-engines="$router.push('/settings?section=engine')"
            />
            <CodexNotLoggedInBanner
              v-if="codexNotLoggedIn"
              :account-label="codexNotLoggedInLabel"
              @login="$router.push('/settings?section=codex')"
              @open-settings="$router.push('/settings?section=codex')"
            />
            <RunAttentionBanner
              v-if="currentStatus === 'running' && session?.attention.length"
              :notices="session.attention"
              @stop="handleCancel"
            />
            <ConnectorWarningBanner
              v-if="connectorWarning && currentRunId"
              :warning="connectorWarning"
              @connect="openUrl(CLAUDE_CONNECTORS_URL)"
              @hide="connectorStore.hideRunWarning(currentRunId)"
            />
            <BrowserConsentBanner :project-id="projectId" :active="currentStatus === 'running'" />
          </template>
          <template #usage>
            <ContextMeter
              :tokens="contextTokens"
              :model="contextModel"
              :rate-limit="contextRateLimit"
              @compact="sendSlashCommand('/compact')"
            />
            <span v-if="contextTokens > 0" class="shrink-0 text-2xs text-subtle-foreground">·</span>
            <BudgetBadge />
            <BrowserTabsChip :run-id="currentRunId" :active="currentStatus === 'running'" />
          </template>
          <template #tools>
            <SavedPromptPicker
              v-if="savedPrompts.length"
              :prompts="savedPrompts"
              :disabled="sendingFollowUp"
              @insert="insertSavedPrompt"
            />
            <CapturePicker
              :project-id="projectId"
              :disabled="sendingFollowUp"
              @insert="insertCaptureRef"
              @picked="linkPicked"
            />
          </template>
        </RunComposer>
      </div>

      <!-- Side panels: Worker (a live conductor, or a fresh session / issue /
           PR not launched yet, so its worker limit can be set before the goal
           is sent), Messages, Changed files, Bash commands. -->
      <SidePanelStrip
        :panels="sidePanels"
        :open-id="sidePanelOpenId"
        :floating="bodyNarrow"
        @update:open-id="setSidePanel"
      />
    </div>

    <!-- Right-click menu of a History row or a conductor's worker (teleported,
         anchored to the pointer). Lives here, not in the History list, so it
         also works where History is hidden (a session's own window). -->
    <ContextMenu :open="runMenu.open" :x="runMenu.x" :y="runMenu.y" @close="closeRunMenu">
      <template v-if="runMenu.run">
        <RunActionItems v-bind="runActionProps(runMenu.run)" section="actions" v-on="runMenuHandlers(runMenu.run)" />
        <RunActionItems v-bind="runActionProps(runMenu.run)" section="delete" v-on="runMenuHandlers(runMenu.run)" />
      </template>
    </ContextMenu>

    <WorkerBulkSettingsModal
      :open="workerSettingsOpen"
      :workers="conductorWorkers"
      @close="workerSettingsOpen = false"
      @applied="onWorkerSettingsApplied"
    />

    <!-- Engine-switch dialog: carry context to the other engine -->
    <Modal
      :open="!!handoffTarget"
      size="sm"
      :closable="!handingOff"
      @close="closeHandoffDialog"
    >
      <template #header>
        <Cpu class="h-4 w-4 text-primary shrink-0" :stroke-width="2" />
        <h3 class="text-sm font-semibold flex-1">
          {{ t('run.switchTo') }} <span class="font-mono">{{ handoffTarget }}</span>
        </h3>
      </template>

      <div class="px-4 py-3 text-xs text-foreground/80 space-y-1.5">
        <p>
          {{ t('run.handoffIntro') }}
          <span class="font-mono">{{ currentRun?.engine || t('run.currentEngine') }}</span>.
          {{ t('run.handoffQuestion', { engine: handoffTarget }) }}
        </p>
        <ul class="list-disc pl-4 text-subtle-foreground space-y-0.5">
          <li>{{ t('run.handoffContinueBullet', { engine: handoffTarget }) }}</li>
        </ul>
        <p v-if="currentStatus === 'running'" class="text-warning-foreground font-medium mt-1">
          {{ t('run.handoffRunningWarning') }}
        </p>
      </div>

      <template #footer>
        <Button variant="outline" :disabled="handingOff" @click="closeHandoffDialog">
          {{ t('common.cancel') }}
        </Button>
        <Button :disabled="handingOff" @click="doHandoff(handoffTarget!)">
          <RotateCcw v-if="handingOff" class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
          {{ handingOff ? t('run.loadingContext') : t('run.continueCurrentSession', { engine: handoffTarget }) }}
        </Button>
      </template>
    </Modal>

    <!-- Floating actions for a text selection in the AI-result output: translate
         it, or keep it as a note filed under this run.
         `mousedown.prevent` keeps the selection alive through the click. -->
    <Teleport to="body">
      <div
        v-if="translateTrigger"
        class="fixed z-[65] flex items-center gap-px overflow-hidden rounded-md border border-border bg-card shadow-lg shadow-black/30"
        :style="{ left: translateTrigger.x + 'px', top: translateTrigger.y + 'px' }"
      >
        <button
          class="inline-flex items-center gap-1 px-2 py-1 text-meta font-medium text-primary hover:bg-accent/60 transition-colors cursor-pointer"
          :title="t('run.translateSelection')"
          @mousedown.prevent
          @click="openTranslate"
        >
          <Languages class="h-3 w-3" :stroke-width="1.75" />
          {{ t('run.translate') }}
        </button>
        <span class="h-4 w-px bg-border" />
        <button
          class="inline-flex items-center gap-1 px-2 py-1 text-meta font-medium text-foreground/80 hover:bg-accent/60 transition-colors cursor-pointer"
          :title="t('run.saveSelectionAsNoteTitle')"
          @mousedown.prevent
          @click="captureSelectionAsNote"
        >
          <StickyNote class="h-3 w-3" :stroke-width="1.75" />
          {{ t('run.saveSelectionAsNote') }}
        </button>
        <span class="h-4 w-px bg-border" />
        <button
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

    <!-- Translation result popover -->
    <TranslatePopover
      v-if="activeTranslation"
      :text="activeTranslation.text"
      :x="activeTranslation.x"
      :y="activeTranslation.y"
      :initial-lang="defaultTranslateLang"
      @close="closeTranslate"
    />
  </div>
</template>

<!-- Markdown output styling is global (src/assets/base.css): the streaming AI
     result is rendered via v-html inside <StreamLog>, which scoped :deep() rules
     here cannot reach. -->
