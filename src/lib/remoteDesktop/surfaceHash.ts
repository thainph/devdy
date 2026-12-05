// The Remote Control desktop layout's routes: what a pane shows (`SurfaceRef`),
// its URL hash and its workspace-tab key. No vue-router — the hash carries the
// left pane so a reload or a deep link lands on the same screen:
//   #/dashboard  #/processes  #/projects  #/settings  #/about  #/mcp   web pages
//   #/skills?id=…  #/rules?new=1                          (the Skills / Rules screens)
//   #/pr-inbox   #/github-mentions  #/slack?id=…  …        surfaces (lib/surfaces)
//   #/p/<projectId>   #/p/<projectId>/run/<runId>          a project tab / session
//   #/run/<runId>                                         a session whose project is unknown
// Anything else (a pairing link in the hash, an empty hash) is not a route.
//
// Pure logic only — no Vue / router / Tauri imports — so it is unit-tested
// directly (src/lib/__tests__/surfaceHash.test.mjs).
import { cleanParams, SURFACE_KINDS, SURFACE_PATHS, surfaceTabId, type SurfaceKind, type SurfaceParams } from '../surfaces.ts'
import { pageTabId, type TabEntry } from '../workspaceState.ts'

/** Screens of the web layout that are not desktop surfaces. */
export type WebPageKind = 'dashboard' | 'processes' | 'projects' | 'settings' | 'about' | 'skills' | 'rules' | 'mcp'

export const WEB_PAGE_PATHS: Record<WebPageKind, string> = {
  dashboard: '/dashboard',
  processes: '/processes',
  projects: '/projects',
  settings: '/settings',
  about: '/about',
  skills: '/skills',
  rules: '/rules',
  mcp: '/mcp',
}

const WEB_PAGES = Object.keys(WEB_PAGE_PATHS) as WebPageKind[]

/** The query a web page keeps in its hash (the desktop keeps the same in its
 * route): the Processes filter and the way back to the Dashboard, the project
 * whose settings the Projects page shows. */
const PAGE_PARAM_KEYS: Record<WebPageKind, readonly string[]> = {
  dashboard: [],
  processes: ['filter', 'from'],
  projects: ['settings'],
  settings: [],
  about: [],
  // The selected item (or `new=1`, a draft), as the desktop's `?id=` / `?new=1`.
  skills: ['id', 'new'],
  rules: ['id', 'new'],
  // The selected server or built-in / catalog row (never anything secret).
  mcp: ['id'],
}

/** Keep only the params a page understands, as non-empty strings. */
export function cleanPageParams(page: WebPageKind, params: Record<string, unknown> | null | undefined): SurfaceParams {
  const out: SurfaceParams = {}
  if (!params) return out
  for (const key of PAGE_PARAM_KEYS[page]) {
    const v = params[key]
    if (typeof v === 'string' && v !== '') out[key] = v
  }
  return out
}

/** A page ref; `params` only when it has some (a bare page compares equal). */
export function pageRef(page: WebPageKind, params?: Record<string, unknown> | null): SurfaceRef {
  const clean = cleanPageParams(page, params)
  return Object.keys(clean).length ? { kind: 'page', page, params: clean } : { kind: 'page', page }
}

function queryOf(params: SurfaceParams): string {
  return new URLSearchParams(Object.entries(params).sort(([a], [b]) => (a < b ? -1 : 1))).toString()
}

function paramsOfQuery(query: string): Record<string, string> {
  const params: Record<string, string> = {}
  for (const [k, v] of new URLSearchParams(query)) params[k] = v
  return params
}

/** A page's path with its params (`/processes?filter=leftovers`): the full
 * path its workspace tab remembers. */
export function pageFullPath(page: WebPageKind, params?: SurfaceParams): string {
  const query = queryOf(cleanPageParams(page, params))
  return `${WEB_PAGE_PATHS[page]}${query ? `?${query}` : ''}`
}

/** What one pane shows. */
export type SurfaceRef =
  | { kind: 'project'; projectId: string; runId: string | null }
  | { kind: 'surface'; surface: SurfaceKind; params: SurfaceParams }
  | { kind: 'page'; page: WebPageKind; params?: SurfaceParams }
  /** A session whose project is not known (no project tab to put it in). */
  | { kind: 'run'; runId: string }

/** The pane registry key a ref renders with (C/desktop/panes.ts). */
export type PaneKey = 'run' | SurfaceKind | WebPageKind

