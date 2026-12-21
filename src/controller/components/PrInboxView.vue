<script setup lang="ts">
/**
 * PR tab of the phone Controller: four sub-tabs when the Host advertises
 * `my_prs` — "Review" (the desktop PR Inbox), then the PRs the user authored
 * that need a fix, wait for others or are ready to merge, grouped by project.
 * Without the feature flag the tab renders exactly as before (the phone
 * screenshot baselines must not change).
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ExternalLink, Loader2, RefreshCw, Sparkles, X } from 'lucide-vue-next'
import { Badge, Banner } from '@/components/ui'
import { usePlatform } from '@/lib/platform'
import MyPrDetails from '@/components/prInbox/MyPrDetails.vue'
import MyPrMeta from '@/components/prInbox/MyPrMeta.vue'
import MyPrReviewers from '@/components/prInbox/MyPrReviewers.vue'
import { relativeAge } from '@/lib/itemText'
import { parseHostTime } from '@/lib/remoteInbox'
import { rowTap } from '@/lib/remoteRowTap'
import {
  PR_FILTERS,
  filterPrs,
  prAction,
  prCounts,
  prFilterOf,
  prNote,
  prReviewState,
  reviewRun,
  type PrAction,
  type PrFilterTab,
  type PrNote,
  type PrReviewState,
} from '@/lib/remotePrInbox'
import { groupPrsByProject, isBotPr } from '@/lib/remoteProjectGroups'
import {
  PR_INBOX_TABS, groupMyPrSections, hasNewResponse, myPrSectionSummary, myPrsInTab, myPrTabCounts, myPrTabNews,
  type MyPrSection, type MyPrTab, type PrInboxTab,
} from '@/lib/myPrs'
import { myPrsPhase, onlyChangesRequested } from '@/lib/remoteMyPrs'
import { visibleInterval } from '@/lib/visibleInterval'
import { useOnScreen } from '@/composables/useOnScreen'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import ControllerSheet from './ControllerSheet.vue'
import ProjectGroupSection from './ProjectGroupSection.vue'
import { useCollapsedGroups } from '../composables/useCollapsedGroups'
import CountFilter, { type CountFilterOption } from './CountFilter.vue'
import ListState from './ListState.vue'
import SearchField from './SearchField.vue'
import { useStoredChoice } from '../composables/useStoredChoice'
import type { MyPrState } from '../myPrStore'
import type { PrInboxInfo, RunInfo } from '../protocol'

type PrTab = PrInboxTab

const props = defineProps<{
  /** null until the Host's first `pr_inbox`. */
  items: PrInboxInfo[] | null
  /** The run list: the review sessions' live status. */
  runs: RunInfo[]
  refreshing: boolean
  fetchedAt: string | null
  failedAccounts: string[]
  /** The Host's last fetch failed (code). */
  fetchError: string | null
  /** The list request failed (refused / no answer). */
  failed?: boolean
  /** PR keys with a review action in flight. */
  busy: Record<string, true>
  /** The last refused action, already translated. */
  error: string | null
  /** The "My PRs" list; null when the Host has no `my_prs` feature (no
   * sub-tabs, the screen is the review inbox alone). */
  myPrs: MyPrState | null
  /** Which list shows, with `myPrs`. */
  tab: PrTab
}>()

const emit = defineEmits<{
  retry: []
  review: [key: string]
  'review-again': [key: string]
  /** Open a review session. */
  open: [runId: string]
  'clear-error': []
  'update:tab': [tab: PrTab]
  'retry-mine': []
  'clear-mine-error': []
  /** The PR's latest response is on screen (its details are open). */
  'my-pr-seen': [key: string]
  /** The PR whose details were open left the list. */
  'my-pr-gone': []
}>()

const { t } = useI18n()
const platform = usePlatform()

// Clock for the details' relative times, asleep while the page is hidden.
const now = ref(Date.now())
let stopClock: (() => void) | null = null
onMounted(() => { stopClock = visibleInterval(() => { now.value = Date.now() }, 60_000) })
onBeforeUnmount(() => stopClock?.())

