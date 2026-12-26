<script setup lang="ts">
// Settings → Storage: what Devdy keeps on disk by group, the run-log retention, and the
// cleanups (each behind a confirm dialog stating files and bytes). Measuring runs in the
// background in Rust (`storage_scan`); every cleanup is recomputed and scope-checked there
// (`storage_clean`), never taken from this screen's numbers.
import { computed, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Database, FolderGit2, HardDrive, Loader2, RefreshCw, ScrollText } from 'lucide-vue-next'
import { AppSelect, Badge, Button, Card, Skeleton } from '@/components/ui'
import { invoke } from '@/lib/tauri'
import { formatBytes } from '@/lib/engines'
import {
  cleanErrorCode, cleanPreview, ignoredSummary, reclaimable, reportTotal,
  ORPHAN_MIN_AGE_DAYS, RETENTION_OPTIONS, RETENTION_SETTING,
  type AbandonedWorktree, type CleanTarget, type StorageReport, type Usage,
} from '@/lib/storage'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'

const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()

const report = ref<StorageReport | null>(null)
const scanning = ref(false)
const scanError = ref(false)
/** Key of the cleanup in progress (one at a time). */
const busy = ref<string | null>(null)

async function scan() {
  if (scanning.value) return
  scanning.value = true
  scanError.value = false
  try {
    report.value = await invoke<StorageReport>('storage_scan')
  } catch {
    scanError.value = true
  } finally {
    scanning.value = false
  }
}
onMounted(scan)

const total = computed(() => (report.value ? reportTotal(report.value) : null))
const freeable = computed(() => (report.value ? reclaimable(report.value) : null))

const size = (u: Usage) => formatBytes(u.bytes)
const files = (u: Usage) => t('storage.files', { count: u.files })

function targetKey(target: CleanTarget): string {
  return JSON.stringify(target)
}

async function clean(target: CleanTarget, title: string, message: string) {
  if (!report.value || busy.value) return
  if (!(await confirm({ title, message, confirmLabel: t('storage.confirm.action'), cancelLabel: t('common.cancel'), variant: 'destructive' }))) return
  busy.value = targetKey(target)
  try {
    const freed = await invoke<Usage>('storage_clean', { target })
    toast.success(t('storage.cleaned', { size: size(freed), files: freed.files }))
  } catch (e) {
    toast.error(t(`storage.errors.${cleanErrorCode(e)}`))
  } finally {
    busy.value = null
    void scan()
  }
}

function cleanGroup(target: CleanTarget, groupLabel: string) {
  if (!report.value) return
  const u = cleanPreview(report.value, target)
  let message = t('storage.confirm.message', { files: u.files, size: size(u) })
  if (target.kind === 'run_logs') message += `\n${t('storage.confirm.runLogsNote', { days: ORPHAN_MIN_AGE_DAYS })}`
  void clean(target, t('storage.confirm.title', { group: groupLabel }), message)
}

function cleanArtifacts(w: AbandonedWorktree) {
  void clean(
    { kind: 'worktree_artifacts', path: w.path },
    t('storage.confirm.artifactsTitle', { name: w.name }),
    t('storage.confirm.artifactsMessage', { files: w.artifacts.files, size: size(w.artifacts) }),
  )
}

function deleteWorktree(w: AbandonedWorktree) {
  void clean(
    { kind: 'worktree_delete', path: w.path },
    t('storage.confirm.worktreeDeleteTitle', { name: w.name }),
    t('storage.confirm.worktreeDeleteMessage', { files: w.usage.files, size: size(w.usage) }),
  )
}

function isBusy(target: CleanTarget) {
  return busy.value === targetKey(target)
}

// ── retention ──
const retentionOptions = computed(() =>
  RETENTION_OPTIONS.map((n) => ({ value: String(n), label: n === 0 ? t('storage.retention.off') : t('storage.retention.days', { n }) })),
)
const retention = computed({
  get: () => String(report.value?.retentionDays ?? ''),
  set: (v: string) => void saveRetention(v),
})
async function saveRetention(v: string) {
  try {
    await invoke('update_setting', { key: RETENTION_SETTING, value: v })
    if (report.value) report.value.retentionDays = Number(v)
    void scan()
  } catch {
    toast.error(t('storage.errors.other'))
  }
}