/** Where the layout lands without a route. */
export const DEFAULT_SURFACE: SurfaceRef = { kind: 'page', page: 'dashboard' }

export function paneKeyOf(ref: SurfaceRef): PaneKey {
  if (ref.kind === 'project' || ref.kind === 'run') return 'run'
  return ref.kind === 'surface' ? ref.surface : ref.page
}

function decode(segment: string): string | null {
  try {
    const v = decodeURIComponent(segment)
    return v ? v : null
  } catch {
    return null
  }
}

/** The ref a hash names, or null when the hash is not a route. */
export function parseSurfaceHash(hash: string): SurfaceRef | null {
  const raw = hash.replace(/^#/, '')
  if (!raw.startsWith('/')) return null
  const q = raw.indexOf('?')
  const path = q < 0 ? raw : raw.slice(0, q)
  const query = q < 0 ? '' : raw.slice(q + 1)

  const segs = path.split('/').slice(1)
  if (segs[0] === 'run') {
    const runId = segs.length === 2 ? decode(segs[1]) : null
    return runId ? { kind: 'run', runId } : null
  }
  if (segs[0] === 'p') {
    if (segs.length !== 2 && !(segs.length === 4 && segs[2] === 'run')) return null
    const projectId = decode(segs[1])
    if (!projectId) return null
    if (segs.length === 2) return { kind: 'project', projectId, runId: null }
    const runId = decode(segs[3])
    return runId ? { kind: 'project', projectId, runId } : null
  }
  const page = WEB_PAGES.find((p) => WEB_PAGE_PATHS[p] === path)
  if (page) return pageRef(page, paramsOfQuery(query))
  const surface = SURFACE_KINDS.find((k) => SURFACE_PATHS[k] === path)
  if (!surface) return null
  return { kind: 'surface', surface, params: cleanParams(surface, paramsOfQuery(query)) }
}

/** The hash for a ref (`#/…`); parses back to the same ref. */
export function surfaceHash(ref: SurfaceRef): string {
  if (ref.kind === 'project') {
    const base = `#/p/${encodeURIComponent(ref.projectId)}`
    return ref.runId ? `${base}/run/${encodeURIComponent(ref.runId)}` : base
  }
  if (ref.kind === 'page') return `#${pageFullPath(ref.page, ref.params)}`
  if (ref.kind === 'run') return `#/run/${encodeURIComponent(ref.runId)}`
  const query = queryOf(cleanParams(ref.surface, ref.params))
  return `#${SURFACE_PATHS[ref.surface]}${query ? `?${query}` : ''}`
}

/** The workspace-tab key (`tabEntryKey`) the ref's tab has (a project-less
 * session has no tab: `run:<id>`). */
export function surfaceRefKey(ref: SurfaceRef): string {
  if (ref.kind === 'project') return `project:${ref.projectId}`
  if (ref.kind === 'run') return `run:${ref.runId}`
  if (ref.kind === 'page') return pageTabId(WEB_PAGE_PATHS[ref.page])
  return surfaceTabId(ref.surface, cleanParams(ref.surface, ref.params))
}

/** The ref a workspace tab shows, or null for a page the web layout lacks. */
export function refForEntry(e: TabEntry): SurfaceRef | null {
  if (e.type === 'project') return { kind: 'project', projectId: e.projectId, runId: e.lastRunId }
  if (e.type === 'surface') return { kind: 'surface', surface: e.surface, params: { ...e.params } }
  const page = WEB_PAGES.find((p) => WEB_PAGE_PATHS[p] === e.path)
  if (!page) return null
  const q = e.fullPath.indexOf('?')
  return pageRef(page, q < 0 ? null : paramsOfQuery(e.fullPath.slice(q + 1)))
}

/** Whether a hash is empty or a route — anything else (a pairing link) must
 * be left alone. */
export function isRouteOrEmptyHash(hash: string): boolean {
  const raw = hash.replace(/^#/, '')
  return raw === '' || parseSurfaceHash(hash) !== null
}

/** The session a ref shows, if any. */
export function runIdOf(ref: SurfaceRef | null): string | null {
  if (!ref) return null
  if (ref.kind === 'run') return ref.runId
  return ref.kind === 'project' ? ref.runId : null
}

/** Same screen (a session tab compares its run too). */
export function sameSurface(a: SurfaceRef | null, b: SurfaceRef | null): boolean {
  if (!a || !b) return a === b
  return surfaceHash(a) === surfaceHash(b)
}
