// The app sidebar's row order (components/shell/AppSidebar): the top-level
// destinations of lib/navigation, the list screens that close out the
// daily-work group (Todos, Notes, Secret notes, Slack threads) and a divider
// wherever the group changes. The desktop shows every row; the Remote Control
// web client drops the rows its protocol cannot serve (REMOTE_HIDDEN_ROUTES),
// and a divider left without rows on one side goes with them.
//
// Pure logic only — no Vue / router / Tauri imports — so it is unit-tested
// directly (src/lib/__tests__/sidebarLayout.test.mjs).

/** The sidebar's list screens, in order, with the path that marks them active. */
export const LIST_NAV = [
  { id: 'todos', path: '/todos' },
  { id: 'notes', path: '/notes' },
  { id: 'secretNotes', path: '/secret-notes' },
  { id: 'slack', path: '/slack' },
] as const

export type ListNavId = (typeof LIST_NAV)[number]['id']

/**
 * Rows the web client hides (remote-desktop plan D1): no remote protocol for
 * them (Calendar, Servers, Stats) or deliberately local (Secret notes).
 * Paths of lib/navigation's NAV_ROUTES plus LIST_NAV. Rows a Host may serve
 * are in REMOTE_FEATURE_ROUTES.
 */
export const REMOTE_HIDDEN_ROUTES: ReadonlySet<string> = new Set([
  '/calendar',
  '/secret-notes',
  '/servers',
  '/stats',
])

/** Rows the web client shows only when the Host advertises their feature. */
export const REMOTE_FEATURE_ROUTES: Readonly<Record<string, string>> = {
  '/skills': 'skills_rules',
  '/rules': 'skills_rules',
  '/mcp': 'mcp_admin',
}

/** The rows the web client hides for a Host advertising `features` (null:
 * not known yet — an older Host's answer). */
export function remoteHiddenRoutes(features: readonly string[] | null | undefined): ReadonlySet<string> {
  const hidden = new Set(REMOTE_HIDDEN_ROUTES)
  for (const [path, feature] of Object.entries(REMOTE_FEATURE_ROUTES)) {
    if (!features?.includes(feature)) hidden.add(path)
  }
  return hidden
}

export interface RouteLike {
  path: string
  group: string
}

export type SidebarSlot<R extends RouteLike> =
  | { kind: 'route'; route: R }
  | { kind: 'list'; id: ListNavId; path: string }
  | { kind: 'divider' }

/**
 * The sidebar rows for `routes` (in sidebar order), minus the `hidden` paths.
 * The list screens go right before the divider that opens the `config` group.
 */
export function sidebarSlots<R extends RouteLike>(
  routes: readonly R[],
  hidden: ReadonlySet<string> = new Set(),
): SidebarSlot<R>[] {
  const all: SidebarSlot<R>[] = []
  routes.forEach((route, i) => {
    const starts = i > 0 && route.group !== routes[i - 1].group
    if (starts && route.group === 'config') {
      for (const l of LIST_NAV) all.push({ kind: 'list', id: l.id, path: l.path })
    }
    if (starts) all.push({ kind: 'divider' })
    all.push({ kind: 'route', route })
  })
  const kept = all.filter((s) => s.kind === 'divider' || !hidden.has(s.kind === 'route' ? s.route.path : s.path))
  // No divider at either end, nor two in a row.
  return kept.filter(
    (s, i) => s.kind !== 'divider' || (i > 0 && i < kept.length - 1 && kept[i + 1].kind !== 'divider'),
  )
}

/** Whether a row for `path` is on screen at `current` (pages match their sub-paths too). */
export function navPathActive(path: string, current: string | null | undefined, prefix = false): boolean {
  if (!current) return false
  return prefix ? current.startsWith(path) : current === path
}
