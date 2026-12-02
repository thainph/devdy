<script setup lang="ts">
/**
 * C7 — Delivery Radar (read-only).
 *
 * Shows the saved MilestoneBoard snapshots sent by the Host via `radar_list`.
 * Each snapshot covers one project; milestones expand to show open issues.
 * Tap an issue or a milestone link → open on GitHub/GitLab in a new tab.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  AlertTriangle, ExternalLink, Loader2, RefreshCw, ChevronDown, ChevronRight,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import type { RadarSnapshotWire } from '../protocol'

const props = defineProps<{
  snapshots: RadarSnapshotWire[]
  loading: boolean
  error: string | null
  fetchedAt: number | null
}>()

const emit = defineEmits<{
  refresh: []
  retry: []
}>()

const { t } = useI18n()

// ── Board parsing ────────────────────────────────────────────────────────────

interface ParsedIssue {
  title: string
  htmlUrl: string
  repo: string
  number: number
  state: string | null
  deadline: string | null
  status: string | null
}

interface ParsedMilestone {
  title: string
  dueOn: string | null
  openCount: number
  closedCount: number
  countsKnown: boolean
  noMilestone: boolean
  closedAt: string | null
  htmlUrl: string | null
  issues: ParsedIssue[]
}

interface ParsedSnapshot {
  projectId: string
  savedAt: number
  milestones: ParsedMilestone[]
}

function parseMilestone(m: Record<string, unknown>): ParsedMilestone {
  const issues = Array.isArray(m.issues)
    ? (m.issues as Record<string, unknown>[]).map((i) => ({
        title: String(i.title ?? ''),
        htmlUrl: String(i.htmlUrl ?? ''),
        repo: String(i.repo ?? ''),
        number: Number(i.number ?? 0),
        state: i.state != null ? String(i.state) : null,
        deadline: i.deadline != null ? String(i.deadline) : null,
        status: i.status != null ? String(i.status) : null,
      }))
    : []

  const links = Array.isArray(m.links) ? (m.links as Record<string, unknown>[]) : []
  const firstLink = links[0]
  const htmlUrl = firstLink?.htmlUrl != null ? String(firstLink.htmlUrl) : null

  return {
    title: String(m.title ?? ''),
    dueOn: m.dueOn != null ? String(m.dueOn) : null,
    openCount: Number(m.openCount ?? 0),
    closedCount: Number(m.closedCount ?? 0),
    countsKnown: Boolean(m.countsKnown),
    noMilestone: Boolean(m.noMilestone),
    closedAt: m.closedAt != null ? String(m.closedAt) : null,
    htmlUrl,
    issues,
  }
}

function parseSnapshot(s: RadarSnapshotWire): ParsedSnapshot {
  const board = s.board as Record<string, unknown> | null
  const rawMilestones = Array.isArray(board?.milestones)
    ? (board!.milestones as Record<string, unknown>[])
    : []
  return {
    projectId: s.projectId,
    savedAt: s.savedAt,
    milestones: rawMilestones.map(parseMilestone),
  }
}

const parsed = computed<ParsedSnapshot[]>(() => props.snapshots.map(parseSnapshot))

// ── Expand/collapse ──────────────────────────────────────────────────────────

const expanded = ref<Set<string>>(new Set())

function milestoneKey(snapshotIdx: number, milestoneTitle: string): string {
  return `${snapshotIdx}::${milestoneTitle}`
}

function toggle(key: string): void {
  if (expanded.value.has(key)) {
    expanded.value.delete(key)
  } else {
    expanded.value.add(key)
  }
  // Trigger reactivity on Set by replacing the ref.
  expanded.value = new Set(expanded.value)
}

// ── Health badge ─────────────────────────────────────────────────────────────

function healthClass(m: ParsedMilestone): string {
  if (m.closedAt) return 'bg-success/15 text-success'
  if (!m.dueOn) return 'bg-secondary text-muted-foreground'
  const daysLeft = Math.ceil(
    (new Date(m.dueOn).getTime() - Date.now()) / 86400000,
  )
  if (daysLeft < 0) return 'bg-destructive/15 text-destructive'
  if (daysLeft <= 7) return 'bg-warning/15 text-warning'
  return 'bg-secondary text-muted-foreground'
}

function healthLabel(m: ParsedMilestone): string {
  if (m.closedAt) return 'done'
  if (!m.dueOn) return 'no due'
  const daysLeft = Math.ceil(
    (new Date(m.dueOn).getTime() - Date.now()) / 86400000,
  )
  if (daysLeft < 0) return `${-daysLeft}d late`
  if (daysLeft === 0) return 'due today'
  return `${daysLeft}d left`
}

function formatDate(iso: string | null): string {
  if (!iso) return ''
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(iso)
  if (!m) return iso
  return `${m[3]}/${m[2]}/${m[1]}`
}

function relativeTime(ms: number): string {
  const diff = Date.now() - ms
  if (diff < 60_000) return 'just now'
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)}m ago`
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)}h ago`
  return `${Math.floor(diff / 86_400_000)}d ago`
}

function openUrl(url: string): void {
  if (/^https:\/\//.test(url)) window.open(url, '_blank', 'noopener')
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
        :disabled="loading"
        :title="t('controller.radar.refresh')"
        :aria-label="t('controller.radar.refresh')"
        @click="emit('refresh')"
      >
        <RefreshCw class="h-3.5 w-3.5" :class="loading && 'animate-spin'" :stroke-width="2" />
      </Button>
    </div>

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-6 space-y-4">
      <!-- Error / retry -->
      <div v-if="error && !snapshots.length" class="flex flex-col items-center gap-3 py-10 text-sm text-subtle-foreground">
        <AlertTriangle class="h-6 w-6 text-warning" :stroke-width="1.5" />
        {{ t('controller.data.loadFailed') }}
        <Button variant="outline" @click="emit('retry')">{{ t('controller.radar.retry') }}</Button>
      </div>

      <!-- Empty -->
      <div v-else-if="!loading && !snapshots.length" class="py-10 text-center space-y-2">
        <p class="text-sm text-subtle-foreground">{{ t('controller.radar.empty') }}</p>
        <p class="text-xs text-muted-foreground">{{ t('controller.radar.emptyBody') }}</p>
      </div>

      <!-- Snapshots -->
      <template v-else>
        <div
          v-for="(snap, si) in parsed"
          :key="snap.projectId"
          class="ui-card overflow-hidden rounded-xl border border-border bg-card"
        >
          <!-- Snapshot header -->
          <div class="flex items-center gap-2 border-b border-border/60 px-3 py-2 text-xs text-muted-foreground">
            <span class="flex-1 truncate font-medium text-foreground">{{ snap.projectId }}</span>
            <span>{{ relativeTime(snap.savedAt) }}</span>
          </div>

          <!-- Milestones -->
          <div
            v-for="m in snap.milestones.filter((ms) => !ms.noMilestone)"
            :key="m.title"
            class="border-b border-border/40 last:border-b-0"
          >
            <!-- Milestone row -->
            <button
              type="button"
              class="flex w-full items-center gap-2 px-3 py-2.5 text-left hover:bg-accent/40 transition-colors cursor-pointer"
              @click="toggle(milestoneKey(si, m.title))"
            >
              <component
                :is="expanded.has(milestoneKey(si, m.title)) ? ChevronDown : ChevronRight"
                class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
                :stroke-width="2"
              />
              <span class="min-w-0 flex-1">
                <span class="text-sm font-medium">{{ m.title }}</span>
                <span v-if="m.dueOn" class="ml-2 text-xs text-muted-foreground">{{ formatDate(m.dueOn) }}</span>
              </span>
              <!-- Health badge -->
              <span
                class="shrink-0 rounded-full px-2 py-0.5 text-2xs font-medium"
                :class="healthClass(m)"
              >
                {{ healthLabel(m) }}
              </span>
              <!-- Open / closed counts -->
              <span class="shrink-0 text-xs text-muted-foreground tabular-nums">
                {{ m.openCount }} {{ t('controller.radar.open') }}
              </span>
              <!-- External link to milestone on GitHub -->
              <button
                v-if="m.htmlUrl"
                type="button"
                class="shrink-0 p-0.5 rounded text-muted-foreground hover:text-foreground transition-colors cursor-pointer"
                :title="t('controller.radar.openIssue')"
                @click.stop="openUrl(m.htmlUrl!)"
              >
                <ExternalLink class="h-3.5 w-3.5" :stroke-width="2" />
              </button>
            </button>

            <!-- Issue rows (expanded) -->
            <div
              v-if="expanded.has(milestoneKey(si, m.title))"
              class="bg-muted/30"
            >
              <div
                v-for="issue in m.issues.filter((i) => i.state !== 'CLOSED')"
                :key="`${issue.repo}#${issue.number}`"
                class="flex items-start gap-2 border-t border-border/30 px-3 py-2 cursor-pointer hover:bg-accent/40 transition-colors"
                @click="openUrl(issue.htmlUrl)"
              >
                <span class="mt-0.5 shrink-0 text-xs text-muted-foreground tabular-nums">
                  #{{ issue.number }}
                </span>
                <span class="min-w-0 flex-1 text-xs leading-relaxed">{{ issue.title }}</span>
                <ExternalLink
                  v-if="issue.htmlUrl"
                  class="mt-0.5 h-3 w-3 shrink-0 text-muted-foreground"
                  :stroke-width="2"
                />
              </div>
              <p
                v-if="!m.issues.filter((i) => i.state !== 'CLOSED').length"
                class="px-3 py-2 text-center text-xs text-muted-foreground border-t border-border/30"
              >
                {{ t('controller.radar.empty') }}
              </p>
            </div>
          </div>
        </div>
      </template>
    </main>
  </div>
</template>
