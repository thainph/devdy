<script setup lang="ts">
/**
 * GitHub Mentions tab of the phone Controller: mentions where the user was
 * tagged, grouped by category (reply → fyi → done). Supports search, AI
 * check sessions, and direct GitHub links.
 *
 * A row tap opens its check session, or else the mention on GitHub
 * (`rowTap`); starting a check stays on the button. One status chip (the
 * category) per row; repo#number · @author · age share one meta line.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ExternalLink, Loader2, RefreshCw } from 'lucide-vue-next'
import { Banner, Button } from '@/components/ui'
import { relativeAge } from '@/lib/itemText'
import { mentionAction, type MentionAction } from '@/lib/remoteMentions'
import { isSafeExternalUrl, rowTap, type RowTap } from '@/lib/remoteRowTap'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import ListState from './ListState.vue'
import SearchField from './SearchField.vue'
import type { MentionInfo, RunInfo } from '../protocol'

const props = defineProps<{
  /** null until the Host's first `mentions` frame. */
  items: MentionInfo[] | null
  /** The run list: live status of AI check sessions. */
  runs: RunInfo[]
  refreshing: boolean
  fetchedAt: string | null
  failedAccounts: string[]
  /** The Host's last fetch failed (code). */
  fetchError: string | null
  /** The list request failed (refused / no answer). */
  failed?: boolean
  /** Mention keys with an action in flight. */
  busy: Record<string, true>
  /** The last refused action, already translated. */
  error: string | null
}>()

const emit = defineEmits<{
  refresh: []
  retry: []
  'check-start': [key: string]
  open: [runId: string]
  'clear-error': []
}>()

const { t } = useI18n()

const query = ref('')
const searching = computed(() => query.value.trim().length > 0)

const filtered = computed(() => {
  const q = query.value.trim().toLowerCase()
  const all = props.items ?? []
  if (!q) return all
  return all.filter(
    (m) =>
      m.title.toLowerCase().includes(q) ||
      m.owner.toLowerCase().includes(q) ||
      m.repo.toLowerCase().includes(q) ||
      (m.snippet ?? '').toLowerCase().includes(q) ||
      (m.author_login ?? '').toLowerCase().includes(q),
  )
})

const CATEGORY_ORDER = ['reply', 'fyi', 'done'] as const

const groups = computed(() => {
  const byCategory: Record<string, MentionInfo[]> = {}
  for (const m of filtered.value) {
    const cat = m.category || 'fyi'
    if (!byCategory[cat]) byCategory[cat] = []
    byCategory[cat].push(m)
  }
  return CATEGORY_ORDER.filter((c) => byCategory[c]?.length).map((c) => ({
    category: c,
    items: byCategory[c],
  }))
})

const CATEGORY_TONES: Record<string, string> = {
  reply: 'border-destructive/40 bg-destructive/10 text-destructive',
  fyi: 'border-primary/40 bg-primary/10 text-primary',
  done: 'border-border bg-secondary text-muted-foreground',
}
const CHIP_MUTED = 'border-border bg-secondary text-muted-foreground'

function openOnGitHub(m: MentionInfo): void {
  if (isSafeExternalUrl(m.html_url)) window.open(m.html_url, '_blank', 'noopener')
}

function onCard(row: Row): void {
  if (row.tap.kind === 'open') emit('open', row.tap.runId)
  else if (row.tap.kind === 'external') window.open(row.tap.url, '_blank', 'noopener')
}

function runStatus(m: MentionInfo): string | null {
  if (!m.existing_run_id) return null
  const run = props.runs.find((r) => r.id === m.existing_run_id)
  return run?.status ?? m.existing_run_status ?? null
}

interface Row {
  m: MentionInfo
  action: MentionAction
  tap: RowTap
}
const rowGroups = computed(() =>
  groups.value.map((g) => ({
    category: g.category,
    rows: g.items.map<Row>((m) => ({
      m,
      action: mentionAction(m.existing_run_id, !!props.busy[m.key]),
      tap: rowTap(m),
    })),
  })),
)

const ACTION_LABELS: Record<MentionAction, string> = {
  starting: 'controller.mentions.starting',
  view: 'controller.mentions.viewSession',
  check: 'controller.mentions.checkAi',
}

function actionVariant(row: Row): 'primary' | 'outline' {
  if (row.action === 'check') return 'primary'
  if (row.action === 'view' && runStatus(row.m) === 'running') return 'primary'
  return 'outline'
}

