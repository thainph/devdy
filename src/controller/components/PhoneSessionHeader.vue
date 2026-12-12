<script setup lang="ts">
/**
 * Phone-only session header: replaces the stack of ControllerHeader +
 * SessionTitle + ConnectionBadge + WorkerParentLink + SessionStatusStrip +
 * RunAttentionBanner in the phone (<1024px) layout.
 *
 * Layout (top → bottom):
 *   Row 1 — project crumb + optional "↖ Worker of X" link
 *   Row 2 — back button · truncated title · optional ⋯ more button
 *   Row 3 — 4-cell status bar: status badge · context% · quota 5h% · workers  (hidden when folded)
 *   Alert — below the header, hidden when `folded`
 */
import { computed, inject } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ChevronLeft, ChevronRight, Clock, MoreHorizontal, Users,
} from 'lucide-vue-next'
import type { SessionStatusKind } from '@/lib/controllerSessionStatus'
import { contextPercent, phoneContextTone } from '@/lib/controllerSessionStatus'
import { resolveContextLimit } from '@/lib/contextLimits'
import { QUOTA_KEY } from '../quotaContext'
import { CONNECTION_KEY } from '../connectionContext'
import type { RunAttentionNotice } from '../protocol'

const props = defineProps<{
  title: string
  statusKind: SessionStatusKind | null
  projectName?: string | null
  /** Conductor's title for conductor workers. */
  parentTitle?: string
  parentId?: string | null
  contextTokens: number
  contextModel: string | null
  pendingElsewhere: string[]
  notice?: string | null
  decodeErrors?: number
  attention: RunAttentionNotice[]
  /** Current run has a pending permission awaiting decision. */
  pending?: boolean
  workers: { show: boolean; running?: number; total?: number }
  running?: boolean
  hasRunActions?: boolean
  /** When folded (keyboard open), hide row 3 and the alert card. */
  folded?: boolean
}>()

const emit = defineEmits<{
  back: []
  more: []
  openDetails: []
  openWorkers: []
  openInbox: []
  clearNotice: []
  stopAttention: []
  openConductor: []
  retryConnect: []
}>()

const { t } = useI18n()

const quota = inject(QUOTA_KEY, null)
const conn = inject(CONNECTION_KEY, null)

// ── Row 3 cells ──────────────────────────────────────────────────────────────

const contextLimit = computed(() => resolveContextLimit(props.contextModel, null))
const contextPct = computed(() => contextPercent(props.contextTokens, contextLimit.value))
const contextToneVal = computed(() => phoneContextTone(contextPct.value))

const q5pct = computed(() => {
  const accounts = quota?.accounts.value ?? []
  // Prefer the account that is active for this run; fall back to first with data.
  const main = accounts.find((a) => a.active) ?? accounts.find((a) => a.five) ?? accounts[0]
  return main?.five?.percent ?? null
})
const q5tone = computed(() => (q5pct.value !== null ? phoneContextTone(q5pct.value) : 'ok'))

const workersLabel = computed(() => {
  if (!props.workers.show) return '—'
  const r = props.workers.running ?? 0
  const total = props.workers.total ?? 0
  return `${r}/${total}`
})

// ── Status badge (row 3 cell 1) ───────────────────────────────────────────────

const BADGE_CLS: Record<SessionStatusKind, string> = {
  running: 'bg-primary/15 text-primary',
  waiting: 'bg-warning/15 text-warning',
  done: 'bg-success/15 text-success',
  error: 'bg-destructive/15 text-destructive',
}
const DOT_CLS: Record<SessionStatusKind, string> = {
  running: 'bg-primary motion-safe:animate-pulse',
  waiting: 'bg-warning',
  done: 'bg-success/70',
  error: 'bg-destructive',
}

const badgeLabel = computed(() => {
  if (!props.statusKind) return t('controller.session.idle')
  return t(`controllerSession.header.${props.statusKind}`)
})

// ── Context / quota tone → colour class ──────────────────────────────────────

function toneClass(tone: 'ok' | 'warn' | 'hot'): string {
  if (tone === 'hot') return 'text-destructive'
  if (tone === 'warn') return 'text-warning'
  return 'text-muted-foreground'
}

// ── Alert card ───────────────────────────────────────────────────────────────

const connStatus = computed(() => conn?.status.value ?? 'connected')
const isDisconnected = computed(() => {
  const s = connStatus.value
  return s === 'reconnecting' || s === 'error' || s === 'disconnected'
})

const disconnectAlertLabel = computed(() => {
  if (connStatus.value === 'error') return t('controller.session.error')
  if (connStatus.value === 'disconnected') return t('controller.session.disconnected')
  return t('controller.session.reconnecting')
})

