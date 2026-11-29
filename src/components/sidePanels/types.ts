import type { Component } from 'vue'

/**
 * One panel of the run view's right-hand side-panel strip. Adding a panel is
 * one declaration in the registry RunView builds: the strip renders its icon
 * button (with `count` / `alert`) and, while open, mounts `component` with
 * `props` and `on`, plus a `close` listener of its own.
 */
export interface SidePanelDef {
  id: string
  /** i18n key of the panel's name (button tooltip / aria-label, region label). */
  labelKey: string
  icon: Component
  /** Small badge in the button's bottom-right corner; hidden when null. */
  count?: number | null
  /** Red dot in the button's top-right corner. */
  alert?: boolean
  component: Component
  props?: Record<string, unknown>
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  on?: Record<string, (...args: any[]) => unknown>
}
