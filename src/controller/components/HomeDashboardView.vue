<script setup lang="ts">
/**
 * The phone's first tab: the Work Dashboard, stacked as cards for "open,
 * check, lock again" (mockup P11):
 *
 *  - `quota` slot — the quota card (P17c) sits on top;
 *  - "Needs you now": one count tile per card below; a tap scrolls to it;
 *  - "Waiting for you": every permission prompt / question still open on the
 *    Host, across all runs, answerable in place;
 *  - cards — running sessions, Slack threads waiting, todos due, PRs waiting
 *    for review, projects at risk (Radar), recent sessions — each at most three
 *    rows + "See all", with its own loading / empty / error state.
 *
 * A card shows only when the Host has its feature. Backend-agnostic like the
 * other controller views: state in via props, intent out via events. Ranking
 * and counts live in `@/lib/remoteDashboard`.
 */
import { computed, onMounted, onUnmounted, ref, type Component } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  Activity,
  AlarmClock,
  AlertTriangle,
  CheckCircle2,
  CircleSlash,
  Clock,
  Flame,
  FolderKanban,
  GitPullRequest,
  History,
  ListTodo,
  Loader2,
  MessagesSquare,
  RefreshCw,
  ShieldAlert,
  XCircle,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import type { PermissionRequest } from '@/components/PermissionPrompt.vue'
import { agoParts, finishedAt, finishedKind, isUnread, parseHostTime, recentRuns } from '@/lib/remoteInbox'
import {
  CARD_ROWS,
  projectRisks,
  prsWaiting,
  runningSessions,
  slackFetchedAt,
  slackWaiting,
  todosNeedingAction,
  type ProjectRisk,
} from '@/lib/remoteDashboard'
import { daysUntil } from '@/lib/todoDue'
import { splitTodoText } from '@/lib/remoteTodos'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import ControllerPermissionPrompt from './ControllerPermissionPrompt.vue'
import DashboardCard, { type DashboardTone } from './DashboardCard.vue'
import DashboardRow from './DashboardRow.vue'
import FabButton from './FabButton.vue'
import type { ControllerTab } from './BottomTabBar.vue'
import type { ConnStatus } from '../connection'
import type {
  PrInboxInfo,
  ProjectInfo,
  QuestionAnswers,
  RadarSnapshotWire,
  RemoteDecision,
  RunInfo,
  SlackThreadSummaryInfo,
  TodoInfo,
} from '../protocol'

const props = defineProps<{
  status: ConnStatus
  /** Every open prompt, already in display order. */
  pending: PermissionRequest[]
  /** request id → when this device first saw it (ms). */
  pendingSeenAt: Record<string, number>
  runs: RunInfo[]
  projects: ProjectInfo[]
  /** Runs with an open prompt. */
  pendingRunIds: ReadonlySet<string>
  /** The Host keeps runs' read state (host feature `seen`); without it no dots. */
  hasSeenState?: boolean
  /** The Host accepts Always from a Controller. */
  allowAlways?: boolean
  /** Conductor workers (not in `runs`): worker run id → its conductor's id. */
  workerParents?: Record<string, string>
  /** Worker run id → "role · title", for the workers this device knows. */
  workerTitles?: Record<string, string>
  /** Run ids with active liveness attention notices. */
  attentionRunIds?: Set<string>
  /** Which cards the Host can feed (its features). */
  features: { slack: boolean; todo: boolean; pr: boolean; radar: boolean }
  slackThreads: SlackThreadSummaryInfo[] | null
  slackFailed: boolean
  todos: TodoInfo[] | null
  todosFailed: boolean
  /** The phone's local date (`YYYY-MM-DD`). */
  today: string
  prItems: PrInboxInfo[] | null
  prFetchedAt: string | null
  prFailed: boolean
  /** PR keys with a review start in flight. */
  prBusy: Record<string, true>
  radarSnapshots: RadarSnapshotWire[]
  radarLoading: boolean
  radarError: string | null
  radarFetchedAt: number | null
  /** The last refused data action (e.g. marking a todo done), translated. */
  error?: string | null
}>()