const activeTab = computed<PrTab>(() => (props.myPrs ? props.tab : 'review'))
/** The "My PRs" tab shown (meaningful while `activeTab` is not `review`). */
const myTab = computed<MyPrTab>(() => (activeTab.value === 'review' ? 'fix' : activeTab.value))
const tabs = computed<CountFilterOption<PrTab>[]>(() => {
  const mine = props.myPrs
  const known = myPrPhase.value === 'list' || myPrPhase.value === 'empty'
  const counts = known && mine?.items ? myPrTabCounts(mine.items, true) : null
  const news = mine?.items ? myPrTabNews(mine.items, mine.seen, true) : null
  return PR_INBOX_TABS.map((value) => ({
    value,
    label: t(`prInbox.mine.tabsShort.${value}`),
    count: value === 'review'
      // Bot PRs never show on this screen.
      ? (props.items?.filter((pr) => !isBotPr(pr)).length ?? null)
      : (counts?.[value] ?? null),
    dot: value !== 'review' && news && news[value] > 0 ? t('prInbox.mine.newDot') : undefined,
  }))
})

// ── "Need review" tab ────────────────────────────────────────────────────────
const filter = useStoredChoice<PrFilterTab>('devdy.controller.prFilter', PR_FILTERS, 'need')
const query = ref('')

const shown = computed(() =>
  filterPrs((props.items ?? []).filter((pr) => !isBotPr(pr)), { query: query.value, hideBots: false, projectId: null }),
)
const searching = computed(() => query.value.trim().length > 0)

const runsById = computed(() => new Map(props.runs.map((r) => [r.id, r])))

interface Row {
  pr: PrInboxInfo
  state: PrReviewState
  action: PrAction
  url: string | null
  note: PrNote | null
}
const allRows = computed<Row[]>(() =>
  shown.value.map((pr) => {
    const state = prReviewState(pr, reviewRun(pr, props.runs))
    const tap = rowTap(pr)
    return {
      pr,
      state,
      action: prAction(state, !!props.busy[pr.key], !!pr.existing_run_id),
      url: tap.kind === 'external' ? tap.url : null,
      note: prNote(pr, state),
    }
  }),
)
const rows = computed(() => allRows.value.filter((row) => prFilterOf(row.state) === filter.value))

const collapsed = useCollapsedGroups('devdy.controller.prInbox.collapsed')
const groups = computed(() => {
  const byKey = new Map(rows.value.map((row) => [row.pr.key, row]))
  return groupPrsByProject(rows.value.map((row) => row.pr)).map((g) => ({
    ...g,
    rows: g.items.map((pr) => byKey.get(pr.key)!),
    name:
      g.kind === 'unmapped' ? t('controller.groups.unmapped') : g.label,
  }))
})

const filterOptions = computed<CountFilterOption<PrFilterTab>[]>(() => {
  const counts = props.items ? prCounts(allRows.value.map((row) => row.state)) : null
  return PR_FILTERS.map((value) => ({
    value,
    label: t(`controller.prs.filter.${value}`),
    count: counts ? counts[value] : null,
    tone: value === 'need' ? 'warning' : undefined,
  }))
})

// ── "My PRs" tabs ────────────────────────────────────────────────────────────
// Grouped by project (drafts last in each), as the desktop's default.
const myPrQuery = ref('')
const myPrPhase = computed(() => (props.myPrs ? myPrsPhase(props.myPrs) : 'loading'))
const myPrGroups = computed(() =>
  groupMyPrSections(myPrsInTab(props.myPrs?.items ?? [], myTab.value, { query: myPrQuery.value }), 'project'),
)
const myCollapsed = useCollapsedGroups('devdy.controller.myPrs.collapsed')

/** The "to fix" groups' pill: new responses, failed CI. */
function myPrPill(g: MyPrSection): string | null {
  if (myTab.value !== 'fix' || !props.myPrs) return null
  const s = myPrSectionSummary(g.items, props.myPrs.seen)
  const parts = [
    s.newCount ? t('prInbox.mine.summary.newResponses', { count: s.newCount }, s.newCount) : '',
    s.ciFailed ? t('prInbox.mine.summary.ciFailed', { count: s.ciFailed }) : '',
  ].filter(Boolean)
  return parts.length ? parts.join(' · ') : null
}

// The details follow the list: the key is kept, the PR is read from the
// latest frame.
const openKey = ref<string | null>(null)
const openPr = computed(() => props.myPrs?.items?.find((i) => i.key === openKey.value) ?? null)
// On open, and for every response that arrives while the details show; one that
// arrives in a hidden browser tab counts once the user is back.
const onScreen = useOnScreen()
watch(
  () => [openPr.value?.key, openPr.value?.last_activity?.at, onScreen.value] as const,
  ([key, , shown]) => { if (key && shown) emit('my-pr-seen', key) },
)
watch(openPr, (pr) => {
  if (pr || openKey.value === null) return
  openKey.value = null
  if (props.myPrs?.items) emit('my-pr-gone')
})

