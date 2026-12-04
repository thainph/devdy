// "Surfaces": the screens that can live either as a tab inside the main window
// or in their own OS window (PR Inbox, GitHub Mentions, Calendar, Delivery
// Radar, Slack threads, Todos, Notes, file viewers).
//
// Pure logic only — no Tauri / router imports — so it is unit-tested directly
// (src/lib/__tests__/surfaces.test.mjs). Opening lives in lib/surfaceOpen.ts.

export type SurfaceKind =
  | 'prInbox'
  | 'mentions'
  | 'calendar'
  | 'radar'
  | 'slack'
  | 'todos'
  | 'notes'
  | 'file'

export const SURFACE_KINDS: readonly SurfaceKind[] = [
  'prInbox',
  'mentions',
  'calendar',
  'radar',
  'slack',
  'todos',
  'notes',
  'file',
]

/** Global setting `window_mode`. */
export type Placement = 'tab' | 'window'

/** Route path of each surface when it is shown as a tab of the main window. */
export const SURFACE_PATHS: Record<SurfaceKind, string> = {
  prInbox: '/pr-inbox',
  mentions: '/github-mentions',
  calendar: '/calendar',
  radar: '/radar',
  slack: '/slack',
  todos: '/todos',
  notes: '/notes',
  file: '/file',
}

/** Query keys each surface keeps in its route / tab (everything else is dropped). */
const PARAM_KEYS: Record<SurfaceKind, readonly string[]> = {
  prInbox: [],
  mentions: [],
  calendar: [],
  radar: ['project'],
  // `add`: the web layout's Slack pane opens its add dialog (`add=1`, then drops it).
  slack: ['id', 'projectId', 'add'],
  todos: ['id', 'projectId'],
  notes: ['id', 'projectId'],
  // `runId`: the web layout's file tab reads through the run it was opened for
  // (it never puts the Host's absolute project path in the URL).
  file: ['projectPath', 'runId', 'projectId', 'path', 'line'],
}

export type SurfaceParams = Record<string, string>

export function isSurfaceKind(v: unknown): v is SurfaceKind {
  return typeof v === 'string' && (SURFACE_KINDS as readonly string[]).includes(v)
}

/** Keep only the params a surface understands, as non-empty strings. */
export function cleanParams(kind: SurfaceKind, params: Record<string, unknown> | null | undefined): SurfaceParams {
  const out: SurfaceParams = {}
  if (!params) return out
  for (const key of PARAM_KEYS[kind]) {
    const v = params[key]
    if (typeof v === 'string' && v !== '') out[key] = v
    else if (typeof v === 'number' && Number.isFinite(v)) out[key] = String(v)
  }
  return out
}

/**
 * Identity of a surface tab: one tab per surface, except files (one per file).
 * Opening Todos on another item re-points the existing Todos tab.
 */
export function surfaceTabId(kind: SurfaceKind, params: SurfaceParams = {}): string {
  if (kind === 'file') {
    const scope =
      params.projectPath ??
      (params.runId ? `run:${params.runId}` : params.projectId ? `project:${params.projectId}` : '')
    return `surface:file:${scope}|${params.path ?? ''}`
  }
  return `surface:${kind}`
}

/** The surface a route path shows, or null for any other screen. */
export function surfaceForPath(path: string): SurfaceKind | null {
  for (const kind of SURFACE_KINDS) {
    if (path === SURFACE_PATHS[kind]) return kind
  }
  return null
}

/**
 * Query flag of a navigation that is explicitly a tab (switching / docking
 * tabs). Surfaces always open as tabs now; kept so existing URLs and the
 * route-to-tab mapping stay unchanged.
 */
export const TAB_INTENT = '_tab'

/** Router location of a surface tab (`asTab`: with the tab-intent flag). */
export function surfaceLocation(
  kind: SurfaceKind,
  params: SurfaceParams = {},
  asTab = false,
): { path: string; query: SurfaceParams } {
  const query = cleanParams(kind, params)
  return { path: SURFACE_PATHS[kind], query: asTab ? { ...query, [TAB_INTENT]: '1' } : query }
}

/**
 * Which surfaces' windows should come back as tabs after the monitor count
 * dropped from `before` to `after`. Only a drop to a single monitor docks —
 * three-to-two keeps everything where macOS moves it.
 */
export function shouldDockOnMonitorChange(before: number, after: number, dockOnUnplug: boolean): boolean {
  return dockOnUnplug && before >= 2 && after <= 1
}