const emit = defineEmits<{
  decide: [request: PermissionRequest, decision: RemoteDecision]
  answer: [request: PermissionRequest, answers: QuestionAnswers]
  open: [runId: string]
  /** Start a new session (the parent asks which project first). */
  'new-session': []
  /** "See all": the tab holding the whole list. */
  navigate: [tab: ControllerTab]
  'open-slack': [threadId: string]
  'open-todo': [todo: TodoInfo]
  'todo-done': [id: string]
  'pr-review': [key: string, again: boolean]
  'retry-slack': []
  'retry-todos': []
  'retry-pr': []
  'retry-radar': []
  'clear-error': []
}>()

defineSlots<{
  /** P17c: the compact quota card, first thing on the tab. */
  quota?: () => unknown
}>()

const { t, locale } = useI18n()

// Relative times ("2 min ago") drift while the screen stays open.
const now = ref(Date.now())
let tick: ReturnType<typeof setInterval> | null = null
onMounted(() => {
  tick = setInterval(() => (now.value = Date.now()), 30_000)
})
onUnmounted(() => {
  if (tick) clearInterval(tick)
})

const rtf = computed(() => new Intl.RelativeTimeFormat(locale.value, { numeric: 'auto' }))
function ago(ms: number): string {
  const { value, unit } = agoParts(ms, now.value)
  return rtf.value.format(value, unit)
}
function freshness(ms: number | null): string | null {
  return ms === null ? null : t('controller.home.updated', { ago: ago(ms) })
}
function seeAll(total: number): string {
  return total > CARD_ROWS ? t('controller.home.seeAllCount', { count: total }) : t('controller.home.seeAll')
}

const runsById = computed(() => new Map(props.runs.map((r) => [r.id, r])))
const projectNames = computed(() => new Map(props.projects.map((p) => [p.id, p.name])))

function projectName(run: RunInfo | undefined): string {
  if (!run) return t('controller.browser.ungrouped')
  const own = run.project_name?.trim()
  if (own) return own
  return projectNames.value.get(run.project_id)?.trim() || t('controller.browser.ungrouped')
}

function runTitle(run: RunInfo | undefined, runId: string): string {
  const title = run?.title?.trim()
  return title || t('controller.browser.untitled', { id: runId.slice(0, 8) })
}

// ── Waiting for you ─────────────────────────────────────────────────────────
/** "project · run · 2 min ago" for a prompt card; a worker's prompt reads
 * "project · conductor › worker · 2 min ago". */
function contextOf(req: PermissionRequest): string {
  const run = runsById.value.get(req.run_id)
  const parentId = run ? undefined : props.workerParents?.[req.run_id]
  const parent = parentId ? runsById.value.get(parentId) : undefined
  const parts = parentId
    ? [
        projectName(parent),
        `${runTitle(parent, parentId)} › ${props.workerTitles?.[req.run_id] ?? runTitle(undefined, req.run_id)}`,
      ]
    : [projectName(run), runTitle(run, req.run_id)]
  const seen = props.pendingSeenAt[req.request_id]
  if (seen) parts.push(ago(seen))
  return parts.join(' · ')
}

// ── Running sessions ────────────────────────────────────────────────────────
const running = computed(() => runningSessions(props.runs, props.pendingRunIds))

function elapsed(run: RunInfo): string {
  const start = parseHostTime(run.created_at)
  if (start === null) return ''
  const minutes = Math.max(0, Math.floor((now.value - start) / 60_000))
  return `${Math.floor(minutes / 60)}:${String(minutes % 60).padStart(2, '0')}`
}

