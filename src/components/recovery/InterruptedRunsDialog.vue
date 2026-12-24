<script setup lang="ts">
// Startup prompt (main window, once per launch): sessions the previous app
// session left mid-turn (crash, power loss, force quit) are `interrupted`.
// Lists them by project — a conductor with its workers nested — and offers to
// resume the ticked ones, resume all, or dismiss the ticked ones. Never resumes
// on its own; closing it ("Decide later") leaves them interrupted (History
// keeps the badge and a Resume action).
import { computed, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { GitBranch, PowerOff } from 'lucide-vue-next'
import { Button, Checkbox, Modal } from '@/components/ui'
import { useToast } from '@/composables/useToast'
import { claimInterruptedPrompt, useInterruptedRunsStore } from '@/stores/interruptedRuns'
import { formatRunTimestamp, shortModelId } from '@/lib/runDisplay'
import {
  checkState,
  defaultSelection,
  groupInterrupted,
  selectionToSend,
  summarizeReport,
  toggleRun,
  workerLocked,
  type InterruptedRun,
} from '@/lib/interruptedRuns'

const { t } = useI18n()
const { toast } = useToast()
const store = useInterruptedRunsStore()

const open = ref(false)
const busy = ref(false)
// Frozen at prompt time (plus removals): the list must not reshuffle under the cursor.
const rows = computed(() => store.rows)
const groups = computed(() => groupInterrupted(rows.value))
const selected = ref<Set<string>>(new Set())
const toSend = computed(() => selectionToSend(rows.value, selected.value))

onMounted(async () => {
  if (!claimInterruptedPrompt()) return
  try {
    const list = await store.load()
    if (!list.length) return
    selected.value = defaultSelection(list)
    open.value = true
  } catch {
    // Outside the Tauri shell (browser dev), or the DB isn't ready: no prompt.
  }
})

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
  selected.value = toggleRun(rows.value, selected.value, r.run_id, on)
}

function closeIfEmpty() {
  if (!store.rows.length) open.value = false
}

async function resume(ids: string[]) {
  if (!ids.length || busy.value) return
  busy.value = true
  try {
    const report = await store.resume(ids)
    const s = summarizeReport(report)
    if (s.resumed) toast.success(t('recovery.toast.resumed', { n: s.resumed }, s.resumed))
    const notDone = s.failed + s.not_resumable + s.cap_reached
    if (notDone) {
      const firstError = report.results.find((r) => r.outcome === 'failed' && r.error)?.error
      toast.error(firstError ? `${t('recovery.toast.partial', { n: notDone })}: ${firstError}` : t('recovery.toast.partial', { n: notDone }))
    }
    const left = new Set(store.rows.map((r) => r.run_id))
    selected.value = new Set([...selected.value].filter((id) => left.has(id)))
    // Resumed or not, the user has decided for this batch.
    open.value = notDone > 0 && store.rows.length > 0
  } catch (e) {
    toast.error(String(e))
  } finally {
    busy.value = false
  }
}

async function dismiss() {
  if (!toSend.value.length || busy.value) return
  busy.value = true
  try {
    const dismissed = await store.dismiss(toSend.value)
    toast.success(t('recovery.toast.dismissed', { n: dismissed.length }, dismissed.length))
    const left = new Set(store.rows.map((r) => r.run_id))
    selected.value = new Set([...selected.value].filter((id) => left.has(id)))
    closeIfEmpty()
  } catch (e) {
    toast.error(String(e))
  } finally {
    busy.value = false
  }
}

const allIds = computed(() => selectionToSend(rows.value, new Set(rows.value.map((r) => r.run_id))))
const hasConductor = computed(() => groups.value.some((g) => g.items.some((i) => i.workers.length > 0)))
</script>

<template>
  <Modal :open="open" size="lg" scroll-body :dismiss-on-overlay="false" @close="open = false">
    <template #header>
      <PowerOff class="h-4 w-4 shrink-0 text-warning" :stroke-width="1.75" />
      <h3 class="text-sm font-semibold flex-1">
        {{ t('recovery.title', { n: rows.length }, rows.length) }}
      </h3>
    </template>
    <div class="space-y-4 px-4 py-4">
      <p class="text-xs text-muted-foreground">{{ t('recovery.message') }}</p>
      <div v-for="g in groups" :key="g.projectId" class="space-y-1.5">
        <p class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ g.projectName }}</p>
        <ul class="rounded-md border border-border divide-y divide-border/60">
          <li v-for="item in g.items" :key="item.run.run_id" class="py-1.5">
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
              <li v-for="w in item.workers" :key="w.run_id" class="flex items-start gap-2 pr-2.5">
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
    <template #footer>
      <Button variant="ghost" :disabled="busy" class="mr-auto" @click="open = false">{{ t('recovery.later') }}</Button>
      <Button variant="outline" :disabled="busy || !toSend.length" :title="t('recovery.dismissHint')" @click="dismiss">
        {{ t('recovery.dismiss') }}
      </Button>
      <Button variant="outline" :disabled="busy || !toSend.length" @click="resume(toSend)">
        {{ t('recovery.resumeSelected') }}
      </Button>
      <Button variant="primary" :disabled="busy || !allIds.length" @click="resume(allIds)">{{ t('recovery.resumeAll') }}</Button>
    </template>
  </Modal>
</template>