// ── simple app-data groups ──
const appDataGroups = computed(() => {
  const r = report.value
  if (!r) return []
  return [
    { target: { kind: 'app_logs' } as CleanTarget, label: t('storage.groups.appLogs'), hint: t('storage.groups.appLogsHint'), group: r.appLogs },
    { target: { kind: 'db_backups' } as CleanTarget, label: t('storage.groups.dbBackups'), hint: t('storage.groups.dbBackupsHint'), group: r.dbBackups },
    { target: { kind: 'legacy_backups' } as CleanTarget, label: t('storage.groups.legacyBackups'), hint: t('storage.groups.legacyBackupsHint'), group: r.legacyBackups },
  ]
})

const managedGroups = computed(() => {
  const r = report.value
  if (!r) return []
  return [
    { label: t('storage.groups.claudeTranscripts'), hint: t('storage.groups.claudeTranscriptsHint'), usage: r.claudeTranscripts },
    { label: t('storage.groups.codexAccounts'), hint: t('storage.groups.codexAccountsHint'), usage: r.codexAccounts },
    { label: t('storage.groups.engines'), hint: '~/.devdy/engines', usage: r.engines },
    { label: t('storage.groups.tools'), hint: 'tools', usage: r.tools },
  ]
})

const syncBackupTotal = computed<Usage>(() =>
  report.value ? cleanPreview(report.value, { kind: 'sync_backup' }) : { bytes: 0, files: 0 },
)
const runLogsCleanable = computed<Usage>(() =>
  report.value ? cleanPreview(report.value, { kind: 'run_logs' }) : { bytes: 0, files: 0 },
)

function worktreeState(w: AbandonedWorktree): { tone: 'warning' | 'neutral' | 'success'; text: string } {
  if (w.deleteBlocker === 'standalone_repo') return { tone: 'warning', text: t('storage.worktree.standalone') }
  if (w.deleteBlocker === 'ignored_files') return { tone: 'warning', text: t('storage.worktree.ignoredFiles', { files: ignoredSummary(w.git) }) }
  if (w.deleteBlocker === 'uncommitted_changes') return { tone: 'warning', text: t('storage.worktree.dirty') }
  if (w.deleteBlocker === 'unique_commits') return { tone: 'warning', text: t('storage.worktree.uniqueCommits', { n: w.git.uniqueCommits ?? 0 }) }
  if (w.deleteBlocker === 'cannot_verify') return { tone: 'neutral', text: t('storage.worktree.unknown') }
  return { tone: 'success', text: t('storage.worktree.clean') }
}
</script>