function runningSub(run: RunInfo): string {
  const parts = [projectName(run)]
  const workers = run.worker_count ?? 0
  if (workers > 0) parts.push(t('controller.home.running.workers', { count: workers }, workers))
  if (props.pendingRunIds.has(run.id)) parts.push(t('controller.home.running.awaiting'))
  const e = elapsed(run)
  if (e) parts.push(e)
  return parts.join(' · ')
}

// ── Slack ───────────────────────────────────────────────────────────────────
const slack = computed(() => slackWaiting(props.slackThreads ?? []))
const slackFresh = computed(() => freshness(props.slackThreads ? slackFetchedAt(props.slackThreads) : null))

function slackSub(th: SlackThreadSummaryInfo): string {
  const parts: string[] = []
  if (th.channel) parts.push(`#${th.channel.replace(/^#/, '')}`)
  else if (th.project_id && projectNames.value.get(th.project_id)) parts.push(projectNames.value.get(th.project_id)!)
  parts.push(t('controller.home.slack.newCount', { count: th.new_count }))
  const at = parseHostTime(th.updated_at)
  if (at !== null) parts.push(ago(at))
  return parts.join(' · ')
}

// ── Todos ───────────────────────────────────────────────────────────────────
const todosNeed = computed(() => todosNeedingAction(props.todos ?? [], props.today))

function todoLate(todo: TodoInfo): number {
  return -(daysUntil(todo.due_date, props.today) ?? 0)
}

function todoSub(todo: TodoInfo): string {
  const late = todoLate(todo)
  const parts: string[] = []
  if (todo.project_id && projectNames.value.get(todo.project_id)) parts.push(projectNames.value.get(todo.project_id)!)
  if (late > 0) parts.push(t('controller.home.todo.late', { days: late }, late))
  else if (todo.due_time) parts.push(t('controller.home.todo.todayAt', { time: todo.due_time.slice(0, 5) }))
  else parts.push(t('controller.home.todo.today'))
  return parts.join(' · ')
}

// ── PRs ─────────────────────────────────────────────────────────────────────
const prs = computed(() => prsWaiting(props.prItems ?? []))
const prFresh = computed(() => freshness(parseHostTime(props.prFetchedAt)))

function prSub(pr: PrInboxInfo): string {
  const parts = [pr.project_name || pr.repo, pr.author_login]
  if (pr.author_is_bot) parts.push(t('controller.home.pr.bot'))
  if (pr.draft) parts.push(t('controller.home.pr.draft'))
  if (pr.updated_since_review) parts.push(t('controller.home.pr.newCommits'))
  const at = parseHostTime(pr.updated_at)
  if (at !== null) parts.push(ago(at))
  return parts.join(' · ')
}

// ── Projects at risk ────────────────────────────────────────────────────────
const risks = computed(() => projectRisks(props.radarSnapshots, now.value))
const radarPending = computed(() => props.radarFetchedAt === null && !props.radarError)

function riskTitle(r: ProjectRisk): string {
  const name = projectNames.value.get(r.projectId) || r.projectId
  return `${name} · ${t(`controller.home.risk.level.${r.level}`)}`
}

function riskSub(r: ProjectRisk): string {
  const reason = r.reason
  if (!reason) return ''
  const key = `controller.home.risk.reason.${reason.kind}`
  switch (reason.kind) {
    case 'milestone_overdue':
      return t(key, { title: reason.title, days: reason.days }, reason.days)
    case 'milestone_lag':
      return t(key, { title: reason.title, elapsed: reason.elapsedPct, closed: reason.closedPct })
    case 'issue_overdue':
      return reason.assignee
        ? t('controller.home.risk.reason.issue_overdue_by', { number: reason.number, days: reason.days, who: reason.assignee }, reason.days)
        : t(key, { number: reason.number, days: reason.days }, reason.days)
    case 'issue_due_soon':
      return reason.days <= 0
        ? t('controller.home.risk.reason.issue_due_today', { number: reason.number })
        : t(key, { number: reason.number, days: reason.days }, reason.days)
    case 'issue_not_started':
    case 'issue_stale':
      return t(key, { number: reason.number })
    case 'milestone_at_risk':
      return t(key, { title: reason.title })
  }
  return ''
}

