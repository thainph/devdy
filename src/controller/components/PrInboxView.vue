<script setup lang="ts">
/**
 * PR tab of the phone Controller: the desktop PR Inbox — the PRs waiting for
 * the user's review — with a search, a "hide bots" switch and, per PR, the
 * desktop's Review / Re-review actions. Tapping a row opens its review session,
 * or else the PR on GitHub (`rowTap`); starting a review stays on the button.
 * One status chip per row; repo #number · @author · age share one meta line.
 *
 * Backend-agnostic like the other controller views: the list comes in as a
 * prop (the review run's live status from the run list); actions go out as
 * events. The project filter is the tab header's dropdown (`projectId`).
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ExternalLink, Loader2, RefreshCw } from 'lucide-vue-next'
import { Banner, Button } from '@/components/ui'
import { relativeAge } from '@/lib/itemText'
import { isSafeExternalUrl, rowTap, type RowTap } from '@/lib/remoteRowTap'
import {
  botCount,
  filterPrs,
  prAction,
  prReviewState,
  reviewRunStatus,
  type PrAction,
  type PrReviewState,
} from '@/lib/remotePrInbox'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import ListState from './ListState.vue'
import SearchField from './SearchField.vue'
import type { PrInboxInfo, RunInfo } from '../protocol'

const props = defineProps<{
  /** null until the Host's first `pr_inbox`. */
  items: PrInboxInfo[] | null
  /** The run list: the review sessions' live status. */
  runs: RunInfo[]
  /** The shared project scope (null = all). */
  projectId: string | null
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
  refresh: []
  retry: []
  review: [key: string]
  'review-again': [key: string]
  /** Open a review session. */
  open: [runId: string]
  'clear-error': []
}>()

const { t } = useI18n()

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

const shown = computed(() =>
  filterPrs(props.items ?? [], { query: query.value, hideBots: hideBots.value, projectId: props.projectId }),
)
const bots = computed(() =>
  botCount((props.items ?? []).filter((pr) => props.projectId === null || pr.project_id === props.projectId)),
)
const searching = computed(() => query.value.trim().length > 0)

interface Row {
  pr: PrInboxInfo
  state: PrReviewState
  action: PrAction
  tap: RowTap
}
const rows = computed<Row[]>(() =>
  shown.value.map((pr) => {
    const state = prReviewState(pr, reviewRunStatus(pr, props.runs))
    return { pr, state, action: prAction(state, !!props.busy[pr.key]), tap: rowTap(pr) }
  }),
)

const STATE_TONES: Record<PrReviewState, string> = {
  unmapped: 'border-border bg-secondary text-muted-foreground',
  not_reviewed: 'border-primary/40 bg-primary/10 text-primary',
  running: 'border-warning/40 bg-warning/10 text-warning',
  reviewed: 'border-success/40 bg-success/10 text-success',
  updated: 'border-destructive/40 bg-destructive/10 text-destructive',
}
const CHIP_MUTED = 'border-border bg-secondary text-muted-foreground'

function onCard(row: Row): void {
  if (row.tap.kind === 'open') emit('open', row.tap.runId)
  else if (row.tap.kind === 'external') window.open(row.tap.url, '_blank', 'noopener')
}

function onAction(row: Row): void {
  if (row.action === 'review') emit('review', row.pr.key)
  else if (row.action === 'review_again') emit('review-again', row.pr.key)
  else if (row.action === 'view' && row.pr.existing_run_id) emit('open', row.pr.existing_run_id)
}

