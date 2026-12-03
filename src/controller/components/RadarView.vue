<script setup lang="ts">
/**
 * C7 — Delivery Radar (redesign P24).
 *
 * Three modes: Milestone (grouped by milestone health) | Issue › By person |
 * Issue › By project.  A status-chip row filters the issue views.  Tapping an
 * issue opens a bottom sheet with deadline, project, milestone, board status,
 * assignee, updated, sub-issue progress and three actions.
 *
 * Uses deliveryRadar.ts functions via radarPhone.ts; no reimplementation.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  RefreshCw, Loader2, ChevronDown, ChevronRight, ExternalLink, Copy, Check, Plus,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import ListState from './ListState.vue'
import ControllerSheet from './ControllerSheet.vue'
import type { ProjectInfo, RadarSnapshotWire } from '../protocol'
import {
  parseDoneRules,
  parsePhoneThresholds,
  classifySnapshots,
  buildGroups,
  buildAllMilestoneViews,
  countByStatus,
} from '@/lib/radarPhone'
import {
  RADAR_STATUSES,
  swatchClass,
  statusDotClass,
  nestIssues,
  type ClassifiedIssue,
  type MilestoneView,
  type RadarGroup,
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
  refresh: []
  retry: []
  'create-todo': [payload: { text: string; sourceUrl?: string; projectId: string }]
}>()

const { t } = useI18n()

// ── Persistent mode (per device) ─────────────────────────────────────────────

type ViewMode = 'milestone' | 'issue'
type GroupMode = 'person' | 'project'

function loadPref<T extends string>(key: string, def: T): T {
  try { return (localStorage.getItem(key) as T | null) ?? def } catch { return def }
}
function savePref(key: string, v: string): void {
  try { localStorage.setItem(key, v) } catch { /* ignore */ }
}

const viewMode = ref<ViewMode>(loadPref('radar.viewMode', 'milestone'))
const groupMode = ref<GroupMode>(loadPref('radar.groupMode', 'person'))

watch(viewMode, (v) => savePref('radar.viewMode', v))
watch(groupMode, (v) => savePref('radar.groupMode', v))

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

// ── Issue groups (mode B) ─────────────────────────────────────────────────────

const groups = computed<RadarGroup[]>(() =>
  buildGroups(filteredIssues.value, groupMode.value),
)

const expandedGroups = ref<Set<string>>(new Set())
function toggleGroup(key: string): void {
  if (expandedGroups.value.has(key)) expandedGroups.value.delete(key)
  else expandedGroups.value.add(key)
  expandedGroups.value = new Set(expandedGroups.value)
}

// ── Milestone views (mode A) ──────────────────────────────────────────────────