// ── Recent sessions ─────────────────────────────────────────────────────────
const recentAll = computed(() => recentRuns(props.runs, now.value, !!props.hasSeenState))
const recent = computed(() => recentAll.value.slice(0, CARD_ROWS))

/** "project · finished 5 min ago". */
function recentSub(run: RunInfo): string {
  const parts = [projectName(run)]
  const done = finishedAt(run)
  if (run.status === 'running') {
    parts.push(t('controller.inbox.running'))
  } else if (done !== null) {
    const key = finishedKind(run.status) === 'failure' ? 'finishedFailed' : 'finishedOk'
    parts.push(t(`controller.inbox.${key}`, { ago: ago(done) }))
  } else {
    const active = parseHostTime(run.updated_at) ?? parseHostTime(run.created_at)
    if (active !== null) parts.push(t('controller.inbox.activeAgo', { ago: ago(active) }))
  }
  return parts.join(' · ')
}

function recentIcon(run: RunInfo): { icon: Component; tone: DashboardTone; spin: boolean } {
  if (run.status === 'running') return { icon: Loader2, tone: 'warning', spin: true }
  const kind = finishedKind(run.status)
  if (kind === 'failure') return { icon: XCircle, tone: 'destructive', spin: false }
  if (kind === 'success') return { icon: CheckCircle2, tone: 'success', spin: false }
  return { icon: CircleSlash, tone: 'muted', spin: false }
}

// ── Needs you now ───────────────────────────────────────────────────────────
type CardId = 'waiting' | 'slack' | 'todo' | 'pr' | 'risk'
const cardEls: Partial<Record<CardId, HTMLElement | null>> = {}
function setCardEl(id: CardId, el: unknown): void {
  cardEls[id] = (el as { $el?: HTMLElement } | null)?.$el ?? (el as HTMLElement | null)
}

interface Tile {
  id: CardId
  icon: Component
  tone: DashboardTone
  /** null = not loaded yet. */
  count: number | null
  label: string
}

const tiles = computed<Tile[]>(() => {
  const list: Tile[] = [
    { id: 'waiting', icon: ShieldAlert, tone: 'warning', count: props.pending.length, label: t('controller.home.tiles.pending') },
  ]
  if (props.features.slack) {
    list.push({
      id: 'slack', icon: MessagesSquare, tone: 'destructive',
      count: props.slackThreads ? slack.value.total : null, label: t('controller.home.tiles.slack'),
    })
  }
  if (props.features.todo) {
    list.push({
      id: 'todo', icon: AlarmClock, tone: 'destructive',
      count: props.todos ? todosNeed.value.overdue : null, label: t('controller.home.tiles.overdue'),
    })
  }
  if (props.features.pr) {
    list.push({
      id: 'pr', icon: GitPullRequest, tone: 'warning',
      count: props.prItems ? prs.value.total : null, label: t('controller.home.tiles.pr'),
    })
  }
  if (props.features.radar) {
    list.push({
      id: 'risk', icon: Flame, tone: 'destructive',
      count: radarPending.value ? null : risks.value.risk, label: t('controller.home.tiles.risk'),
    })
  }
  return list
})

const TILE_TONES: Record<DashboardTone, { edge: string; text: string }> = {
  destructive: { edge: 'border-t-destructive', text: 'text-destructive' },
  warning: { edge: 'border-t-warning', text: 'text-warning' },
  success: { edge: 'border-t-success', text: 'text-success' },
  info: { edge: 'border-t-info', text: 'text-info' },
  muted: { edge: 'border-t-border', text: 'text-subtle-foreground' },
}
function tileTone(tile: Tile): DashboardTone {
  return tile.count ? tile.tone : 'muted'
}

