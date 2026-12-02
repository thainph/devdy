<script setup lang="ts">
/**
 * Inbox ("needs attention") — the first screen of a paired phone, built for
 * "open, check, lock again":
 *
 *  - every permission prompt / AskUserQuestion still open on the Host, across
 *    ALL runs, answerable in place (4-button grid);
 *  - below it, the sessions the user recently worked on (last activity first),
 *    with a dot on a result not seen yet. Activity and read state come from the
 *    Host, so every device shows the same list.
 *
 * Backend-agnostic like the other controller views: state in via props, intent
 * out via events. Ordering / read state live in `@/lib/remoteInbox`.
 */
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { CheckCircle2, CircleSlash, Loader2, XCircle } from 'lucide-vue-next'
import type { PermissionRequest } from '@/components/PermissionPrompt.vue'
import { agoParts, finishedAt, finishedKind, isUnread, parseHostTime, recentRuns } from '@/lib/remoteInbox'
import ControllerPermissionPrompt from './ControllerPermissionPrompt.vue'
import FabButton from './FabButton.vue'
import type { ConnStatus } from '../connection'
import type { ProjectInfo, QuestionAnswers, RemoteDecision, RunInfo } from '../protocol'

const props = defineProps<{
  status: ConnStatus
  /** Every open prompt, already in display order. */
  pending: PermissionRequest[]
  /** request id → when this device first saw it (ms). */
  pendingSeenAt: Record<string, number>
  runs: RunInfo[]
  projects: ProjectInfo[]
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
}>()

const emit = defineEmits<{
  decide: [request: PermissionRequest, decision: RemoteDecision]
  answer: [request: PermissionRequest, answers: QuestionAnswers]
  open: [runId: string]
  /** Start a new session (the parent asks which project first). */
  'new-session': []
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

const runsById = computed(() => new Map(props.runs.map((r) => [r.id, r])))

function projectName(run: RunInfo | undefined): string {
  if (!run) return t('controller.browser.ungrouped')
  const own = run.project_name?.trim()
  if (own) return own
  return props.projects.find((p) => p.id === run.project_id)?.name?.trim() || t('controller.browser.ungrouped')
}

function runTitle(run: RunInfo | undefined, runId: string): string {
  const title = run?.title?.trim()
  return title || t('controller.browser.untitled', { id: runId.slice(0, 8) })
}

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

const recent = computed(() => recentRuns(props.runs, now.value, !!props.hasSeenState))

/** "project · you 2 h ago · finished 5 min ago". */
function recentLabel(run: RunInfo): string {
  const parts = [projectName(run)]
  const active = parseHostTime(run.updated_at) ?? parseHostTime(run.created_at)
  if (active !== null) parts.push(t('controller.inbox.activeAgo', { ago: ago(active) }))
  const done = finishedAt(run)
  if (run.status === 'running') {
    parts.push(t('controller.inbox.running'))
  } else if (done !== null) {
    const key = finishedKind(run.status) === 'failure' ? 'finishedFailed' : 'finishedOk'
    parts.push(t(`controller.inbox.${key}`, { ago: ago(done) }))
  } else if (run.status === 'cancelled') {
    const stopped = parseHostTime(run.finished_at)
    if (stopped !== null) parts.push(t('controller.inbox.cancelledAgo', { ago: ago(stopped) }))
  }
  const workers = run.worker_count ?? 0
  if (workers > 0) {
    const running = run.workers_running ?? 0
    parts.push(
      running > 0
        ? t('controller.inbox.workersRunning', { count: workers, running }, workers)
        : t('controller.inbox.workers', { count: workers }, workers),
    )
  }
  return parts.join(' · ')
}
</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">

    <main class="flex-1 min-h-0 overflow-auto pb-24">
      <!-- ── Waiting for you ─────────────────────────────────────────────── -->
      <h2 class="px-3 pt-3 pb-1.5 text-2xs font-medium uppercase tracking-wider text-subtle-foreground">
        {{ t('controller.inbox.waiting', { count: pending.length }) }}
      </h2>
      <p v-if="!pending.length" class="px-3 py-4 text-center text-sm text-subtle-foreground">
        <template v-if="status === 'connected'">{{ t('controller.inbox.nothingWaiting') }}</template>
        <template v-else-if="status === 'reconnecting'">{{ t('controller.inbox.disconnectedRetrying') }}</template>
        <template v-else>{{ t('controller.inbox.loading') }}</template>
      </p>
      <div v-else class="px-3 space-y-3">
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

      <!-- ── Recent sessions ─────────────────────────────────────────────── -->
      <h2
        class="mt-4 px-3 pt-3 pb-1.5 text-2xs font-medium uppercase tracking-wider text-subtle-foreground border-t border-border/40"
      >
        {{ t('controller.inbox.recent') }}
      </h2>
      <p v-if="!recent.length" class="px-3 py-4 text-center text-sm text-subtle-foreground">
        <template v-if="status === 'reconnecting'">{{ t('controller.inbox.disconnectedRetrying') }}</template>
        <template v-else>{{ t('controller.inbox.noneRecent') }}</template>
      </p>
      <button
        v-for="run in recent"
        :key="run.id"
        class="w-full flex items-center gap-2.5 px-3 py-2.5 text-left border-b border-border/40 hover:bg-accent transition-colors cursor-pointer"
        :title="t('controller.browser.openRun')"
        @click="emit('open', run.id)"
      >
        <Loader2 v-if="run.status === 'running'" class="shrink-0 h-4 w-4 animate-spin text-warning" :stroke-width="2" />
        <XCircle
          v-else-if="finishedKind(run.status) === 'failure'"
          class="shrink-0 h-4 w-4 text-destructive"
          :stroke-width="2"
        />
        <CheckCircle2
          v-else-if="finishedKind(run.status) === 'success'"
          class="shrink-0 h-4 w-4 text-success"
          :stroke-width="2"
        />
        <CircleSlash v-else class="shrink-0 h-4 w-4 text-subtle-foreground" :stroke-width="2" />
        <span class="min-w-0 flex-1">
          <span class="block text-sm truncate" :class="isUnread(run, !!hasSeenState) && 'font-semibold'">
            {{ runTitle(run, run.id) }}
          </span>
          <span class="block text-2xs text-subtle-foreground truncate">{{ recentLabel(run) }}</span>
        </span>
        <span
          v-if="attentionRunIds?.has(run.id)"
          class="shrink-0 h-2 w-2 rounded-full bg-warning"
        />
        <span
          v-else-if="isUnread(run, !!hasSeenState)"
          class="shrink-0 h-2 w-2 rounded-full bg-primary"
          :title="t('controller.inbox.unread')"
        />
      </button>
    </main>

    <FabButton
      :label="t('controller.browser.newSession')"
      :disabled="status !== 'connected' || !projects.length"
      @click="emit('new-session')"
    />
  </div>
</template>
