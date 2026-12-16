import { shallowReactive } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { invoke } from '@/lib/tauri'
import { i18n } from '@/i18n'
import { NAV_ROUTES } from '@/lib/navigation'
import { menuText } from '@/lib/menuText'
import { diffMenuSpec, type ItemSpec, type MenuSpec } from '@/lib/appMenuDiff'

/**
 * Native menu bar (File / Edit / View / Session / Go / Tab / Window / Help).
 *
 * Tauri ships a default menu with nothing app-specific in it. This module
 * replaces it: the spec below is sent to the `set_app_menu` command, and Rust
 * reports clicks back on `menu://action` carrying the item id. Actions are
 * resolved HERE, in the frontend, because that's where the router, the layout
 * store and the quick-capture overlay live.
 *
 * Labels are built from vue-i18n, so `applyAppMenu()` must be re-run whenever
 * the language — or any state baked into the menu, like "Hide" vs "Show
 * Sidebar" or which Session items apply (see `menuBindingKey`) — changes.
 */

/** Event name emitted by the Rust side; must match `MENU_ACTION_EVENT`. */
const MENU_ACTION_EVENT = 'menu://action'

export const IS_MAC = /mac/i.test(navigator.userAgent)

export interface MenuState {
  sidebarHidden: boolean
  focusMode: boolean
  /** The list column of the screen in view: hidden?, or null when it has none. */
  listHidden: boolean | null
}

function t(key: string, named?: Record<string, unknown>): string {
  return named ? i18n.global.t(key, named) : i18n.global.t(key)
}

/**
 * An OS-provided item, labelled in the app language. Without an explicit label
 * macOS titles these in the *system* language, so an app set to Vietnamese on an
 * English Mac would show "Copy" next to "Ghi chú mới…".
 */
function os(role: string, labelKey: string): ItemSpec {
  return { kind: 'predefined', role, label: t(labelKey) }
}

const SEPARATOR: ItemSpec = { kind: 'separator' }

// Both live in the macOS app menu (and Help / File elsewhere), so the Go menu
// leaves them out rather than listing them twice.
const GO_MENU_EXCLUDED = new Set(['/settings', '/about'])

function goMenuItems(): ItemSpec[] {
  const routes = NAV_ROUTES.filter((r) => !GO_MENU_EXCLUDED.has(r.path))
  return routes.flatMap((route, index): ItemSpec[] => {
    const nextGroup = routes[index + 1]?.group
    return [
      // Same grouping as the sidebar dividers.
      ...(index > 0 && route.group !== routes[index - 1].group ? [SEPARATOR] : []),
      { kind: 'item', id: `go.${route.path}`, label: t(route.labelKey) },
      // Todos, Notes and Slack threads close out the daily-work group, as in the
      // sidebar (they are tabs too now, not windows — see Window for those).
      ...(route.group === 'work' && nextGroup !== 'work'
        ? ([
            { kind: 'item', id: 'window.todoList', label: t('menu.todoList') },
            { kind: 'item', id: 'window.noteList', label: t('menu.noteList') },
            { kind: 'item', id: 'window.slackThreads', label: menuText(t('menu.slackThreads')) },
          ] satisfies ItemSpec[])
        : []),
    ]
  })
}

// Command palette (components/CommandPalette.vue). Rust only dispatches the
// `palette.*` / `tabs.*` / `session.*` ids while no pop-out has the focus (see
// `is_main_window_only` in app_menu.rs): on macOS the menu bar — and so its
// accelerators — is app-wide, and these act on the main window alone.
function paletteItem(): ItemSpec {
  return { kind: 'item', id: 'palette.open', label: t('menu.commandPalette'), accelerator: 'CmdOrCtrl+K' }
}

function quickOpenItem(): ItemSpec {
  return { kind: 'item', id: 'palette.quickOpen', label: t('menu.quickOpen'), accelerator: 'CmdOrCtrl+P' }
}

