<script setup lang="ts">
/**
 * PR tab of the phone Controller (mockup P20): the desktop PR Inbox — the PRs
 * waiting for the user's review — filtered To review · Reviewing · Reviewed
 * (with counts; the choice is kept on this device), with a search and a
 * "hide bots" switch.
 *
 * A row tap always opens the PR on GitHub. Only the AI button on the right
 * reaches a session: AI review starts one, Review again re-reviews after new
 * commits, View session opens a running or finished one; a repo Devdy does not
 * know gets none. A short note line says what stands out (draft, new commits,
 * being reviewed, reviewed when).
 *
 * Every project at once, one collapsible group per project like the desktop's
 * group-by-project mode (lib/remoteProjectGroups): the group's pill counts the
 * PRs still to review; repos not in Devdy, then the bots, come last. Collapsed
 * groups are kept on this device.
 *
 * Backend-agnostic like the other controller views: the list comes in as a
 * prop (the review run's live status from the run list); actions go out as
 * events. Its Refresh button sits in the tab header.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ExternalLink, Loader2, RefreshCw, Sparkles } from 'lucide-vue-next'
import { Banner } from '@/components/ui'
import { relativeAge } from '@/lib/itemText'
import { parseHostTime } from '@/lib/remoteInbox'
import { rowTap } from '@/lib/remoteRowTap'
import {
  PR_FILTERS,
  botCount,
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
import { groupPrsByProject } from '@/lib/remoteProjectGroups'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import ProjectGroupSection from './ProjectGroupSection.vue'
import { useCollapsedGroups } from '../composables/useCollapsedGroups'
import CountFilter, { type CountFilterOption } from './CountFilter.vue'
import ListState from './ListState.vue'
import SearchField from './SearchField.vue'
import { useStoredChoice } from '../composables/useStoredChoice'
import type { PrInboxInfo, RunInfo } from '../protocol'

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
}>()

const emit = defineEmits<{
  retry: []
  review: [key: string]
  'review-again': [key: string]
  /** Open a review session. */
  open: [runId: string]
  'clear-error': []
}>()

const { t } = useI18n()

const filter = useStoredChoice<PrFilterTab>('devdy.controller.prFilter', PR_FILTERS, 'need')
const query = ref('')

// Hiding bots is a reading choice of this phone, like the desktop's.
const HIDE_BOTS_KEY = 'devdy.controller.prInbox.hideBots'
function loadHideBots(): boolean {
  try {
    return localStorage.getItem(HIDE_BOTS_KEY) !== '0'
  } catch {
    return true
  }
}
const hideBots = ref(loadHideBots())
watch(hideBots, (on) => {
  try {
    localStorage.setItem(HIDE_BOTS_KEY, on ? '1' : '0')
  } catch {
    // Storage unavailable: the choice lasts for this visit only.
  }
})

// Bots stay in the list for their own group; "hide bots" drops it.
const shown = computed(() => filterPrs(props.items ?? [], { query: query.value, hideBots: false, projectId: null }))
const bots = computed(() => botCount(props.items ?? []))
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
  return groupPrsByProject(rows.value.map((row) => row.pr), hideBots.value).map((g) => ({
    ...g,
    rows: g.items.map((pr) => byKey.get(pr.key)!),
    name:
      g.kind === 'unmapped'
        ? t('controller.groups.unmapped')
        : g.kind === 'bots'
          ? t('controller.groups.bots')
          : g.label,
  }))
})

const filterOptions = computed<CountFilterOption<PrFilterTab>[]>(() => {
  // Hidden bots are not counted (their group is left out).
  const counted = allRows.value.filter((row) => !(hideBots.value && row.pr.author_is_bot))
  const counts = props.items ? prCounts(counted.map((row) => row.state)) : null
  return PR_FILTERS.map((value) => ({
    value,
    label: t(`controller.prs.filter.${value}`),
    count: counts ? counts[value] : null,
    tone: value === 'need' ? 'warning' : undefined,
  }))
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
      <label class="flex cursor-pointer items-center gap-1.5">
        <input v-model="hideBots" type="checkbox" class="h-3.5 w-3.5 accent-primary">
        {{ t('controller.prs.hideBots', { count: bots }) }}
      </label>
      <span class="ml-auto truncate">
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
          :collapsed="collapsed.isCollapsed(g.key, g.collapsedByDefault)"
          @toggle="collapsed.toggle(g.key, g.collapsedByDefault)"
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
  </div>
</template>
