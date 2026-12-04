// Row model of components/shell/AppSidebar.vue. Each app maps its rows
// (lib/sidebarLayout `sidebarSlots`) to these with its own labels, badges and
// active state.
import type { Component } from 'vue'

export interface SidebarBadge {
  count: number
  tone: 'primary' | 'warning' | 'destructive'
  title?: string
}

export type SidebarRow =
  | { kind: 'divider'; key: string }
  | {
      kind: 'item'
      key: string
      label: string
      icon: Component
      /** On screen in either half: highlighted. */
      active: boolean
      /** The accent bar of a top-level destination (themes without the tinted selection). */
      indicator?: boolean
      /** A page: rendered as a link (sub-paths keep it active). Else a button. */
      href?: string
      badge?: SidebarBadge | null
    }
