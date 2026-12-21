<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { emit as emitEvent, listen } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { useI18n } from 'vue-i18n'
import DockWindowButton from '@/components/surfaces/DockWindowButton.vue'
import { useRouter } from 'vue-router'
import { openUrl } from '@tauri-apps/plugin-opener'
import { usePrInboxStore, prKey, type PrInboxItem, type PrPromptKind } from '@/stores/prInbox'
import { useMyPrsStore } from '@/stores/myPrs'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useGithubAccountsStore } from '@/stores/githubAccounts'
import { invoke } from '@/lib/tauri'
import {
  Button, Skeleton, ContextMenu, DropdownItem, DropdownSeparator, PageHeader, PageHeaderSearch, Banner,
} from '@/components/ui'
import PrInboxCard from '@/components/prInbox/PrInboxCard.vue'
import MyPrSessionList from '@/components/prInbox/MyPrSessionList.vue'
import MyPrSessionPicker, { type PickableSession } from '@/components/prInbox/MyPrSessionPicker.vue'
import PrInboxTabs from '@/components/prInbox/PrInboxTabs.vue'
import MyPrDisplaySections from '@/components/prInbox/MyPrDisplaySections.vue'
import {
  myPrsBody, myPrTabCounts, myPrTabNews, myPrTabOf, planMyPrFocus,
  type MyPrItem, type MyPrTab, type PrInboxTab, type PrInboxTarget,
} from '@/lib/myPrs'
import { myPrAction } from '@/lib/myPrSessions'
import { runTitle } from '@/lib/runtimeDashboard'
import type { RunRecord } from '@/stores/runs'
import InboxGroupHeader from '@/components/inbox/InboxGroupHeader.vue'
import InboxList from '@/components/inbox/InboxList.vue'
import { useInboxKeyboard } from '@/composables/useInboxKeyboard'
import PrInboxFiltersPanel, { type PrFilterDimension } from '@/components/prInbox/PrInboxFiltersPanel.vue'
import PrInboxDisplayPanel from '@/components/prInbox/PrInboxDisplayPanel.vue'
import InboxOptionsButton from '@/components/inbox/InboxOptionsButton.vue'
import ListFilterSummary from '@/components/listDetail/ListFilterSummary.vue'
import PrInboxBotAccountsModal from '@/components/prInbox/PrInboxBotAccountsModal.vue'
import PrInboxPromptModal from '@/components/prInbox/PrInboxPromptModal.vue'
import TodoCaptureModal from '@/components/focus/TodoCaptureModal.vue'
import type { TodoPrefill } from '@/lib/focus'
import {
  groupPrInbox,
  isGroupCollapsedByDefault,
  type PrGroup,
} from '@/lib/prInboxGrouping'
import {
  ambiguousRepoNames,
  applyFilters,
  buildFilterOptions,
  bulkReviewCandidates,
  canReReview,
  canStartReview,
  effectiveAccountCount,
  effectiveFilters,
  makeAccountTone,
  hasActiveFilters,
  makeBotPredicate,
  normalizeLogin,
  reviewStatusOf,
  BULK_REVIEW_CAP,
  UNMAPPED_PROJECT_VALUE,
  type PrFilterOption,
} from '@/lib/prInboxFilters'
import { useToast } from '@/composables/useToast'
import { usePrReviewActions } from '@/composables/usePrReviewActions'
import { useEnginesStore } from '@/stores/engines'
import { useAppSettingsStore } from '@/stores/appSettings'
import { blockReasonForEngine } from '@/lib/engines'
import { useConfirm } from '@/composables/useConfirm'
import { useFloatingWindow } from '@/composables/useFloatingWindow'
import { useOnScreen } from '@/composables/useOnScreen'
import { useRunStatusEvents } from '@/composables/useRunStatusEvents'
import { WINDOW_OPEN_RUN, type WindowOpenRun } from '@/lib/sessionLinks'
import { PR_INBOX_WINDOW_OPEN_ROUTE, type PrInboxWindowOpenRoute } from '@/lib/prInboxWindow'
import { visibleInterval } from '@/lib/visibleInterval'
import {
  GitPullRequest, RefreshCw, Sparkles, User, Bot, Folder, BookMarked,
  CircleDashed, EyeOff, KeyRound, ExternalLink, SearchX, RotateCcw, Link, ListPlus, FolderPlus,
  Eye, Link2, Unlink,
} from 'lucide-vue-next'

// Named explicitly (devtools / warnings): an inferred name is a build detail
// that minification can change.
defineOptions({ name: 'PrInboxView' })

const props = withDefaults(defineProps<{
  /** Rendered in its own OS window (PrInboxWindow): no router of the app and
   * no liveRuns stream there, so navigation becomes a request to the main
   * window (App.vue) and run status comes from useRunStatusEvents. */
  standalone?: boolean
}>(), { standalone: false })

const { t } = useI18n()
const router = useRouter()
const store = usePrInboxStore()
const myPrs = useMyPrsStore()
const live = useLiveRunsStore()
const githubAccounts = useGithubAccountsStore()
const { toast } = useToast()
const engines = useEnginesStore()
const appSettings = useAppSettingsStore()
const { confirm } = useConfirm()

// Always opens on the PRs to review; a notification may switch it.
const tab = ref<PrInboxTab>('review')
/** The "My PRs" tab shown (meaningful while `tab` is not `review`). */
const myTab = computed<MyPrTab>(() => (tab.value === 'review' ? 'fix' : tab.value))
const mySearch = ref('')

function switchTab(next: PrInboxTab) {
  if (next === 'review') pendingPrKey.value = null
  tab.value = next
}

function openMyPrUrl(url: string) {
  openUrl(url).catch(() => { /* opener unavailable */ })
}

const reviewBlockReason = computed(() => {
  const eng = appSettings.settings?.default_engine ?? 'claude'
  return blockReasonForEngine(eng, engines)
})

// Shared clock for relative times + the stale badge, ticking once a minute so
// a long-open inbox doesn't freeze at "just now". In its own window the screen is
// plainly mounted; as a tab of the main window it sits in <KeepAlive>, where the
// clock keeps ticking while parked, so it is right when the tab comes back.
const now = ref(Date.now())
let stopClock: (() => void) | null = null

