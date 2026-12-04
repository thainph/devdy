<script setup lang="ts">
// Pure presentational board: status strip, filter bar, rollup table and issue
// rows. Used by both DeliveryRadarView (desktop) and RadarPane (web).
// No stores, no Tauri, no router — just props + emits.
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  BookMarked, ChevronRight, EyeOff, SearchX, X,
} from 'lucide-vue-next'
import { Card } from '@/components/ui'
import RadarIssueRow from './RadarIssueRow.vue'
import RadarMilestoneView from './RadarMilestoneView.vue'
import { IGRID, TONE_BG, TONE_CHIP, TONE_TEXT } from './radarStyles'
import {
  sectionByRepo,
  swatchClass,
  visibleRows,
  type ClassifiedIssue,
  type RadarGroup,
  type RadarGroupMode,
  type RadarRepoSection,
  type RadarStatus,
  type RadarThresholds,
  type MilestoneView,
  type RadarCounts,
} from '@/lib/deliveryRadar'

const props = defineProps<{
  groups: RadarGroup[]
  milestoneViews: MilestoneView[]
  counts: RadarCounts
  viewMode: 'issues' | 'milestones'
  groupMode: RadarGroupMode
  statusFilter: RadarStatus | null
  query: string
  now: number
  thresholds: RadarThresholds
  /** Set false on the web to hide "Hide member" in the group context menu. */
  canHideMember?: boolean
  /**
   * Logins (lowercase) of people whose role is "tester". Controls the QA badge.
   * Pass `store.testers` from the desktop screen; leave unset (or `[]`) on web
   * where roles are unknown.
   */
  testerLogins?: string[]
  /**
   * Number of members currently hidden by the user's radar settings — shows
   * the "N hidden" chip. Only meaningful when `canHideMember` is true.
   */
  hiddenCount?: number
}>()

const emit = defineEmits<{
  'update:statusFilter': [s: RadarStatus | null]
  'open-issue': [url: string]
  'add-todo': [issue: ClassifiedIssue]
  'copy-link': [url: string]
  'hide-group': [groupKey: string | null]
  /** Right-click on an issue row — parent renders ContextMenu overlay. */
  'row-menu': [e: MouseEvent, issue: ClassifiedIssue]
  /** Right-click on a group row (only when canHideMember=true). */
  'group-menu': [e: MouseEvent, group: RadarGroup]
  /** Multiple GitHub links for a milestone — parent renders a context menu. */
  'milestone-link-menu': [e: MouseEvent, links: { htmlUrl: string; repo: string }[]]
  /** User clicked the "N hidden" chip to open member settings. */
  'manage-hidden': []
}>()

const { t } = useI18n()

// ── Expansion ────────────────────────────────────────────────────────────────
function groupId(g: RadarGroup): string {
  return g.key ?? '\u0000unassigned'
}
const expanded = ref<Set<string>>(new Set())
function toggleGroup(g: RadarGroup) {
  const next = new Set(expanded.value)
  const id = groupId(g)
  if (next.has(id)) next.delete(id)
  else next.add(id)
  expanded.value = next
}
const allExpanded = computed(() =>
  props.groups.length > 0 && props.groups.every((g) => expanded.value.has(groupId(g))),
)
function toggleAll() {
  expanded.value = allExpanded.value ? new Set() : new Set(props.groups.map(groupId))
}
const collapsed = ref<Set<string>>(new Set())
function treeId(g: RadarGroup, i: ClassifiedIssue): string {
  return `${groupId(g)}\u0001${i.key}`
}
function toggleChildren(g: RadarGroup, i: ClassifiedIssue) {
  const next = new Set(collapsed.value)
  const id = treeId(g, i)
  if (next.has(id)) next.delete(id)
  else next.add(id)
  collapsed.value = next
}
function sectionRows(g: RadarGroup, rows: RadarGroup['rows']) {
  return visibleRows(rows, (key) => collapsed.value.has(`${groupId(g)}\u0001${key}`))
}
const byRepo = ref((() => {
  try { return localStorage.getItem('devdy:radarByRepo') !== '0' } catch { return true }
})())
watch(byRepo, (v) => {
  try { localStorage.setItem('devdy:radarByRepo', v ? '1' : '0') } catch { /* best-effort */ }
})
const foldedRepos = ref<Set<string>>(new Set())
function repoId(g: RadarGroup, s: RadarRepoSection): string {
  return `${groupId(g)}\u0002${s.key}`
}
function toggleRepo(g: RadarGroup, s: RadarRepoSection) {
  const next = new Set(foldedRepos.value)
  const id = repoId(g, s)
  if (next.has(id)) next.delete(id)
  else next.add(id)
  foldedRepos.value = next
}
function groupSections(g: RadarGroup): { section: RadarRepoSection | null; rows: RadarGroup['rows'] }[] {
  const sections = byRepo.value ? sectionByRepo(g.rows) : []
  if (sections.length < 2) return [{ section: null, rows: g.rows }]
  return sections.map((section) => ({ section, rows: section.rows }))
}
function sectionHot(s: RadarRepoSection): RadarStatus[] {
  return HOT.filter((st) => s.counts[st] > 0)
}