function onAction(row: Row): void {
  if (row.action === 'view' && row.m.existing_run_id) emit('open', row.m.existing_run_id)
  else if (row.action === 'check') emit('check-start', row.m.key)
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
          ? t('controller.mentions.fetchFailed')
          : t('controller.mentions.accountsFailed', { accounts: failedAccounts.join(', ') })
      }}
    </Banner>

    <SearchField
      v-model="query"
      :placeholder="t('controller.mentions.searchPlaceholder')"
      :clear-label="t('controller.mentions.clearSearch')"
    />

    <div class="flex shrink-0 items-center gap-2 border-b border-border/40 px-3 py-1.5 text-meta text-muted-foreground">
      <span class="min-w-0 flex-1 truncate">
        {{
          refreshing
            ? t('controller.mentions.refreshing')
            : fetchedAt
              ? t('controller.mentions.fetchedAt', { age: relativeAge(fetchedAt) })
              : ''
        }}
      </span>
      <Button
        variant="ghost"
        size="icon-sm"
        :disabled="refreshing"
        :title="t('controller.mentions.refresh')"
        :aria-label="t('controller.mentions.refresh')"
        @click="emit('refresh')"
      >
        <RefreshCw class="h-3.5 w-3.5" :class="refreshing && 'animate-spin'" :stroke-width="2" />
      </Button>
    </div>

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-6">
      <ListState
        :failed="items === null && failed"
        :loading="items === null || (!items.length && refreshing && !fetchedAt)"
        :empty="!groups.length"
        :empty-text="searching ? t('controller.mentions.noResults') : t('controller.mentions.empty')"
        @retry="emit('retry')"
      >
        <div
          v-for="group in rowGroups"
          :key="group.category"
          class="mb-4"
        >
          <p class="mb-1.5 text-xs font-semibold uppercase tracking-wide text-muted-foreground">
            {{ t(`controller.mentions.category.${group.category}`) }}
          </p>
          <div class="ui-card overflow-hidden rounded-xl border border-border bg-card">
            <div
              v-for="row in group.rows"
              :key="row.m.key"
              class="px-3 pt-2.5 pb-1.5 border-b border-border/60 last:border-b-0 transition-colors"
              :class="row.tap.kind !== 'none' && 'cursor-pointer hover:bg-accent/50 active:bg-accent'"
              @click="onCard(row)"
            >
              <div class="flex items-center gap-2 text-meta text-muted-foreground">
                <span
                  class="shrink-0 rounded-full border px-1.5 py-px text-meta leading-4"
                  :class="CATEGORY_TONES[row.m.category] ?? CHIP_MUTED"
                >
                  {{ t(`controller.mentions.category.${row.m.category}`) }}
                </span>
                <span class="min-w-0 flex-1 truncate" :title="`${row.m.owner}/${row.m.repo}`">
                  {{ row.m.repo }}<template v-if="row.m.number !== null">#{{ row.m.number }}</template><template
                    v-if="row.m.author_login"
                  > · @{{ row.m.author_login }}</template>
                </span>
                <span class="shrink-0 tabular-nums">{{ relativeAge(row.m.updated_at) }}</span>
              </div>
              <!-- Keyboard twin of the row tap. -->
              <p
                class="mt-1 line-clamp-2 text-sm font-medium break-words rounded-sm focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                :role="row.tap.kind !== 'none' ? 'button' : undefined"
                :tabindex="row.tap.kind !== 'none' ? 0 : undefined"
                @keydown.enter.prevent="onCard(row)"
                @keydown.space.prevent="onCard(row)"
              >{{ row.m.title }}</p>

              <p v-if="row.m.snippet" class="mt-0.5 line-clamp-1 text-xs text-muted-foreground italic">
                {{ row.m.snippet }}
              </p>

              <div class="mt-1 flex min-h-11 items-center justify-end gap-2">
                <!-- 36px tall, ::before pads it to a 44px touch target. -->
                <Button
                  :variant="actionVariant(row)"
                  size="sm"
                  class="relative h-9 shrink-0 before:absolute before:inset-x-0 before:-inset-y-1"
                  :disabled="row.action === 'starting'"
                  @click.stop="onAction(row)"
                >
                  <Loader2 v-if="row.action === 'starting'" class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
                  {{ t(ACTION_LABELS[row.action]) }}
                </Button>
                <button
                  v-if="row.m.html_url"
                  type="button"
                  class="-mr-2.5 grid h-11 w-11 shrink-0 cursor-pointer place-items-center rounded-lg text-muted-foreground hover:text-foreground active:bg-accent"
                  :title="t('controller.mentions.openOnGitHub')"
                  :aria-label="t('controller.mentions.openOnGitHub')"
                  @click.stop="openOnGitHub(row.m)"
                >
                  <ExternalLink class="h-4 w-4" :stroke-width="2" />
                </button>
              </div>
            </div>
          </div>
        </div>
      </ListState>
    </main>
  </div>
</template>
