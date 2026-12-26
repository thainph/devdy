/**
 * The desktop layout's router (no vue-router): which screen each pane shows,
 * kept in the shared workspace-tab store (`@/stores/workspaceTabs`, Pinia +
 * localStorage, so tabs and the split are per browser) and mirrored to the URL
 * hash for reloads and deep links (format: @/lib/remoteDesktop/surfaceHash).
 *
 * Split view works as on the desktop (lib/tabActions there): a mode, on or off.
 * Off, the left pane is the current tab (a project/session, a surface or a web
 * page) at full width. On, the left half always shows a session and the right
 * half any other screen: opening a session lands left, anything else right.
 * The hash follows the left pane.
 *
 * Create it only once paired (DesktopSession.vue): before that the hash may
 * hold a pairing link that the session's boot must read. Even then a hash that
 * is not a route is never rewritten until the user navigates.
 */
import {
  computed,
  defineAsyncComponent,
  inject,
  markRaw,
  ref,
  watch,
  type Component,
  type ComputedRef,
  type InjectionKey,
  type Ref,
} from 'vue'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import type { SurfaceKind, SurfaceParams } from '@/lib/surfaces'
import { DEFAULT_SPLIT_RATIO, tabEntryKey, type PaneSide, type TabEntry } from '@/lib/workspaceState'
import {
  DEFAULT_SURFACE,
  isRouteOrEmptyHash,
  paneKeyOf,
  parseSurfaceHash,
  refForEntry,
  runIdOf,
  sameSurface,
  surfaceHash,
  surfaceRefKey,
  type PaneKey,
  type SurfaceRef,
  WEB_PAGE_PATHS,
  type WebPageKind,
  pageFullPath,
  pageRef,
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
  /** Show `ref`. Without `pane`: while split a session lands left and anything
   * else right (as on the desktop); not split, the left / only pane. */
  open: (ref: SurfaceRef, pane?: PaneSide) => void
  /** Show a session in its project tab. `projectId` is looked up when not given
   * (see `createSurfaceRouter`); a session without a known project shows on its
   * own (`#/run/<id>`, no tab) until its project is known. */
  openSession: (runId: string, projectId?: string) => void
  /** Show a surface or web page. */
  openSurface: (kind: SurfaceKind | WebPageKind, params?: SurfaceParams) => void
  /** Re-point the surface `shown` (on screen in either half) at `params` in
   * place: its tab keeps its place and half, the URL is replaced, not pushed. */
  setParams: (shown: SurfaceRef, params: SurfaceParams) => void
  setFocused: (pane: PaneSide) => void
  /** The component that renders `ref` (its pane, or a placeholder). */
  resolve: (ref: SurfaceRef) => Component
  /** Stop following the URL hash. */
  dispose: () => void
  /** Forget every tab, the split and the hash (the device unpaired: another
   * Host's projects must not show up under its tabs). */
  forgetAll: () => void
  /** The Host no longer has `runId`: no tab resumes onto it, and a pane showing
   * it goes back to its project's session list (or the default surface). */
  forgetRun: (runId: string) => void

  // ── The tab strip (the desktop's lib/tabActions, for this router) ──────────
  /** The tab the user is on: the focused half's. */
  currentEntry: () => TabEntry | null
  /** How a tab looks: the focused half's / shown in the other half / neither. */
  lookOf: (e: TabEntry) => 'active' | 'visible' | 'idle'
  /** Go to a tab (split: it lands in its half). */
  selectEntry: (e: TabEntry) => void
  /** Close a tab; when it was on screen, move to its neighbour. */
  closeEntry: (e: TabEntry) => void
  /** Close every unpinned tab but `e`; `e` shows full width. */
  closeOtherEntries: (e: TabEntry) => void
  /** The unpinned tabs after `e` on the strip. */
  entriesRightOf: (e: TabEntry) => TabEntry[]
  closeEntriesRightOf: (e: TabEntry) => void
  /** Unpinned tabs not on screen and not busy. */
  idleEntries: (busy: (e: TabEntry) => boolean) => TabEntry[]
  closeIdleEntries: (busy: (e: TabEntry) => boolean) => void
  /** Split can be turned on: there is a session for the left half. */
  canSplit: ComputedRef<boolean>
  /** ⌘\ — split view on or off. */
  toggleSplit: () => void
  canOpenInRightHalf: (e: TabEntry) => boolean
  /** "Open in the right half" (never a session). */
  openInRightHalf: (e: TabEntry) => void
  /** ⌥1…⌥8 that tab, ⌥9 the last one. */
  goToTabNumber: (n: number) => void
  /** ⌥⇧[ / ⌥⇧] the tab before / after the current one, wrapping. */
  goToTabOffset: (delta: number) => void
  closeCurrentTab: () => void
}

