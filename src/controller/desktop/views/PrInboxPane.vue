<script setup lang="ts">
/**
 * PR Inbox pane for the Remote Control desktop layout (T4): PrInboxView over
 * the Host's inbox instead of Tauri. Same header (count, search, refresh, the
 * "Filter & display" modal), grouping, bulk "AI review all", keyboard and
 * right-click menu. View preferences (group-by, density, filters, bots) are
 * kept by this browser, as the desktop keeps them in its own storage. The
 * background check interval and the review prompts are the Host's settings:
 * shown when it has `inbox_settings`, left out of the modal otherwise.
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import type { PaneEmits, PaneProps } from '../panes'
import { paneKeyOf } from '@/lib/remoteDesktop/surfaceHash'
import { hostHas, listSavedPromptsCmd } from '@/controller/protocol'
import { useControllerSession } from '@/controller/session'
import { createPrInboxSource, usePersistedPrefs } from '../sources/inbox'
import { countNew } from '@/lib/myPrs'
import { myPrsPhase } from '@/lib/remoteMyPrs'
import MyPrList from '@/components/prInbox/MyPrList.vue'
import MyPrDisplaySections from '@/components/prInbox/MyPrDisplaySections.vue'
import type { PrInboxItem } from '@/stores/prInbox'
import { groupPrInbox, isGroupCollapsedByDefault, type PrGroup } from '@/lib/prInboxGrouping'
import {
  ambiguousRepoNames,
  applyFilters,
  buildFilterOptions,
  bulkReviewCandidates,
  canStartReview,
  effectiveAccountCount,
  effectiveFilters,
  emptyFilters,
  hasActiveFilters,
  makeAccountTone,
  makeBotPredicate,
  normalizeLogin,
  reviewStatusOf,
  sanitizeBotLogins,
  sanitizeFilters,
  BULK_REVIEW_CAP,
  UNMAPPED_PROJECT_VALUE,
  type PrFilterOption,
} from '@/lib/prInboxFilters'
import {
  bulkNextStep, configuredAccounts, fetchErrorKey, prHeaderCount, prMenuModel, readPrPrefs,
} from '@/lib/remoteDesktop/inboxParity'
import { visibleInterval } from '@/lib/visibleInterval'
import type { PrPromptKind } from '@/stores/prInbox'
import PromptConfigEditor from '@/components/PromptConfigEditor.vue'
import type { TodoPrefill } from '@/lib/focus'
import { usePlatform } from '@/lib/platform'
import { useInboxKeyboard } from '@/composables/useInboxKeyboard'
import { useOnScreen } from '@/composables/useOnScreen'
import { useToast } from '@/composables/useToast'
import { useConfirm } from '@/composables/useConfirm'
import PrInboxCard from '@/components/prInbox/PrInboxCard.vue'
import InboxGroupHeader from '@/components/inbox/InboxGroupHeader.vue'
import InboxList from '@/components/inbox/InboxList.vue'
import InboxOptionsButton from '@/components/inbox/InboxOptionsButton.vue'
import PrInboxFiltersPanel, { type PrFilterDimension } from '@/components/prInbox/PrInboxFiltersPanel.vue'
import PrInboxDisplaySections from '@/components/prInbox/PrInboxDisplaySections.vue'
import BotLoginsModal from '@/components/prInbox/BotLoginsModal.vue'
import ListFilterSummary from '@/components/listDetail/ListFilterSummary.vue'
import WebTodoCaptureModal from '../WebTodoCaptureModal.vue'
import {
  Button, Skeleton, Banner, PageHeader, PageHeaderSearch, ContextMenu, DropdownItem, DropdownSeparator,
} from '@/components/ui'
import {
  RefreshCw, Sparkles, GitPullRequest, Folder, BookMarked, CircleDashed, User, Bot, KeyRound,
  EyeOff, ExternalLink, SearchX, RotateCcw, Link, ListPlus, FolderPlus,
} from 'lucide-vue-next'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const { toast } = useToast()
const { confirm } = useConfirm()
const platform = usePlatform()
const session = useControllerSession()
const source = createPrInboxSource(session.prStore)
const prefs = usePersistedPrefs('devdy.remoteDesktop.prInbox', readPrPrefs)

// "My PRs" (host feature `my_prs`): the second tab, as on the desktop.
type InboxTab = 'asked' | 'mine'
const hasMyPrs = computed(() => hostHas(session.hostFeatures.value, 'my_prs'))
const myPrs = session.myPrStore
const myPrefs = usePersistedPrefs('devdy.remoteDesktop.myPrs', (raw) => {
  const r = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {}
  return {
    tab: (r.tab === 'mine' ? 'mine' : 'asked') as InboxTab,
    showDrafts: r.showDrafts !== false,
    showBots: r.showBots === true,
  }
})
const tab = computed<InboxTab>(() => (hasMyPrs.value ? myPrefs.tab : 'asked'))
const mySearch = ref('')
const myExpandedKey = ref<string | null>(null)
const myItems = computed(() => myPrs.state.items ?? [])
const myNewCount = computed(() => countNew(myItems.value, myPrs.state.seen, myPrefs.showDrafts))
const myPhase = computed(() => myPrsPhase(myPrs.state))
/** Why the list is missing or old: the request, the Host's fetch, then single accounts. */
const myFailures = computed(() => {
  const { error, fetchError, failed_accounts: accounts } = myPrs.state
  const out: { title: string; detail: string }[] = []
  if (error) out.push({ title: t('prInbox.mine.loadingError', { error }), detail: '' })
  else if (fetchError) {
    out.push({ title: t(myPhase.value === 'failed' ? 'controller.data.loadFailed' : 'controller.prs.mine.fetchFailed'), detail: '' })
  }
  if (accounts.length) {
    out.push({
      title: t('prInbox.mine.accountsFailed', { count: accounts.length }, accounts.length),
      detail: `${accounts.join(', ')} — ${t('prInbox.partialFailBody')}`,
    })
  }
  return out
})

