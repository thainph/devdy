/**
 * The desktop layout's router (no vue-router): which screen each pane shows,
 * kept in the shared workspace-tab store (`@/stores/workspaceTabs`, Pinia +
 * localStorage, so tabs and the split are per browser) and mirrored to the URL
 * hash for reloads and deep links (format: @/lib/remoteDesktop/surfaceHash).
 *
 * The left pane is the current tab (a project/session, a surface or a web page);
 * while split, the right pane is the store's right-hand tab.
 *
 * Create it only once paired (DesktopSession.vue): before that the hash may
 * hold a pairing link that the session's boot must read. Even then a hash that
 * is not a route is never rewritten until the user navigates.
 */
import { computed, defineAsyncComponent, inject, markRaw, ref, type Component, type ComputedRef, type InjectionKey, type Ref } from 'vue'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import type { SurfaceKind, SurfaceParams } from '@/lib/surfaces'
import type { PaneSide } from '@/lib/workspaceState'
import {
  DEFAULT_SURFACE,
  isRouteOrEmptyHash,
  paneKeyOf,
  parseSurfaceHash,
  refForEntry,
  sameSurface,
  surfaceHash,
  surfaceRefKey,
  type PaneKey,
  type SurfaceRef,
  WEB_PAGE_PATHS,
  type WebPageKind,
} from '@/lib/remoteDesktop/surfaceHash'
import { PANES } from './panes'
import PlaceholderPane from './PlaceholderPane.vue'

export interface SurfaceRouter {
  /** The left (or only) pane. */
  left: Readonly<Ref<SurfaceRef>>
  /** The right pane while split (null: not split, or an empty half). */
  right: ComputedRef<SurfaceRef | null>
  isSplit: ComputedRef<boolean>
  /** The half that took the last click. */
  focused: ComputedRef<PaneSide>
  /** Show `ref` in a pane (default: the left one). */
  open: (ref: SurfaceRef, pane?: PaneSide) => void
  /** Show a session in its project tab (left pane). `projectId` is looked up
   * when not given (see `createSurfaceRouter`); a session without a known
   * project shows on its own (`#/run/<id>`, no tab). */
  openSession: (runId: string, projectId?: string) => void
  /** Show a surface or web page (left pane). */
  openSurface: (kind: SurfaceKind | WebPageKind, params?: SurfaceParams) => void
  setFocused: (pane: PaneSide) => void
  /** The component that renders `ref` (its pane, or a placeholder). */
  resolve: (ref: SurfaceRef) => Component
  /** Stop following the URL hash. */
  dispose: () => void
}

export const SURFACE_ROUTER_KEY: InjectionKey<SurfaceRouter> = Symbol('controller-surface-router')

export function useSurfaceRouter(): SurfaceRouter {
  const router = inject(SURFACE_ROUTER_KEY, null)
  if (!router) throw new Error('useSurfaceRouter() outside the desktop layout')
  return router
}

const resolved = new Map<PaneKey, Component>()

function paneComponent(key: PaneKey): Component {
  let c = resolved.get(key)
  if (!c) {
    const load = PANES[key]
    c = markRaw(load ? defineAsyncComponent(load) : PlaceholderPane)
    resolved.set(key, c)
  }
  return c
}

function isWebPage(kind: string): kind is WebPageKind {
  return kind in WEB_PAGE_PATHS
}

/** `projectOf`: a run's project (the run list, else its conductor's). */
export function createSurfaceRouter(projectOf: (runId: string) => string | undefined): SurfaceRouter {
  const tabs = useWorkspaceTabsStore()

  /** Put the ref's tab in the strip (idempotent) and return its key. */
  function register(r: SurfaceRef): string {
    if (r.kind === 'run') return surfaceRefKey(r)
    if (r.kind === 'project') tabs.open(r.projectId, r.runId)
    else if (r.kind === 'surface') tabs.openSurface(r.surface, r.params)
    else tabs.openPage(WEB_PAGE_PATHS[r.page])
    return surfaceRefKey(r)
  }

  const initial = parseSurfaceHash(window.location.hash) ?? DEFAULT_SURFACE
  register(initial)
  const left = ref<SurfaceRef>(initial)
  // A pairing link (or anything else that is not a route) stays as it is.
  if (isRouteOrEmptyHash(window.location.hash)) writeHash(initial, true)

  function writeHash(r: SurfaceRef, replace: boolean): void {
    const hash = surfaceHash(r)
    if (window.location.hash === hash) return
    const url = `${window.location.pathname}${window.location.search}${hash}`
    // Our own entry state (never one inherited from the phone's Back layers).
    const state = { surface: hash }
    if (replace) history.replaceState(state, '', url)
    else history.pushState(state, '', url)
  }

  function open(r: SurfaceRef, pane: PaneSide = 'left'): void {
    const key = register(r)
    if (pane === 'right') {
      tabs.setSplitMode(true)
      tabs.setRight(key)
      tabs.focusedPane = 'right'
      return
    }
    if (r.kind === 'project') tabs.setLeft(key)
    tabs.focusedPane = 'left'
    if (sameSurface(left.value, r)) return
    left.value = r
    writeHash(r, false)
  }

  // Back / Forward, or a pasted deep link.
  function onHashChange(): void {
    const r = parseSurfaceHash(window.location.hash)
    if (!r || sameSurface(left.value, r)) return
    register(r)
    left.value = r
  }
  window.addEventListener('hashchange', onHashChange)

  const right = computed<SurfaceRef | null>(() => {
    const key = tabs.splitId
    const entry = key ? tabs.entry(key) : null
    return entry ? refForEntry(entry) : null
  })

  return {
    left,
    right,
    isSplit: computed(() => tabs.isSplit),
    focused: computed(() => tabs.focusedPane),
    open,
    openSession(runId, projectId) {
      const pid = projectId ?? projectOf(runId)
      open(pid ? { kind: 'project', projectId: pid, runId } : { kind: 'run', runId })
    },
    openSurface(kind, params = {}) {
      open(isWebPage(kind) ? { kind: 'page', page: kind } : { kind: 'surface', surface: kind, params })
    },
    setFocused(pane) {
      tabs.focusedPane = pane
    },
    resolve: (r) => paneComponent(paneKeyOf(r)),
    dispose() {
      window.removeEventListener('hashchange', onHashChange)
    },
  }
}