function openOnGitHub(pr: PrInboxInfo): void {
  if (isSafeExternalUrl(pr.html_url)) window.open(pr.html_url, '_blank', 'noopener')
}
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
      <Button
        variant="ghost"
        size="icon-sm"
        :disabled="refreshing"
        :title="t('controller.prs.refresh')"
        :aria-label="t('controller.prs.refresh')"
        @click="emit('refresh')"
      >
        <RefreshCw class="h-3.5 w-3.5" :class="refreshing && 'animate-spin'" :stroke-width="2" />
      </Button>
    </div>

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-6">
      <ListState
        :failed="items === null && failed"
        :loading="items === null || (!items.length && refreshing && !fetchedAt)"
        :empty="!rows.length"
        :empty-text="searching ? t('controller.prs.noResults') : t('controller.prs.empty')"
        @retry="emit('retry')"
      >
        <div class="ui-card overflow-hidden rounded-xl border border-border bg-card">
          <div
            v-for="row in rows"
            :key="row.pr.key"
            class="px-3 pt-2.5 pb-1.5 border-b border-border/60 last:border-b-0 transition-colors"
            :class="row.tap.kind !== 'none' && 'cursor-pointer hover:bg-accent/50 active:bg-accent'"
            @click="onCard(row)"
          >
            <div class="flex items-center gap-2 text-meta text-muted-foreground">
              <span class="shrink-0 rounded-full border px-1.5 py-px text-meta leading-4" :class="STATE_TONES[row.state]">
                {{ t(`controller.prs.state.${row.state}`) }}
              </span>
              <span class="min-w-0 flex-1 truncate" :title="`${row.pr.owner}/${row.pr.repo} #${row.pr.number}`">
                {{ row.pr.repo }} #{{ row.pr.number }} · @{{ row.pr.author_login }}<template v-if="row.pr.author_is_bot"> · bot</template>
              </span>
              <span class="shrink-0 tabular-nums">{{ relativeAge(row.pr.updated_at) }}</span>
            </div>
            <!-- Keyboard twin of the row tap. -->
            <p
              class="mt-1 line-clamp-2 text-sm font-medium break-words rounded-sm focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              :role="row.tap.kind !== 'none' ? 'button' : undefined"
              :tabindex="row.tap.kind !== 'none' ? 0 : undefined"
              @keydown.enter.prevent="onCard(row)"
              @keydown.space.prevent="onCard(row)"
            >{{ row.pr.title }}</p>
            <p v-if="row.state === 'unmapped'" class="mt-1 text-meta text-muted-foreground">
              {{ t('controller.prs.unmappedHint') }}
            </p>

            <div class="mt-1 flex min-h-11 items-center gap-2">
              <span v-if="row.pr.draft" class="shrink-0 text-meta text-muted-foreground">{{ t('controller.prs.draft') }}</span>
              <!-- The project only says something when the list spans several. -->
              <span
                v-if="projectId === null && row.pr.project_name"
                class="min-w-0 max-w-40 truncate rounded-full border px-1.5 py-px text-meta leading-4"
                :class="CHIP_MUTED"
              >
                {{ row.pr.project_name }}
              </span>
              <span class="flex-1" />
              <!-- 36px tall, ::before pads it to a 44px touch target. -->
              <Button
                v-if="row.action !== 'none'"
                :variant="row.action === 'review' || (row.action === 'review_again' && row.state === 'updated') ? 'primary' : 'outline'"
                size="sm"
                class="relative h-9 shrink-0 before:absolute before:inset-x-0 before:-inset-y-1"
                :disabled="row.action === 'starting'"
                @click.stop="onAction(row)"
              >
                <Loader2 v-if="row.action === 'starting'" class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
                {{ t(`controller.prs.action.${row.action}`) }}
              </Button>
              <button
                v-if="row.pr.html_url"
                type="button"
                class="-mr-2.5 grid h-11 w-11 shrink-0 cursor-pointer place-items-center rounded-lg text-muted-foreground hover:text-foreground active:bg-accent"
                :title="t('controller.prs.openOnGitHub')"
                :aria-label="t('controller.prs.openOnGitHub')"
                @click.stop="openOnGitHub(row.pr)"
              >
                <ExternalLink class="h-4 w-4" :stroke-width="2" />
              </button>
            </div>
          </div>
        </div>
      </ListState>
    </main>
  </div>
</template>