// The configured accounts decide, as on the desktop; an older Host does not
// send them, so the PRs' own accounts count too.
const myShowAccount = computed(() => showAccountChip.value || new Set(myItems.value.map(i => i.account_label)).size > 1)

function toggleMyPr(key: string) {
  myExpandedKey.value = myExpandedKey.value === key ? null : key
}
// Open details are seen: when opened, and for every response that arrives
// meanwhile; one that arrives in a hidden browser tab counts once the user is back.
const onScreen = useOnScreen()
watch(
  () => {
    if (!onScreen.value) return null
    const item = tab.value === 'mine' ? myItems.value.find(i => i.key === myExpandedKey.value) : undefined
    return item ? `${item.key} ${item.last_activity?.at ?? ''}` : null
  },
  (open) => { if (open && myExpandedKey.value) myPrs.markItemSeen(myExpandedKey.value) },
)

const paneKey = computed(() => paneKeyOf(props.surface))

// Shared clock for relative times + the stale badge, ticking once a minute
// (asleep while the tab is hidden), as on the desktop.
const now = ref(Date.now())
let stopClock: (() => void) | null = null
onMounted(() => { stopClock = visibleInterval(() => { now.value = Date.now() }, 60_000) })
onBeforeUnmount(() => stopClock?.())

const hasElsewhere = computed(() => hostHas(session.hostFeatures.value, 'pr_reviewed_elsewhere'))
const hasSettings = computed(() => hostHas(session.hostFeatures.value, 'inbox_settings'))
/** The last fetch's failure in words (the Host sends a code only). */
const fetchError = computed(() => {
  const key = fetchErrorKey('prs', source.error.value)
  return key ? t(key) : null
})
const canTodo = computed(() => hostHas(session.hostFeatures.value, 'data'))

/** Use the wire key when available (lowercase); fall back to reconstructed. */
function itemKey(item: PrInboxItem): string {
  return item.key ?? `${item.owner.toLowerCase()}/${item.repo.toLowerCase()}#${item.number}`
}

// The whole inbox (the desktop's store.items): the Host keeps PRs reviewed
// with another account in their own list.
const items = computed(() => [...(source.items.value ?? []), ...(hasElsewhere.value ? source.reviewedElsewhere.value : [])])
const shownItems = computed(() => prefs.hideReviewedElsewhere ? (source.items.value ?? []) : items.value)
const hiddenElsewhereCount = computed(() => items.value.length - shownItems.value.length)

// A session's live status (the Host's run list) wins over the inbox snapshot.
function runStatus(item: PrInboxItem): string | null {
  if (!item.existing_run_id) return null
  const live = session.runStore.state.runList.find(r => r.id === item.existing_run_id)?.status
  return live ?? item.existing_run_status
}

function isBusy(item: PrInboxItem): boolean {
  return !!source.busyKeys.value[itemKey(item)]
}

// --- Filtering + grouping (lib/prInboxFilters + lib/prInboxGrouping) ---------

