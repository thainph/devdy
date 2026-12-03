<script setup lang="ts">
/**
 * GitHub Mentions tab of the phone Controller: mentions where the user was
 * tagged, grouped by category (reply → fyi → done). Supports search, AI
 * check sessions, and direct GitHub links.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ExternalLink, Loader2, RefreshCw } from 'lucide-vue-next'
import { Banner, Button } from '@/components/ui'
import { relativeAge } from '@/lib/itemText'
import { mentionAction, type MentionAction } from '@/lib/remoteMentions'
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
  if (/^https:\/\//.test(m.html_url)) window.open(m.html_url, '_blank', 'noopener')
}

function onCard(m: MentionInfo): void {
  if (m.existing_run_id) emit('open', m.existing_run_id)
}

function runStatus(m: MentionInfo): string | null {
  if (!m.existing_run_id) return null
  const run = props.runs.find((r) => r.id === m.existing_run_id)
  return run?.status ?? m.existing_run_status ?? null
}

interface Row {
  m: MentionInfo
  action: MentionAction
}
const rowGroups = computed(() =>
  groups.value.map((g) => ({
    category: g.category,
    rows: g.items.map<Row>((m) => ({ m, action: mentionAction(m.existing_run_id, !!props.busy[m.key]) })),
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
              v-for="{ m, action } in group.rows"
              :key="m.key"
              class="px-3 py-2.5 border-b border-border/60 last:border-b-0"
              :class="m.existing_run_id && 'cursor-pointer hover:bg-accent/50'"
              @click="onCard(m)"
            >
              <div class="flex items-baseline gap-2 text-meta text-muted-foreground">
                <span class="min-w-0 flex-1 truncate">
                  {{ m.owner }}/{{ m.repo }}<template v-if="m.number !== null"> #{{ m.number }}</template>
                </span>
                <span class="shrink-0">{{ relativeAge(m.updated_at) }}</span>
                <button
                  v-if="m.html_url"
                  class="shrink-0 self-center cursor-pointer text-muted-foreground hover:text-foreground"
                  :title="t('controller.mentions.openOnGitHub')"
                  :aria-label="t('controller.mentions.openOnGitHub')"
                  @click.stop="openOnGitHub(m)"
                >
                  <ExternalLink class="h-3.5 w-3.5" :stroke-width="2" />
                </button>
              </div>
              <p
                class="mt-0.5 line-clamp-2 text-sm font-medium break-words rounded-sm focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                :role="m.existing_run_id ? 'button' : undefined"
                :tabindex="m.existing_run_id ? 0 : undefined"
                @keydown.enter.prevent="m.existing_run_id && onCard(m)"
                @keydown.space.prevent="m.existing_run_id && onCard(m)"
              >{{ m.title }}</p>

              <p v-if="m.snippet" class="mt-0.5 line-clamp-1 text-xs text-muted-foreground italic">
                {{ m.snippet }}
              </p>

              <div class="mt-1.5 flex items-end gap-2">
                <div class="flex min-w-0 flex-1 flex-wrap items-center gap-1">
                  <span
                    class="rounded-full border px-1.5 py-px text-2xs"
                    :class="CATEGORY_TONES[m.category] ?? CHIP_MUTED"
                  >
                    {{ t(`controller.mentions.category.${m.category}`) }}
                  </span>
                  <span v-if="m.kind" class="rounded-full border px-1.5 py-px text-2xs" :class="CHIP_MUTED">
                    {{ m.kind }}
                  </span>
                  <span
                    v-if="m.project_name"
                    class="max-w-40 truncate rounded-full border px-1.5 py-px text-2xs"
                    :class="CHIP_MUTED"
                  >
                    {{ m.project_name }}
                  </span>
                  <span v-if="m.author_login" class="truncate text-meta text-muted-foreground">
                    @{{ m.author_login }}
                  </span>
                </div>
                <Button
                  :variant="actionVariant({ m, action })"
                  size="xs"
                  class="shrink-0"
                  :disabled="action === 'starting'"
                  @click.stop="onAction({ m, action })"
                >
                  <Loader2 v-if="action === 'starting'" class="h-3 w-3 animate-spin" :stroke-width="2" />
                  {{ t(ACTION_LABELS[action]) }}
                </Button>
              </div>
            </div>
          </div>
        </div>
      </ListState>
    </main>
  </div>
</template>