/** A Host time as the compact age ("2h"). */
function hostAge(ts: string | null | undefined): string | null {
  const ms = parseHostTime(ts)
  return ms === null ? null : relativeAge(new Date(ms).toISOString())
}

/** The note line's words; with no note, the tap hint. */
function noteText(row: Row): string {
  const run = row.pr.existing_run_id ? runsById.value.get(row.pr.existing_run_id) : undefined
  switch (row.note) {
    case 'running': {
      const since = hostAge(run?.updated_at ?? run?.created_at)
      return since ? t('controller.prs.note.runningSince', { age: since }) : t('controller.prs.note.running')
    }
    case 'reviewed': {
      const done = hostAge(run?.finished_at)
      return done ? t('controller.prs.note.reviewedAgo', { age: done }) : t('controller.prs.note.reviewed')
    }
    case null:
      return t('controller.prs.tapToOpen')
    default:
      return t(`controller.prs.note.${row.note}`)
  }
}

const NOTE_TONES: Partial<Record<PrNote, string>> = {
  updated: 'text-info',
  running: 'text-success',
}

function onAction(row: Row): void {
  if (row.action === 'review') emit('review', row.pr.key)
  else if (row.action === 'review_again') emit('review-again', row.pr.key)
  else if (row.action === 'view' && row.pr.existing_run_id) emit('open', row.pr.existing_run_id)
}