const isBot = computed(() => makeBotPredicate(prefs.botLogins))
const statusOf = (item: PrInboxItem) => reviewStatusOf(item, runStatus(item))
// Not persisted: a search is a one-off lookup, not a reading preference.
const search = ref('')

const filterOptions = computed(() => buildFilterOptions(
  prefs.hideBots ? shownItems.value.filter(i => !isBot.value(i)) : shownItems.value,
  statusOf,
))
const activeFilters = computed(() => effectiveFilters(prefs.filters, filterOptions.value))
const filtering = computed(() => hasActiveFilters(activeFilters.value) || search.value.trim() !== '')
const filtered = computed(() => applyFilters(shownItems.value, activeFilters.value, search.value, statusOf))
const grouped = computed(() => groupPrInbox(filtered.value, {
  groupBy: prefs.groupBy,
  hideBots: prefs.hideBots,
  isBot: isBot.value,
}))
const headerCount = computed(() => prHeaderCount(grouped.value.visibleCount, items.value.length))

const ambiguousRepos = computed(() => ambiguousRepoNames(items.value))
// The configured accounts (labels only; ids stay on the Host) decide the
// "review as" chip and its colours, as on the desktop.
const accounts = computed(() => configuredAccounts(source.accounts.value))
const showAccountChip = computed(() => effectiveAccountCount(accounts.value, items.value) > 1)
const accountTone = computed(() => makeAccountTone(accounts.value))

function setFilter(dimension: PrFilterDimension, values: string[]) {
  prefs.filters = sanitizeFilters({ ...prefs.filters, [dimension]: values })
}

function clearFilters() {
  prefs.filters = emptyFilters()
}