/** Tab strip of the main window (lib/tabActions): the Tab menu, as in Safari / Chrome. */
function tabItems(): ItemSpec[] {
  return [
    // ⌘W stays Close Window (the OS item in File), so closing a tab takes ⇧.
    { kind: 'item', id: 'tabs.prev', label: t('menu.prevTab'), accelerator: 'CmdOrCtrl+Shift+BracketLeft' },
    { kind: 'item', id: 'tabs.next', label: t('menu.nextTab'), accelerator: 'CmdOrCtrl+Shift+BracketRight' },
    SEPARATOR,
    {
      kind: 'submenu',
      label: t('menu.goToTab'),
      items: [
        ...[1, 2, 3, 4, 5, 6, 7, 8].map(
          (n): ItemSpec => ({
            kind: 'item',
            id: `tabs.goto.${n}`,
            label: t('menu.tabN', { n }),
            accelerator: `CmdOrCtrl+${n}`,
          }),
        ),
        { kind: 'item', id: 'tabs.goto.9', label: t('menu.lastTab'), accelerator: 'CmdOrCtrl+9' },
      ],
    },
    SEPARATOR,
    { kind: 'item', id: 'tabs.toggleSplit', label: t('menu.toggleSplit'), accelerator: 'CmdOrCtrl+Backslash' },
    { kind: 'item', id: 'tabs.popOut', label: t('menu.popOutTab') },
    SEPARATOR,
    { kind: 'item', id: 'tabs.close', label: t('menu.closeTab'), accelerator: 'CmdOrCtrl+Shift+W' },
  ]
}

/**
 * Items acting on the session in view in the main window. Each is bound by the
 * RunView on screen only while it applies (a running turn to stop, a pending
 * permission to answer…), so an unbound item is greyed out. `file.newSession`
 * is not here: it is always enabled (App.vue binds a project-picker fallback).
 */
export const SESSION_MENU_IDS = [
  'session.stop',
  'session.approve',
  'session.deny',
  'session.popOut',
  'session.copyId',
  'session.revealLog',
] as const

function sessionItem(id: (typeof SESSION_MENU_IDS)[number], labelKey: string, accelerator?: string): ItemSpec {
  return { kind: 'item', id, label: t(labelKey), accelerator, enabled: isMenuActionBound(id) }
}

function sessionItems(): ItemSpec[] {
  return [
    // ⌘. is Focus mode; ⇧⌘. reads as "stop" without touching text editing.
    sessionItem('session.stop', 'menu.stopRun', 'CmdOrCtrl+Shift+Period'),
    SEPARATOR,
    // No accelerators: a focused permission prompt already takes ↩ / Esc, and a
    // global key could answer a request the user hasn't read.
    sessionItem('session.approve', 'menu.approvePermission'),
    sessionItem('session.deny', 'menu.denyPermission'),
    SEPARATOR,
    sessionItem('session.popOut', 'menu.popOutSession'),
    SEPARATOR,
    sessionItem('session.copyId', 'menu.copySessionId'),
    sessionItem('session.revealLog', 'menu.revealSessionLog'),
  ]
}

/**
 * Changes whenever a binding-gated item turns on or off, so the menu can be
 * rebuilt (App.vue watches it). Reactive.
 */
export function menuBindingKey(): string {
  return SESSION_MENU_IDS.map((id) => (isMenuActionBound(id) ? '1' : '0')).join('')
}