// First notice text for the attention alert.
function attentionText(n: RunAttentionNotice): string {
  const mins = n.params.mins ?? 0
  if (n.kind === 'quiet') return t('controller.session.attentionQuiet', { mins })
  if (n.kind === 'long_tool') return t('controller.session.attentionLongTool', { tool: n.params.tool ?? '', mins })
  if (n.kind === 'unresponsive') return t('controller.session.attentionUnresponsive', { mins })
  if (n.kind === 'unmonitored') return t('controller.session.attentionUnmonitored', { mins })
  if (n.kind === 'input_stalled') return t('controller.session.attentionInputStalled')
  if (n.kind === 'not_started') return t('controller.session.attentionNotStarted', { secs: n.params.secs ?? 0 })
  if (n.kind === 'permission_waiting') return t('controller.session.attentionPermissionWaiting', { tool: n.params.tool ?? '', mins })
  return n.message
}

const attentionLabel = computed(() => {
  const count = props.attention.length
  if (count === 0) return ''
  if (count > 1) return t('controller.session.attentionCount', count)
  return attentionText(props.attention[0])
})

function onRetry(): void {
  conn?.nudge()
  emit('retryConnect')
}
</script>

<template>
  <!-- ctl-standalone-top: the Home Screen app's status-bar strip, in the header's colour. -->
  <div class="ctl-standalone-top shrink-0 bg-card border-b border-border">
    <!-- Row 1: project crumb + optional "↖ Worker of X". Empty, it keeps its height
         (no jump when the run info lands) except while typing, where room counts. -->
    <div
      v-if="projectName || parentTitle || !folded"
      class="flex items-center gap-1 px-4 pt-1.5 pb-0 min-h-[22px]"
    >
      <span
        v-if="projectName"
        class="text-[11px] text-muted-foreground truncate"
      >📁 {{ projectName }}</span>
      <button
        v-if="parentTitle && parentId"
        type="button"
        class="inline-flex items-center gap-0.5 text-[11px] text-primary/80 hover:text-primary cursor-pointer min-w-0 max-w-full min-h-[44px]"
        :title="t('controller.conductor.workerOf', { name: parentTitle })"
        @click="emit('openConductor')"
      >
        <ChevronRight v-if="projectName" class="h-3 w-3 shrink-0" :stroke-width="2" />
        <span class="truncate">↖ {{ parentTitle }}</span>
      </button>
      <span v-if="!projectName && !parentTitle" class="text-[11px] text-transparent select-none" aria-hidden="true">·</span>
    </div>

    <!-- Row 2: back | title | more (no badge — badge is in row 3) -->
    <div class="flex items-center h-11 px-1 gap-0.5">
      <!-- Back button -->
      <button
        type="button"
        class="flex-none h-10 w-10 flex items-center justify-center rounded-xl text-foreground hover:bg-muted cursor-pointer"
        :aria-label="t('controller.browser.backToRuns')"
        @click="emit('back')"
      >
        <ChevronLeft class="h-5 w-5" :stroke-width="2" />
      </button>

      <!-- Title -->
      <h1 class="flex-1 min-w-0 truncate text-[15px] font-semibold leading-tight px-1">
        {{ title }}
      </h1>

      <!-- More actions -->
      <button
        v-if="hasRunActions"
        type="button"
        class="flex-none h-10 w-10 flex items-center justify-center rounded-xl text-muted-foreground hover:bg-muted cursor-pointer"
        :aria-label="t('controller.session.moreActions')"
        @click="emit('more')"
      >
        <MoreHorizontal class="h-5 w-5" :stroke-width="2" />
      </button>
      <!-- Spacer to keep title alignment when no more button -->
      <span v-else class="flex-none w-10" aria-hidden="true" />
    </div>

    <!-- Row 3: status bar (4 cells, always present) — hidden when folded -->
    <button
      v-if="!folded"
      type="button"
      class="w-full flex items-center gap-0 px-4 min-h-[44px] hover:bg-muted/40 transition-colors cursor-pointer border-t border-border/40"
      :aria-label="t('controller.session.headerDetails')"
      @click="emit('openDetails')"
    >
      <!-- Cell 1: status badge (matches desktop StatusBadge style) -->
      <span
        v-if="statusKind"
        class="inline-flex items-center gap-1 rounded-full px-[7px] py-[2px] text-[11px] font-semibold leading-none"
        :class="BADGE_CLS[statusKind]"
      >
        <span class="h-1.5 w-1.5 rounded-full" :class="DOT_CLS[statusKind]" aria-hidden="true" />
        {{ badgeLabel }}
      </span>
      <span v-else class="text-[11px] text-muted-foreground">{{ t('controller.session.idle') }}</span>

      <span class="text-[11px] text-border mx-1.5" aria-hidden="true">·</span>

      <!-- Cell 2: context% -->
      <span
        class="flex items-center gap-0.5 text-[11px] tabular-nums"
        :class="toneClass(contextToneVal)"
      >
        <span class="font-semibold">{{ contextPct }}%</span>
        <span class="text-muted-foreground/60 text-[9px]">{{ t('controller.session.ctxLabel') }}</span>
      </span>

      <span class="text-[11px] text-border mx-1.5" aria-hidden="true">·</span>

      <!-- Cell 3: quota 5h% -->
      <span
        class="flex items-center gap-0.5 text-[11px] tabular-nums"
        :class="q5pct !== null ? toneClass(q5tone) : 'text-muted-foreground'"
      >
        <Clock class="h-2.5 w-2.5 opacity-60" :stroke-width="2" />
        <span class="font-semibold">{{ q5pct !== null ? `${q5pct}%` : '—' }}</span>
      </span>

      <span class="text-[11px] text-border mx-1.5" aria-hidden="true">·</span>

      <!-- Cell 4: workers -->
      <span
        class="flex items-center gap-0.5 text-[11px] tabular-nums"
        :class="workers.show ? 'text-foreground' : 'text-muted-foreground'"
      >
        <Users class="h-2.5 w-2.5 opacity-60" :stroke-width="2" />
        <span class="font-semibold">{{ workersLabel }}</span>
      </span>

      <ChevronRight class="h-3 w-3 text-muted-foreground/50 ml-auto shrink-0" :stroke-width="2" />
    </button>
  </div>

  <!-- Alert cards — below header, only when not folded -->
  <template v-if="!folded">
    <!-- Priority 1: disconnected / connection error -->
    <div
      v-if="isDisconnected"
      class="shrink-0 flex items-center gap-2 px-3 min-h-[44px] text-xs bg-destructive/10 text-destructive border-b border-destructive/20"
    >
      <span class="flex-1 truncate">{{ disconnectAlertLabel }}</span>
      <button
        type="button"
        class="shrink-0 font-semibold hover:underline cursor-pointer py-2"
        @click="onRetry"
      >
        {{ t('controller.session.headerRetry') }}
      </button>
    </div>

    <!-- Priority 2: current run awaiting permission -->
    <div
      v-else-if="pending"
      class="shrink-0 flex items-center gap-2 px-3 min-h-[44px] text-xs bg-warning/10 text-warning border-b border-warning/20"
    >
      <span class="flex-1 truncate">{{ t('controller.session.pendingApproval') }}</span>
    </div>

    <!-- Priority 3: other runs pending elsewhere -->
    <div
      v-else-if="pendingElsewhere.length"
      class="shrink-0 flex items-center gap-2 px-3 min-h-[44px] text-xs bg-warning/10 text-warning border-b border-warning/20"
    >
      <span class="flex-1 truncate">{{ t('controller.browser.pendingElsewhere', pendingElsewhere.length) }}</span>
      <button
        type="button"
        class="shrink-0 font-semibold hover:underline cursor-pointer py-2"
        @click="emit('openInbox')"
      >
        {{ t('controller.session.headerPendingElsewhereView') }}
      </button>
    </div>

    <!-- Priority 4: attention notices -->
    <div
      v-else-if="attention.length"
      class="shrink-0 flex items-center gap-2 px-3 min-h-[44px] text-xs bg-warning/10 text-warning border-b border-warning/20"
    >
      <span class="flex-1 truncate">{{ attentionLabel }}</span>
      <button
        type="button"
        class="shrink-0 font-semibold hover:underline cursor-pointer py-2"
        @click="emit('stopAttention')"
      >
        {{ t('controller.session.headerAttentionStop') }}
      </button>
    </div>

    <!-- Priority 5: notice or decode errors -->
    <div
      v-else-if="notice || (decodeErrors ?? 0) > 0"
      class="shrink-0 flex items-center gap-2 px-3 min-h-[44px] text-xs bg-warning/10 text-warning border-b border-warning/20"
    >
      <span class="flex-1 truncate">{{ notice || t('controller.session.decodeErrors', { count: decodeErrors }) }}</span>
      <button
        v-if="notice"
        type="button"
        class="shrink-0 text-warning/60 hover:text-warning cursor-pointer py-2 px-1"
        :aria-label="t('controllerSession.strip.dismissNotice')"
        @click="emit('clearNotice')"
      >
        ✕
      </button>
    </div>
  </template>
</template>