function clearAllFilters() {
  clearFilters()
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

const activeFilterChips = computed(() => (Object.keys(FILTER_TITLE_KEYS) as PrFilterDimension[]).flatMap(dimension =>
  (activeFilters.value[dimension] as string[]).map(value => {
    const option = filterOptions.value[dimension].find(o => o.value === value)
    return {
      key: `${dimension}:${value}`,
      title: t(FILTER_TITLE_KEYS[dimension]),
      label: option ? filterOptionLabel(dimension, option) : value,
    }
  }),
))

function isCollapsed(group: PrGroup): boolean {
  return prefs.collapsed[group.key] ?? isGroupCollapsedByDefault(group)
}

function toggleGroup(group: PrGroup) {
  prefs.collapsed = { ...prefs.collapsed, [group.key]: !isCollapsed(group) }
}

function groupLabel(group: PrGroup): string {
  if (group.kind === 'unmapped') return t('prInbox.notInDevdyGroup')
  if (group.kind === 'bots') return t('prInbox.botsGroup')
  return group.label || t('prInbox.unknownGroup')
}

// --- Bots ----------------------------------------------------------------------

const botAccountsOpen = ref(false)

function addBotLogin(login: string) {
  prefs.botLogins = sanitizeBotLogins([...prefs.botLogins, login])
}

function removeBotLogin(login: string) {
  const n = normalizeLogin(login)
  prefs.botLogins = prefs.botLogins.filter(l => l !== n)
}

function manageBots(close: () => void) {
  close()
  botAccountsOpen.value = true
}

// --- Host settings (background check, review prompts) -----------------------

async function setPoll(minutes: number) {
  try {
    await source.setPollMinutes(minutes)
  } catch (e) {
    toast.error(t('prInbox.poll.saveFailed', { error: e instanceof Error ? e.message : String(e) }))
  }
}

// The review prompt editor; the kind outlives `open` so the closing modal keeps its title.
const promptEditorOpen = ref(false)
const promptEditorKind = ref<PrPromptKind>('review')
function editPrompt(kind: PrPromptKind, close: () => void) {
  close()
  // The prompt library first: its frame lands before the prompt's.
  session.conn.value?.sendCommand(listSavedPromptsCmd())
  promptEditorKind.value = kind
  promptEditorOpen.value = true
}

function loadPrompt() {
  return source.loadPrompt(promptEditorKind.value)
}
function savePromptText(prompt: string) {
  return source.savePrompt(promptEditorKind.value, { text: prompt })
}
// Unlinking is part of saving the text (the Host does both), so only a link is sent.
async function savePromptId(id: string | null) {
  if (id) await source.savePrompt(promptEditorKind.value, { savedPromptId: id })
}

// --- Card menu (right-click) ----------------------------------------------------

const menu = ref<{ open: boolean; x: number; y: number; item: PrInboxItem | null }>({
  open: false, x: 0, y: 0, item: null,
})

const menuModel = computed(() => menu.value.item
  ? prMenuModel(menu.value.item, {
      runStatus: runStatus(menu.value.item),
      reviewing: isBusy(menu.value.item),
      botLogins: prefs.botLogins,
    })
  : null)

function openMenu(item: PrInboxItem, x: number, y: number) {
  menu.value = { open: true, x, y, item }
}

function closeMenu() {
  menu.value = { ...menu.value, open: false }
}

function openPr(item: PrInboxItem) {
  platform.openExternal(item.html_url)
}

async function copyPrLink(item: PrInboxItem) {
  try {
    await navigator.clipboard.writeText(item.html_url)
    toast.success(t('prInbox.linkCopied'))
  } catch (e) {
    toast.error(String(e))
  }
}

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

// "Add to devdy": the Projects screen, as on the desktop.
function openProjects() {
  emit('open-surface', 'projects')
}

// --- Review actions ---------------------------------------------------------------

function openRun(item: PrInboxItem) {
  if (item.existing_run_id) emit('open-session', item.existing_run_id, item.project_id ?? undefined)
}

function failure(): string {
  return source.actionError.value ?? t('controller.data.errors.failed')
}

// Start a review, or open the linked one. Like the desktop, a started review
// stays here: the button turns into "Reviewing" / "View review".
async function handleReview(item: PrInboxItem) {
  if (item.existing_run_id) { openRun(item); return }
  if (!canStartReview(item, isBusy(item))) return
  const runId = await source.review(itemKey(item))
  if (runId) toast.success(t('prInbox.reviewing', { repo: item.repo, number: item.number }))
  else toast.error(failure())
}

// Review again IN the linked session (re-fetched diff + the re-review prompt).
async function handleReReview(item: PrInboxItem) {
  if (menuModel.value?.reReview !== 'enabled') return
  const runId = await source.reviewAgain(itemKey(item))
  if (runId) toast.success(t('prInbox.reviewing', { repo: item.repo, number: item.number }))
  else toast.error(t('prInbox.reReviewFailed', { error: failure() }))
}

function menuAction(fn: (item: PrInboxItem) => unknown) {
  const item = menu.value.item
  closeMenu()
  if (item) void fn(item)
}

// Keyboard: j / k select a row, Enter = its primary action, o = open on
// GitHub, c = copy link. Rows are keyed per group; collapsed groups skipped.
const scrollEl = ref<HTMLElement | null>(null)
function rowKey(group: PrGroup, item: PrInboxItem): string {
  return `${group.key}:${itemKey(item)}`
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
    void handleReview(item)
  }),
  onOpen: rowAction(openPr),
  onCopy: rowAction(item => void copyPrLink(item)),
})

// "AI review all" on a group header: confirm, then start the group's eligible
// PRs one at a time, capped per click, as on the desktop. Each PR is
// re-resolved from the inbox shown (reviewed-elsewhere PRs included) right
// before it starts (a push may have linked a run meanwhile); one refusal is
// reported and skipped. The batch stops when the pane closes, and stops with
// one error once the link to the Host is down.
const bulk = ref<{ groupKey: string; done: number; total: number } | null>(null)
let unmounted = false
onBeforeUnmount(() => { unmounted = true })

function connected(): boolean {
  const st = session.conn.value?.state
  return st?.status.value === 'connected' && st?.auth.value === 'authenticated'
}

function bulkCandidates(group: PrGroup) {
  return bulkReviewCandidates(group.items, isBusy)
}