const milestoneViews = computed<MilestoneView[]>(() =>
  buildAllMilestoneViews(props.snapshots, projectNames.value, NOW.value, th.value, rules.value),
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

function avatarLetters(name: string): string {
  return name.slice(0, 2).toUpperCase()
}

</script>

<template>
  <div class="flex h-full min-h-0 flex-col text-foreground">

    <!-- Toolbar -->
    <div class="flex shrink-0 items-center gap-2 border-b border-border/40 px-3 py-1.5 text-meta text-muted-foreground">
      <span class="flex-1 truncate">
        <span v-if="loading" class="flex items-center gap-1">
          <Loader2 class="h-3 w-3 animate-spin" :stroke-width="2" />
          {{ t('controller.radar.loading') }}
        </span>
        <span v-else-if="fetchedAt">
          {{ t('controller.radar.fetchedAt', { time: relativeTime(fetchedAt) }) }}
        </span>
      </span>
      <Button
        variant="ghost"
        size="icon-sm"
        class="relative before:absolute before:-inset-2"
        :disabled="loading"
        :title="t('controller.radar.refresh')"
        :aria-label="t('controller.radar.refresh')"
        @click="emit('refresh')"
      >
        <RefreshCw class="h-3.5 w-3.5" :class="loading && 'animate-spin'" :stroke-width="2" />
      </Button>
    </div>

    <!-- Mode switch (Milestone | Issue) -->
    <div class="flex shrink-0 gap-1 border-b border-border/40 px-3 py-2">
      <button
        v-for="m in (['milestone', 'issue'] as ViewMode[])"
        :key="m"
        type="button"
        class="flex-1 rounded-lg py-1.5 text-xs font-medium transition-colors"
        :class="viewMode === m ? 'bg-accent text-foreground' : 'text-muted-foreground hover:text-foreground'"
        @click="viewMode = m"
      >
        {{ t(`controller.radar.mode.${m}`) }}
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
          <div class="py-10 text-center space-y-2">
            <p class="text-sm text-subtle-foreground">{{ t('controller.radar.empty') }}</p>
            <p class="text-xs text-muted-foreground">{{ t('controller.radar.emptyBody') }}</p>
          </div>
        </template>

        <!-- ── Milestone mode ── -->
        <template v-if="viewMode === 'milestone'">
          <div class="flex-1 overflow-auto px-3 pt-3 pb-6 space-y-3">
            <div
              v-for="mv in milestoneViews"
              :key="mv.key"
              class="rounded-xl border border-border bg-card overflow-hidden"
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
                  <!-- Project + due date -->
                  <div class="flex items-center gap-2 text-xs text-muted-foreground">
                    <span class="truncate">{{ mv.projectName }}</span>
                    <span v-if="mv.dueOn" class="shrink-0">· {{ formatDate(mv.dueOn) }}</span>
                  </div>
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
                  <span class="min-w-0 flex-1 text-xs leading-relaxed">{{ row.issue.title }}</span>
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

            <p v-if="!milestoneViews.length && !loading" class="py-6 text-center text-xs text-muted-foreground">
              {{ t('controller.radar.empty') }}
            </p>
          </div>
        </template>

        <!-- ── Issue mode ── -->
        <template v-else>
          <!-- Status chip row -->
          <div class="flex shrink-0 gap-1.5 overflow-x-auto px-3 py-2 border-b border-border/40 no-scrollbar">
            <button
              v-for="s in RADAR_STATUSES.filter((st) => counts[st] > 0)"
              :key="s"
              type="button"
              class="shrink-0 rounded-full border px-2.5 py-1 text-2xs font-medium transition-colors"
              :class="chipClass(s)"
              @click="toggleStatus(s)"
            >
              {{ t(`controller.radar.status.${s}`) }}
              <span class="ml-1 opacity-70">{{ counts[s] }}</span>
            </button>
          </div>

          <!-- Group switch (by person | by project) -->
          <div class="flex shrink-0 gap-1 border-b border-border/40 px-3 py-2">
            <button
              v-for="g in (['person', 'project'] as GroupMode[])"
              :key="g"
              type="button"
              class="flex-1 rounded-lg py-1.5 text-xs font-medium transition-colors"
              :class="groupMode === g ? 'bg-accent text-foreground' : 'text-muted-foreground hover:text-foreground'"
              @click="groupMode = g"
            >
              {{ t(`controller.radar.group.${g === 'person' ? 'byPerson' : 'byProject'}`) }}
            </button>
          </div>

          <!-- Group cards -->
          <div class="flex-1 overflow-auto px-3 pt-3 pb-6 space-y-3">
            <!-- Unassigned / no-group bucket first (name is empty string) -->
            <div
              v-for="group in groups"
              :key="group.key ?? ''"
              class="rounded-xl border border-border bg-card overflow-hidden"
            >
              <!-- Group header -->
              <button
                type="button"
                class="flex w-full items-center gap-3 px-3 py-2.5 text-left hover:bg-accent/40 transition-colors"
                :aria-expanded="expandedGroups.has(group.key ?? '')"
                @click="toggleGroup(group.key ?? '')"
              >
                <!-- Avatar -->
                <div
                  class="flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-xs font-bold text-white"
                  :class="group.key ? swatchClass(group.key) : 'bg-muted-foreground/40'"
                >
                  {{ group.key ? avatarLetters(group.label) : '?' }}
                </div>
                <div class="min-w-0 flex-1 space-y-0.5">
                  <div class="flex items-center gap-2">
                    <span class="truncate text-sm font-medium">
                      {{ group.label || t('controller.radar.unassigned') }}
                    </span>
                    <component
                      :is="expandedGroups.has(group.key ?? '') ? ChevronDown : ChevronRight"
                      class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
                      :stroke-width="2"
                    />
                  </div>
                  <!-- Status pill row -->
                  <div class="flex flex-wrap gap-1">
                    <span
                      v-for="s in RADAR_STATUSES.filter((st) => group.counts[st] > 0)"
                      :key="s"
                      class="rounded-full px-1.5 py-0.5 text-2xs font-medium"
                      :class="STATUS_CHIP_CLASS[s].base + ' bg-transparent border'"
                    >
                      {{ group.counts[s] }}
                    </span>
                  </div>
                </div>
                <!-- Worst late days badge -->
                <span
                  v-if="group.worstLateDays !== null && group.worstLateDays > 0"
                  class="shrink-0 rounded-full bg-destructive/15 px-2 py-0.5 text-2xs font-medium text-destructive"
                >
                  {{ group.worstLateDays }}d
                </span>
              </button>

              <!-- Issue rows (expanded) -->
              <div v-if="expandedGroups.has(group.key ?? '')" class="bg-muted/30">
                <button
                  v-for="row in nestIssues(group.issues).filter((r) => r.depth === 0)"
                  :key="row.issue.key"
                  type="button"
                  class="flex w-full items-start gap-2 border-t border-border/30 px-3 py-2 text-left hover:bg-accent/40 transition-colors"
                  @click="openSheet(row.issue)"
                >
                  <span
                    class="mt-0.5 h-2 w-2 shrink-0 rounded-full"
                    :class="statusDotClass(row.issue.statusColor)"
                  />
                  <span class="min-w-0 flex-1 text-xs leading-relaxed">{{ row.issue.title }}</span>
                  <span
                    v-if="row.issue.radar === 'overdue' && row.issue.daysLeft !== null"
                    class="shrink-0 text-2xs font-medium text-destructive"
                  >
                    {{ -row.issue.daysLeft }}d
                  </span>
                  <ChevronRight class="mt-0.5 h-3 w-3 shrink-0 text-muted-foreground" :stroke-width="2" />
                </button>
              </div>
            </div>

            <p v-if="!groups.length && !loading" class="py-6 text-center text-xs text-muted-foreground">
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
