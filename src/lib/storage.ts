// Settings → Storage: types of the `storage_scan` report and the pure helpers the screen uses
// (no Tauri / Pinia, so node:test can import it). The scan and the cleanups run in Rust
// (src-tauri/src/storage_cleanup); every cleanup is recomputed and scope-checked there.

export interface Usage {
  bytes: number
  files: number
}

export interface ProjectRunLogs {
  projectId: string
  projectName: string
  total: Usage
  cleanable: Usage
}

export interface ProjectFolder {
  projectId: string
  projectName: string
  usage: Usage
}

export interface WorktreeGitState {
  dirty: boolean | null
  /** Ignored files outside build-artifact folders (first few), lost on delete; null = unknown. */
  ignoredFiles: string[] | null
  ignoredCount: number
  /** Commits on no branch / remote / tag of the project's repository (block a delete). */
  uniqueCommits: number | null
  /** Commits only its own branch holds (kept there after a delete). */
  branchOnlyCommits: number | null
  branch: string | null
  gitReadable: boolean
  /** A repository of its own (a clone): never proven safe. */
  standaloneRepo: boolean
}

export type WorktreeBlocker = 'standalone_repo' | 'uncommitted_changes' | 'ignored_files' | 'unique_commits' | 'cannot_verify'

export interface AbandonedWorktree {
  projectId: string
  projectName: string
  path: string
  name: string
  usage: Usage
  artifacts: Usage
  /** Artifact-named folders kept because git could not confirm they are build output. */
  artifactsSkipped: number
  git: WorktreeGitState
  deleteBlocker: WorktreeBlocker | null
}

export interface Group {
  total: Usage
  cleanable: Usage
}

export interface StorageReport {
  runLogs: ProjectRunLogs[]
  retentionDays: number
  syncBackups: ProjectFolder[]
  worktrees: AbandonedWorktree[]
  appLogs: Group
  dbBackups: Group
  legacyBackups: Group
  claudeTranscripts: Usage
  codexAccounts: Usage
  engines: Usage
  tools: Usage
}

export type CleanTarget =
  | { kind: 'run_logs'; projectId?: string }
  | { kind: 'sync_backup' }
  | { kind: 'app_logs' }
  | { kind: 'db_backups' }
  | { kind: 'legacy_backups' }
  | { kind: 'worktree_artifacts'; path: string }
  | { kind: 'worktree_delete'; path: string }

/** Settings key of the run log retention (days; `0` = off). */
export const RETENTION_SETTING = 'run_log_retention_days'
/** What the backend uses when the setting was never set. */
export const DEFAULT_RETENTION_DAYS = 30
/** The choices offered (0 = off). */
export const RETENTION_OPTIONS = [0, 7, 14, 30, 90] as const

export const ZERO: Usage = { bytes: 0, files: 0 }

export function sumUsage(list: Usage[]): Usage {
  return list.reduce((a, u) => ({ bytes: a.bytes + u.bytes, files: a.files + u.files }), { ...ZERO })
}

/** What a cleanup would delete, per the last scan (shown in its confirm dialog). */
export function cleanPreview(report: StorageReport, target: CleanTarget): Usage {
  switch (target.kind) {
    case 'run_logs':
      return sumUsage(
        report.runLogs.filter((p) => !target.projectId || p.projectId === target.projectId).map((p) => p.cleanable),
      )
    case 'sync_backup':
      return sumUsage(report.syncBackups.map((s) => s.usage))
    case 'app_logs':
      return report.appLogs.cleanable
    case 'db_backups':
      return report.dbBackups.cleanable
    case 'legacy_backups':
      return report.legacyBackups.cleanable
    case 'worktree_artifacts':
      return report.worktrees.find((w) => w.path === target.path)?.artifacts ?? ZERO
    case 'worktree_delete':
      return report.worktrees.find((w) => w.path === target.path)?.usage ?? ZERO
  }
}

/** Everything measured, cleanable or not. */
export function reportTotal(report: StorageReport): Usage {
  return sumUsage([
    ...report.runLogs.map((p) => p.total),
    ...report.syncBackups.map((s) => s.usage),
    ...report.worktrees.map((w) => w.usage),
    report.appLogs.total,
    report.dbBackups.total,
    report.legacyBackups.total,
    report.claudeTranscripts,
    report.codexAccounts,
    report.engines,
    report.tools,
  ])
}

/** What the cleanable groups would free if every one were cleaned (worktrees: artifacts only). */
export function reclaimable(report: StorageReport): Usage {
  return sumUsage([
    ...report.runLogs.map((p) => p.cleanable),
    ...report.syncBackups.map((s) => s.usage),
    ...report.worktrees.map((w) => w.artifacts),
    report.appLogs.cleanable,
    report.dbBackups.cleanable,
    report.legacyBackups.cleanable,
  ])
}

/** Run logs without a session row are kept this many days (the dev and release builds share
 *  the runs folder but not their databases). Mirrors `maintenance::ORPHAN_MIN_AGE`. */
export const ORPHAN_MIN_AGE_DAYS = 7

/** The ignored files a worktree would lose, as one short list ("a, b, c +2"). */
export function ignoredSummary(git: WorktreeGitState): string {
  const shown = git.ignoredFiles ?? []
  const more = git.ignoredCount - shown.length
  return more > 0 ? `${shown.join(', ')} +${more}` : shown.join(', ')
}

/** Error codes the cleanup can return that have their own message. */
const KNOWN_ERRORS = ['not_abandoned', 'standalone_repo', 'uncommitted_changes', 'ignored_files', 'unique_commits', 'cannot_verify', 'out_of_scope', 'symlink', 'denied', 'missing'] as const
export type CleanErrorCode = (typeof KNOWN_ERRORS)[number] | 'other'

export function cleanErrorCode(e: unknown): CleanErrorCode {
  const s = String(e)
  return (KNOWN_ERRORS as readonly string[]).includes(s) ? (s as CleanErrorCode) : 'other'
}
