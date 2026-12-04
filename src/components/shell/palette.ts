// Item model of the command palette (components/shell/CommandPaletteDialog).
// Each app builds its items (desktop: components/CommandPalette.vue; web:
// C/desktop/WebCommandPalette.vue); matching and ranking are lib/paletteSearch.
import type { Component } from 'vue'

export type PaletteMode = 'all' | 'quick' | 'project'

export type PaletteGroupId = 'tabs' | 'sessions' | 'files' | 'screens' | 'actions' | 'projects'

export type PaletteSessionState = 'running' | 'pending' | 'idle'

export interface PaletteItem {
  key: string
  group: PaletteGroupId
  label: string
  /** Secondary text after the label (project, folder…); also searched. */
  detail?: string
  keywords?: string[]
  icon?: Component
  /** Live status dot, for sessions. */
  state?: PaletteSessionState
  /** Shortcut hint on the right (⌘1…). */
  shortcut?: string
  run: () => unknown
}
