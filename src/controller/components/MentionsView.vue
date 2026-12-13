<script setup lang="ts">
/**
 * GitHub Mentions tab of the phone Controller (mockup P19): mentions where the
 * user was tagged, filtered Reply · FYI · Done (with counts; the choice is
 * kept on this device), plus search.
 *
 * A row tap always opens the mention on GitHub. Only the AI button on the
 * right reaches a session: "AI" starts a Check with AI, "View session" opens
 * the one there is (a green AI chip while it runs).
 *
 * Every project at once, one collapsible group per project like the desktop's
 * group-by-project mode (lib/remoteProjectGroups): the group's pill counts the
 * mentions waiting for a reply; repos not in Devdy come last. Collapsed groups
 * are kept on this device.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ExternalLink, Loader2, Sparkles } from 'lucide-vue-next'
import { Banner } from '@/components/ui'
import { relativeAge } from '@/lib/itemText'
import {
  MENTION_FILTERS,
  mentionAction,
  mentionCounts,
  mentionsIn,
  type MentionAction,
  type MentionCategory,
} from '@/lib/remoteMentions'
import { rowTap } from '@/lib/remoteRowTap'
import { groupMentionsByProject } from '@/lib/remoteProjectGroups'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import ProjectGroupSection from './ProjectGroupSection.vue'
import { useCollapsedGroups } from '../composables/useCollapsedGroups'
import CountFilter, { type CountFilterOption } from './CountFilter.vue'
import ListState from './ListState.vue'
import SearchField from './SearchField.vue'
import { useStoredChoice } from '../composables/useStoredChoice'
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
  retry: []
  'check-start': [key: string]
  open: [runId: string]
  'clear-error': []
}>()

const { t } = useI18n()

const filter = useStoredChoice<MentionCategory>('devdy.controller.mentionsFilter', MENTION_FILTERS, 'reply')
const query = ref('')
const searching = computed(() => query.value.trim().length > 0)

const searched = computed(() => {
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

const filterOptions = computed<CountFilterOption<MentionCategory>[]>(() => {
  const counts = props.items ? mentionCounts(searched.value) : null
  return MENTION_FILTERS.map((value) => ({
    value,
    label: t(`controller.mentions.filter.${value}`),
    count: counts ? counts[value] : null,
    tone: value === 'reply' ? 'warning' : undefined,
  }))
})

function runStatus(m: MentionInfo): string | null {
  if (!m.existing_run_id) return null
  const run = props.runs.find((r) => r.id === m.existing_run_id)
  return run?.status ?? m.existing_run_status ?? null
}

interface Row {
  m: MentionInfo
  action: MentionAction
  url: string | null
  running: boolean
}
const rows = computed<Row[]>(() =>
  mentionsIn(searched.value, filter.value).map((m) => {
    const tap = rowTap(m)
    return {
      m,
      action: mentionAction(m.existing_run_id, !!props.busy[m.key]),
      url: tap.kind === 'external' ? tap.url : null,
      running: runStatus(m) === 'running',
    }
  }),
)

const collapsed = useCollapsedGroups('devdy.controller.mentions.collapsed')
const groups = computed(() => {
  const byKey = new Map(rows.value.map((row) => [row.m.key, row]))
  return groupMentionsByProject(rows.value.map((row) => row.m)).map((g) => ({
    ...g,
    rows: g.items.map((m) => byKey.get(m.key)!),
    name: g.kind === 'unmapped' ? t('controller.groups.unmapped') : g.label || g.projectId || '',
    toReply: mentionCounts(g.items).reply,
  }))
})

const ACTION_LABELS: Record<MentionAction, string> = {
  starting: 'controller.mentions.starting',
  view: 'controller.mentions.viewSession',
  check: 'controller.mentions.ai',
}

function onAction(row: Row): void {
  if (row.action === 'view' && row.m.existing_run_id) emit('open', row.m.existing_run_id)
  else if (row.action === 'check') emit('check-start', row.m.key)
}

const emptyText = computed(() => {
  if (searching.value) return t('controller.mentions.noResults')
  if (!props.items?.length) return t('controller.mentions.empty')
  return t('controller.mentions.emptyFilter', { name: t(`controller.mentions.filter.${filter.value}`) })
})

/** The row's text block (a link when it has a usable GitHub URL). */
const ROW_TEXT = 'min-w-0 flex-1 py-2.5 pl-3'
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

    <CountFilter v-model="filter" :options="filterOptions" :label="t('controller.mentions.filterLabel')" />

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
          :pill="g.toReply ? t('controller.groups.toDo', { n: g.toReply }) : null"
          :special="g.kind !== 'project'"
          :collapsed="collapsed.isCollapsed(g.key)"
          @toggle="collapsed.toggle(g.key)"
        >
          <div class="ui-card overflow-hidden rounded-xl border border-border bg-card divide-y divide-border/60">
            <div
              v-for="row in g.rows"
              :key="row.m.key"
              class="flex items-center transition-colors"
              :class="row.url && 'hover:bg-accent/50 active:bg-accent'"
            >
              <component
                :is="row.url ? 'a' : 'div'"
                :href="row.url ?? undefined"
                :target="row.url ? '_blank' : undefined"
                :rel="row.url ? 'noopener noreferrer' : undefined"
                :class="[ROW_TEXT, !row.url && 'pr-3']"
                class="block rounded-sm focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                <span class="flex items-center gap-1.5 text-xs text-muted-foreground">
                  <span class="min-w-0 flex-1 truncate" :title="`${row.m.owner}/${row.m.repo}`">
                    {{ row.m.repo }}<template v-if="row.m.number !== null">#{{ row.m.number }}</template><template
                      v-if="row.m.author_login"
                    > · @{{ row.m.author_login }}</template>
                  </span>
                  <span class="shrink-0 tabular-nums">{{ relativeAge(row.m.updated_at) }}</span>
                </span>
                <span class="mt-0.5 line-clamp-2 text-sm font-medium break-words">{{ row.m.title }}</span>
                <span v-if="row.m.snippet" class="mt-0.5 line-clamp-1 text-xs text-muted-foreground italic">
                  {{ row.m.snippet }}
                </span>
                <span v-if="row.url" class="mt-1 inline-flex items-center gap-1 text-2xs text-subtle-foreground">
                  <ExternalLink class="h-3 w-3" :stroke-width="2" />
                  {{ t('controller.mentions.tapToOpen') }}
                </span>
              </component>

              <!-- The only way into a session. 36px tall, ::before pads it to 44px. -->
              <button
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
                  v-else-if="row.action === 'view' && row.running"
                  class="inline-flex h-4 items-center gap-1 rounded-full bg-success/15 px-1.5 text-2xs font-semibold text-success"
                >
                  <span class="h-1.5 w-1.5 rounded-full bg-success motion-safe:animate-pulse" />
                  AI
                </span>
                <Sparkles v-else class="h-3.5 w-3.5" :stroke-width="2" />
                {{ t(ACTION_LABELS[row.action]) }}
              </button>
            </div>
          </div>
        </ProjectGroupSection>
      </ListState>
    </main>
  </div>
</template>