const emptyText = computed(() => {
  if (searching.value) return t('controller.prs.noResults')
  if (!shown.value.length) return t('controller.prs.empty')
  return t('controller.prs.emptyFilter', { name: t(`controller.prs.filter.${filter.value}`) })
})
</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">
    <!-- Sub-tabs: only with the Host feature `my_prs`. -->
    <CountFilter
      v-if="myPrs"
      :model-value="activeTab"
      :options="tabs"
      :label="t('controller.prs.tabsLabel')"
      @update:model-value="(v) => emit('update:tab', v)"
    />

    <!-- ── "Need review" tab ───────────────────────────────────────────────── -->
    <template v-if="activeTab === 'review'">
      <ControllerErrorBanner v-if="error" :message="error" @dismiss="emit('clear-error')" />
      <Banner
        v-else-if="fetchError || failedAccounts.length"
        tone="warning"
        class="shrink-0 rounded-none border-x-0 border-t-0 px-3 py-2 text-xs"
      >
        {{
          fetchError
            ? t('controller.prs.fetchFailed')
            : t('controller.prs.accountsFailed', { accounts: failedAccounts.join(', ') })
        }}
      </Banner>

      <CountFilter v-model="filter" :options="filterOptions" :label="t('controller.prs.filterLabel')" />

      <SearchField
        v-model="query"
        :placeholder="t('controller.prs.searchPlaceholder')"
        :clear-label="t('controller.prs.clearSearch')"
      />

      <div class="flex shrink-0 items-center gap-2 border-b border-border/40 px-3 py-1.5 text-meta text-muted-foreground">
        <span class="min-w-0 flex-1 truncate">
          {{
            refreshing
              ? t('controller.prs.refreshing')
              : fetchedAt
                ? t('controller.prs.fetchedAt', { age: relativeAge(fetchedAt) })
                : ''
          }}
        </span>
      </div>

      <main class="flex-1 min-h-0 overflow-auto px-3 pt-1 pb-6">
        <ListState
          :failed="items === null && failed"
          :loading="items === null || (!items.length && refreshing && !fetchedAt)"
          :empty="!groups.length"
          :empty-text="emptyText"
          @retry="emit('retry')"
        >
          <ProjectGroupSection
            v-for="g in groups"
            :key="g.key"
            :group-key="g.key"
            :label="g.name"
            :count="g.rows.length"
            :pill="g.unreviewedCount ? t('controller.groups.toDo', { n: g.unreviewedCount }) : null"
            :special="g.kind !== 'project'"
            :collapsed="collapsed.isCollapsed(g.key)"
            @toggle="collapsed.toggle(g.key)"
          >
            <div class="ui-card overflow-hidden rounded-xl border border-border bg-card divide-y divide-border/60">
              <div
                v-for="row in g.rows"
                :key="row.pr.key"
                class="flex items-center transition-colors"
                :class="row.url && 'hover:bg-accent/50 active:bg-accent'"
              >
                <component
                  :is="row.url ? 'a' : 'div'"
                  :href="row.url ?? undefined"
                  :target="row.url ? '_blank' : undefined"
                  :rel="row.url ? 'noopener noreferrer' : undefined"
                  class="block min-w-0 flex-1 rounded-sm py-2.5 pl-3 focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  :class="row.action === 'none' && 'pr-3'"
                >
                  <span class="flex items-center gap-1.5 text-xs text-muted-foreground">
                    <span class="min-w-0 flex-1 truncate" :title="`${row.pr.owner}/${row.pr.repo} #${row.pr.number}`">
                      {{ row.pr.repo }} #{{ row.pr.number }} · @{{ row.pr.author_login }}<template v-if="row.pr.author_is_bot"> · bot</template>
                    </span>
                    <span class="shrink-0 tabular-nums">{{ relativeAge(row.pr.updated_at) }}</span>
                  </span>
                  <span class="mt-0.5 line-clamp-2 text-sm font-medium break-words">{{ row.pr.title }}</span>
                  <span
                    class="mt-1 flex min-w-0 items-center gap-1 text-2xs"
                    :class="(row.note && NOTE_TONES[row.note]) || 'text-subtle-foreground'"
                  >
                    <RefreshCw v-if="row.note === 'updated'" class="h-3 w-3 shrink-0" :stroke-width="2" />
                    <ExternalLink v-else-if="row.url" class="h-3 w-3 shrink-0" :stroke-width="2" />
                    <span class="truncate">{{ noteText(row) }}</span>
                  </span>
                </component>

                <!-- The only way into a session. 36px tall, ::before pads it to 44px. -->
                <button
                  v-if="row.action !== 'none'"
                  type="button"
                  class="relative mx-3 inline-flex h-9 shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs font-semibold transition-colors cursor-pointer disabled:opacity-60 disabled:cursor-default before:absolute before:inset-x-0 before:-inset-y-1"
                  :class="row.action === 'view'
                    ? 'ctl-glass-fill border-border bg-card/70 text-foreground hover:bg-accent'
                    : 'border-primary/45 bg-primary/10 text-primary hover:bg-primary/15'"
                  :disabled="row.action === 'starting'"
                  @click="onAction(row)"
                >
                  <Loader2 v-if="row.action === 'starting'" class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
                  <span
                    v-else-if="row.action === 'view' && row.state === 'running'"
                    class="inline-flex h-4 items-center gap-1 rounded-full bg-success/15 px-1.5 text-2xs font-semibold text-success"
                  >
                    <span class="h-1.5 w-1.5 rounded-full bg-success motion-safe:animate-pulse" />
                    AI
                  </span>
                  <RefreshCw v-else-if="row.action === 'review_again'" class="h-3.5 w-3.5" :stroke-width="2" />
                  <Sparkles v-else class="h-3.5 w-3.5" :stroke-width="2" />
                  {{ t(`controller.prs.action.${row.action}`) }}
                </button>
              </div>
            </div>
          </ProjectGroupSection>
          <p class="pt-3 text-center text-xs text-subtle-foreground">{{ t('controller.prs.tapHint') }}</p>
        </ListState>
      </main>
    </template>

    <!-- ── "My PRs" tabs ─────────────────────────────────────────────────── -->
    <template v-else-if="myPrs">
      <ControllerErrorBanner v-if="myPrs.error" :message="myPrs.error" @dismiss="emit('clear-mine-error')" />
      <Banner
        v-else-if="(myPrs.fetchError && myPrPhase === 'list') || myPrs.failed_accounts.length"
        tone="warning"
        class="shrink-0 rounded-none border-x-0 border-t-0 px-3 py-2 text-xs"
      >
        {{
          myPrs.fetchError && myPrPhase === 'list'
            ? t('controller.prs.mine.fetchFailed')
            : t('controller.prs.mine.accountsFailed', { accounts: myPrs.failed_accounts.join(', ') })
        }}
      </Banner>

      <SearchField
        v-model="myPrQuery"
        :placeholder="t('prInbox.mine.searchPlaceholder')"
        :clear-label="t('prInbox.clearSearch')"
      />

      <div class="flex shrink-0 items-center border-b border-border/40 px-3 py-1.5 text-meta text-muted-foreground">
        <span class="min-w-0 flex-1 truncate">
          {{
            myPrs.refreshing
              ? t('controller.prs.refreshing')
              : myPrs.fetched_at
                ? t('controller.prs.fetchedAt', { age: relativeAge(myPrs.fetched_at) })
                : ''
          }}
        </span>
      </div>

      <main class="flex-1 min-h-0 overflow-auto px-3 pt-1 pb-6">
        <ListState
          :failed="myPrPhase === 'failed'"
          :loading="myPrPhase === 'loading'"
          :empty="!myPrGroups.length"
          :empty-text="myPrQuery.trim()
            ? t('prInbox.mine.emptySearch')
            : myPrs.items?.length ? t(`prInbox.mine.tabEmpty.${myTab}`) : t('prInbox.mine.emptyTitle')"
          @retry="emit('retry-mine')"
        >
          <ProjectGroupSection
            v-for="g in myPrGroups"
            :key="g.key"
            :group-key="g.key"
            :label="g.kind === 'unmapped' ? t('prInbox.notInDevdyGroup') : g.label"
            :count="g.items.length"
            :pill="myPrPill(g)"
            :special="g.kind !== 'normal'"
            :collapsed="myCollapsed.isCollapsed(g.key)"
            :data-my-pr-group="g.key"
            @toggle="myCollapsed.toggle(g.key)"
          >
            <div class="ui-card overflow-hidden rounded-xl border border-border bg-card divide-y divide-border/60">
              <button
                v-for="item in g.items"
                :key="item.key"
                type="button"
                class="flex w-full min-w-0 flex-col gap-1 px-3 py-2.5 text-left transition-colors cursor-pointer hover:bg-accent/50 active:bg-accent focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                @click="openKey = item.key"
              >
                <span class="flex w-full items-center gap-1.5 text-[13px] text-muted-foreground">
                  <span class="min-w-0 flex-1 truncate">{{ item.repo }} #{{ item.number }}</span>
                  <span class="shrink-0 tabular-nums">{{ relativeAge(item.updated_at) }}</span>
                </span>
                <span class="flex w-full items-center gap-1.5">
                  <Badge v-if="item.draft" tone="neutral" size="xs" class="shrink-0">{{ t('prInbox.draft') }}</Badge>
                  <span class="line-clamp-2 min-w-0 text-[15px] font-medium leading-snug break-words">{{ item.title }}</span>
                  <span
                    v-if="hasNewResponse(item, myPrs.seen)"
                    class="h-2 w-2 shrink-0 rounded-full bg-primary"
                    role="img"
                    :aria-label="t('prInbox.mine.newDot')"
                  />
                </span>
                <span class="flex w-full items-center justify-between gap-2.5">
                  <MyPrMeta :item="item" :show-bots="false">
                    <span v-if="onlyChangesRequested(item)" class="inline-flex items-center gap-1 whitespace-nowrap text-destructive">
                      <X class="h-3 w-3 shrink-0" :stroke-width="2" aria-hidden="true" />
                      {{ t('prInbox.mine.reviewStatus.changes_requested') }}
                    </span>
                  </MyPrMeta>
                  <MyPrReviewers :item="item" />
                </span>
              </button>
            </div>
          </ProjectGroupSection>
        </ListState>
      </main>
    </template>

    <!-- ── My PR detail sheet ─────────────────────────────────────────────── -->
    <ControllerSheet
      v-if="openPr"
      :title="openPr.title"
      @close="openKey = null"
    >
      <template #header>
        <div class="min-w-0 py-1">
          <p class="truncate text-[13px] text-muted-foreground">{{ openPr.repo }} #{{ openPr.number }}</p>
          <h2 class="text-base font-semibold leading-snug break-words">{{ openPr.title }}</h2>
        </div>
      </template>
      <MyPrMeta :item="openPr" :show-bots="false" class="px-4 pb-3" />
      <!-- Its one button is the sheet's main action: full width, 44px. -->
      <MyPrDetails
        :item="openPr"
        :now="now"
        :show-bots="false"
        class="!bg-transparent [&_button]:h-11 [&_button]:w-full [&_button]:rounded-full"
        @open="url => platform.openExternal(url)"
      />
    </ControllerSheet>
  </div>
</template>
