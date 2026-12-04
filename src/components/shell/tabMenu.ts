// The right-click menu of a workspace tab (components/shell/WorkspaceTabsBar),
// built the same way for the desktop app and the Remote Control web client so
// the two keep one order. What a host cannot do is left out through the
// context: the web has no pop-out windows and no Finder.
import type { Component } from 'vue'
import {
  ArrowRightToLine,
  ArrowUpNarrowWide,
  Copy,
  ExternalLink,
  FolderSearch,
  Moon,
  PanelRight,
  Pin,
  PinOff,
  Plus,
  Settings,
  X,
  XSquare,
} from 'lucide-vue-next'
import type { TabEntry } from '@/lib/workspaceState'

export type TabMenuAction =
  | 'newSession'
  | 'popOut'
  | 'openRight'
  | 'pin'
  | 'reveal'
  | 'copyPath'
  | 'projectSettings'
  | 'sortByActivity'
  | 'autoSort'
  | 'close'
  | 'closeOthers'
  | 'closeRight'
  | 'closeIdle'

export type TabMenuEntry =
  | {
      kind: 'item'
      id: TabMenuAction
      label: string
      icon: Component
      disabled?: boolean
      /** A checkbox item (its check in the icon slot). */
      checked?: boolean
      /** How many tabs it affects (shown right-aligned while > 0). */
      count?: number
    }
  | { kind: 'separator' }
  /** The colour swatches. */
  | { kind: 'colors' }

export interface TabMenuContext {
  /** Pop-out windows exist (a surface tab can move to its own). */
  canPopout: boolean
  /** Reveal in Finder / Copy path / Project settings. */
  projectExtras: boolean
  /** Reveal in Finder among the project extras (default: with them; the web
   * has no Finder). */
  canReveal?: boolean
  canOpenRight: boolean
  /** Any project tab busy: "Sort by activity" has something to do. */
  anyActive: boolean
  autoSort: boolean
  othersCount: number
  rightCount: number
  idleCount: number
}

type Translate = (key: string) => string

export function buildTabMenu(tab: TabEntry, ctx: TabMenuContext, t: Translate): TabMenuEntry[] {
  const out: TabMenuEntry[] = []
  const item = (e: Omit<Extract<TabMenuEntry, { kind: 'item' }>, 'kind'>) => out.push({ kind: 'item', ...e })
  const sep = () => out.push({ kind: 'separator' })

  // open
  if (tab.type === 'project') item({ id: 'newSession', label: t('misc.tabs.newSession'), icon: Plus })
  if (tab.type === 'surface' && ctx.canPopout) item({ id: 'popOut', label: t('surfaces.tabs.popOut'), icon: ExternalLink })
  if (tab.type !== 'project') {
    item({ id: 'openRight', label: t('misc.tabs.openRight'), icon: PanelRight, disabled: !ctx.canOpenRight })
  }
  sep()

  // pin / colour
  item({
    id: 'pin',
    label: tab.pinned ? t('misc.tabs.unpin') : t('misc.tabs.pin'),
    icon: tab.pinned ? PinOff : Pin,
  })
  out.push({ kind: 'colors' })

  // project
  if (tab.type === 'project' && ctx.projectExtras) {
    sep()
    if (ctx.canReveal ?? true) item({ id: 'reveal', label: t('misc.tabs.revealInFinder'), icon: FolderSearch })
    item({ id: 'copyPath', label: t('misc.tabs.copyPath'), icon: Copy })
    item({ id: 'projectSettings', label: t('misc.tabs.projectSettings'), icon: Settings })
  }
  sep()

  // order
  item({
    id: 'sortByActivity',
    label: t('misc.tabs.sortByActivity'),
    icon: ArrowUpNarrowWide,
    disabled: !ctx.anyActive || ctx.autoSort,
  })
  item({ id: 'autoSort', label: t('misc.tabs.autoSort'), icon: ArrowUpNarrowWide, checked: ctx.autoSort })
  sep()

  // close
  item({ id: 'close', label: t('misc.tabs.closeTab'), icon: X })
  item({ id: 'closeOthers', label: t('misc.tabs.closeOthers'), icon: XSquare, disabled: ctx.othersCount === 0 })
  item({
    id: 'closeRight',
    label: t('misc.tabs.closeRight'),
    icon: ArrowRightToLine,
    disabled: ctx.rightCount === 0,
    count: ctx.rightCount,
  })
  item({ id: 'closeIdle', label: t('misc.tabs.closeIdle'), icon: Moon, disabled: ctx.idleCount === 0, count: ctx.idleCount })
  return out
}