onMounted(() => {
  void store.load()
  void myPrs.load()
  // The configured account list decides whether cards show the "review as"
  // account chip. This window has its own Pinia, so Settings edits made in the
  // main window only arrive on a re-fetch (see the focus resync below).
  if (githubAccounts.accounts.length === 0) githubAccounts.fetch()
  stopClock = visibleInterval(() => { now.value = Date.now() }, 60_000)
})
onBeforeUnmount(() => {
  stopClock?.()
  stopClock = null
})

// --- My PRs ------------------------------------------------------------------

// Drafts shown for a notification's PR although the saved choice hides them.
const draftsRevealed = ref(false)
const showDrafts = computed(() => myPrs.showDrafts || draftsRevealed.value)
const myCounts = computed(() => (myPrs.loaded || myPrs.items.length > 0 ? myPrTabCounts(myPrs.items, showDrafts.value) : null))
const myNews = computed(() => myPrTabNews(myPrs.items, myPrs.seen, showDrafts.value))
const myBody = computed(() => myPrsBody({
  itemCount: myPrs.items.length,
  loaded: myPrs.loaded,
  loading: myPrs.loading,
  failed: myPrs.error !== null || myPrs.errors.length > 0,
}))

const myFailure = computed(() => myPrs.error !== null
  ? { title: t('prInbox.mine.loadingError', { error: myPrs.error }), detail: '' }
  : {
      title: t('prInbox.mine.accountsFailed', { count: myPrs.errors.length }, myPrs.errors.length),
      detail: `${myPrs.errors.map(e => e.account_label).join(', ')} — ${t('prInbox.partialFailBody')}`,
    })

function setShowDrafts(value: boolean) {
  draftsRevealed.value = false
  myPrs.setShowDrafts(value)
}

// A response that arrives while its details are on screen is already seen; one
// that arrives while the view is hidden counts once the user is back. Not while
// a clicked notification is about to open another PR instead.
const onScreen = useOnScreen()
const pendingPrKey = ref<string | null>(null)
watch([() => myPrs.items, tab, onScreen, pendingPrKey], () => {
  if (!onScreen.value || pendingPrKey.value || tab.value === 'review' || !myPrs.selectedKey) return
  const selected = myPrs.items.find(i => i.key === myPrs.selectedKey)
  if (selected && myPrTabOf(selected) === tab.value) myPrs.markSeen(selected.key)
})

// --- Notification clicks -------------------------------------------------------
// A window that was just opened takes the target; an open one gets the event.
// Both end up in goToTarget, and a PR waits in `pendingPrKey` for the first load
// and for the view to be on screen (a parked one is out of the DOM: no scrolling).
const myList = ref<InstanceType<typeof MyPrSessionList> | null>(null)

// A target on the user's own PRs lands on the tab that holds the PR (known
// once the list is loaded; "to fix" until then).
function goToTarget(target: PrInboxTarget | null) {
  if (!target) return
  if (target.tab === 'asked') { switchTab('review'); return }
  const item = target.key ? myPrs.items.find(i => i.key === target.key) : undefined
  switchTab(item ? myPrTabOf(item) : 'fix')
  pendingPrKey.value = target.key
}

watch([pendingPrKey, () => myPrs.loaded, onScreen], async () => {
  const key = pendingPrKey.value
  if (!key) return
  const plan = planMyPrFocus(key, { items: myPrs.items, loaded: myPrs.loaded, onScreen: onScreen.value, showDrafts: showDrafts.value })
  if (plan.step === 'wait') return
  if (plan.step === 'missing') {
    pendingPrKey.value = null
    // When nothing could be loaded the error on screen is the answer.
    if (myBody.value !== 'error') toast.info(t('prInbox.mine.notListed', { pr: key }))
    return
  }
  mySearch.value = ''
  if (plan.revealDrafts) draftsRevealed.value = true
  tab.value = plan.tab
  myPrs.selectedKey = key
  await nextTick()
  await myList.value?.reveal(key)
  // Done, so the watcher above marks it seen — unless another click came in.
  if (pendingPrKey.value === key) pendingPrKey.value = null
})

let unlistenTarget: (() => void) | null = null
let unmounted = false
const takeTarget = () => invoke<PrInboxTarget | null>('take_pr_inbox_target')
onMounted(async () => {
  try {
    const unlisten = await listen<PrInboxTarget>('pr-inbox-focus', (e) => {
      goToTarget(e.payload)
      // Handled here: the next window to open must not jump to it again.
      takeTarget().catch(() => {})
    })
    if (unmounted) { unlisten(); return }
    unlistenTarget = unlisten
    goToTarget(await takeTarget())
  } catch {
    /* outside the Tauri shell */
  }
})
onBeforeUnmount(() => {
  unmounted = true
  unlistenTarget?.()
})

// Standalone window: a light status feed (run:activated / run:done:<id>) for
// the PRs' linked review runs, instead of the main window's liveRuns.
const windowRuns = props.standalone
  ? useRunStatusEvents(() => store.items
    .filter(i => i.existing_run_id)
    .map(i => ({ id: i.existing_run_id!, status: i.existing_run_status })))
  : null

// Effective status for a PR's linked review run: a live streaming status (the
// liveRuns store, or the window's status feed) wins over the DB snapshot taken
// at refresh time.
function runStatus(item: PrInboxItem): string | null {
  if (!item.existing_run_id) return null
  const liveStatus = windowRuns
    ? windowRuns.status(item.existing_run_id)
    : live.statusOf(item.existing_run_id)
  return liveStatus ?? item.existing_run_status
}

// Standalone window: same window-priority behaviour as the other pop-outs
// (on top while focused), and resync on focus — the inbox plus the
// GitHub account list (its own Pinia here). Throttled on the last ATTEMPT, not
// the last success: a refresh is a GitHub search per account, and a failing
// one must not re-fire on every focus.
if (props.standalone) useFloatingWindow()
const FOCUS_REFRESH_MS = 60_000
let unlistenFocus: (() => void) | null = null
if (props.standalone) {
  onMounted(async () => {
    try {
      unlistenFocus = await getCurrentWindow().onFocusChanged(({ payload: focused }) => {
        if (!focused || store.loading || bulk.value !== null) return
        if (Date.now() - store.lastAttemptAt <= FOCUS_REFRESH_MS) return
        void store.refresh()
        void myPrs.refresh()
        void githubAccounts.fetch()
      })
    } catch {
      /* outside the Tauri shell */
    }
  })
  onBeforeUnmount(() => unlistenFocus?.())
}

