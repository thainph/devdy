<script setup lang="ts">
/**
 * C7 — Delivery Radar (redesign P24).
 *
 * Two modes, both grouped by project (one collapsible group each, collapsed
 * groups kept on this device): Milestone — each project's milestones, its pill
 * counting their late issues, a milestone expanding into its issues | Issue —
 * each project's issues, its pill counting the overdue ones, a status-chip row
 * filtering them.  Tapping an issue opens a bottom sheet with deadline,
 * project, milestone, board status, assignee, updated, sub-issue progress and
 * three actions. Refresh sits in the tab header (App); the "updated" line sits
 * under the mode switch (and the chips), like the PR and Mentions screens.
 * Finished milestones are hidden until the toggle on that line shows them.
 *
 * Uses deliveryRadar.ts functions via radarPhone.ts; no reimplementation.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  CheckCircle2, Loader2, ChevronDown, ChevronRight, ExternalLink, Copy, Check, Plus,
} from 'lucide-vue-next'
import { useShowDoneMilestones } from '@/components/radar/useShowDoneMilestones'
import { groupByProject } from '@/lib/remoteProjectGroups'
import CountFilter, { type CountFilterOption } from './CountFilter.vue'
import ListState from './ListState.vue'
import ProjectGroupSection from './ProjectGroupSection.vue'
import { useCollapsedGroups } from '../composables/useCollapsedGroups'
import ControllerSheet from './ControllerSheet.vue'
import type { ProjectInfo, RadarSnapshotWire } from '../protocol'
import {
  parseDoneRules,
  parsePhoneThresholds,
  classifySnapshots,
  buildAllMilestoneViews,
  countByStatus,
} from '@/lib/radarPhone'
import {
  RADAR_STATUSES,
  statusDotClass,
  nestIssues,
  type ClassifiedIssue,
  type MilestoneView,
  type RadarStatus,
} from '@/lib/deliveryRadar'

const props = defineProps<{
  snapshots: RadarSnapshotWire[]
  loading: boolean
  error: string | null
  fetchedAt: number | null
  projects?: ProjectInfo[]
  doneRules?: unknown
  thresholds?: unknown
}>()

const emit = defineEmits<{
  retry: []
  'create-todo': [payload: { text: string; sourceUrl?: string; projectId: string }]
}>()

const { t } = useI18n()

// ── Persistent mode (per device) ─────────────────────────────────────────────

type ViewMode = 'milestone' | 'issue'

function loadPref<T extends string>(key: string, def: T): T {
  try { return (localStorage.getItem(key) as T | null) ?? def } catch { return def }
}
function savePref(key: string, v: string): void {
  try { localStorage.setItem(key, v) } catch { /* ignore */ }
}

const viewMode = ref<ViewMode>(loadPref('radar.viewMode', 'milestone'))

watch(viewMode, (v) => savePref('radar.viewMode', v))

const modeOptions = computed<CountFilterOption<ViewMode>[]>(() =>
  (['milestone', 'issue'] as const).map((value) => ({
    value,
    label: t(`controller.radar.mode.${value}`),
    count: null,
  })),
)

// ── Classification ───────────────────────────────────────────────────────────

const projectNames = computed<Record<string, string>>(() => {
  const out: Record<string, string> = {}
  for (const p of props.projects ?? []) out[p.id] = p.name
  return out
})

const rules = computed(() => parseDoneRules(props.doneRules))
const th = computed(() => parsePhoneThresholds(props.thresholds))

const NOW = computed(() => Date.now())

const classified = computed(() =>
  classifySnapshots(props.snapshots, projectNames.value, NOW.value, th.value, rules.value),
)

const counts = computed(() => countByStatus(classified.value))

// Active status filter (null = all).
const activeStatus = ref<RadarStatus | null>(null)

const filteredIssues = computed(() => {
  if (!activeStatus.value) return classified.value
  const s = activeStatus.value
  return classified.value.filter((i) => i.radar === s)
})

function toggleStatus(s: RadarStatus): void {
  activeStatus.value = activeStatus.value === s ? null : s
}

// ── Project groups (both modes) ───────────────────────────────────────────────

const collapsed = useCollapsedGroups('devdy.controller.radar.collapsed')

const issueGroups = computed(() =>
  groupByProject(filteredIssues.value, (i) => i.projectId, props.projects ?? [], (i) => i.projectName).map((g) => ({
    ...g,
    key: `issue:${g.key}`,
    overdue: g.items.filter((i) => i.radar === 'overdue').length,
  })),
)