/** Where stores/workspaceTabs keeps the strip (per browser). */
const WORKSPACE_TABS_KEY = 'devdy.workspaceTabs'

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

/** Sessions go in the left half of a split. */
function isSession(r: SurfaceRef): boolean {
  return r.kind === 'project' || r.kind === 'run'
}

/** `projectOf`: a run's project (the run list, else its conductor's). Read
 * reactively: a session shown on its own moves into its project tab once the
 * project is known. */
export function createSurfaceRouter(projectOf: (runId: string) => string | undefined): SurfaceRouter {
  const tabs = useWorkspaceTabsStore()

  /** Put the ref's tab in the strip (idempotent) and return its key. */
  function register(r: SurfaceRef): string {
    if (r.kind === 'run') return surfaceRefKey(r)
    if (r.kind === 'project') tabs.open(r.projectId, r.runId)
    else if (r.kind === 'surface') tabs.openSurface(r.surface, r.params)
    else tabs.openPage(WEB_PAGE_PATHS[r.page], pageFullPath(r.page, r.params))
    return surfaceRefKey(r)
  }

  const initial = parseSurfaceHash(window.location.hash) ?? DEFAULT_SURFACE
  register(initial)
  const left = ref<SurfaceRef>(initial)
  // A pairing link (or anything else that is not a route) stays as it is.
  if (isRouteOrEmptyHash(window.location.hash)) writeHash(initial, true)

  // A restored split needs a session on the left (else it ends); a restored
  // non-session on the left moves to the right half.
  if (tabs.isSplit) settleSplit()

  function settleSplit(): void {
    if (isSession(left.value)) {
      if (left.value.kind === 'project') tabs.setLeft(surfaceRefKey(left.value))
      return
    }
    const session = sessionRef()
    if (!session) {
      tabs.setSplitMode(false)
      return
    }
    tabs.setRight(surfaceRefKey(left.value))
    setLeft(session, true)
  }

  function writeHash(r: SurfaceRef, replace: boolean): void {
    const hash = surfaceHash(r)
    if (window.location.hash === hash) return
    const url = `${window.location.pathname}${window.location.search}${hash}`
    // Our own entry state (never one inherited from the phone's Back layers).
    const state = { surface: hash }
    if (replace) history.replaceState(state, '', url)
    else history.pushState(state, '', url)
  }

  function setLeft(r: SurfaceRef, replace = false): void {
    if (r.kind === 'project') tabs.setLeft(surfaceRefKey(r))
    if (sameSurface(left.value, r)) return
    left.value = r
    writeHash(r, replace)
  }

  /** The session the left half would show: the last one viewed, else any open one. */
  function sessionRef(): SurfaceRef | null {
    return isSession(left.value) ? left.value : storedSession()
  }

  /** The session tab the store would put on the left (none: no project tab). */
  function storedSession(): SurfaceRef | null {
    const e = tabs.entry(tabs.sessionForLeft())
    return e ? refForEntry(e) : null
  }

  function open(r: SurfaceRef, pane?: PaneSide): void {
    const key = register(r)
    const side: PaneSide = isSession(r) ? 'left' : (pane ?? (tabs.isSplit ? 'right' : 'left'))
    if (side === 'right') {
      if (!tabs.isSplit) {
        // Open in the right half: the session on screen (else the last one
        // viewed) goes left; with none there is no split.
        const session = sessionRef()
        if (!session) {
          tabs.focusedPane = 'left'
          setLeft(r)
          return
        }
        setLeft(session)
        tabs.setSplitMode(true)
      }
      tabs.setRight(key)
      tabs.focusedPane = 'right'
      return
    }
    tabs.focusedPane = 'left'
    setLeft(r)
  }

  // Back / Forward, or a pasted deep link.
  function onHashChange(): void {
    const r = parseSurfaceHash(window.location.hash)
    if (!r || sameSurface(left.value, r)) return
    register(r)
    if (tabs.isSplit && !isSession(r)) {
      // Not a session: shown in the right half (the hash keeps the left one).
      tabs.setRight(surfaceRefKey(r))
      tabs.focusedPane = 'right'
      writeHash(left.value, true)
      return
    }
    if (r.kind === 'project') tabs.setLeft(surfaceRefKey(r))
    left.value = r
  }
  window.addEventListener('hashchange', onHashChange)

  // A session shown on its own (its project unknown when opened: a link
  // landing before the run list arrived) moves into its project tab.
  const stopUpgrade = watch(
    () => (left.value.kind === 'run' ? (projectOf(left.value.runId) ?? null) : null),
    (projectId) => {
      const cur = left.value
      if (projectId && cur.kind === 'run') {
        register({ kind: 'project', projectId, runId: cur.runId })
        setLeft({ kind: 'project', projectId, runId: cur.runId }, true)
      }
    },
    { immediate: true },
  )

  const right = computed<SurfaceRef | null>(() => {
    const key = tabs.splitId
    const entry = key ? tabs.entry(key) : null
    return entry ? refForEntry(entry) : null
  })

  /** The tab key of the left pane (a project-less session has none in the strip). */
  const leftKey = computed(() => surfaceRefKey(left.value))

  function isOnScreen(e: TabEntry): boolean {
    const key = tabEntryKey(e)
    return key === leftKey.value || key === tabs.splitId
  }

  function currentEntry(): TabEntry | null {
    if (tabs.isSplit && tabs.focusedPane === 'right') return tabs.entry(tabs.splitId)
    return tabs.entry(leftKey.value)
  }

  function lookOf(e: TabEntry): 'active' | 'visible' | 'idle' {
    const key = tabEntryKey(e)
    const active = tabs.isSplit && tabs.focusedPane === 'right' ? key === tabs.splitId : key === leftKey.value
    return active ? 'active' : isOnScreen(e) ? 'visible' : 'idle'
  }

  function refOf(e: TabEntry): SurfaceRef {
    return refForEntry(e) ?? DEFAULT_SURFACE
  }

  function selectEntry(e: TabEntry): void {
    const key = tabEntryKey(e)
    if (tabs.isSplit && key === tabs.splitId) {
      tabs.focusedPane = 'right'
      return
    }
    if (key === leftKey.value) {
      tabs.focusedPane = 'left'
      return
    }
    open(refOf(e))
  }

  function dropEntry(e: TabEntry): TabEntry | null {
    if (e.type === 'project') return tabs.close(e.projectId)
    if (e.type === 'page') return tabs.closePage(e.id)
    return tabs.closeSurface(e.id)
  }

  function closeEntry(e: TabEntry): void {
    const wasLeft = tabEntryKey(e) === leftKey.value
    const next = dropEntry(e)
    if (wasLeft) leftClosed(next)
  }

  /** The left pane's tab went: its neighbour `next` takes its place (while
   * split, another session, else the split ends). */
  function leftClosed(next: TabEntry | null): void {
    if (tabs.isSplit) {
      const session = storedSession()
      if (session) return setLeft(session)
      const r = right.value
      tabs.setSplitMode(false)
      return setLeft(r ?? (next ? refOf(next) : DEFAULT_SURFACE))
    }
    const target = next ? refOf(next) : DEFAULT_SURFACE
    register(target)
    setLeft(target)
  }

  function closeOtherEntries(e: TabEntry): void {
    const keep = tabEntryKey(e)
    tabs.setSplitMode(false)
    if (keep !== leftKey.value) open(refOf(e))
    for (const other of [...tabs.entries]) {
      if (tabEntryKey(other) === keep || other.pinned) continue
      dropEntry(other)
    }
  }

  function entriesRightOf(e: TabEntry): TabEntry[] {
    const at = tabs.entries.findIndex((x) => tabEntryKey(x) === tabEntryKey(e))
    return at < 0 ? [] : tabs.entries.slice(at + 1).filter((x) => !x.pinned)
  }

  function closeEntriesRightOf(e: TabEntry): void {
    const gone = entriesRightOf(e)
    const leftGoes = gone.some((x) => tabEntryKey(x) === leftKey.value)
    gone.forEach(dropEntry)
    // As closing that tab alone: `e` takes its place, or (split) another
    // session does, else the split ends — never a session without its tab.
    if (leftGoes) leftClosed(e)
  }

  function idleEntries(busy: (e: TabEntry) => boolean): TabEntry[] {
    return tabs.entries.filter((x) => !x.pinned && !isOnScreen(x) && !busy(x))
  }

  const canSplit = computed(() => tabs.isSplit || !!sessionRef())

  function toggleSplit(): void {
    if (tabs.isSplit) {
      // Off: the focused half shows full width.
      const r = tabs.focusedPane === 'right' ? right.value : null
      tabs.setSplitMode(false)
      if (r) setLeft(r)
      return
    }
    const session = sessionRef()
    if (!session) return
    const onScreen = left.value
    if (!isSession(onScreen)) tabs.setRight(surfaceRefKey(onScreen))
    tabs.setSplitMode(true)
    tabs.focusedPane = isSession(onScreen) ? 'left' : 'right'
    setLeft(session)
  }

  function canOpenInRightHalf(e: TabEntry): boolean {
    if (e.type === 'project') return false
    if (tabs.isSplit) return tabs.splitId !== tabEntryKey(e)
    return !!sessionRef()
  }

  function openInRightHalf(e: TabEntry): void {
    if (!canOpenInRightHalf(e)) return
    open(refOf(e), 'right')
  }

  function goToTabNumber(n: number): void {
    const entries = tabs.entries
    const e = n >= 9 ? entries[entries.length - 1] : entries[n - 1]
    if (e) selectEntry(e)
  }

  function goToTabOffset(delta: number): void {
    const entries = tabs.entries
    if (!entries.length) return
    const cur = currentEntry()
    const at = cur ? entries.findIndex((e) => tabEntryKey(e) === tabEntryKey(cur)) : -1
    const next = at < 0 ? (delta > 0 ? 0 : entries.length - 1) : (at + delta + entries.length) % entries.length
    selectEntry(entries[next])
  }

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
      open(isWebPage(kind) ? pageRef(kind, params) : { kind: 'surface', surface: kind, params })
    },
    setParams(shown, params) {
      if (shown.kind === 'page') {
        // A page re-pointed in place (the Processes filter): same tab, its
        // full path remembers the params (the right half reads it from there).
        const r = pageRef(shown.page, params)
        register(r)
        if (sameSurface(left.value, shown)) setLeft(r, true)
        return
      }
      if (shown.kind !== 'surface') return
      const r: SurfaceRef = { kind: 'surface', surface: shown.surface, params }
      // Same tab (files are keyed by their path: those are opened, not re-pointed).
      if (surfaceRefKey(r) !== surfaceRefKey(shown)) return
      register(r)
      if (sameSurface(left.value, shown)) setLeft(r, true)
    },
    setFocused(pane) {
      tabs.focusedPane = pane
    },
    resolve: (r) => paneComponent(paneKeyOf(r)),
    dispose() {
      window.removeEventListener('hashchange', onHashChange)
      stopUpgrade()
    },
    forgetAll() {
      tabs.setSplitMode(false)
      tabs.setRight(null)
      for (const e of [...tabs.entries]) dropEntry(e)
      for (const key of Object.keys(tabs.colors)) tabs.setColor(key, null)
      tabs.setAutoSort(false)
      tabs.setRatio(DEFAULT_SPLIT_RATIO)
      try {
        localStorage.removeItem(WORKSPACE_TABS_KEY)
      } catch {
        /* storage unavailable: nothing was kept */
      }
      left.value = DEFAULT_SURFACE
      history.replaceState(null, '', `${window.location.pathname}${window.location.search}`)
    },
    forgetRun(runId) {
      tabs.forgetRun(runId)
      const cur = left.value
      if (runIdOf(cur) !== runId) return
      const next: SurfaceRef =
        cur.kind === 'project' ? { kind: 'project', projectId: cur.projectId, runId: null } : DEFAULT_SURFACE
      register(next)
      setLeft(next, true)
    },
    currentEntry,
    lookOf,
    selectEntry,
    closeEntry,
    closeOtherEntries,
    entriesRightOf,
    closeEntriesRightOf,
    idleEntries,
    closeIdleEntries: (busy) => idleEntries(busy).forEach(dropEntry),
    canSplit,
    toggleSplit,
    canOpenInRightHalf,
    openInRightHalf,
    goToTabNumber,
    goToTabOffset,
    closeCurrentTab() {
      const cur = currentEntry()
      if (cur) closeEntry(cur)
    },
  }
}