async function reviewAll(group: PrGroup) {
  if (bulk.value) return
  const { items: picked, total } = bulkCandidates(group)
  if (picked.length === 0) return
  const keys = picked.map(itemKey)
  let message = t('prInbox.bulk.confirmBody', { count: picked.length, group: groupLabel(group) }, picked.length)
  if (total > picked.length) message += `\n${t('prInbox.bulk.capped', { cap: BULK_REVIEW_CAP, total })}`
  const ok = await confirm({
    title: t('prInbox.bulk.confirmTitle'),
    message,
    confirmLabel: t('prInbox.bulk.confirmAction', picked.length),
    cancelLabel: t('common.cancel'),
    variant: 'primary',
  })
  if (!ok) return
  const progress = { groupKey: group.key, done: 0, total: keys.length }
  bulk.value = { ...progress }
  let started = 0
  let failed = 0
  let lastFailure: string | null = null
  let stop: 'continue' | 'cancelled' | 'disconnected' = 'continue'
  try {
    for (const key of keys) {
      stop = bulkNextStep({ cancelled: unmounted, connected: connected(), lastFailure })
      if (stop !== 'continue') break
      const item = items.value.find(i => itemKey(i) === key)
      if (canStartReview(item, !!item && isBusy(item))) {
        if (await source.review(key)) {
          started += 1
          lastFailure = null
        } else {
          lastFailure = source.lastCode.value
          // A dropped link is reported once, below — not per PR.
          if (bulkNextStep({ cancelled: unmounted, connected: true, lastFailure }) === 'continue') {
            failed += 1
            toast.error(t('prInbox.bulk.itemFailed', { repo: item.repo, number: item.number, error: failure() }))
          }
        }
      }
      progress.done += 1
      bulk.value = { ...progress }
    }
    if (stop === 'continue') stop = bulkNextStep({ cancelled: unmounted, connected: true, lastFailure })
  } finally {
    bulk.value = null
  }
  if (stop === 'cancelled') return
  if (stop === 'disconnected') {
    toast.error(t('prInbox.bulk.interrupted', { started, total: keys.length }))
    return
  }
  if (started > 0) toast.success(t('prInbox.bulk.started', { count: started }, started))
  if (failed > 0 && started === 0) toast.error(t('prInbox.bulk.allFailed', { count: failed }, failed))
}
</script>