<template>
  <div class="space-y-4">
    <!-- Summary + refresh -->
    <div class="flex flex-wrap items-start justify-between gap-2">
      <div class="min-w-0 space-y-1">
        <p class="text-meta text-muted-foreground leading-relaxed">{{ t('storage.intro') }}</p>
        <p v-if="total && freeable" class="text-xs font-medium">
          {{ t('storage.total', { size: formatBytes(total.bytes), reclaimable: formatBytes(freeable.bytes) }) }}
        </p>
      </div>
      <Button size="xs" variant="outline" :disabled="scanning" data-testid="storage-refresh" @click="scan">
        <Loader2 v-if="scanning" class="h-3 w-3 animate-spin" :stroke-width="2" />
        <RefreshCw v-else class="h-3 w-3" :stroke-width="2" />
        {{ scanning ? t('storage.scanning') : t('storage.refresh') }}
      </Button>
    </div>

    <p v-if="scanError" class="text-meta text-destructive">{{ t('storage.scanFailed') }}</p>

    <div v-if="!report && scanning" class="space-y-4">
      <Skeleton v-for="i in 3" :key="i" class="h-28 w-full rounded-lg" />
    </div>

    <template v-if="report">
      <!-- Run logs (per project) + retention -->
      <Card body-class="p-4 space-y-3">
        <template #header>
          <ScrollText class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
          <span class="text-xs font-semibold">{{ t('storage.groups.runLogs') }}</span>
          <Button
            size="xs"
            variant="outline"
            class="ml-auto"
            :disabled="!!busy || runLogsCleanable.files === 0"
            @click="cleanGroup({ kind: 'run_logs' }, t('storage.groups.runLogs'))"
          >
            <Loader2 v-if="isBusy({ kind: 'run_logs' })" class="h-3 w-3 animate-spin" :stroke-width="2" />
            {{ runLogsCleanable.files ? `${t('storage.clean')} · ${size(runLogsCleanable)}` : t('storage.nothingToClean') }}
          </Button>
        </template>
        <p class="text-meta text-muted-foreground leading-relaxed">{{ t('storage.groups.runLogsHint', { days: ORPHAN_MIN_AGE_DAYS }) }}</p>
        <div class="space-y-1.5">
          <div class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('storage.retention.label') }}</div>
          <AppSelect v-model="retention" size="sm" :options="retentionOptions" />
          <p class="text-meta text-muted-foreground">{{ t('storage.retention.hint') }}</p>
        </div>
        <div v-if="report.runLogs.length" class="divide-y divide-border/50 rounded-lg border border-border">
          <div v-for="p in report.runLogs" :key="p.projectId" class="flex items-center gap-3 px-3 py-2">
            <div class="min-w-0 flex-1">
              <div class="truncate text-xs font-medium">{{ p.projectName }}</div>
              <div class="text-meta text-muted-foreground">{{ size(p.total) }} · {{ files(p.total) }}</div>
            </div>
            <Button
              size="xs"
              variant="ghost"
              :disabled="!!busy || p.cleanable.files === 0"
              @click="cleanGroup({ kind: 'run_logs', projectId: p.projectId }, `${t('storage.groups.runLogs')} · ${p.projectName}`)"
            >
              <Loader2 v-if="isBusy({ kind: 'run_logs', projectId: p.projectId })" class="h-3 w-3 animate-spin" :stroke-width="2" />
              {{ p.cleanable.files ? `${t('storage.clean')} · ${size(p.cleanable)}` : t('storage.nothingToClean') }}
            </Button>
          </div>
        </div>
      </Card>

      <!-- Abandoned worktrees -->
      <Card body-class="p-4 space-y-3">
        <template #header>
          <FolderGit2 class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
          <span class="text-xs font-semibold">{{ t('storage.groups.worktrees') }}</span>
          <span v-if="report.worktrees.length" class="ml-auto text-meta text-muted-foreground">
            {{ size({ bytes: report.worktrees.reduce((a, w) => a + w.usage.bytes, 0), files: 0 }) }}
          </span>
        </template>
        <p class="text-meta text-muted-foreground leading-relaxed">{{ t('storage.groups.worktreesHint') }}</p>
        <p v-if="!report.worktrees.length" class="text-meta text-subtle-foreground">{{ t('storage.groups.worktreesNone') }}</p>
        <div v-else class="divide-y divide-border/50 rounded-lg border border-border">
          <div v-for="w in report.worktrees" :key="w.path" class="space-y-1.5 px-3 py-2.5" data-testid="storage-worktree">
            <div class="flex items-baseline gap-2">
              <span class="truncate text-xs font-medium" :title="w.path">{{ w.name }}</span>
              <span class="truncate text-meta text-muted-foreground">{{ w.projectName }}</span>
              <span class="ml-auto shrink-0 text-xs tabular-nums">{{ size(w.usage) }}</span>
            </div>
            <div class="flex flex-wrap items-center gap-1.5 text-meta text-muted-foreground">
              <Badge size="xs" :tone="worktreeState(w).tone">{{ worktreeState(w).text }}</Badge>
              <span v-if="w.git.branch" class="font-mono text-caption">{{ t('storage.worktree.branch', { branch: w.git.branch }) }}</span>
              <span v-if="w.artifacts.files">· {{ t('storage.worktree.artifacts', { size: size(w.artifacts) }) }}</span>
            </div>
            <p v-if="w.git.branch && w.git.branchOnlyCommits" class="text-meta text-muted-foreground">
              {{ t('storage.worktree.branchKeeps', { n: w.git.branchOnlyCommits, branch: w.git.branch }) }}
            </p>
            <p v-if="w.artifactsSkipped" class="text-meta text-muted-foreground">
              {{ t('storage.worktree.artifactsSkipped', { n: w.artifactsSkipped }) }}
            </p>
            <div class="flex flex-wrap items-center justify-end gap-1.5">
              <Button
                size="xs"
                variant="outline"
                :disabled="!!busy || w.artifacts.files === 0"
                @click="cleanArtifacts(w)"
              >
                <Loader2 v-if="isBusy({ kind: 'worktree_artifacts', path: w.path })" class="h-3 w-3 animate-spin" :stroke-width="2" />
                {{ t('storage.worktree.deleteArtifacts') }}
              </Button>
              <Button
                size="xs"
                variant="destructive"
                :disabled="!!busy || !!w.deleteBlocker"
                :title="w.deleteBlocker ? t(`storage.errors.${w.deleteBlocker}`) : undefined"
                @click="deleteWorktree(w)"
              >
                <Loader2 v-if="isBusy({ kind: 'worktree_delete', path: w.path })" class="h-3 w-3 animate-spin" :stroke-width="2" />
                {{ t('storage.worktree.deleteEntirely') }}
              </Button>
            </div>
            <p v-if="w.deleteBlocker" class="text-right text-meta text-muted-foreground">{{ t(`storage.errors.${w.deleteBlocker}`) }}</p>
          </div>
        </div>
      </Card>

      <!-- Devdy's own files: sync backups, app logs, database and legacy backups -->
      <Card body-class="divide-y divide-border/50">
        <template #header>
          <Database class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
          <span class="text-xs font-semibold">{{ t('storage.groups.devdyFiles') }}</span>
        </template>
        <div class="flex items-center gap-3 px-4 py-2.5">
          <div class="min-w-0 flex-1">
            <div class="text-xs font-medium">{{ t('storage.groups.syncBackup') }}</div>
            <div class="text-meta text-muted-foreground">{{ t('storage.groups.syncBackupHint') }}</div>
            <div class="text-meta text-muted-foreground">{{ size(syncBackupTotal) }} · {{ files(syncBackupTotal) }}</div>
          </div>
          <Button
            size="xs"
            variant="outline"
            :disabled="!!busy || report.syncBackups.length === 0"
            @click="cleanGroup({ kind: 'sync_backup' }, t('storage.groups.syncBackup'))"
          >
            <Loader2 v-if="isBusy({ kind: 'sync_backup' })" class="h-3 w-3 animate-spin" :stroke-width="2" />
            {{ t('storage.clean') }}
          </Button>
        </div>
        <div v-for="g in appDataGroups" :key="g.target.kind" class="flex items-center gap-3 px-4 py-2.5">
          <div class="min-w-0 flex-1">
            <div class="text-xs font-medium">{{ g.label }}</div>
            <div class="text-meta text-muted-foreground">{{ g.hint }}</div>
            <div class="text-meta text-muted-foreground">{{ size(g.group.total) }} · {{ files(g.group.total) }}</div>
          </div>
          <Button
            size="xs"
            variant="outline"
            :disabled="!!busy || g.group.cleanable.files === 0"
            @click="cleanGroup(g.target, g.label)"
          >
            <Loader2 v-if="isBusy(g.target)" class="h-3 w-3 animate-spin" :stroke-width="2" />
            {{ g.group.cleanable.files ? `${t('storage.clean')} · ${size(g.group.cleanable)}` : t('storage.nothingToClean') }}
          </Button>
        </div>
      </Card>

      <!-- View only -->
      <Card body-class="divide-y divide-border/50">
        <template #header>
          <HardDrive class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
          <span class="text-xs font-semibold">{{ t('storage.groups.managed') }}</span>
          <span class="ml-auto text-meta text-muted-foreground">{{ t('storage.viewOnly') }}</span>
        </template>
        <div v-for="g in managedGroups" :key="g.label" class="flex items-center gap-3 px-4 py-2.5">
          <div class="min-w-0 flex-1">
            <div class="text-xs font-medium">{{ g.label }}</div>
            <div class="truncate text-meta text-muted-foreground">{{ g.hint }}</div>
          </div>
          <span class="shrink-0 text-xs tabular-nums">{{ size(g.usage) }}</span>
        </div>
      </Card>
    </template>
  </div>
</template>