// ── Milestone views (mode A) ──────────────────────────────────────────────────

const milestoneViews = computed<MilestoneView[]>(() =>
  buildAllMilestoneViews(props.snapshots, projectNames.value, NOW.value, th.value, rules.value),
)

const showDone = useShowDoneMilestones()
const doneCount = computed(() => milestoneViews.value.filter((mv) => mv.health === 'done').length)
const shownMilestones = computed(() =>
  showDone.value ? milestoneViews.value : milestoneViews.value.filter((mv) => mv.health !== 'done'),
)

const milestoneGroups = computed(() =>
  groupByProject(shownMilestones.value, (mv) => mv.projectId, props.projects ?? [], (mv) => mv.projectName).map((g) => ({
    ...g,
    key: `milestone:${g.key}`,
    late: g.items.reduce((n, mv) => n + mv.lateIssues, 0),
  })),
)

const expandedMilestones = ref<Set<string>>(new Set())
function toggleMilestone(key: string): void {
  if (expandedMilestones.value.has(key)) expandedMilestones.value.delete(key)
  else expandedMilestones.value.add(key)
  expandedMilestones.value = new Set(expandedMilestones.value)
}

// ── Issue detail sheet ────────────────────────────────────────────────────────

const sheetIssue = ref<ClassifiedIssue | null>(null)
const copied = ref(false)

function openSheet(issue: ClassifiedIssue): void {
  sheetIssue.value = issue
  copied.value = false
}
function closeSheet(): void {
  sheetIssue.value = null
}

