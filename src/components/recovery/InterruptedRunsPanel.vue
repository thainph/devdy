<script setup lang="ts">
// The recovery list and its actions, props only — shared by the desktop's
// startup dialog (InterruptedRunsDialog) and the Remote Control web client
// (WebInterruptedRuns, phone sheet and ≥1024px modal), which each feed it rows
// and carry out what it emits. Lists the interrupted sessions by project, a
// conductor with its workers nested; the ticked selection is local UI state
// (a conductor's box drives its workers', see lib/interruptedRuns).
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { GitBranch } from 'lucide-vue-next'
import { Button, Checkbox } from '@/components/ui'
import { formatRunTimestamp, shortModelId } from '@/lib/runDisplay'
import {
  checkState,
  groupInterrupted,
  selectionToSend,
  toggleRun,
  workerLocked,
  type InterruptedRun,
} from '@/lib/interruptedRuns'

const props = defineProps<{
  rows: InterruptedRun[]
  /** An action is in flight: everything is disabled. */
  busy: boolean
}>()

const emit = defineEmits<{
  /** Resume these ids (a conductor brings its workers on the backend). */
  resume: [runIds: string[]]
  /** Dismiss these ids (marked cancelled). */
  dismiss: [runIds: string[]]
  /** Close without deciding: the runs stay interrupted. */
  later: []
}>()

const { t } = useI18n()

const groups = computed(() => groupInterrupted(props.rows))
const selected = ref<Set<string>>(new Set())
const toSend = computed(() => selectionToSend(props.rows, selected.value))
const allIds = computed(() => selectionToSend(props.rows, new Set(props.rows.map((r) => r.run_id))))
const hasConductor = computed(() => groups.value.some((g) => g.items.some((i) => i.workers.length > 0)))

// Rows that leave drop out of the selection; rows that arrive (a first load, a
// live push) start ticked when resumable — once, so an untick sticks.
const seen = new Set<string>()
watch(
  () => props.rows,
  (rows) => {
    const ids = new Set(rows.map((r) => r.run_id))
    const next = new Set([...selected.value].filter((id) => ids.has(id)))
    for (const r of rows) {
      if (seen.has(r.run_id)) continue
      seen.add(r.run_id)
      if (r.resumable) next.add(r.run_id)
    }
    selected.value = next
  },
  { immediate: true },
)

function label(r: InterruptedRun): string {
  if (r.title?.trim()) return r.title.trim()
  if (r.run_type === 'session') return t('run.labelSession')
  return `${r.run_type === 'analyze_issue' ? t('run.labelIssue') : t('run.labelPr')} #${r.ref_number ?? ''}`
}

function meta(r: InterruptedRun): string {
  const bits: string[] = [r.engine === 'codex' ? 'Codex' : 'Claude']
  if (r.model) bits.push(shortModelId(r.model))
  if (r.interrupted_at) bits.push(formatRunTimestamp(r.interrupted_at))
  if (r.git) {
    bits.push(r.git.changed || r.git.untracked ? t('recovery.git', { changed: r.git.changed, untracked: r.git.untracked }) : t('recovery.gitClean'))
  }
  return bits.join(' · ')
}

function worktreeName(r: InterruptedRun): string | null {
  return r.worktree_path ? (r.worktree_path.split('/').filter(Boolean).pop() ?? null) : null
}

function toggle(r: InterruptedRun, on: boolean) {
  selected.value = toggleRun(props.rows, selected.value, r.run_id, on)
}
</script>

<template>
  <div class="interrupted-runs flex min-h-0 flex-col">
    <div class="min-h-0 flex-1 space-y-4 overflow-y-auto px-4 py-4">
      <p class="text-xs text-muted-foreground">{{ t('recovery.message') }}</p>
      <div v-for="g in groups" :key="g.projectId" class="space-y-1.5">
        <p class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ g.projectName }}</p>
        <ul class="rounded-md border border-border divide-y divide-border/60">
          <li v-for="item in g.items" :key="item.run.run_id" class="py-1.5" :data-run-id="item.run.run_id">
            <div class="flex items-start gap-2 px-2.5">
              <Checkbox
                :model-value="checkState(item, selected)"
                :disabled="busy"
                class="min-w-0 flex-1"
                @update:model-value="toggle(item.run, $event)"
              >
                <span class="flex min-w-0 items-center gap-1.5">
                  <span class="truncate text-xs font-medium text-foreground">{{ label(item.run) }}</span>
                  <span v-if="item.workers.length" class="shrink-0 text-meta text-muted-foreground">
                    · {{ t('recovery.workers', { n: item.workers.length }, item.workers.length) }}
                  </span>
                </span>
                <span class="mt-0.5 flex min-w-0 flex-wrap items-center gap-x-1.5 text-meta text-subtle-foreground">
                  <span>{{ meta(item.run) }}</span>
                  <span v-if="worktreeName(item.run)" class="inline-flex items-center gap-0.5">
                    <GitBranch class="h-3 w-3" :stroke-width="1.75" />{{ worktreeName(item.run) }}
                  </span>
                </span>
              </Checkbox>
              <span v-if="!item.run.resumable" class="shrink-0 text-meta text-warning">{{ t('recovery.notResumable') }}</span>
            </div>
            <ul v-if="item.workers.length" class="mt-1 ml-8 space-y-1 border-l border-border/60 pl-3">
              <li v-for="w in item.workers" :key="w.run_id" class="flex items-start gap-2 pr-2.5" :data-run-id="w.run_id">
                <Checkbox
                  :model-value="selected.has(w.run_id)"
                  :disabled="busy || workerLocked(w, selected)"
                  class="min-w-0 flex-1"
                  @update:model-value="toggle(w, $event)"
                >
                  <span class="block truncate text-xs text-foreground">{{ label(w) }}</span>
                  <span class="block truncate text-meta text-subtle-foreground">{{ meta(w) }}</span>
                </Checkbox>
                <span v-if="!w.resumable" class="shrink-0 text-meta text-warning">{{ t('recovery.notResumable') }}</span>
              </li>
            </ul>
          </li>
        </ul>
      </div>
      <p v-if="hasConductor" class="text-meta text-muted-foreground">{{ t('recovery.conductorHint') }}</p>
    </div>
    <div class="flex shrink-0 flex-wrap items-center justify-end gap-2 border-t border-border px-4 py-3">
      <Button variant="ghost" :disabled="busy" class="mr-auto" @click="emit('later')">{{ t('recovery.later') }}</Button>
      <Button variant="outline" :disabled="busy || !toSend.length" :title="t('recovery.dismissHint')" @click="emit('dismiss', toSend)">
        {{ t('recovery.dismiss') }}
      </Button>
      <Button variant="outline" :disabled="busy || !toSend.length" @click="emit('resume', toSend)">
        {{ t('recovery.resumeSelected') }}
      </Button>
      <Button variant="primary" :disabled="busy || !allIds.length" @click="emit('resume', allIds)">{{ t('recovery.resumeAll') }}</Button>
    </div>
  </div>
</template>