// --- Filtering + grouping ---------------------------------------------------
// Pure logic lives in lib/prInboxFilters + lib/prInboxGrouping (unit-tested);
// this only wires it to the store and the live run status.

const isBot = computed(() => makeBotPredicate(store.botLogins))
const statusOf = (item: PrInboxItem) => reviewStatusOf(item, runStatus(item))
// Not persisted: a search is a one-off lookup, not a reading preference.
const search = ref('')

// Filter options come from what the user can see — hidden bots don't add
// options or inflate counts.
// PRs already reviewed with another account are left out entirely while
// hidden (store.shownItems) — one summary row stands for them.
const hiddenElsewhereCount = computed(() => store.items.length - store.shownItems.length)
const filterOptions = computed(() => buildFilterOptions(
  store.hideBots ? store.shownItems.filter(i => !isBot.value(i)) : store.shownItems,
  statusOf,
))
const activeFilters = computed(() => effectiveFilters(store.filters, filterOptions.value))
const filtering = computed(() => hasActiveFilters(activeFilters.value) || search.value.trim() !== '')
const filtered = computed(() => applyFilters(store.shownItems, activeFilters.value, search.value, statusOf))
const grouped = computed(() => groupPrInbox(filtered.value, {
  groupBy: store.groupBy,
  hideBots: store.hideBots,
  isBot: isBot.value,
}))

// Card context: bare `repo #num` unless the repo name is ambiguous across
// owners, and the "review as" account chip only when there is a choice.
const ambiguousRepos = computed(() => ambiguousRepoNames(store.items))
const showAccountChip = computed(() => effectiveAccountCount(githubAccounts.accounts, store.items) > 1)
const accountTone = computed(() => makeAccountTone(githubAccounts.accounts))

function setFilter(dimension: PrFilterDimension, values: string[]) {
  store.setFilters({ ...store.filters, [dimension]: values })
}

function clearAllFilters() {
  store.clearFilters()
  search.value = ''
}

function filterOptionLabel(dimension: PrFilterDimension, o: PrFilterOption): string {
  if (dimension === 'statuses') return t(`prInbox.status.${o.value}`)
  if (dimension === 'projects' && o.value === UNMAPPED_PROJECT_VALUE) return t('prInbox.notInDevdyGroup')
  return o.label
}

const FILTER_TITLE_KEYS: Record<PrFilterDimension, string> = {
  projects: 'prInbox.filters.project',
  authors: 'prInbox.filters.author',
  accounts: 'prInbox.filters.account',
  statuses: 'prInbox.filters.status',
}

// Every filter value that currently applies (the summary line under the header).
const activeFilterChips = computed(() => (Object.keys(FILTER_TITLE_KEYS) as PrFilterDimension[]).flatMap(dimension =>
  (activeFilters.value[dimension] as string[]).map(value => {
    const option = filterOptions.value[dimension].find(o => o.value === value)
    return {
      key: `${dimension}:${value}`,
      dimension,
      value,
      title: t(FILTER_TITLE_KEYS[dimension]),
      label: option ? filterOptionLabel(dimension, option) : value,
    }
  }),
))

function isCollapsed(group: PrGroup): boolean {
  return store.collapsedGroups[group.key] ?? isGroupCollapsedByDefault(group)
}

function toggleGroup(group: PrGroup) {
  store.setGroupCollapsed(group.key, !isCollapsed(group))
}

function groupLabel(group: PrGroup): string {
  if (group.kind === 'unmapped') return t('prInbox.notInDevdyGroup')
  if (group.kind === 'bots') return t('prInbox.botsGroup')
  return group.label || t('prInbox.unknownGroup')
}

// --- Bots ---------------------------------------------------------------------

const botAccountsOpen = ref(false)
// The review prompt editor; the kind outlives `open` so the closing modal keeps its title.
const promptEditorOpen = ref(false)
const promptEditorKind = ref<PrPromptKind>('review')
function editPrompt(kind: PrPromptKind) {
  promptEditorKind.value = kind
  promptEditorOpen.value = true
}

function isCustomBot(login: string): boolean {
  return store.botLogins.includes(normalizeLogin(login))
}

// Card menu (right-click). Teleported ContextMenu, since the card's
// overflow-hidden would clip an anchored dropdown.
const menu = ref<{ open: boolean; x: number; y: number; item: PrInboxItem | null }>({
  open: false, x: 0, y: 0, item: null,
})

function openMenu(item: PrInboxItem, x: number, y: number) {
  menu.value = { open: true, x, y, item }
}

function closeMenu() {
  menu.value = { ...menu.value, open: false }
}

function openPr(item: PrInboxItem) {
  openUrl(item.html_url).catch(() => { /* opener unavailable */ })
}

async function copyPrLink(item: PrInboxItem) {
  try {
    await navigator.clipboard.writeText(item.html_url)
    toast.success(t('prInbox.linkCopied'))
  } catch (e) {
    toast.error(String(e))
  }
}

// "+ Todo" from the card menu (Focus §3.1), prefilled from the PR.
const todoOpen = ref(false)
const todoPrefill = ref<TodoPrefill>({})
function addTodo(item: PrInboxItem) {
  todoPrefill.value = {
    text: t('focus.capture.reviewPr', { title: item.title, number: item.number }),
    projectId: item.project_id,
    sourceUrl: item.html_url,
  }
  todoOpen.value = true
}

// --- Review actions -------------------------------------------------------

// Open the review session already linked to this PR.
// From the standalone window this asks the main window to show the run — its
// session pop-out if it has one, else the main window (WINDOW_OPEN_RUN, the
// Slack / Notes / Todos windows' mechanism, handled in App.vue).
function openRun(item: PrInboxItem) {
  if (!item.project_id || !item.existing_run_id) return
  if (props.standalone) {
    emitEvent(WINDOW_OPEN_RUN, {
      projectId: item.project_id,
      runId: item.existing_run_id,
    } satisfies WindowOpenRun).catch(() => {})
    return
  }
  router.push(`/projects/${item.project_id}/run/${item.existing_run_id}`)
}

// --- My PRs: linked sessions ---------------------------------------------------

// Standalone window: the status feed for the PRs' linked sessions.
const myWindowRuns = props.standalone
  ? useRunStatusEvents(() => myPrs.items
    .filter(i => i.session)
    .map(i => ({ id: i.session!.run_id, status: i.session!.status })))
  : null