function openUrl(url: string): void {
  if (/^https?:\/\//.test(url)) window.open(url, '_blank', 'noopener')
}

function handleCreateTodo(): void {
  const issue = sheetIssue.value
  if (!issue) return
  emit('create-todo', {
    text: `${issue.repo}#${issue.number} — ${issue.title}`,
    sourceUrl: issue.htmlUrl,
    projectId: issue.projectId,
  })
  closeSheet()
}

function handleCopy(): void {
  const url = sheetIssue.value?.htmlUrl
  if (!url) return
  navigator.clipboard.writeText(url).then(() => {
    copied.value = true
    setTimeout(() => { copied.value = false }, 2000)
  }).catch(() => { /* ignore */ })
}

// ── Helpers ───────────────────────────────────────────────────────────────────

function relativeTime(ms: number): string {
  const diff = Date.now() - ms
  if (diff < 60_000) return t('controller.radar.age.justNow')
  if (diff < 3_600_000) return t('controller.radar.age.minutes', { n: Math.floor(diff / 60_000) })
  if (diff < 86_400_000) return t('controller.radar.age.hours', { n: Math.floor(diff / 3_600_000) })
  return t('controller.radar.age.days', { n: Math.floor(diff / 86_400_000) })
}

function formatDate(iso: string | null): string {
  if (!iso) return ''
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(iso)
  if (!m) return iso
  return t('controller.radar.date', { day: m[3], month: m[2], year: m[1] })
}

const STATUS_CHIP_CLASS: Record<RadarStatus, { base: string; active: string }> = {
  overdue:       { base: 'text-destructive border-destructive/40',      active: 'bg-destructive/15' },
  'due-soon':    { base: 'text-warning border-warning/40',              active: 'bg-warning/15' },
  'not-started': { base: 'text-muted-foreground border-border',         active: 'bg-muted' },
  stale:         { base: 'text-warning border-warning/40',              active: 'bg-warning/15' },
  'no-deadline': { base: 'text-muted-foreground border-border',         active: 'bg-muted' },
  'on-track':    { base: 'text-success border-success/40',              active: 'bg-success/15' },
}

function chipClass(s: RadarStatus): string {
  const c = STATUS_CHIP_CLASS[s]
  const isActive = activeStatus.value === s
  return `${c.base} ${isActive ? c.active : 'bg-transparent'}`
}

const HEALTH_CLASS: Record<string, string> = {
  overdue:    'bg-destructive/15 text-destructive',
  lag:        'bg-warning/15 text-warning',
  'at-risk':  'bg-warning/15 text-warning',
  'due-soon': 'bg-warning/15 text-warning',
  'on-track': 'bg-success/15 text-success',
  'no-due':   'bg-secondary text-muted-foreground',
  done:       'bg-success/15 text-success',
}

function healthClass(h: string): string {
  return HEALTH_CLASS[h] ?? 'bg-secondary text-muted-foreground'
}

</script>

<template>
  <div class="flex h-full min-h-0 flex-col text-foreground">

    <!-- Mode switch (Milestone | Issue) -->
    <CountFilter v-model="viewMode" :options="modeOptions" :label="t('controller.radar.modeLabel')" />

    <!-- Status chip row (issue mode) -->
    <div
      v-if="viewMode === 'issue' && snapshots.length"
      class="flex shrink-0 gap-1.5 overflow-x-auto px-3 pt-2 no-scrollbar"
    >
      <button
        v-for="s in RADAR_STATUSES.filter((st) => counts[st] > 0)"
        :key="s"
        type="button"
        class="shrink-0 rounded-full border px-2.5 py-1 text-2xs font-medium transition-colors"
        :class="chipClass(s)"
        :aria-pressed="activeStatus === s"
        @click="toggleStatus(s)"
      >
        {{ t(`controller.radar.status.${s}`) }}
        <span class="ml-1 opacity-70">{{ counts[s] }}</span>
      </button>
    </div>

    <!-- When the snapshots were fetched -->
    <div class="mt-2 flex shrink-0 items-center gap-2 border-y border-border/40 px-3 py-1.5 text-meta text-muted-foreground">
      <span v-if="loading" class="flex min-w-0 flex-1 items-center gap-1 truncate">
        <Loader2 class="h-3 w-3 animate-spin" :stroke-width="2" />
        {{ t('controller.radar.loading') }}
      </span>
      <span v-else class="min-w-0 flex-1 truncate">
        {{ fetchedAt ? t('controller.radar.fetchedAt', { time: relativeTime(fetchedAt) }) : '' }}
      </span>
      <button
        v-if="viewMode === 'milestone' && doneCount"
        type="button"
        class="-my-1.5 inline-flex shrink-0 items-center gap-1 py-2.5 transition-colors"
        :class="showDone ? 'font-medium text-foreground' : ''"
        :aria-pressed="showDone"
        @click="showDone = !showDone"
      >
        <CheckCircle2 class="h-3.5 w-3.5" :class="showDone ? 'text-primary' : ''" :stroke-width="1.75" />
        {{ t('controller.radar.showDone', { n: doneCount }) }}
      </button>
    </div>

    <main class="flex min-h-0 flex-1 flex-col">
      <ListState
        :failed="!!error && !snapshots.length"
        failed-icon
        :retry-label="t('controller.radar.retry')"
        :empty="!loading && !snapshots.length"
        class="flex min-h-0 flex-1 flex-col"
        @retry="emit('retry')"
      >
        <template #empty>
          <div class="px-3 py-10 text-center space-y-2">
            <p class="text-sm text-subtle-foreground">{{ t('controller.radar.empty') }}</p>
            <p class="text-xs text-muted-foreground">{{ t('controller.radar.emptyBody') }}</p>
          </div>
        </template>

        <!-- ── Milestone mode ── -->
        <template v-if="viewMode === 'milestone'">
          <div class="flex-1 overflow-auto px-3 pt-1 pb-6">
            <ProjectGroupSection
              v-for="g in milestoneGroups"
              :key="g.key"
              :group-key="g.key"
              :label="g.label"
              :count="g.items.length"
              :pill="g.late ? t('controller.groups.late', { n: g.late }) : null"
              :collapsed="collapsed.isCollapsed(g.key)"
              @toggle="collapsed.toggle(g.key)"
            >
              <div class="space-y-2">
                <div
                  v-for="mv in g.items"
                  :key="mv.key"
                  class="ui-card rounded-xl border border-border bg-card overflow-hidden"
                  :data-milestone="mv.key"
                >
                  <!-- Milestone header -->
                  <button
                    type="button"
                    class="flex w-full items-start gap-2 px-3 py-2.5 text-left hover:bg-accent/40 transition-colors"
                    :aria-expanded="expandedMilestones.has(mv.key)"
                    @click="toggleMilestone(mv.key)"
                  >
                    <component
                      :is="expandedMilestones.has(mv.key) ? ChevronDown : ChevronRight"
                      class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground"
                      :stroke-width="2"
                    />
                    <div class="min-w-0 flex-1 space-y-1">
                      <div class="flex items-center gap-2 flex-wrap">
                        <!-- Health chip -->
                        <span class="rounded-full px-2 py-0.5 text-2xs font-medium" :class="healthClass(mv.health)">
                          {{ t(`controller.radar.milestoneHealth.${mv.health}`) }}
                        </span>
                        <!-- Milestone title -->
                        <span class="text-sm font-medium truncate">
                          {{ mv.noMilestone ? t('controller.radar.noMilestone') : mv.title }}
                        </span>
                      </div>
                      <!-- Due date (the group names the project) -->
                      <div v-if="mv.dueOn" class="text-xs text-muted-foreground">{{ formatDate(mv.dueOn) }}</div>
                      <!-- Progress bar -->
                      <div v-if="!mv.noMilestone && mv.closedPct !== null" class="relative h-1 w-full overflow-hidden rounded-full bg-muted mt-1">
                        <div
                          class="h-full rounded-full transition-all"
                          :class="mv.health === 'done' ? 'bg-success' : mv.health === 'overdue' || mv.health === 'lag' ? 'bg-destructive' : 'bg-primary'"
                          :style="{ width: `${mv.closedPct}%` }"
                        />
                        <!-- Elapsed time marker -->
                        <div
                          v-if="mv.elapsedPct !== null"
                          class="absolute top-0 h-full w-0.5 bg-foreground/30"
                          :style="{ left: `${mv.elapsedPct}%` }"
                        />
                      </div>
                      <!-- x/y done + late count -->
                      <div class="flex items-center gap-3 text-xs text-muted-foreground">
                        <span>{{ t('controller.radar.xOfY', { x: mv.closedCount, y: mv.openCount + mv.closedCount }) }} {{ t('controller.radar.closed') }}</span>
                        <span v-if="mv.lateIssues > 0" class="text-destructive">{{ t('controller.radar.lateIssues', { n: mv.lateIssues }) }}</span>
                      </div>
                    </div>
                  </button>

                  <!-- Issue rows (expanded) -->
                  <div v-if="expandedMilestones.has(mv.key)" class="bg-muted/30">
                    <button
                      v-for="row in nestIssues(mv.issues).filter((r) => r.depth === 0)"
                      :key="row.issue.key"
                      type="button"
                      class="flex w-full items-start gap-2 border-t border-border/30 px-3 py-2 text-left hover:bg-accent/40 transition-colors"
                      @click="openSheet(row.issue)"
                    >
                      <span
                        class="mt-0.5 h-2 w-2 shrink-0 rounded-full"
                        :class="statusDotClass(row.issue.statusColor)"
                      />
                      <span class="min-w-0 flex-1 text-sm font-medium leading-snug">{{ row.issue.title }}</span>
                      <span
                        v-if="row.issue.radar === 'overdue'"
                        class="shrink-0 text-2xs font-medium text-destructive"
                      >
                        {{ row.issue.daysLeft !== null ? `${-row.issue.daysLeft}d` : '' }}
                      </span>
                    </button>
                    <p
                      v-if="!mv.issues.length"
                      class="border-t border-border/30 px-3 py-2 text-center text-xs text-muted-foreground"
                    >
                      {{ t('controller.radar.noIssues') }}
                    </p>
                  </div>
                </div>
              </div>
            </ProjectGroupSection>

            <p v-if="!milestoneGroups.length && !loading" class="py-6 text-center text-xs text-muted-foreground">
              {{ doneCount ? t('controller.radar.doneHidden') : t('controller.radar.empty') }}
            </p>
          </div>
        </template>

        <!-- ── Issue mode ── -->
        <template v-else>
          <!-- Project groups -->
          <div class="flex-1 overflow-auto px-3 pt-1 pb-6">
            <ProjectGroupSection
              v-for="g in issueGroups"
              :key="g.key"
              :group-key="g.key"
              :label="g.label"
              :count="g.items.length"
              :pill="g.overdue ? t('controller.groups.late', { n: g.overdue }) : null"
              :collapsed="collapsed.isCollapsed(g.key)"
              @toggle="collapsed.toggle(g.key)"
            >
              <div class="ui-card rounded-xl border border-border bg-card overflow-hidden">
                <button
                  v-for="row in nestIssues(g.items).filter((r) => r.depth === 0)"
                  :key="row.issue.key"
                  type="button"
                  class="flex w-full items-start gap-2 border-t border-border/30 first:border-t-0 px-3 py-2.5 text-left hover:bg-accent/40 transition-colors"
                  @click="openSheet(row.issue)"
                >
                  <span
                    class="mt-1 h-2 w-2 shrink-0 rounded-full"
                    :class="statusDotClass(row.issue.statusColor)"
                  />
                  <span class="min-w-0 flex-1 text-sm font-medium leading-snug">{{ row.issue.title }}</span>
                  <span
                    v-if="row.issue.radar === 'overdue' && row.issue.daysLeft !== null"
                    class="shrink-0 text-2xs font-medium text-destructive"
                  >
                    {{ -row.issue.daysLeft }}d
                  </span>
                  <ChevronRight class="mt-0.5 h-3 w-3 shrink-0 text-muted-foreground" :stroke-width="2" />
                </button>
              </div>
            </ProjectGroupSection>

            <p v-if="!issueGroups.length && !loading" class="py-6 text-center text-xs text-muted-foreground">
              {{ activeStatus ? t('controller.radar.noIssues') : t('controller.radar.empty') }}
            </p>
          </div>
        </template>
      </ListState>
    </main>

    <!-- Issue detail sheet -->
    <ControllerSheet
      v-if="sheetIssue"
      :title="sheetIssue.repo + ' #' + sheetIssue.number"
      @close="closeSheet"
    >
      <div class="px-4 pb-4 space-y-4">
        <!-- Title -->
        <p class="text-sm font-medium leading-snug">{{ sheetIssue.title }}</p>

        <!-- Deadline chip -->
        <div v-if="sheetIssue.deadline" class="flex items-center gap-2">
          <span
            class="rounded-full px-2.5 py-1 text-xs font-medium"
            :class="sheetIssue.radar === 'overdue' ? 'bg-destructive/15 text-destructive' : sheetIssue.radar === 'due-soon' ? 'bg-warning/15 text-warning' : 'bg-secondary text-muted-foreground'"
          >
            {{ formatDate(sheetIssue.deadline) }}
            <span v-if="sheetIssue.daysLeft !== null && sheetIssue.daysLeft < 0"> · {{ -sheetIssue.daysLeft }}d {{ t('controller.radar.health.late', { days: '' }).trim() }}</span>
          </span>
        </div>

        <!-- Meta rows -->
        <dl class="space-y-2 text-xs">
          <div class="flex items-baseline gap-2">
            <dt class="w-24 shrink-0 text-muted-foreground">{{ t('controller.radar.project') }}</dt>
            <dd class="min-w-0 truncate font-medium">{{ sheetIssue.projectName }}</dd>
          </div>
          <div v-if="sheetIssue.status" class="flex items-center gap-2">
            <dt class="w-24 shrink-0 text-muted-foreground">{{ t('controller.radar.boardStatus') }}</dt>
            <dd class="flex items-center gap-1.5">
              <span class="h-2 w-2 rounded-full" :class="statusDotClass(sheetIssue.statusColor)" />
              <span>{{ sheetIssue.status }}</span>
            </dd>
          </div>
          <div v-if="sheetIssue.assignees.length" class="flex items-baseline gap-2">
            <dt class="w-24 shrink-0 text-muted-foreground">{{ t('controller.radar.assignee') }}</dt>
            <dd class="min-w-0 truncate">{{ sheetIssue.assignees.join(', ') }}</dd>
          </div>
          <div class="flex items-baseline gap-2">
            <dt class="w-24 shrink-0 text-muted-foreground">{{ t('controller.radar.lastUpdated') }}</dt>
            <dd>{{ relativeTime(new Date(sheetIssue.updatedAt).getTime()) }}</dd>
          </div>
        </dl>

        <!-- Actions -->
        <div class="flex flex-col gap-2 pt-2">
          <button
            type="button"
            class="flex h-11 w-full items-center justify-center gap-2 rounded-xl bg-primary px-4 text-sm font-medium text-primary-foreground active:opacity-80 transition-opacity"
            @click="openUrl(sheetIssue!.htmlUrl)"
          >
            <ExternalLink class="h-4 w-4" :stroke-width="2" />
            {{ t('controller.radar.openIssue') }}
          </button>
          <button
            type="button"
            class="flex h-11 w-full items-center justify-center gap-2 rounded-xl bg-secondary px-4 text-sm font-medium active:opacity-80 transition-opacity"
            @click="handleCreateTodo"
          >
            <Plus class="h-4 w-4" :stroke-width="2" />
            {{ t('controller.radar.createTodo') }}
          </button>
          <button
            type="button"
            class="flex h-11 w-full items-center justify-center gap-2 rounded-xl bg-secondary px-4 text-sm font-medium active:opacity-80 transition-opacity"
            @click="handleCopy"
          >
            <component :is="copied ? Check : Copy" class="h-4 w-4" :stroke-width="2" />
            {{ copied ? t('controller.radar.copied') : t('controller.radar.copyLink') }}
          </button>
        </div>
      </div>
    </ControllerSheet>
  </div>
</template>