function jump(id: CardId): void {
  cardEls[id]?.scrollIntoView({ behavior: 'smooth', block: 'start' })
}

const todoTone = computed<DashboardTone>(() =>
  todosNeed.value.overdue > 0 ? 'destructive' : todosNeed.value.total > 0 ? 'warning' : 'muted',
)
const riskTone = computed<DashboardTone>(() =>
  risks.value.risk > 0 ? 'destructive' : risks.value.total > 0 ? 'warning' : radarPending.value ? 'muted' : 'success',
)

/** Row buttons: 36px tall, the ::before pads them to a 44px touch target. */
const ROW_BUTTON = 'relative h-9 before:absolute before:inset-x-0 before:-inset-y-1'
</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">
    <ControllerErrorBanner v-if="error" :message="error" @dismiss="emit('clear-error')" />

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-24 space-y-3">
      <slot name="quota" />

      <!-- ── Needs you now ─────────────────────────────────────────────── -->
      <section>
        <h2 class="pb-1.5 text-2xs font-medium uppercase tracking-wider text-subtle-foreground">
          {{ t('controller.home.needNow') }}
        </h2>
        <div class="-mx-3 flex gap-1.5 overflow-x-auto px-3 pb-0.5">
          <button
            v-for="tile in tiles"
            :key="tile.id"
            type="button"
            class="ui-card grid min-w-[5.5rem] shrink-0 gap-0.5 rounded-xl border border-border border-t-[3px] bg-card px-2.5 py-2 text-left hover:bg-accent/50 transition-colors cursor-pointer"
            :class="TILE_TONES[tileTone(tile)].edge"
            :aria-label="t('controller.home.jumpTo', { name: tile.label })"
            @click="jump(tile.id)"
          >
            <span class="flex items-center gap-1 text-lg font-bold tabular-nums" :class="TILE_TONES[tileTone(tile)].text">
              <component :is="tile.icon" class="h-3.5 w-3.5" :stroke-width="2" />
              {{ tile.count ?? '–' }}
            </span>
            <span class="text-2xs text-muted-foreground whitespace-nowrap">{{ tile.label }}</span>
          </button>
        </div>
      </section>

      <!-- ── Waiting for you ──────────────────────────────────────────── -->
      <section :ref="(el) => setCardEl('waiting', el)" class="scroll-mt-3">
        <h2
          class="pb-1.5 text-2xs font-medium uppercase tracking-wider"
          :class="pending.length ? 'text-warning' : 'text-subtle-foreground'"
        >
          {{ t('controller.inbox.waiting', { count: pending.length }) }}
        </h2>
        <p v-if="!pending.length" class="py-2 text-center text-sm text-subtle-foreground">
          <template v-if="status === 'connected'">{{ t('controller.inbox.nothingWaiting') }}</template>
          <template v-else-if="status === 'reconnecting'">{{ t('controller.inbox.disconnectedRetrying') }}</template>
          <template v-else>{{ t('controller.inbox.loading') }}</template>
        </p>
        <div v-else class="space-y-3">
          <ControllerPermissionPrompt
            v-for="req in pending"
            :key="req.request_id"
            :request="req"
            variant="inbox"
            :context="contextOf(req)"
            :allow-always="allowAlways"
            @decide="emit('decide', req, $event)"
            @answer="emit('answer', req, $event)"
            @open="emit('open', req.run_id)"
          />
        </div>
      </section>

      <!-- ── Running sessions ─────────────────────────────────────────── -->
      <DashboardCard
        :icon="Activity"
        :tone="running.total ? 'success' : 'muted'"
        :title="t('controller.home.running.title')"
        :count="running.total"
        :empty="!running.total"
        :empty-text="status === 'reconnecting' ? t('controller.inbox.disconnectedRetrying') : t('controller.home.running.empty')"
        :see-all="seeAll(running.total)"
        @see-all="emit('navigate', 'runs')"
      >
        <DashboardRow
          v-for="run in running.top"
          :key="run.id"
          :icon="pendingRunIds.has(run.id) ? ShieldAlert : Loader2"
          :tone="pendingRunIds.has(run.id) ? 'warning' : 'success'"
          :spin="!pendingRunIds.has(run.id)"
          :title="runTitle(run, run.id)"
          :sub="runningSub(run)"
          @open="emit('open', run.id)"
        >
          <template #action>
            <Button size="sm" variant="outline" :class="ROW_BUTTON" @click="emit('open', run.id)">
              {{ pendingRunIds.has(run.id) ? t('controller.home.running.viewRequest') : t('controller.home.running.open') }}
            </Button>
          </template>
        </DashboardRow>
      </DashboardCard>

      <!-- ── Slack ────────────────────────────────────────────────────── -->
      <DashboardCard
        v-if="features.slack"
        :ref="(el) => setCardEl('slack', el)"
        :icon="MessagesSquare"
        :tone="slack.total ? 'destructive' : 'muted'"
        :title="t('controller.home.slack.title')"
        :count="slackThreads ? slack.total : null"
        :freshness="slackFresh"
        :failed="slackThreads === null && slackFailed"
        :loading="slackThreads === null"
        :empty="!slack.total"
        :empty-text="t('controller.home.slack.empty')"
        :see-all="seeAll(slack.total)"
        @retry="emit('retry-slack')"
        @see-all="emit('navigate', 'slack')"
      >
        <DashboardRow
          v-for="th in slack.top"
          :key="th.id"
          :icon="MessagesSquare"
          tone="destructive"
          :title="th.title"
          :sub="slackSub(th)"
          @open="emit('open-slack', th.id)"
        >
          <template #action>
            <Button size="sm" variant="outline" :class="ROW_BUTTON" @click="emit('open-slack', th.id)">
              {{ t('controller.home.slack.open') }}
            </Button>
          </template>
        </DashboardRow>
      </DashboardCard>

      <!-- ── Todos ────────────────────────────────────────────────────── -->
      <DashboardCard
        v-if="features.todo"
        :ref="(el) => setCardEl('todo', el)"
        :icon="ListTodo"
        :tone="todoTone"
        :title="t('controller.home.todo.title')"
        :count="todos ? todosNeed.total : null"
        :failed="todos === null && todosFailed"
        :loading="todos === null"
        :empty="!todosNeed.total"
        :empty-text="t('controller.home.todo.empty')"
        :see-all="seeAll(todosNeed.total)"
        @retry="emit('retry-todos')"
        @see-all="emit('navigate', 'todo')"
      >
        <DashboardRow
          v-for="todo in todosNeed.top"
          :key="todo.id"
          :icon="todoLate(todo) > 0 ? AlarmClock : Clock"
          :tone="todoLate(todo) > 0 ? 'destructive' : 'warning'"
          :title="splitTodoText(todo.text).title"
          :sub="todoSub(todo)"
          @open="emit('open-todo', todo)"
        >
          <template #action>
            <Button size="sm" variant="outline" :class="ROW_BUTTON" @click="emit('todo-done', todo.id)">
              {{ t('controller.home.todo.done') }}
            </Button>
          </template>
        </DashboardRow>
      </DashboardCard>

      <!-- ── PRs ──────────────────────────────────────────────────────── -->
      <DashboardCard
        v-if="features.pr"
        :ref="(el) => setCardEl('pr', el)"
        :icon="GitPullRequest"
        :tone="prs.total ? 'warning' : 'muted'"
        :title="t('controller.home.pr.title')"
        :count="prItems ? prs.total : null"
        :freshness="prFresh"
        :failed="prItems === null && prFailed"
        :loading="prItems === null"
        :empty="!prs.total"
        :empty-text="t('controller.home.pr.empty')"
        :see-all="seeAll(prs.total)"
        @retry="emit('retry-pr')"
        @see-all="emit('navigate', 'pr')"
      >
        <DashboardRow
          v-for="pr in prs.top"
          :key="pr.key"
          :icon="pr.updated_since_review ? RefreshCw : GitPullRequest"
          :tone="pr.updated_since_review ? 'warning' : 'info'"
          :title="`#${pr.number} ${pr.title}`"
          :sub="prSub(pr)"
          @open="emit('navigate', 'pr')"
        >
          <template #action>
            <Button
              size="sm"
              variant="outline"
              :class="ROW_BUTTON"
              :disabled="!!prBusy[pr.key]"
              @click="emit('pr-review', pr.key, !!pr.existing_run_id)"
            >
              {{ pr.existing_run_id ? t('controller.home.pr.reviewAgain') : t('controller.home.pr.review') }}
            </Button>
          </template>
        </DashboardRow>
      </DashboardCard>

      <!-- ── Projects at risk ─────────────────────────────────────────── -->
      <DashboardCard
        v-if="features.radar"
        :ref="(el) => setCardEl('risk', el)"
        :icon="FolderKanban"
        :tone="riskTone"
        :title="t('controller.home.risk.title')"
        :count="radarPending ? null : risks.risk"
        :freshness="freshness(radarFetchedAt)"
        :failed="!!radarError && !radarSnapshots.length"
        :loading="radarPending || (radarLoading && !radarSnapshots.length)"
        :empty="!radarSnapshots.length"
        :empty-text="t('controller.radar.empty')"
        :see-all="t('controller.home.risk.openRadar')"
        @retry="emit('retry-radar')"
        @see-all="emit('navigate', 'radar')"
      >
        <DashboardRow
          v-for="r in risks.top"
          :key="r.projectId"
          :icon="r.level === 'risk' ? Flame : AlertTriangle"
          :tone="r.level === 'risk' ? 'destructive' : 'warning'"
          :title="riskTitle(r)"
          :sub="riskSub(r)"
          @open="emit('navigate', 'radar')"
        >
          <template #action>
            <Button size="sm" variant="outline" :class="ROW_BUTTON" @click="emit('navigate', 'radar')">
              {{ t('controller.home.risk.radar') }}
            </Button>
          </template>
        </DashboardRow>
        <DashboardRow
          v-if="risks.ok"
          :icon="CheckCircle2"
          tone="success"
          :title="t('controller.home.risk.ok', { count: risks.ok }, risks.ok)"
          @open="emit('navigate', 'radar')"
        />
      </DashboardCard>

      <!-- ── Recent sessions ──────────────────────────────────────────── -->
      <DashboardCard
        :icon="History"
        tone="muted"
        :title="t('controller.inbox.recent')"
        :empty="!recent.length"
        :empty-text="status === 'reconnecting' ? t('controller.inbox.disconnectedRetrying') : t('controller.inbox.noneRecent')"
        :see-all="seeAll(recentAll.length)"
        @see-all="emit('navigate', 'runs')"
      >
        <DashboardRow
          v-for="run in recent"
          :key="run.id"
          :icon="recentIcon(run).icon"
          :tone="recentIcon(run).tone"
          :spin="recentIcon(run).spin"
          :title="runTitle(run, run.id)"
          :sub="recentSub(run)"
          @open="emit('open', run.id)"
        >
          <template v-if="attentionRunIds?.has(run.id) || isUnread(run, !!hasSeenState)" #action>
            <span
              class="block h-2 w-2 rounded-full"
              :class="attentionRunIds?.has(run.id) ? 'bg-warning' : 'bg-primary'"
              :title="t('controller.inbox.unread')"
            />
          </template>
        </DashboardRow>
      </DashboardCard>
    </main>

    <FabButton
      :label="t('controller.browser.newSession')"
      :disabled="status !== 'connected' || !projects.length"
      @click="emit('new-session')"
    />
  </div>
</template>
