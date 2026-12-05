/**
 * The desktop layout's pane registry: which component renders each kind of
 * screen. One line per pane, added by the track that builds it, e.g.
 *   run: () => import('./views/RunPane.vue'),
 * Every pane loads lazily (its own chunk). A key without an entry renders
 * PlaceholderPane.
 *
 * Pane contract — every pane takes {@link PaneProps} and may emit
 * {@link PaneEmits}; the shell handles the emits (an opened session lands in its
 * project tab).
 */
import type { Component } from 'vue'
import type { SurfaceParams } from '@/lib/surfaces'
import type { PaneSide } from '@/lib/workspaceState'
import type { PaneKey, SurfaceRef, WebPageKind } from '@/lib/remoteDesktop/surfaceHash'
import type { SurfaceKind } from '@/lib/surfaces'

export type { PaneKey, PaneSide, SurfaceRef }

export interface PaneProps {
  /** What this pane shows. */
  surface: SurfaceRef
  /** Which half it is in (`left` also when not split). */
  pane: PaneSide
  /** It took the last click: keyboard shortcuts act here. */
  focused: boolean
}

export type PaneEmits = {
  /** Show a session in its project tab. */
  'open-session': [runId: string, projectId?: string]
  /** Show a surface or web page. */
  'open-surface': [kind: SurfaceKind | WebPageKind, params?: SurfaceParams]
  /** Re-point this pane's own surface at new params in place (the item picked in
   * a list), so a reload or a restored tab shows it again. No history entry. */
  'set-params': [params: SurfaceParams]
}

export const PANES: Partial<Record<PaneKey, () => Promise<Component | { default: Component }>>> = {
  // Tracks: one line per pane, in this order.
  dashboard: () => import('./views/DashboardPane.vue'),
  // T1 Shell
  projects: () => import('./views/ProjectsPane.vue'),
  settings: () => import('./views/SettingsPane.vue'),
  about: () => import('./views/AboutPane.vue'),
  // T2 Run
  run: () => import('./views/RunPane.vue'),
  // T4 Inbox
  prInbox: () => import('./views/PrInboxPane.vue'),
  mentions: () => import('./views/MentionsPane.vue'),
  // T5 List/detail
  slack: () => import('./views/SlackPane.vue'),
  todos: () => import('./views/ItemsPane.vue'),
  notes: () => import('./views/ItemsPane.vue'),
  // T6 — Monitor
  radar: () => import('./views/RadarPane.vue'),
  processes: () => import('./views/ProcessesPane.vue'),
  // Skills / Rules library
  skills: () => import('./views/SkillsPane.vue'),
  rules: () => import('./views/RulesPane.vue'),
  // MCP servers (host feature mcp_admin)
  mcp: () => import('./views/McpPane.vue'),
  // File viewer (opened from the command palette's file list)
  file: () => import('./views/FilePane.vue'),
}