/** Effective status of a PR's linked session: live wins over the snapshot. */
function mySessionStatus(item: MyPrItem): string | null {
  const s = item.session
  if (!s) return null
  const liveStatus = myWindowRuns ? myWindowRuns.status(s.run_id) : live.statusOf(s.run_id)
  return liveStatus ?? s.status
}

function openMyPr(item: MyPrItem) {
  myPrs.select(item.key)
  openMyPrUrl(item.html_url)
}

function openRunById(projectId: string, runId: string) {
  if (props.standalone) {
    emitEvent(WINDOW_OPEN_RUN, { projectId, runId } satisfies WindowOpenRun).catch(() => {})
    return
  }
  router.push(`/projects/${projectId}/run/${runId}`)
}

function openMySession(item: MyPrItem) {
  if (item.session) openRunById(item.session.project_id, item.session.run_id)
}

// PRs whose "Address feedback" is being handled.
const myStarting = ref(new Set<string>())

interface AddressedFeedback { run_id: string; project_id: string; resumed: boolean }
/** `my_pr_address_feedback` while another window handles the same PR. */
const MY_PR_BUSY = 'my_pr_busy'

/** Resume the linked session with the review feedback, or start a new one. */
async function addressFeedback(item: MyPrItem) {
  if (myStarting.value.has(item.key)) return
  if (!item.session && reviewBlockReason.value) { toast.error(t(reviewBlockReason.value)); return }
  myStarting.value = new Set(myStarting.value).add(item.key)
  try {
    const res = await invoke<AddressedFeedback>('my_pr_address_feedback', {
      owner: item.owner, repo: item.repo, number: item.number,
    })
    toast.success(res.resumed ? t('prInbox.mine.toast.resumed') : t('prInbox.mine.toast.started', { number: item.number }))
    await myPrs.reloadSessions()
    openRunById(res.project_id, res.run_id)
  } catch (e) {
    // Another window is handling this PR right now: its result is enough.
    if (String(e) !== MY_PR_BUSY) toast.error(t('prInbox.mine.toast.failed', { error: String(e) }))
  } finally {
    const next = new Set(myStarting.value)
    next.delete(item.key)
    myStarting.value = next
  }
}

function onMyAction(item: MyPrItem) {
  myPrs.select(item.key)
  const action = myPrAction(item, mySessionStatus(item))
  if (action === 'run' || action === 'view') openMySession(item)
  else void addressFeedback(item)
}

const myMenu = ref<{ open: boolean; x: number; y: number; item: MyPrItem | null }>({
  open: false, x: 0, y: 0, item: null,
})
function openMyMenu(item: MyPrItem, x: number, y: number) {
  myMenu.value = { open: true, x, y, item }
}
function closeMyMenu() {
  myMenu.value = { ...myMenu.value, open: false }
}

async function copyMyPrLink(item: MyPrItem) {
  try {
    await navigator.clipboard.writeText(item.html_url)
    toast.success(t('prInbox.linkCopied'))
  } catch (e) {
    toast.error(String(e))
  }
}

async function unlinkMySession(item: MyPrItem) {
  if (!item.session) return
  try {
    await invoke('my_pr_unlink_session', {
      runId: item.session.run_id, owner: item.owner, repo: item.repo, number: item.number,
    })
    toast.success(t('prInbox.mine.toast.unlinked', { number: item.number }))
    await myPrs.reloadSessions()
  } catch (e) {
    toast.error(t('prInbox.mine.toast.linkFailed', { error: String(e) }))
  }
}

// "Link another session…": the recent sessions of the project tracking the repo.
const PICKER_LIMIT = 50
const picker = ref<{ item: MyPrItem | null; sessions: PickableSession[]; loading: boolean }>({
  item: null, sessions: [], loading: false,
})
const pickerEmptyText = computed(() => {
  const item = picker.value.item
  if (!item) return ''
  return item.project_name
    ? t('prInbox.mine.picker.empty', { project: item.project_name })
    : t('prInbox.mine.picker.noProject', { repo: `${item.owner}/${item.repo}` })
})

async function openSessionPicker(item: MyPrItem) {
  picker.value = { item, sessions: [], loading: !!item.project_id }
  if (!item.project_id) return
  try {
    const runs = await invoke<RunRecord[]>('list_runs', { projectId: item.project_id })
    if (picker.value.item?.key !== item.key) return
    const at = (r: RunRecord) => r.last_activity_at ?? r.created_at
    picker.value.sessions = runs
      .slice()
      .sort((a, b) => at(b).localeCompare(at(a)))
      .slice(0, PICKER_LIMIT)
      .map(r => ({
        id: r.id,
        title: runTitle(r) ?? r.id.slice(0, 8),
        status: live.statusOf(r.id) ?? r.status,
        at: at(r),
      }))
  } catch (e) {
    toast.error(String(e))
  } finally {
    if (picker.value.item?.key === item.key) picker.value.loading = false
  }
}

async function linkMySession(runId: string) {
  const item = picker.value.item
  if (!item) return
  picker.value.item = null
  try {
    await invoke('my_pr_link_session', { runId, owner: item.owner, repo: item.repo, number: item.number })
    toast.success(t('prInbox.mine.toast.linked', { number: item.number }))
    await myPrs.reloadSessions()
  } catch (e) {
    toast.error(t('prInbox.mine.toast.linkFailed', { error: String(e) }))
  }
}

// "Add to devdy": the project screen lives in the main window.
function openProjects() {
  if (props.standalone) {
    emitEvent(PR_INBOX_WINDOW_OPEN_ROUTE, { path: '/projects' } satisfies PrInboxWindowOpenRoute).catch(() => {})
    return
  }
  router.push('/projects')
}

const { startReview, handleReview: _handleReview, handleReReview: _handleReReview } = usePrReviewActions({ openRun, runStatus })

function handleReview(item: PrInboxItem) {
  if (reviewBlockReason.value) { toast.error(t(reviewBlockReason.value)); return }
  void _handleReview(item)
}

function handleReReview(item: PrInboxItem) {
  if (reviewBlockReason.value) { toast.error(t(reviewBlockReason.value)); return }
  void _handleReReview(item)
}