<template>
  <section class="@container/screen flex h-full min-h-0 flex-col" :data-pane-key="paneKey">
    <PageHeader
      :title="t('prInbox.title')"
      :count="tab === 'asked' ? headerCount.count : null"
      :count-title="tab === 'asked' && headerCount.partial ? t('prInbox.visibleOfTotal', { visible: grouped.visibleCount, total: items.length }) : undefined"
    >
      <template #actions>
        <template v-if="tab === 'asked'">
          <PageHeaderSearch
            v-if="items.length > 0"
            v-model="search"
            :placeholder="t('prInbox.searchPlaceholder')"
            :clear-label="t('prInbox.clearSearch')"
          />
          <Button
            variant="outline"
            size="icon"
            :disabled="source.loading.value || bulk !== null"
            :title="t('common.refresh')"
            :aria-label="t('common.refresh')"
            @click="source.refresh()"
          >
            <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': source.loading.value }" :stroke-width="1.75" />
          </Button>
          <InboxOptionsButton v-slot="{ close }" :active-count="activeFilterChips.length" @clear="clearFilters">
            <PrInboxFiltersPanel
              :options="filterOptions"
              :model-value="prefs.filters"
              :option-label="filterOptionLabel"
              @update="setFilter"
            />
            <PrInboxDisplaySections
              :group-by="prefs.groupBy"
              :density="prefs.density"
              :hide-reviewed-elsewhere="hasElsewhere ? prefs.hideReviewedElsewhere : null"
              :hide-bots="prefs.hideBots"
              :bot-login-count="prefs.botLogins.length"
              :poll-minutes="hasSettings ? source.pollMinutes.value : undefined"
              :show-prompts="hasSettings"
              @set-group-by="(v) => (prefs.groupBy = v)"
              @set-density="(v) => (prefs.density = v)"
              @set-hide-reviewed-elsewhere="(v) => (prefs.hideReviewedElsewhere = v)"
              @set-hide-bots="(v) => (prefs.hideBots = v)"
              @manage-bots="manageBots(close)"
              @set-poll="setPoll"
              @edit-prompt="(k) => editPrompt(k, close)"
            />
          </InboxOptionsButton>
        </template>
        <template v-else>
          <PageHeaderSearch
            v-if="myItems.length > 0"
            v-model="mySearch"
            :placeholder="t('prInbox.mine.searchPlaceholder')"
            :clear-label="t('prInbox.clearSearch')"
          />
          <Button
            variant="outline"
            size="icon"
            :disabled="myPrs.state.refreshing"
            :title="t('common.refresh')"
            :aria-label="t('common.refresh')"
            @click="myPrs.refresh()"
          >
            <RefreshCw class="h-3.5 w-3.5" :class="{ 'animate-spin': myPrs.state.refreshing }" :stroke-width="1.75" />
          </Button>
          <InboxOptionsButton :active-count="0">
            <MyPrDisplaySections
              :density="prefs.density"
              :show-drafts="myPrefs.showDrafts"
              :show-bots="myPrefs.showBots"
              @set-density="(v) => (prefs.density = v)"
              @set-show-drafts="(v) => (myPrefs.showDrafts = v)"
              @set-show-bots="(v) => (myPrefs.showBots = v)"
            />
          </InboxOptionsButton>
        </template>
      </template>
    </PageHeader>

    <!-- Tab bar -->
    <div v-if="hasMyPrs" class="flex gap-5 border-b border-border px-3 @[40rem]/screen:px-6" role="tablist">
      <button
        type="button"
        role="tab"
        :aria-selected="tab === 'asked'"
        class="flex items-center gap-1.5 border-b-2 py-2 text-sm font-medium transition-colors"
        :class="tab === 'asked'
          ? 'border-primary text-foreground'
          : 'border-transparent text-muted-foreground hover:text-foreground'"
        @click="myPrefs.tab = 'asked'"
      >
        {{ t('prInbox.mine.reviewTabLabel') }}
        <span
          v-if="items.length > 0"
          class="flex h-4 min-w-4 items-center justify-center rounded-full bg-muted px-1.5 text-2xs font-medium text-muted-foreground tabular-nums"
        >
          {{ items.length }}
        </span>
      </button>
      <button
        type="button"
        role="tab"
        :aria-selected="tab === 'mine'"
        class="flex items-center gap-1.5 border-b-2 py-2 text-sm font-medium transition-colors"
        :class="tab === 'mine'
          ? 'border-primary text-foreground'
          : 'border-transparent text-muted-foreground hover:text-foreground'"
        @click="myPrefs.tab = 'mine'"
      >
        {{ t('prInbox.mine.tabLabel') }}
        <span
          v-if="myItems.length > 0"
          class="flex h-4 min-w-4 items-center justify-center rounded-full bg-muted px-1.5 text-2xs font-medium text-muted-foreground tabular-nums"
        >
          {{ myItems.length }}
        </span>
        <!-- New response dot -->
        <span
          v-if="myNewCount > 0"
          class="h-1.5 w-1.5 shrink-0 rounded-full bg-primary"
          role="img"
          :aria-label="t('prInbox.mine.newDot')"
        />
      </button>
    </div>

    <ListFilterSummary
      v-if="tab === 'asked'"
      :parts="activeFilterChips.map(c => `${c.title}: ${c.label}`)"
      class="!px-0 mx-3 pt-2 @[40rem]/screen:mx-6"
      @clear="clearFilters"
    />

    <!-- MY PRs tab content -->
    <!-- The padding is on the inner box: on the scroller it would keep the
         sticky group headers off the top edge, over the rows. -->
    <div v-if="tab === 'mine'" class="flex-1 overflow-auto">
      <div class="flex min-h-full flex-col p-3 @[40rem]/screen:p-6">

        <!-- Failures sit above the list: what is already known stays usable. -->
        <template v-if="myPhase === 'list'">
          <Banner v-for="f in myFailures" :key="f.title" tone="warning" class="mb-4">
            <p class="font-medium text-warning">{{ f.title }}</p>
            <p v-if="f.detail" class="mt-0.5 text-muted-foreground">{{ f.detail }}</p>
            <template #actions>
              <Button
                variant="ghost"
                size="icon-xs"
                :disabled="myPrs.state.refreshing"
                :title="t('common.refresh')"
                :aria-label="t('common.refresh')"
                @click="myPrs.refresh()"
              >
                <RefreshCw class="h-3 w-3" :class="{ 'animate-spin': myPrs.state.refreshing }" :stroke-width="2" />
              </Button>
            </template>
          </Banner>
        </template>

        <!-- Loading skeleton -->
        <div v-if="myPhase === 'loading'" class="flex flex-col gap-3">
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
        <Banner v-else-if="myPhase === 'failed'" tone="destructive">
          <template v-for="f in myFailures" :key="f.title">
            <p class="font-medium">{{ f.title }}</p>
            <p v-if="f.detail" class="mt-0.5">{{ f.detail }}</p>
          </template>
          <template #actions>
            <Button variant="outline" size="xs" @click="myPrs.refresh()">
              <RefreshCw class="h-3 w-3" :stroke-width="2" />
              {{ t('common.refresh') }}
            </Button>
          </template>
        </Banner>

        <!-- Empty state -->
        <div
          v-else-if="myPhase === 'empty'"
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
        <MyPrList
          v-else
          :items="myItems"
          :seen="myPrs.state.seen"
          :now="now"
          :query="mySearch"
          :density="prefs.density"
          :show-drafts="myPrefs.showDrafts"
          :show-bots="myPrefs.showBots"
          :show-account="myShowAccount"
          :expanded-key="myExpandedKey"
          @toggle="toggleMyPr"
          @open="(url) => platform.openExternal(url)"
          @show-drafts="myPrefs.showDrafts = true"
        />
      </div>
    </div>

    <!-- Focusable so the list takes j / k / Enter / o / c (useInboxKeyboard) -->
    <div
      v-if="tab === 'asked'"
      ref="scrollEl"
      class="flex-1 overflow-auto outline-none"
      tabindex="0"
      @keydown="keyboard.onKeydown"
    >
      <!-- The padding is on the inner box: on the scroller it would pin the sticky
           group headers below the edge, over the rows. -->
      <div class="flex min-h-full flex-col p-3 @[40rem]/screen:p-6">
        <Banner v-if="source.failedAccounts.value.length > 0" tone="warning" class="mb-4">
          <p class="font-medium text-warning">{{ t('prInbox.partialFailTitle', source.failedAccounts.value.length) }}</p>
          <p class="mt-0.5 text-muted-foreground">
            {{ source.failedAccounts.value.join(', ') }} — {{ t('prInbox.partialFailBody') }}
          </p>
          <template #actions>
            <Button
              variant="ghost"
              size="icon-xs"
              :disabled="source.loading.value || bulk !== null"
              :title="t('common.refresh')"
              :aria-label="t('common.refresh')"
              @click="source.refresh()"
            >
              <RefreshCw class="h-3 w-3" :class="{ 'animate-spin': source.loading.value }" :stroke-width="2" />
            </Button>
          </template>
        </Banner>
        <Banner v-if="fetchError" tone="destructive" class="mb-4">{{ fetchError }}</Banner>

        <!-- Loading skeleton — mirrors the PR card layout, as on the desktop. -->
        <div v-if="source.loading.value && items.length === 0" class="flex flex-col gap-3">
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

        <div
          v-else-if="items.length === 0 && !source.error.value"
          class="flex flex-1 min-h-80 flex-col items-center justify-center text-center"
        >
          <div class="mb-4 flex h-12 w-12 items-center justify-center rounded-xl bg-muted">
            <GitPullRequest class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
          </div>
          <p class="text-sm font-medium">{{ t('prInbox.emptyTitle') }}</p>
          <p class="mt-1 max-w-64 text-xs text-muted-foreground">
            {{ t('prInbox.emptyBody') }}
          </p>
          <Button class="mt-4" @click="source.refresh()">
            <RefreshCw class="h-3.5 w-3.5" :stroke-width="2" />
            {{ t('common.refresh') }}
          </Button>
        </div>

        <div v-else class="@container/list flex flex-col gap-5">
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

          <section v-for="group in grouped.groups" :key="group.key" class="flex flex-col gap-2" :data-group-key="group.key">
            <InboxGroupHeader
              v-if="group.kind !== 'all'"
              :label="groupLabel(group)"
              :count="group.items.length"
              :collapsed="isCollapsed(group)"
              :mono="prefs.groupBy === 'repo' && group.kind === 'normal'"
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
                <Folder v-else-if="prefs.groupBy === 'project'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <BookMarked v-else-if="prefs.groupBy === 'repo'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <KeyRound v-else-if="prefs.groupBy === 'reviewer_account'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <User v-else class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
              </template>
              <template #extra>
                <span v-if="group.unreviewedCount > 0" class="hidden @[36rem]/list:inline shrink-0 text-2xs text-warning">
                  {{ t('prInbox.unreviewed', group.unreviewedCount) }}
                </span>
              </template>
              <template #actions>
                <Button
                  v-if="prefs.groupBy === 'author' && group.kind === 'normal' && group.label"
                  variant="ghost"
                  size="icon-sm"
                  class="invisible group-hover/header:visible group-focus-within/header:visible"
                  :title="t('prInbox.markAsBot')"
                  :aria-label="t('prInbox.markAsBot')"
                  @click="addBotLogin(group.label)"
                >
                  <Bot class="h-3.5 w-3.5" :stroke-width="1.75" />
                </Button>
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
              <PrInboxCard
                v-for="(item, i) in group.items"
                :key="rowKey(group, item)"
                :data-inbox-key="rowKey(group, item)"
                :item="item"
                :density="prefs.density"
                :group-by="group.kind === 'normal' ? prefs.groupBy : 'none'"
                :show-owner="ambiguousRepos.has(item.repo.toLowerCase())"
                :show-account="showAccountChip"
                :account-tone="accountTone"
                :selected="keyboard.selected.value === rowKey(group, item)"
                :is-bot="isBot(item)"
                :run-status="runStatus(item)"
                :reviewing="isBusy(item)"
                :now="now"
                :index="i"
                @select="keyboard.select(rowKey(group, item))"
                @review="handleReview"
                @open-run="openRun"
                @menu="openMenu"
              />
            </InboxList>
          </section>

          <div
            v-if="grouped.hiddenBotCount > 0"
            class="flex items-center gap-2 rounded-lg border border-dashed border-border/60 px-3 py-2 text-meta text-muted-foreground"
          >
            <EyeOff class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
            <span>{{ t('prInbox.botsHidden', grouped.hiddenBotCount) }}</span>
            <span class="text-subtle-foreground">·</span>
            <button type="button" class="font-medium text-primary hover:underline cursor-pointer" @click="prefs.hideBots = false">
              {{ t('prInbox.showBots') }}
            </button>
          </div>

          <div
            v-if="hiddenElsewhereCount > 0"
            class="flex items-center gap-2 rounded-lg border border-dashed border-border/60 px-3 py-2 text-meta text-muted-foreground"
          >
            <EyeOff class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
            <span>{{ t('prInbox.reviewedElsewhereHidden', hiddenElsewhereCount) }}</span>
            <span class="text-subtle-foreground">·</span>
            <button type="button" class="font-medium text-primary hover:underline cursor-pointer" @click="prefs.hideReviewedElsewhere = false">
              {{ t('prInbox.showReviewedElsewhere') }}
            </button>
          </div>
        </div>
      </div>
    </div>

    <!-- Card menu (right-click): every action but the primary review button -->
    <ContextMenu :open="menu.open" :x="menu.x" :y="menu.y" @close="closeMenu">
      <template v-if="menu.item && menuModel">
        <DropdownItem @click="menuAction(openPr)">
          <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.openOnGitHub') }}
        </DropdownItem>
        <DropdownItem @click="menuAction(copyPrLink)">
          <Link class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.copyLink') }}
        </DropdownItem>
        <DropdownSeparator />
        <DropdownItem
          v-if="menuModel.reReview !== 'hidden'"
          :disabled="menuModel.reReview === 'disabled'"
          @click="handleReReview(menu.item); closeMenu()"
        >
          <RotateCcw class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.reReview') }}
        </DropdownItem>
        <DropdownItem v-if="canTodo" @click="menuAction(addTodo)">
          <ListPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('focus.addTodoHint') }}
        </DropdownItem>
        <DropdownItem v-if="menuModel.addToDevdy" @click="menuAction(openProjects)">
          <FolderPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.addToDevdy') }}
        </DropdownItem>
        <DropdownSeparator />
        <DropdownItem v-if="menuModel.bot === 'unmark'" @click="menuAction(i => removeBotLogin(i.author_login))">
          <User class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.unmarkBot', { login: menu.item.author_login }) }}
        </DropdownItem>
        <DropdownItem v-else-if="menuModel.bot === 'mark'" @click="menuAction(i => addBotLogin(i.author_login))">
          <Bot class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.markLoginAsBot', { login: menu.item.author_login }) }}
        </DropdownItem>
        <DropdownItem v-else disabled>
          <Bot class="h-3.5 w-3.5" :stroke-width="1.75" />
          {{ t('prInbox.detectedBot') }}
        </DropdownItem>
      </template>
    </ContextMenu>

    <BotLoginsModal
      :open="botAccountsOpen"
      :logins="prefs.botLogins"
      @close="botAccountsOpen = false"
      @add="addBotLogin"
      @remove="removeBotLogin"
    />
    <WebTodoCaptureModal :open="todoOpen" :prefill="todoPrefill" @close="todoOpen = false" />
    <PromptConfigEditor
      v-if="hasSettings"
      :open="promptEditorOpen"
      :title="t(`prInbox.prompt.${promptEditorKind}.title`)"
      :hint="t(`prInbox.prompt.${promptEditorKind}.hint`)"
      :load="loadPrompt"
      :save-text="savePromptText"
      :save-id="savePromptId"
      :saved-prompts="session.runStore.state.savedPrompts"
      @close="promptEditorOpen = false"
    />
  </section>
</template>