// Open everything when filtering/searching.
watch([() => props.statusFilter, () => props.query], ([s, q]) => {
  if (s || q.trim()) {
    expanded.value = new Set(props.groups.map(groupId))
    collapsed.value = new Set()
    foldedRepos.value = new Set()
  }
})
watch(() => props.groupMode, () => {
  expanded.value = new Set()
  collapsed.value = new Set()
  foldedRepos.value = new Set()
})

// ── Status layout ─────────────────────────────────────────────────────────────
const COLUMNS: RadarStatus[] = ['overdue', 'due-soon', 'not-started', 'stale', 'no-deadline']
const HOT: RadarStatus[] = ['overdue', 'due-soon', 'not-started', 'stale']
const CALM: RadarStatus[] = ['no-deadline', 'on-track']
const GRID = 'grid grid-cols-[minmax(0,1fr)_repeat(5,24px)_32px_52px] @[40rem]/board:grid-cols-[minmax(140px,1fr)_repeat(5,minmax(56px,92px))_minmax(48px,68px)_minmax(64px,84px)] items-center gap-x-1'

function statusHint(s: RadarStatus): string {
  const days = s === 'due-soon' ? props.thresholds.dueSoonDays : props.thresholds.staleDays
  return t(`radar.statusHint.${s}`, { days })
}
function toggleStatus(s: RadarStatus) {
  emit('update:statusFilter', props.statusFilter === s ? null : s)
}

// ── Group helpers ─────────────────────────────────────────────────────────────
function groupLabel(g: RadarGroup): string {
  return g.key === null ? t('radar.unassigned') : g.label
}
function groupInitial(g: RadarGroup): string {
  return g.key === null ? '?' : (g.label.replace(/^[^\p{L}\p{N}]+/u, '')[0] ?? '?').toUpperCase()
}
function groupSeverity(g: RadarGroup): RadarStatus | null {
  return HOT.find((s) => g.counts[s] > 0) ?? null
}
function isTesterGroup(g: RadarGroup): boolean {
  return (
    props.groupMode === 'person' &&
    g.key !== null &&
    (props.testerLogins ?? []).includes(g.key.toLowerCase())
  )
}

// Issue people: co-assignees in person mode, all assignees in project mode.
function issuePeople(i: ClassifiedIssue, g: RadarGroup): string[] {
  if (props.groupMode === 'project') return i.assignees
  return g.key === null ? [] : i.assignees.filter((a) => a !== g.key)
}
</script>