// Keyboard: j / k select a row, Enter = its primary action (AI review / view
// review), o = open on GitHub, c = copy link. Rows are keyed per group (one
// PR can sit in two groups); collapsed groups are skipped.
const scrollEl = ref<HTMLElement | null>(null)
function rowKey(group: PrGroup, item: PrInboxItem): string {
  return `${group.key}:${prKey(item)}`
}
const visibleRows = computed(() => {
  const rows = new Map<string, PrInboxItem>()
  for (const group of grouped.value.groups) {
    if (group.kind !== 'all' && isCollapsed(group)) continue
    for (const item of group.items) rows.set(rowKey(group, item), item)
  }
  return rows
})
function rowAction(fn: (item: PrInboxItem) => void) {
  return (key: string) => {
    const item = visibleRows.value.get(key)
    if (item) fn(item)
  }
}
const keyboard = useInboxKeyboard({
  keys: () => [...visibleRows.value.keys()],
  root: () => scrollEl.value,
  onPrimary: rowAction(item => {
    if (!item.mapped) return
    if (item.existing_run_id) openRun(item)
    else handleReview(item)
  }),
  onOpen: rowAction(openPr),
  onCopy: rowAction(item => void copyPrLink(item)),
})

// "AI review all" on a group header: confirm, then start the group's eligible
// PRs one at a time (sequential keeps the conductor + GitHub load sane), capped
// per click. One failure is reported and skipped, never stops the batch.
// Only PR keys are snapshotted: each item is re-resolved from the store right
// before it starts, so a refresh (which replaces store.items) can't feed a
// stale `existing_run_id = null` object back in and spawn a duplicate run.
// Refresh is also disabled while a batch runs.
const bulk = ref<{ groupKey: string; done: number; total: number } | null>(null)

function bulkCandidates(group: PrGroup) {
  return bulkReviewCandidates(group.items, item => store.reviewingKeys.has(prKey(item)))
}

async function reviewAll(group: PrGroup) {
  if (bulk.value) return
  if (reviewBlockReason.value) { toast.error(t(reviewBlockReason.value)); return }
  const { items, total } = bulkCandidates(group)
  if (items.length === 0) return
  const keys = items.map(prKey)
  let message = t('prInbox.bulk.confirmBody', { count: items.length, group: groupLabel(group) }, items.length)
  if (total > items.length) message += `\n${t('prInbox.bulk.capped', { cap: BULK_REVIEW_CAP, total })}`
  const ok = await confirm({
    title: t('prInbox.bulk.confirmTitle'),
    message,
    confirmLabel: t('prInbox.bulk.confirmAction', items.length),
    cancelLabel: t('common.cancel'),
    variant: 'primary',
  })
  if (!ok) return
  const progress = { groupKey: group.key, done: 0, total: keys.length }
  bulk.value = { ...progress }
  let started = 0
  let failed = 0
  try {
    for (const key of keys) {
      const item = store.items.find(i => prKey(i) === key)
      // Gone, already linked to a run, or being started elsewhere → skip.
      if (canStartReview(item, store.reviewingKeys.has(key))) {
        try {
          if (await startReview(item)) started += 1
        } catch (e) {
          failed += 1
          toast.error(t('prInbox.bulk.itemFailed', { repo: item.repo, number: item.number, error: String(e) }))
        }
      }
      progress.done += 1
      bulk.value = { ...progress }
    }
  } finally {
    bulk.value = null
  }
  if (started > 0) toast.success(t('prInbox.bulk.started', { count: started }, started))
  if (failed > 0 && started === 0) toast.error(t('prInbox.bulk.allFailed', { count: failed }, failed))
}
</script>

