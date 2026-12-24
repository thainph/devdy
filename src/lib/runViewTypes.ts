// View models the shared session-screen leaves (src/components/run/*) render.
// The desktop RunView and the Remote Control web RunPane each map their own
// data (Pinia run records / wire `RunInfo`) to these, so the leaves never read a
// store. Types only (pure: any shared file or lib may import it).
import type { Component } from 'vue'
import type { RunHistoryDensity } from './runHistoryView'

/** A History row's status dot: running (pulsing) · done · failed · cancelled · interrupted · draft. */
export type RunDot = 'running' | 'done' | 'failed' | 'cancelled' | 'interrupted' | 'draft'

/** The kind tile on the left of a History row. */
export type RunRowKind = 'pr' | 'pr_fix' | 'issue' | 'conductor' | 'session'

/** What a History row shows (already formatted for the current locale). */
export interface RunHistoryRowView {
  id: string
  label: string
  kind: RunRowKind
  unread: boolean
  pinned: boolean
  protected: boolean
  /** Not protected itself, but its conductor is. */
  protectedByConductor: boolean
  worktreeBranch: string | null
  /** `owner/repo #N · @author` for issue / PR runs. */
  refText: string | null
  workerCount: number
  /** Ran at least once (an unstarted session hides its meta line). */
  started: boolean
  accountText: string
  modelShort: string
  /** "account · model" with the full model id ('' when not started). */
  accountModelLine: string
  /** Full date + time of the last activity. */
  timestamp: string
  /** Compact age ("5m") for dense rows. */
  relativeTime: string
  /** "5 minutes ago" for comfortable / compact rows. */
  ago: string
  statusTitle: string
  dot: RunDot
  /** Waiting on the user: a question, a permission, or nothing. */
  pending: 'question' | 'permission' | null
  /** Everything a dense row folds into its tooltip. */
  denseTooltip: string
}

export type { RunHistoryDensity }

/** One account / server line of the header's accounts menu. */
export interface RunAccountBadge {
  key: string
  icon: Component
  tone: 'info' | 'warning'
  username: string
  title: string
  tag?: string
  count: number
}

export type RunServerTone = 'success' | 'error' | 'neutral'

export interface RunServerChip {
  key: string
  label: string
  tone: RunServerTone
  title: string
  host: string
}

export interface RunAwsChip {
  label: string
  region: string
  title: string
  tag?: string
  count: number
}

export interface RunAzureChip {
  label: string
  subscription: string
  title: string
  tag?: string
  count: number
}

export interface RunCloudflareChip {
  label: string
  /** Name (or id) of the Cloudflare account runs default to; empty when unknown. */
  cfAccount: string
  title: string
  tag?: string
  count: number
}

/** A file picked for the composer's `@` palette. */
export interface RunMentionItem {
  path: string
  is_dir: boolean
}

/** An image attached to the next turn (thumbnail in the composer). */
export interface RunPendingImage {
  id: string
  url: string
}

/** A file attached to the next turn by path. */
export interface RunPendingFile {
  id: string
  name: string
  path: string
}