function buildSpec(state: MenuState): MenuSpec {
  const submenus: MenuSpec['submenus'] = []
  const settings: ItemSpec = {
    kind: 'item',
    id: 'go./settings',
    label: t('menu.settings'),
    // ⌘, for Settings is a platform convention. Every accelerator is also
    // listed on the About screen (lib/shortcuts) — keep the two in step.
    accelerator: 'CmdOrCtrl+,',
  }
  const about: ItemSpec = { kind: 'item', id: 'go./about', label: t('menu.about') }

  // macOS puts app-level items (about / settings / services / hide / quit) in a
  // first submenu named after the app. On Windows/Linux that submenu doesn't
  // exist: Settings and Quit ride along in File, About in Help.
  if (IS_MAC) {
    submenus.push({
      label: 'Devdy',
      items: [
        // The app's own About page rather than the bare OS panel, so there's
        // one About, not two.
        about,
        SEPARATOR,
        settings,
        SEPARATOR,
        os('services', 'menu.services'),
        SEPARATOR,
        os('hide', 'menu.hide'),
        os('hideOthers', 'menu.hideOthers'),
        os('showAll', 'menu.showAll'),
        SEPARATOR,
        os('quit', 'menu.quit'),
      ],
    })
  }

  submenus.push({
    label: t('menu.file'),
    items: [
      {
        kind: 'item',
        id: 'file.newSession',
        label: t('menu.newSession'),
        // The project screen starts it in its project; anywhere else App.vue's
        // fallback asks for the project first (command palette, project mode).
        accelerator: 'CmdOrCtrl+N',
      },
      { kind: 'item', id: 'file.newTodo', label: t('menu.newTodo'), accelerator: 'CmdOrCtrl+Alt+N' },
      { kind: 'item', id: 'file.newNote', label: t('menu.newNote') },
      SEPARATOR,
      ...(IS_MAC
        ? [os('closeWindow', 'menu.closeWindow')]
        : [settings, SEPARATOR, os('closeWindow', 'menu.closeWindow'), os('quit', 'menu.quit')]),
    ],
  })

  // Not optional: on macOS the system only delivers ⌘C/⌘V/⌘Z to the webview
  // when the menu bar actually contains those items. Dropping this submenu
  // silently kills clipboard shortcuts across the whole app.
  submenus.push({
    label: t('menu.edit'),
    items: [
      os('undo', 'menu.undo'),
      os('redo', 'menu.redo'),
      SEPARATOR,
      os('cut', 'menu.cut'),
      os('copy', 'menu.copy'),
      os('paste', 'menu.paste'),
      os('selectAll', 'menu.selectAll'),
    ],
  })

  // Layout toggles only; things that open a window live under Window.
  submenus.push({
    label: t('menu.view'),
    items: [
      paletteItem(),
      SEPARATOR,
      {
        kind: 'item',
        id: 'view.toggleSidebar',
        label: state.sidebarHidden ? t('menu.showSidebar') : t('menu.hideSidebar'),
        // macOS's own Show/Hide Sidebar key (Finder, Notes); ⌘B is the list's.
        accelerator: IS_MAC ? 'Ctrl+Cmd+S' : 'Ctrl+Alt+S',
      },
      {
        kind: 'item',
        id: 'view.toggleList',
        // The list column of the screen in view (null: this screen has none).
        label: state.listHidden ? t('menu.showList') : t('menu.hideList'),
        accelerator: 'CmdOrCtrl+B',
        enabled: state.listHidden !== null,
      },
      {
        kind: 'item',
        id: 'view.toggleFocus',
        label: state.focusMode ? t('menu.exitFocusMode') : t('menu.enterFocusMode'),
        accelerator: 'CmdOrCtrl+Period',
      },
      SEPARATOR,
      // UI scale of every Devdy window (lib/uiScaleRuntime), like a browser's zoom.
      { kind: 'item', id: 'view.zoomIn', label: t('menu.zoomIn'), accelerator: 'CmdOrCtrl+Equal' },
      { kind: 'item', id: 'view.zoomOut', label: t('menu.zoomOut'), accelerator: 'CmdOrCtrl+Minus' },
      { kind: 'item', id: 'view.zoomReset', label: t('menu.zoomReset'), accelerator: 'CmdOrCtrl+0' },
      SEPARATOR,
      // The OS full-screen item only exists on macOS; elsewhere it's a no-op,
      // so the window is toggled from the frontend instead.
      IS_MAC
        ? os('fullscreen', 'menu.fullscreen')
        : { kind: 'item', id: 'view.toggleFullscreen', label: t('menu.fullscreen') },
    ],
  })

  // Session sits next to View: like View it acts on what's on screen, while
  // Go / Tab / Window stay together as the navigation menus (Chrome's order).
  submenus.push({ label: t('menu.session'), items: sessionItems() })

  submenus.push({ label: t('menu.go'), items: [quickOpenItem(), SEPARATOR, ...goMenuItems()] })

  submenus.push({ label: t('menu.tab'), items: tabItems() })

  submenus.push({
    label: t('menu.window'),
    items: [
      os('minimize', 'menu.minimize'),
      os('maximize', IS_MAC ? 'menu.zoom' : 'menu.maximize'),
      SEPARATOR,
      // Its own window by design (the vault only opens there); Todos / Notes /
      // Slack threads moved to Go — they open as tabs or windows per Settings.
      { kind: 'item', id: 'window.secretNotes', label: t('menu.secretNotes') },
      SEPARATOR,
      { kind: 'windowList' },
      ...(IS_MAC ? [SEPARATOR, os('bringAllToFront', 'menu.bringAllToFront')] : []),
    ],
  })

  submenus.push({
    label: t('menu.help'),
    items: [
      { kind: 'item', id: 'help.shortcuts', label: t('menu.shortcuts'), accelerator: 'CmdOrCtrl+Slash' },
      { kind: 'item', id: 'help.docs', label: t('menu.docs') },
      { kind: 'item', id: 'help.reportIssue', label: t('menu.reportIssue') },
      { kind: 'item', id: 'help.openLogs', label: t('menu.openLogs') },
      SEPARATOR,
      // Reload drops all in-memory UI state, so it's tucked away here rather
      // than sitting in View where it's easy to hit by mistake.
      {
        kind: 'submenu',
        label: t('menu.developer'),
        items: [{ kind: 'item', id: 'help.reload', label: t('menu.reload') }],
      },
      ...(IS_MAC ? [] : [SEPARATOR, about]),
    ],
  })

  return { submenus }
}