<template>
  <div class="@container/board flex flex-col min-h-0">
    <!-- Mode B: milestones -->
    <RadarMilestoneView
      v-if="viewMode === 'milestones'"
      :views="milestoneViews"
      :now="now"
      :query="query"
      :due-soon-days="thresholds.dueSoonDays"
      :lag-pct="thresholds.milestoneLagPct"
      @open-issue="(i) => emit('open-issue', i.htmlUrl)"
      @row-menu="(e, i) => emit('row-menu', e, i)"
      @open-link="(url) => emit('open-issue', url)"
      @milestone-link-menu="(e, links) => emit('milestone-link-menu', e, links)"
    />

    <template v-else>
      <!-- Status strip -->
      <Card body-class="grid grid-cols-1 @[36rem]/board:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">
        <section v-for="(part, pi) in [HOT, CALM]" :key="pi" :class="pi === 1 ? 'border-t @[36rem]/board:border-t-0 @[36rem]/board:border-l border-border/60 bg-muted/30' : ''">
          <h3 class="px-3.5 pt-2 text-2xs font-semibold uppercase tracking-wider text-muted-foreground">
            {{ pi === 0 ? t('radar.needsAttention') : t('radar.fine') }}
          </h3>
          <div class="grid" :style="{ gridTemplateColumns: `repeat(${part.length}, minmax(0, 1fr))` }">
            <button
              v-for="s in part"
              :key="s"
              class="relative flex min-w-0 flex-col items-start gap-0.5 px-3.5 pt-1 pb-2.5 text-left transition-[background-color,opacity] hover:bg-accent/50"
              :class="[TONE_TEXT[s], statusFilter && statusFilter !== s ? 'opacity-45' : '']"
              :title="`${statusHint(s)} — ${t('radar.filterHint')}`"
              :aria-pressed="statusFilter === s"
              @click="toggleStatus(s)"
            >
              <span
                class="font-semibold leading-tight tabular-nums"
                :class="[pi === 0 ? 'text-2xl' : 'text-xl', counts[s] > 0 ? '' : 'text-subtle-foreground']"
              >{{ counts[s] }}</span>
              <span class="flex max-w-full items-center gap-1.5 text-xs text-muted-foreground">
                <span class="h-1.5 w-1.5 shrink-0 rounded-full" :class="TONE_BG[s]" />
                <span class="truncate">{{ t(`radar.status.${s}`) }}</span>
              </span>
              <span v-if="statusFilter === s" class="absolute inset-x-2.5 bottom-0 h-0.5 rounded-t" :class="TONE_BG[s]" />
            </button>
          </div>
        </section>
      </Card>

      <!-- Filter bar + controls -->
      <div class="flex items-center gap-2 min-h-6 text-xs text-muted-foreground">
        <template v-if="statusFilter">
          {{ t('radar.filtering') }}
          <span class="inline-flex items-center gap-1 rounded-full py-0.5 pl-2 pr-1 font-medium" :class="TONE_CHIP[statusFilter]">
            {{ t(`radar.status.${statusFilter}`) }}
            <button class="rounded-full p-0.5 hover:bg-foreground/10" :title="t('radar.clearFilter')" :aria-label="t('radar.clearFilter')" @click="emit('update:statusFilter', null)">
              <X class="h-3 w-3" :stroke-width="2" />
            </button>
          </span>
        </template>
        <span v-else-if="groups.length">
          {{ groupMode === 'person' ? t('radar.groupsByPerson', { n: groups.length }, groups.length) : t('radar.groupsByProject', { n: groups.length }, groups.length) }}
        </span>
        <button
          v-if="canHideMember && hiddenCount"
          class="inline-flex items-center gap-1 rounded-full border border-border/60 bg-muted py-0.5 pl-1.5 pr-2 font-medium text-muted-foreground hover:bg-accent/60 transition-colors"
          :title="t('radar.hiddenCount', { n: hiddenCount })"
          @click="emit('manage-hidden')"
        >
          <EyeOff class="h-3 w-3 shrink-0" :stroke-width="1.75" />
          {{ t('radar.hiddenCount', { n: hiddenCount }) }}
        </button>
        <div class="ml-auto flex items-center gap-3">
          <button
            v-if="groups.length"
            class="inline-flex items-center gap-1 rounded px-1 transition-colors"
            :class="byRepo ? 'text-foreground font-medium' : 'hover:text-foreground'"
            :aria-pressed="byRepo"
            :title="t('radar.byRepoHint')"
            @click="byRepo = !byRepo"
          >
            <BookMarked class="h-3 w-3" :class="byRepo ? 'text-primary' : ''" :stroke-width="1.75" />
            {{ t('radar.byRepo') }}
          </button>
          <button v-if="groups.length" class="font-medium text-primary hover:underline" @click="toggleAll">
            {{ allExpanded ? t('radar.collapseAll') : t('radar.expandAll') }}
          </button>
        </div>
      </div>

      <!-- Empty -->
      <div v-if="groups.length === 0" class="flex flex-col items-center justify-center min-h-60 text-center">
        <div class="flex h-12 w-12 items-center justify-center rounded-xl bg-muted mb-4">
          <SearchX class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
        </div>
        <p class="text-sm font-medium">{{ t('radar.nothingTitle') }}</p>
        <p class="text-xs text-muted-foreground mt-1">{{ t('radar.nothingHint') }}</p>
      </div>

      <!-- Rollup table -->
      <Card v-else body-class="text-xs">
        <div :class="GRID" class="pl-4 pr-3 h-8 border-b border-border/60 bg-muted/30 text-meta text-muted-foreground font-medium">
          <div class="truncate">{{ groupMode === 'person' ? t('radar.colPerson') : t('radar.colProject') }}</div>
          <div v-for="s in COLUMNS" :key="s" class="text-center truncate" :title="statusHint(s)">
            <span class="hidden @[40rem]/board:inline">{{ t(`radar.status.${s}`) }}</span>
            <span class="inline-block h-1.5 w-1.5 rounded-full @[40rem]/board:hidden" :class="TONE_BG[s]" :aria-label="t(`radar.status.${s}`)" />
          </div>
          <div class="text-center truncate" :title="t('radar.colTotal')">{{ t('radar.colTotal') }}</div>
          <div class="text-center truncate" :title="t('radar.colWorst')">{{ t('radar.colWorst') }}</div>
        </div>

        <div v-for="g in groups" :key="groupId(g)" class="border-b border-border/50 last:border-b-0">
          <button
            :class="GRID"
            class="relative w-full pl-4 pr-3 min-h-13 py-1.5 text-left hover:bg-accent/40 transition-colors"
            :aria-expanded="expanded.has(groupId(g))"
            @click="toggleGroup(g)"
            @contextmenu.prevent="canHideMember && groupMode === 'person' && emit('group-menu', $event, g)"
          >
            <span v-if="groupSeverity(g)" class="absolute left-0 inset-y-2 w-[3px] rounded-r" :class="TONE_BG[groupSeverity(g)!]" />
            <span class="flex items-center gap-2 min-w-0">
              <ChevronRight
                class="h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform"
                :class="{ 'rotate-90': expanded.has(groupId(g)) }"
                :stroke-width="2"
              />
              <span class="hidden h-6.5 w-6.5 shrink-0 items-center justify-center rounded-full bg-muted text-meta font-semibold text-muted-foreground @[40rem]/board:flex">
                {{ groupInitial(g) }}
              </span>
              <span class="flex min-w-0 flex-col">
                <span class="flex items-center gap-1.5 min-w-0">
                  <span class="truncate text-body font-semibold" :class="{ 'italic font-medium text-muted-foreground': g.key === null }">{{ groupLabel(g) }}</span>
                  <span
                    v-if="isTesterGroup(g)"
                    class="shrink-0 rounded border border-info/30 bg-info/15 px-1 text-2xs font-medium text-info"
                    :title="t('radar.testerHint')"
                  >{{ t('radar.tester') }}</span>
                </span>
                <span class="truncate text-meta text-muted-foreground" :title="g.related.join(', ')">{{ g.related.join(' · ') }}</span>
              </span>
            </span>
            <span v-for="s in COLUMNS" :key="s" class="text-center tabular-nums">
              <span v-if="g.counts[s] > 0" class="text-title font-semibold" :class="TONE_TEXT[s]">{{ g.counts[s] }}</span>
              <span v-else class="text-subtle-foreground">·</span>
            </span>
            <span class="text-center font-semibold tabular-nums">{{ g.total }}</span>
            <span class="text-center tabular-nums" :class="g.worstLateDays ? 'text-destructive font-semibold' : 'text-subtle-foreground'">
              {{ g.worstLateDays ? t('radar.nDays', { n: g.worstLateDays }, g.worstLateDays) : '–' }}
            </span>
          </button>

          <!-- Issues of the group -->
          <div v-if="expanded.has(groupId(g))" class="bg-muted/25 border-t border-border/40 pt-1 pb-1.5">
            <div :class="IGRID" class="pl-9 pr-3 py-1 text-2xs font-semibold uppercase tracking-wider text-muted-foreground">
              <span>{{ t('radar.colIssue') }}</span>
              <span class="hidden @[36rem]/board:block truncate">{{ t('radar.colBoardStatus') }}</span>
              <span class="truncate">{{ t('radar.colDeadline') }}</span>
              <span class="truncate text-right">{{ t('radar.colUpdated') }}</span>
            </div>
            <template v-for="{ section, rows } in groupSections(g)" :key="section?.key ?? 'all'">
              <button
                v-if="section"
                class="mx-1.5 mt-1.5 flex w-[calc(100%-0.75rem)] items-center gap-2 rounded-md px-2 py-1 text-left text-label hover:bg-accent/50"
                :aria-expanded="!foldedRepos.has(repoId(g, section))"
                @click="toggleRepo(g, section)"
              >
                <ChevronRight
                  class="h-3 w-3 shrink-0 text-muted-foreground transition-transform"
                  :class="{ 'rotate-90': !foldedRepos.has(repoId(g, section)) }"
                  :stroke-width="2"
                />
                <template v-if="groupMode === 'person'">
                  <span class="h-1.75 w-1.75 shrink-0 rounded-[2px]" :class="swatchClass(section.projectName)" />
                  <span class="shrink-0 font-medium text-muted-foreground">{{ section.projectName }}</span>
                  <span class="shrink-0 text-subtle-foreground">/</span>
                </template>
                <BookMarked v-else class="h-3 w-3 shrink-0 text-muted-foreground" :stroke-width="1.75" />
                <span class="truncate font-mono text-label font-semibold text-foreground">{{ section.repo }}</span>
                <span class="shrink-0 rounded-full bg-muted px-1.5 text-2xs font-medium tabular-nums text-muted-foreground">{{ section.total }}</span>
                <span class="ml-auto flex shrink-0 items-center gap-2.5 tabular-nums">
                  <span
                    v-for="st in sectionHot(section)"
                    :key="st"
                    class="flex items-center gap-1 text-meta font-semibold"
                    :class="TONE_TEXT[st]"
                    :title="t(`radar.status.${st}`)"
                  >
                    <span class="h-1.5 w-1.5 rounded-full" :class="TONE_BG[st]" />{{ section.counts[st] }}
                  </span>
                </span>
              </button>
              <div v-if="!section || !foldedRepos.has(repoId(g, section))" class="divide-y divide-border/40" :class="{ 'ml-3 border-l border-border/50': section }">
                <RadarIssueRow
                  v-for="{ issue: i, depth, hasChildren, hidden } in sectionRows(g, rows)"
                  :key="i.key"
                  :issue="i"
                  :depth="depth"
                  :has-children="hasChildren"
                  :hidden="hidden"
                  :now="now"
                  :show-repo="!section || section.repo !== i.repo"
                  :show-project="groupMode === 'person' && (!section || section.projectId !== i.projectId)"
                  :people="issuePeople(i, g)"
                  :co-assigned="groupMode === 'person'"
                  :show-unassigned="groupMode === 'project'"
                  @toggle-children="toggleChildren(g, i)"
                  @open="emit('open-issue', i.htmlUrl)"
                  @menu="emit('row-menu', $event, i)"
                />
              </div>
            </template>
          </div>
        </div>
      </Card>
    </template>

  </div>
</template>
