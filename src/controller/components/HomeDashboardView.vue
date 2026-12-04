<script setup lang="ts">
/**
 * The phone's first tab (mockup P11), only what is worth a glance every time:
 *
 *  - `quota` slot — the quota card on top;
 *  - Running — runs asking for the user (a permission or a question) first,
 *    tinted amber with a gently pulsing edge, then the runs still working;
 *  - Unread — finished runs whose result the user has not seen (read state
 *    from the Host, so hidden on an older Host without it).
 *
 * Nothing is answered here: a tap opens the run, whose session screen shows
 * its prompt sheet straight away. Backend-agnostic like the other controller
 * views: state in via props, intent out via events. Ranking lives in
 * `@/lib/remoteDashboard`.
 */
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronRight, HelpCircle, ShieldAlert } from 'lucide-vue-next'
import type { PermissionRequest } from '@/components/PermissionPrompt.vue'
import { agoParts, finishedAt, finishedKind, parseHostTime } from '@/lib/remoteInbox'
import { homeSections, listedRunTitle, type RunningRow } from '@/lib/remoteDashboard'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import FabButton from './FabButton.vue'
import type { ConnStatus } from '../connection'
import type { ProjectInfo, RunInfo } from '../protocol'

const props = defineProps<{
  status: ConnStatus
  /** Every open prompt, already in display order. */
  pending: PermissionRequest[]
  runs: RunInfo[]
  projects: ProjectInfo[]
  /** The Host keeps runs' read state (host feature `seen`); without it no Unread. */
  hasSeenState?: boolean
  /** Conductor workers (not in `runs`): worker run id → its conductor's id. */
  workerParents?: Record<string, string>
  /** Worker run id → "role · title", for the workers this device knows. */
  workerTitles?: Record<string, string>
  /** Run ids with active liveness attention notices. */
  attentionRunIds?: Set<string>
  /** The last refused data action, translated. */
  error?: string | null
}>()

const emit = defineEmits<{
  open: [runId: string]
  /** Start a new session (the parent asks which project first). */
  'new-session': []
  'clear-error': []
}>()

defineSlots<{
  /** P17c: the compact quota card, first thing on the tab. */
  quota?: () => unknown
}>()

const { t, locale } = useI18n()

// Relative times ("2 min ago") and elapsed times drift while the screen stays open.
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

const projectNames = computed(() => new Map(props.projects.map((p) => [p.id, p.name])))

function projectName(run: RunInfo | null): string {
  if (!run) return t('controller.browser.ungrouped')
  const own = run.project_name?.trim()
  if (own) return own
  return projectNames.value.get(run.project_id)?.trim() || t('controller.browser.ungrouped')
}

function runTitle(run: RunInfo | null, runId: string): string {
  return (run && listedRunTitle(run)) || t('controller.browser.untitled', { id: runId.slice(0, 8) })
}

const sections = computed(() =>
  homeSections(props.runs, props.pending, props.workerParents ?? {}, !!props.hasSeenState),
)

const emptyText = computed(() => {
  if (props.status === 'reconnecting') return t('controller.inbox.disconnectedRetrying')
  if (props.status !== 'connected' && !props.runs.length) return t('controller.inbox.loading')
  return ''
})

// ── Running ─────────────────────────────────────────────────────────────────
/** A worker's row reads "conductor › worker". */
function rowTitle(row: RunningRow<RunInfo>): string {
  if (!row.workerOf) return runTitle(row.run, row.runId)
  const worker = props.workerTitles?.[row.runId] ?? runTitle(null, row.runId)
  return `${runTitle(row.run, row.workerOf)} › ${worker}`
}

/** What the run asks: "Waiting approval · Bash pnpm test" / "Claude is asking: …". */
function askText(row: RunningRow<RunInfo>): string {
  const ask = row.ask
  if (!ask) return ''
  if (ask.kind === 'question') {
    return ask.text ? t('controller.home.ask.question', { text: ask.text }) : t('controller.home.ask.questionBare')
  }
  return t('controller.home.ask.permission', { what: ask.detail ? `${ask.tool} ${ask.detail}` : ask.tool })
}

function runningSub(run: RunInfo | null): string {
  const parts = [projectName(run)]
  const workers = run?.worker_count ?? 0
  if (workers > 0) parts.push(t('controller.home.running.workers', { count: workers }, workers))
  return parts.join(' · ')
}

/** h:mm since the run started. */
function elapsed(run: RunInfo | null): string {
  const start = parseHostTime(run?.created_at)
  if (start === null) return ''
  const minutes = Math.max(0, Math.floor((now.value - start) / 60_000))
  return `${Math.floor(minutes / 60)}:${String(minutes % 60).padStart(2, '0')}`
}

// ── Unread ──────────────────────────────────────────────────────────────────
function failed(run: RunInfo): boolean {
  return finishedKind(run.status) === 'failure'
}

/** "project · finished 5 min ago" / "project · failed 3 h ago". */
function unreadSub(run: RunInfo): string {
  const parts = [projectName(run)]
  const done = finishedAt(run)
  if (done !== null) parts.push(t(`controller.inbox.${failed(run) ? 'finishedFailed' : 'finishedOk'}`, { ago: ago(done) }))
  return parts.join(' · ')
}