/** Install (or re-install) the menu for the given layout state. */
// `set_app_menu` rebuilds and installs every native item on the main thread,
// which stalls the webview's paint — and App.vue asks on every navigation, so a
// tab switch used to flicker. Calls are coalesced (a tab switch unbinds the old
// RunView's items and binds the new one's in quick succession); then a spec
// equal to the one installed is not sent at all, and one differing only in
// labels / enabled states is patched in place (see lib/appMenuDiff.ts).
const APPLY_DELAY_MS = 120
let pendingState: (() => MenuState) | null = null
let applyTimer: ReturnType<typeof setTimeout> | null = null
let installedSpec: MenuSpec | null = null

/**
 * Install the menu for the state `getState` reads once the burst has settled
 * (it may read the DOM, so it runs late, not at call time).
 */
export function applyAppMenu(getState: () => MenuState): void {
  pendingState = getState
  if (applyTimer) return
  applyTimer = setTimeout(() => {
    applyTimer = null
    const read = pendingState
    pendingState = null
    if (read) void installSpec(buildSpec(read()))
  }, APPLY_DELAY_MS)
}

async function installSpec(spec: MenuSpec): Promise<void> {
  const change = diffMenuSpec(installedSpec, spec)
  if (change.kind === 'none') return
  installedSpec = spec
  try {
    if (change.kind === 'update') await invoke('update_app_menu_items', { updates: change.updates })
    else await invoke('set_app_menu', { spec })
  } catch {
    // Outside the Tauri shell (browser dev) there is no menu bar to set; let a
    // later call retry rather than treat this spec as installed.
    installedSpec = null
  }
}

// ── Action dispatch ─────────────────────────────────────────────────────────

type MenuHandler = () => void

// Reactive so the menu can grey out an item whose screen isn't mounted (see
// `isMenuActionBound`). Each id keeps a stack of handlers: the top one runs,
// and unbinding it hands the id back to the one below — e.g. RunView's New
// Session over App.vue's project-picker fallback. Arrays are replaced, never
// mutated, so the shallow reactivity sees every change.
const handlers = shallowReactive(new Map<string, MenuHandler[]>())

/**
 * Bind an action id to a handler for as long as a component is alive. Returns
 * the unbind function. Used for actions only one screen can perform — e.g. only
 * RunView can stop the session in view. A `fallback` goes to the bottom of the
 * stack, so it only runs while nothing else is bound — whatever the mount order
 * (App.vue mounts after the screens inside it).
 */
export function registerMenuAction(id: string, handler: MenuHandler, opts: { fallback?: boolean } = {}): () => void {
  const stack = handlers.get(id) ?? []
  handlers.set(id, opts.fallback ? [handler, ...stack] : [...stack, handler])
  return () => {
    const stack = handlers.get(id)
    if (!stack?.includes(handler)) return
    const rest = stack.filter((h) => h !== handler)
    if (rest.length) handlers.set(id, rest)
    else handlers.delete(id)
  }
}

/** Whether some live component currently handles `id`. Reactive. */
export function isMenuActionBound(id: string): boolean {
  return handlers.has(id)
}

/** Run a bound action as if its menu item was clicked (e.g. from the command palette). */
export function triggerMenuAction(id: string): void {
  const stack = handlers.get(id)
  stack?.[stack.length - 1]?.()
}

/** Subscribe to menu clicks coming from Rust. Returns an unlisten function. */
export async function listenMenuActions(): Promise<UnlistenFn> {
  return listen<string>(MENU_ACTION_EVENT, (event) => {
    if (typeof event.payload === 'string') triggerMenuAction(event.payload)
  })
}