<template>
  <div class="@container/screen flex flex-col h-full">
    <!-- Page header -->
    <PageHeader
      :title="t('prInbox.title')"
      :count="tab === 'review' && store.items.length > 0
        ? (grouped.visibleCount < store.items.length ? `${grouped.visibleCount} / ${store.items.length}` : store.items.length)
        : null"
      :count-title="tab === 'review' && grouped.visibleCount < store.items.length ? t('prInbox.visibleOfTotal', { visible: grouped.visibleCount, total: store.items.length }) : undefined"
    >
      <template #actions>
        <!-- The review tab: its search + options. The "My PRs" tabs share theirs. -->
        <template v-if="tab === 'review'">
          <PageHeaderSearch
            v-if="store.items.length > 0"
            v-model="search"
            :placeholder="t('prInbox.searchPlaceholder')"
            :clear-label="t('prInbox.clearSearch')"
          />
          <Button
            variant="outline"
            size="icon"
            :disabled="store.loading || bulk !== null"
            :title="t('common.refresh')"
            :aria-label="t('common.refresh')"
            @click="store.refresh()"
          >
            <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': store.loading }" :stroke-width="1.75" />
          </Button>
          <InboxOptionsButton v-slot="{ close }" :active-count="activeFilterChips.length" @clear="store.clearFilters()">
            <PrInboxFiltersPanel
              :options="filterOptions"
              :model-value="store.filters"
              :option-label="filterOptionLabel"
              @update="setFilter"
            />
            <PrInboxDisplayPanel :close="close" @manage-bots="botAccountsOpen = true" @edit-prompt="editPrompt" />
          </InboxOptionsButton>
        </template>
        <template v-else>
          <PageHeaderSearch
            v-if="myPrs.items.length > 0"
            v-model="mySearch"
            :placeholder="t('prInbox.mine.searchPlaceholder')"
            :clear-label="t('prInbox.clearSearch')"
          />
          <Button
            variant="outline"
            size="icon"
            :disabled="myPrs.loading"
            :title="t('common.refresh')"
            :aria-label="t('common.refresh')"
            @click="myPrs.refresh()"
          >
            <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': myPrs.loading }" :stroke-width="1.75" />
          </Button>
          <InboxOptionsButton :active-count="0">
            <MyPrDisplaySections
              :group-by="myPrs.groupBy"
              :density="store.density"
              :show-drafts="showDrafts"
              :show-bots="myPrs.showBots"
              @set-group-by="myPrs.setGroupBy"
              @set-density="store.setDensity"
              @set-show-drafts="setShowDrafts"
              @set-show-bots="myPrs.setShowBots"
            />
          </InboxOptionsButton>
        </template>
        <DockWindowButton v-if="standalone" surface="prInbox" />
      </template>
    </PageHeader>

    <!-- Active filters (review tab only) -->
    <ListFilterSummary
      v-if="tab === 'review'"
      :parts="activeFilterChips.map(c => `${c.title}: ${c.label}`)"
      class="!px-0 mx-3 pt-2 @[40rem]/screen:mx-6"
      @clear="store.clearFilters()"
    />

    <!-- MY PRs tabs (to fix / waiting / ready to merge) -->
    <!-- The padding is on the inner box: on the scroller it would keep the
         sticky group headers off the top edge, over the rows. -->
    <div v-if="tab !== 'review'" class="flex-1 overflow-auto">
      <div class="flex min-h-full flex-col p-3 @[40rem]/screen:p-6">
        <PrInboxTabs
          :tab="tab"
          :review-count="store.loading && store.items.length === 0 ? null : store.items.length"
          :my-counts="myCounts"
          :my-news="myNews"
          @update:tab="switchTab"
        />

        <!-- Failures sit above the list: what is already known stays usable. -->
        <Banner v-if="myBody === 'list' && (myPrs.error || myPrs.errors.length > 0)" tone="warning" class="mb-4">
          <p class="font-medium text-warning">{{ myFailure.title }}</p>
          <p v-if="myFailure.detail" class="mt-0.5 text-muted-foreground">{{ myFailure.detail }}</p>
          <template #actions>
            <Button
              variant="ghost"
              size="icon-xs"
              :disabled="myPrs.loading"
              :title="t('common.refresh')"
              :aria-label="t('common.refresh')"
              @click="myPrs.refresh()"
            >
              <RefreshCw class="h-3 w-3" :class="{ 'animate-spin': myPrs.loading }" :stroke-width="2" />
            </Button>
          </template>
        </Banner>

        <!-- Loading skeleton -->
        <div v-if="myBody === 'loading'" class="flex flex-col gap-3">
          <div
            v-for="(w, i) in [72, 54, 80, 60, 66]" :key="i"
            class="animate-fade-rise flex items-center gap-4 rounded-lg border border-border/60 bg-card p-4"
            :style="{ animationDelay: `${i * 70}ms` }"
          >
            <Skeleton class="h-7 w-7 shrink-0 rounded-full" />
            <div class="min-w-0 flex-1 space-y-2.5">
              <Skeleton class="h-3.5 rounded" :style="{ width: `${w}%` }" />
              <div class="flex items-center gap-2">
                <Skeleton class="h-2.5 w-28 rounded" />
                <Skeleton class="h-2.5 w-16 rounded" />
              </div>
            </div>
            <Skeleton class="h-6 w-6 shrink-0 rounded-md" />
          </div>
        </div>

        <!-- Nothing to show because loading failed -->
        <Banner v-else-if="myBody === 'error'" tone="destructive">
          <p class="font-medium">{{ myFailure.title }}</p>
          <p v-if="myFailure.detail" class="mt-0.5">{{ myFailure.detail }}</p>
          <template #actions>
            <Button variant="outline" size="xs" @click="myPrs.refresh()">
              <RefreshCw class="h-3 w-3" :stroke-width="2" />
              {{ t('common.refresh') }}
            </Button>
          </template>
        </Banner>

        <!-- Empty state -->
        <div
          v-else-if="myBody === 'empty'"
          class="flex flex-col flex-1 items-center justify-center min-h-80 text-center"
        >
          <div class="flex h-12 w-12 items-center justify-center rounded-xl bg-muted mb-4">
            <GitPullRequest class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
          </div>
          <p class="text-sm font-medium">{{ t('prInbox.mine.emptyTitle') }}</p>
          <p class="text-xs text-muted-foreground mt-1 max-w-64">{{ t('prInbox.mine.emptyBody') }}</p>
          <Button class="mt-4" @click="myPrs.refresh()">
            <RefreshCw class="h-3.5 w-3.5" :stroke-width="2" />
            {{ t('common.refresh') }}
          </Button>
        </div>

        <!-- PR list -->
        <MyPrSessionList
          v-else
          ref="myList"
          :items="myPrs.items"
          :tab="myTab"
          :group-by="myPrs.groupBy"
          :seen="myPrs.seen"
          :now="now"
          :query="mySearch"
          :density="store.density"
          :show-drafts="showDrafts"
          :show-bots="myPrs.showBots"
          :show-account="showAccountChip"
          :selected-key="myPrs.selectedKey"
          :session-status="mySessionStatus"
          :starting-keys="myStarting"
          @open="openMyPr"
          @select="(item) => myPrs.select(item.key)"
          @action="onMyAction"
          @menu="openMyMenu"
          @show-drafts="setShowDrafts(true)"
        />
      </div>
    </div>

    <!-- REVIEW tab content -->
    <!-- Focusable so the list takes j / k / Enter / o / c (useInboxKeyboard) -->
    <div
      v-if="tab === 'review'"
      ref="scrollEl"
      class="flex-1 overflow-auto outline-none"
      tabindex="0"
      @keydown="keyboard.onKeydown"
    >
      <!-- The padding is on the inner box: on the scroller it would pin the sticky
           group headers below the edge, over the rows. -->
      <div class="flex min-h-full flex-col p-3 @[40rem]/screen:p-6">
        <PrInboxTabs
          :tab="tab"
          :review-count="store.loading && store.items.length === 0 ? null : store.items.length"
          :my-counts="myCounts"
          :my-news="myNews"
          @update:tab="switchTab"
        />
        <!-- Partial-failure warning: some accounts failed to load (rate limit,
             network, bad PAT). Shown above the list so a missing PR reads as
             "some accounts failed, try refresh" rather than "no PRs". -->
        <Banner v-if="store.warnings.length > 0" tone="warning" class="mb-4">
          <p class="font-medium text-warning">{{ t('prInbox.partialFailTitle', store.warnings.length) }}</p>
          <p class="mt-0.5 text-muted-foreground">
            {{ store.warnings.map(w => w.account_label).join(', ') }} — {{ t('prInbox.partialFailBody') }}
          </p>
          <template #actions>
            <Button
              variant="ghost"
              size="icon-xs"
              :disabled="store.loading || bulk !== null"
              :title="t('common.refresh')"
              :aria-label="t('common.refresh')"
              @click="store.refresh()"
            >
              <RefreshCw class="h-3 w-3" :class="{ 'animate-spin': store.loading }" :stroke-width="2" />
            </Button>
          </template>
        </Banner>

        <!-- Loading skeleton — mirrors the PR card layout so the wait reads as
             "content incoming". Rows cascade in with a small stagger. -->
        <div v-if="store.loading && store.items.length === 0" class="flex flex-col gap-3">
          <div
            v-for="(w, i) in [72, 54, 80, 60, 66]" :key="i"
            class="animate-fade-rise flex items-center gap-4 rounded-lg border border-border/60 bg-card p-4"
            :style="{ animationDelay: `${i * 70}ms` }"
          >
            <Skeleton class="h-9 w-9 shrink-0 rounded-lg" />
            <div class="min-w-0 flex-1 space-y-2.5">
              <Skeleton class="h-3.5 rounded" :style="{ width: `${w}%` }" />
              <div class="flex items-center gap-2">
                <Skeleton class="h-2.5 w-28 rounded" />
                <Skeleton class="h-2.5 w-16 rounded" />
                <Skeleton class="h-2.5 w-20 rounded" />
              </div>
            </div>
            <Skeleton class="h-7 w-24 shrink-0 rounded-md" />
          </div>
        </div>

        <!-- Error -->
        <Banner v-else-if="store.error" tone="destructive">
          {{ store.error }}
        </Banner>

        <!-- Empty state -->
        <div v-else-if="store.items.length === 0" class="flex flex-col items-center justify-center flex-1 min-h-80 text-center">
          <div class="flex h-12 w-12 items-center justify-center rounded-xl bg-muted mb-4">
            <GitPullRequest class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
          </div>
          <p class="text-sm font-medium">{{ t('prInbox.emptyTitle') }}</p>
          <p class="text-xs text-muted-foreground mt-1 max-w-64">
            {{ t('prInbox.emptyBody') }}
          </p>
          <Button class="mt-4" @click="store.refresh()">
            <RefreshCw class="h-3.5 w-3.5" :stroke-width="2" />
            {{ t('common.refresh') }}
          </Button>
        </div>

        <!-- PR list, grouped per the toolbar. `none` mode is one headerless
             group. When every PR is a hidden bot PR there are no groups, only
             the summary row below — not the "no PRs" empty state. -->
        <!-- `@container/list`: group headers and PrInboxCard size themselves
             against the list width (36rem / 44rem / 52rem steps). -->
        <div v-else class="@container/list flex flex-col gap-5">
          <!-- Filters / search matched nothing (hidden bots aside). Clears the
               search too, hence its own label (the chip row's "Clear filters"
               leaves the search alone). -->
          <div
            v-if="grouped.groups.length === 0 && filtering"
            class="flex items-center gap-2 rounded-lg border border-dashed border-border/60 px-3 py-3 text-xs text-muted-foreground"
          >
            <SearchX class="h-4 w-4 shrink-0" :stroke-width="1.75" />
            <span>{{ t('prInbox.filters.noMatch') }}</span>
            <span class="text-subtle-foreground">·</span>
            <button type="button" class="font-medium text-primary hover:underline cursor-pointer" @click="clearAllFilters">
              {{ t('prInbox.filters.clearSearchAndFilters') }}
            </button>
          </div>

          <section v-for="group in grouped.groups" :key="group.key" class="flex flex-col gap-2">
            <!-- Header: the name truncates first (counts stay); "N unreviewed"
                 drops below 36rem, "AI review all" goes icon-only below 44rem,
                 "Mark as bot" takes no space until hover / keyboard focus. -->
            <InboxGroupHeader
              v-if="group.kind !== 'all'"
              :label="groupLabel(group)"
              :count="group.items.length"
              :collapsed="isCollapsed(group)"
              :mono="store.groupBy === 'repo' && group.kind === 'normal'"
              @toggle="toggleGroup(group)"
            >
              <template #icon>
                <img
                  v-if="group.avatarUrl"
                  :src="group.avatarUrl"
                  alt=""
                  class="h-4 w-4 shrink-0 rounded-full bg-muted"
                />
                <Bot v-else-if="group.kind === 'bots'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <CircleDashed v-else-if="group.kind === 'unmapped'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <Folder v-else-if="store.groupBy === 'project'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <BookMarked v-else-if="store.groupBy === 'repo'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <KeyRound v-else-if="store.groupBy === 'reviewer_account'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <User v-else class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
              </template>
              <template #extra>
                <span v-if="group.unreviewedCount > 0" class="hidden @[36rem]/list:inline shrink-0 text-2xs text-warning">
                  {{ t('prInbox.unreviewed', group.unreviewedCount) }}
                </span>
              </template>
              <template #actions>
                <!-- Author group: treat this login as a bot from now on. Space is
                     reserved (visibility, not display) so the group name doesn't
                     shift on hover; revealed on hover or when the header holds
                     keyboard focus. The card's right-click menu offers the same action. -->
                <Button
                  v-if="store.groupBy === 'author' && group.kind === 'normal' && group.label"
                  variant="ghost"
                  size="icon-sm"
                  class="invisible group-hover/header:visible group-focus-within/header:visible"
                  :title="t('prInbox.markAsBot')"
                  :aria-label="t('prInbox.markAsBot')"
                  @click="store.addBotLogin(group.label)"
                >
                  <Bot class="h-3.5 w-3.5" :stroke-width="1.75" />
                </Button>
                <!-- Bulk review: eligible = mapped, no linked run, not starting -->
                <Button
                  v-if="bulk?.groupKey === group.key"
                  variant="outline"
                  size="xs"
                  disabled
                  :title="t('prInbox.bulk.progress', { done: bulk.done, total: bulk.total })"
                >
                  <RefreshCw class="h-3 w-3 animate-spin" :stroke-width="2" />
                  <span class="hidden @[44rem]/list:inline">{{ t('prInbox.bulk.progress', { done: bulk.done, total: bulk.total }) }}</span>
                  <span class="tabular-nums @[44rem]/list:hidden">{{ bulk.done }}/{{ bulk.total }}</span>
                </Button>
                <Button
                  v-else-if="bulkCandidates(group).total > 0"
                  variant="outline"
                  size="xs"
                  :disabled="bulk !== null"
                  :title="t('prInbox.bulk.action', { count: Math.min(bulkCandidates(group).total, BULK_REVIEW_CAP) })"
                  :aria-label="t('prInbox.bulk.action', { count: Math.min(bulkCandidates(group).total, BULK_REVIEW_CAP) })"
                  @click="reviewAll(group)"
                >
                  <Sparkles class="h-3 w-3" :stroke-width="2" />
                  <span class="hidden @[44rem]/list:inline">
                    {{ t('prInbox.bulk.action', { count: Math.min(bulkCandidates(group).total, BULK_REVIEW_CAP) }) }}
                  </span>
                </Button>
              </template>
            </InboxGroupHeader>

            <InboxList v-if="group.kind === 'all' || !isCollapsed(group)">
              <!-- Keyed per group: in reviewer-account mode one PR can sit in
                   two groups, but never twice in the same one. -->
              <PrInboxCard
                v-for="(item, i) in group.items"
                :key="rowKey(group, item)"
                style="content-visibility:auto;contain-intrinsic-size:auto 72px"
                :data-inbox-key="rowKey(group, item)"
                :item="item"
                :density="store.density"
                :group-by="group.kind === 'normal' ? store.groupBy : 'none'"
                :show-owner="ambiguousRepos.has(item.repo.toLowerCase())"
                :show-account="showAccountChip"
                :account-tone="accountTone"
                :selected="keyboard.selected.value === rowKey(group, item)"
                :is-bot="isBot(item)"
                :run-status="runStatus(item)"
                :reviewing="store.reviewingKeys.has(prKey(item))"
                :now="now"
                :index="i"
                @select="keyboard.select(rowKey(group, item))"
                @review="handleReview"
                @open-run="openRun"
                @menu="openMenu"
              />
            </InboxList>
          </section>

          <!-- Hidden bot PRs: one summary row instead of the noise. -->
          <div
            v-if="grouped.hiddenBotCount > 0"
            class="flex items-center gap-2 rounded-lg border border-dashed border-border/60 px-3 py-2 text-meta text-muted-foreground"
          >
            <EyeOff class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
            <span>{{ t('prInbox.botsHidden', grouped.hiddenBotCount) }}</span>
            <span class="text-subtle-foreground">·</span>
            <button
              type="button"
              class="font-medium text-primary hover:underline cursor-pointer"
              @click="store.setHideBots(false)"
            >
              {{ t('prInbox.showBots') }}
            </button>
          </div>

          <!-- Hidden PRs already reviewed with another of the user's accounts. -->
          <div
            v-if="hiddenElsewhereCount > 0"
            class="flex items-center gap-2 rounded-lg border border-dashed border-border/60 px-3 py-2 text-meta text-muted-foreground"
          >
            <EyeOff class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
            <span>{{ t('prInbox.reviewedElsewhereHidden', hiddenElsewhereCount) }}</span>
            <span class="text-subtle-foreground">·</span>
            <button
              type="button"
              class="font-medium text-primary hover:underline cursor-pointer"
              @click="store.setHideReviewedElsewhere(false)"
            >
              {{ t('prInbox.showReviewedElsewhere') }}
            </button>
          </div>
        </div>
      </div>
    </div>

    <!-- Card menu (right-click): every action but the primary review button -->
    <ContextMenu :open="menu.open" :x="menu.x" :y="menu.y" @close="closeMenu">
      <template v-if="menu.item">
        <DropdownItem @click="openPr(menu.item)">
          <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.openOnGitHub') }}
        </DropdownItem>
        <DropdownItem @click="copyPrLink(menu.item)">
          <Link class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.copyLink') }}
        </DropdownItem>
        <DropdownSeparator />
        <DropdownItem
          v-if="menu.item.existing_run_id && menu.item.mapped"
          :disabled="!canReReview(menu.item, runStatus(menu.item), store.reviewingKeys.has(prKey(menu.item)))"
          @click="handleReReview(menu.item)"
        >
          <RotateCcw class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.reReview') }}
        </DropdownItem>
        <DropdownItem @click="addTodo(menu.item)">
          <ListPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('focus.addTodoHint') }}
        </DropdownItem>
        <DropdownItem v-if="!menu.item.mapped" @click="openProjects">
          <FolderPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.addToDevdy') }}
        </DropdownItem>
        <DropdownSeparator />
        <DropdownItem v-if="isCustomBot(menu.item.author_login)" @click="store.removeBotLogin(menu.item.author_login)">
          <User class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.unmarkBot', { login: menu.item.author_login }) }}
        </DropdownItem>
        <DropdownItem v-else-if="!menu.item.author_is_bot" @click="store.addBotLogin(menu.item.author_login)">
          <Bot class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.markLoginAsBot', { login: menu.item.author_login }) }}
        </DropdownItem>
        <DropdownItem v-else disabled>
          <Bot class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.detectedBot') }}
        </DropdownItem>
      </template>
    </ContextMenu>

    <!-- My PRs row menu (right-click) -->
    <ContextMenu :open="myMenu.open" :x="myMenu.x" :y="myMenu.y" @close="closeMyMenu">
      <template v-if="myMenu.item">
        <DropdownItem @click="openMyPr(myMenu.item)">
          <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.mine.menu.openOnGitHub') }}
        </DropdownItem>
        <DropdownItem @click="copyMyPrLink(myMenu.item)">
          <Link class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.mine.menu.copyLink') }}
        </DropdownItem>
        <DropdownSeparator />
        <DropdownItem :disabled="!myMenu.item.session" @click="openMySession(myMenu.item)">
          <Eye class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.mine.menu.openSession') }}
        </DropdownItem>
        <DropdownItem :disabled="!myMenu.item.project_id" @click="openSessionPicker(myMenu.item)">
          <Link2 class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.mine.menu.linkOther') }}
        </DropdownItem>
        <DropdownItem :disabled="!myMenu.item.session" @click="unlinkMySession(myMenu.item)">
          <Unlink class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.mine.menu.unlink') }}
        </DropdownItem>
      </template>
    </ContextMenu>

    <MyPrSessionPicker
      :open="picker.item !== null"
      :title="picker.item ? t('prInbox.mine.picker.title', { number: picker.item.number }) : ''"
      :sessions="picker.sessions"
      :loading="picker.loading"
      :empty-text="pickerEmptyText"
      :current-id="picker.item?.session?.run_id ?? null"
      @close="picker.item = null"
      @pick="linkMySession"
    />

    <PrInboxBotAccountsModal :open="botAccountsOpen" @close="botAccountsOpen = false" />
    <PrInboxPromptModal :open="promptEditorOpen" :kind="promptEditorKind" @close="promptEditorOpen = false" />
    <TodoCaptureModal :open="todoOpen" :prefill="todoPrefill" @close="todoOpen = false" />
  </div>
</template>