const ROW = 'flex min-h-14 w-full items-center gap-2.5 px-3 py-2 text-left transition-colors cursor-pointer'
</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">
    <ControllerErrorBanner v-if="error" :message="error" @dismiss="emit('clear-error')" />

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-24 space-y-3">
      <slot name="quota" />

      <!-- ── Running (asking first) ───────────────────────────────────── -->
      <section>
        <h2 class="pb-1.5 text-2xs font-medium uppercase tracking-wider text-subtle-foreground">
          {{ t('controller.home.running.title') }} · {{ sections.running.length }}
        </h2>
        <p v-if="!sections.running.length" class="py-2 text-center text-sm text-subtle-foreground">
          {{ emptyText || t('controller.home.running.empty') }}
        </p>
        <div v-else class="ui-card overflow-hidden rounded-xl border border-border bg-card divide-y divide-border/50">
          <template v-for="row in sections.running" :key="row.runId">
            <button
              v-if="row.ask"
              type="button"
              class="home-ask relative border-l-[3px] border-l-warning bg-warning/15 pl-[9px] hover:bg-warning/20 active:bg-warning/25"
              :class="ROW"
              @click="emit('open', row.runId)"
            >
              <span class="grid h-7 w-7 shrink-0 place-items-center rounded-full bg-warning text-warning-foreground">
                <component
                  :is="row.ask.kind === 'question' ? HelpCircle : ShieldAlert"
                  class="h-4 w-4"
                  :stroke-width="2"
                />
              </span>
              <span class="min-w-0 flex-1">
                <span class="block truncate text-sm font-medium">{{ rowTitle(row) }}</span>
                <span
                  class="block truncate text-xs text-warning"
                  :class="row.ask.kind === 'permission' && 'font-mono'"
                >
                  {{ askText(row) }}
                </span>
              </span>
              <span
                class="inline-flex h-8 shrink-0 items-center gap-1 rounded-full bg-warning px-3 text-xs font-semibold text-warning-foreground"
              >
                {{ row.ask.kind === 'question' ? t('controller.home.ask.answer') : t('controller.home.ask.review') }}
                <ChevronRight class="h-3.5 w-3.5" :stroke-width="2.5" />
              </span>
            </button>
            <button
              v-else
              type="button"
              class="hover:bg-accent/50 active:bg-accent"
              :class="ROW"
              @click="emit('open', row.runId)"
            >
              <span
                class="mx-2.5 h-2 w-2 shrink-0 rounded-full"
                :class="attentionRunIds?.has(row.runId) ? 'bg-warning' : 'bg-success motion-safe:animate-pulse'"
              />
              <span class="min-w-0 flex-1">
                <span class="block truncate text-sm font-medium">{{ rowTitle(row) }}</span>
                <span class="block truncate text-xs text-muted-foreground">{{ runningSub(row.run) }}</span>
              </span>
              <span class="shrink-0 text-xs tabular-nums text-muted-foreground">{{ elapsed(row.run) }}</span>
            </button>
          </template>
        </div>
      </section>

      <!-- ── Unread ───────────────────────────────────────────────────── -->
      <section v-if="hasSeenState">
        <h2 class="pb-1.5 text-2xs font-medium uppercase tracking-wider text-subtle-foreground">
          {{ t('controller.home.unread.title') }} · {{ sections.unread.length }}
        </h2>
        <p v-if="!sections.unread.length" class="py-2 text-center text-sm text-subtle-foreground">
          {{ emptyText || t('controller.home.unread.empty') }}
        </p>
        <div v-else class="ui-card overflow-hidden rounded-xl border border-border bg-card divide-y divide-border/50">
          <button
            v-for="run in sections.unread"
            :key="run.id"
            type="button"
            class="hover:bg-accent/50 active:bg-accent"
            :class="ROW"
            @click="emit('open', run.id)"
          >
            <span class="mx-2.5 h-2 w-2 shrink-0 rounded-full bg-primary" :title="t('controller.inbox.unread')" />
            <span class="min-w-0 flex-1">
              <span class="block truncate text-sm font-bold">{{ runTitle(run, run.id) }}</span>
              <span class="block truncate text-xs" :class="failed(run) ? 'text-destructive' : 'text-muted-foreground'">
                {{ unreadSub(run) }}
              </span>
            </span>
            <ChevronRight class="h-4 w-4 shrink-0 text-subtle-foreground" :stroke-width="2" />
          </button>
        </div>
      </section>
    </main>

    <FabButton
      :label="t('controller.browser.newSession')"
      :disabled="status !== 'connected' || !projects.length"
      @click="emit('new-session')"
    />
  </div>
</template>

<style scoped>
/* A run asking for the user: a soft inset glow that breathes, so it is seen at
 * a glance without being noisy (still for reduced motion). */
.home-ask::after {
  content: '';
  position: absolute;
  inset: 0;
  pointer-events: none;
  box-shadow: inset 0 0 0 1.5px hsl(var(--warning) / 0.55);
  animation: home-ask-glow 1.6s ease-in-out infinite;
}
@keyframes home-ask-glow {
  50% {
    box-shadow: inset 0 0 0 1.5px hsl(var(--warning) / 0.1);
  }
}
@media (prefers-reduced-motion: reduce) {
  .home-ask::after {
    animation: none;
  }
}
</style>
