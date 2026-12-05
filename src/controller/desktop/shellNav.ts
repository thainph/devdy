/**
 * The desktop layout's sidebar: the desktop app's rows in its order
 * (lib/sidebarLayout), minus the ones the remote protocol cannot serve
 * (REMOTE_HIDDEN_ROUTES, and Skills / Rules / MCP on a Host without them), with the web's badges and active state. The same
 * screens feed the command palette's "Screens" group.
 */
import { computed, type Component, type ComputedRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { ListTodo, Slack, StickyNote } from 'lucide-vue-next'
import type { SidebarRow } from '@/components/shell/sidebar'
import { NAV_ROUTES, type NavRoute } from '@/lib/navigation'
import { navPathActive, remoteHiddenRoutes, sidebarSlots, type ListNavId } from '@/lib/sidebarLayout'
import { SURFACE_PATHS, type SurfaceKind } from '@/lib/surfaces'
import { surfaceHash, WEB_PAGE_PATHS, type SurfaceRef, type WebPageKind } from '@/lib/remoteDesktop/surfaceHash'
import type { ShellSource } from './sources/shell'
import type { SurfaceRouter } from './surfaceRouter'

export interface ShellScreen {
  key: string
  label: string
  icon: Component
  open: () => void
}

/** The list screens the web has (Secret notes stay on the desktop). */
const LIST_ROWS: Partial<Record<ListNavId, { icon: Component; labelKey: string; surface: SurfaceKind }>> = {
  todos: { icon: ListTodo, labelKey: 'item.navTodos', surface: 'todos' },
  notes: { icon: StickyNote, labelKey: 'item.navNotes', surface: 'notes' },
  slack: { icon: Slack, labelKey: 'slackThread.nav', surface: 'slack' },
}

/** The path a pane's screen stands for, for the sidebar highlight (a session is
 * under Projects, as on the desktop). */
export function refPath(ref: SurfaceRef | null): string | null {
  if (!ref) return null
  if (ref.kind === 'project') return `/projects/${ref.projectId}`
  if (ref.kind === 'run') return '/projects/'
  if (ref.kind === 'page') return WEB_PAGE_PATHS[ref.page]
  return SURFACE_PATHS[ref.surface]
}

function pageOf(path: string): WebPageKind | null {
  return (Object.keys(WEB_PAGE_PATHS) as WebPageKind[]).find((p) => WEB_PAGE_PATHS[p] === path) ?? null
}

export function useShellNav(
  router: SurfaceRouter,
  source: ShellSource,
): { rows: ComputedRef<SidebarRow[]>; screens: ComputedRef<ShellScreen[]>; select: (key: string) => void } {
  const { t } = useI18n()

  const slots = computed(() => sidebarSlots(NAV_ROUTES, remoteHiddenRoutes(source.hostFeatures.value)))

  function active(path: string, prefix = false): boolean {
    return (
      navPathActive(path, refPath(router.left.value), prefix) || navPathActive(path, refPath(router.right.value), prefix)
    )
  }

  /** The project on screen: a list screen opens filtered to it, as on the desktop. */
  function projectContext(): string | null {
    const l = router.left.value
    return l.kind === 'project' ? l.projectId : null
  }

  function openRoute(r: NavRoute): void {
    if (r.surface) return router.openSurface(r.surface)
    const page = pageOf(r.path)
    if (page) router.openSurface(page)
  }

  function openList(id: ListNavId): void {
    const row = LIST_ROWS[id]
    if (!row) return
    const projectId = projectContext()
    router.openSurface(row.surface, projectId ? { projectId } : {})
  }

  const rows = computed<SidebarRow[]>(() =>
    slots.value.flatMap((slot, i): SidebarRow[] => {
      if (slot.kind === 'divider') return [{ kind: 'divider', key: `divider-${i}` }]
      if (slot.kind === 'list') {
        const row = LIST_ROWS[slot.id]
        if (!row) return []
        return [
          {
            kind: 'item',
            key: `list:${slot.id}`,
            label: t(row.labelKey),
            icon: row.icon,
            active: active(slot.path),
            badge:
              slot.id === 'todos'
                ? { count: source.overdueCount.value, tone: 'destructive', title: t('item.lateness.overdue') }
                : null,
          },
        ]
      }
      const r = slot.route
      const page = pageOf(r.path)
      return [
        {
          kind: 'item',
          key: r.path,
          label: t(r.labelKey),
          icon: r.icon,
          indicator: true,
          active: r.surface ? active(r.path) : active(r.path, true),
          href: r.surface || !page ? undefined : surfaceHash({ kind: 'page', page }),
          badge:
            r.path === '/github-mentions'
              ? { count: source.mentionCount.value, tone: 'primary', title: t('githubMentions.pendingTitle') }
              : r.path === '/pr-inbox'
                ? { count: source.prCount.value, tone: 'primary', title: t('prInbox.pendingTitle') }
                : r.path === '/projects'
                  ? { count: source.conflictCount.value, tone: 'warning' }
                  : null,
        },
      ]
    }),
  )

  function select(key: string): void {
    if (key.startsWith('list:')) return openList(key.slice(5) as ListNavId)
    const r = NAV_ROUTES.find((x) => x.path === key)
    if (r) openRoute(r)
  }

  const screens = computed<ShellScreen[]>(() =>
    rows.value.flatMap((row) =>
      row.kind === 'item' ? [{ key: row.key, label: row.label, icon: row.icon, open: () => select(row.key) }] : [],
    ),
  )

  return { rows, screens, select }
}
