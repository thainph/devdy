// The desktop's shortcuts (lib/shortcuts) as the Remote Control web client
// takes them. A browser keeps some keys for itself (⌘1…9 switch its tabs,
// ⌘N opens a window, ⌘⇧W closes one, ⌘, opens Chrome's settings…); those move
// from ⌘ to ⌥ — one rule, easy to remember. ⌘W / ⌘Q have no web version, and
// ⌘= / ⌘- / ⌘0 are the browser's own zoom. Everything else is the same key.
//
// `matchWebShortcut` turns a keydown into the shell command it means
// (C/desktop/keymap.ts binds it). Keys are matched by `code` where ⌥ would
// change the character (⌥1 types "¡" on a Mac).
//
// Pure logic only — no Vue / router / Tauri imports — so it is unit-tested
// directly (src/lib/__tests__/shortcutsWeb.test.mjs).
import { SHORTCUT_GROUPS, type ShortcutGroup, type ShortcutKey } from './shortcuts.ts'

/** How the web client takes one desktop shortcut. */
export type WebShortcut =
  | { kind: 'same' }
  | { kind: 'remap'; keys: ShortcutKey[][] }
  /** Only the browser's (⌘W, ⌘Q): no web version. */
  | { kind: 'none' }
  /** The browser's zoom does it (⌘= / ⌘- / ⌘0). */
  | { kind: 'browser' }

/** Shortcut id (lib/shortcuts) → its web keys, for the ones that differ. */
export const WEB_REMAP: Readonly<Record<string, WebShortcut>> = {
  settings: { kind: 'remap', keys: [['Alt', ',']] },
  quit: { kind: 'none' },
  gotoTab: { kind: 'remap', keys: [['Alt', '1…8']] },
  lastTab: { kind: 'remap', keys: [['Alt', '9']] },
  prevNextTab: { kind: 'remap', keys: [['Alt', 'Shift', '['], ['Alt', 'Shift', ']']] },
  closeTab: { kind: 'remap', keys: [['Alt', 'Shift', 'W']] },
  closeWindow: { kind: 'none' },
  zoom: { kind: 'browser' },
  zoomReset: { kind: 'browser' },
  newSession: { kind: 'remap', keys: [['Alt', 'N']] },
}

export function webShortcut(id: string): WebShortcut {
  return WEB_REMAP[id] ?? { kind: 'same' }
}

export interface WebShortcutRow {
  id: string
  /** The desktop's keys (this platform's). */
  keys: ShortcutKey[][]
  web: WebShortcut
}

export interface WebShortcutGroup {
  id: string
  items: WebShortcutRow[]
}

/** The About page's table: every desktop shortcut (mac-only ones too: the
 * column says the browser has none) with its web column. */
export function webShortcutGroups(groups: readonly ShortcutGroup[] = SHORTCUT_GROUPS): WebShortcutGroup[] {
  return groups.map((g) => ({
    id: g.id,
    items: g.items.map((s) => ({ id: s.id, keys: s.keys, web: webShortcut(s.id) })),
  }))
}

/** The modifier state + key of a keydown (a KeyboardEvent fits). */
export interface KeyLike {
  key: string
  code: string
  metaKey: boolean
  ctrlKey: boolean
  altKey: boolean
  shiftKey: boolean
  isComposing?: boolean
  /** AltGr held (`getModifierState('AltGraph')`): Windows / Linux report it as
   * Ctrl+Alt, but it types a character (AltGr+S = ś), never a shortcut. */
  altGraph?: boolean
}

/** What a web shortcut asks the shell to do. */
export type WebCommand =
  | { cmd: 'palette' }
  | { cmd: 'quickOpen' }
  | { cmd: 'settings' }
  | { cmd: 'shortcuts' }
  /** 1…8 = that tab, 9 = the last one. */
  | { cmd: 'gotoTab'; n: number }
  | { cmd: 'tabOffset'; delta: -1 | 1 }
  | { cmd: 'closeTab' }
  | { cmd: 'toggleSplit' }
  | { cmd: 'toggleSidebar' }
  | { cmd: 'toggleList' }
  | { cmd: 'toggleFocus' }
  | { cmd: 'newSession' }
  | { cmd: 'newTodo' }

/**
 * The shell command a keydown means, or null. `mac`: ⌘ is the Mod key (else
 * Ctrl, and ⌃⌘S is Ctrl+Alt+S as on the desktop). Only exact modifier sets
 * match, so ⌘⇧K or ⌥⌘1 stay the browser's / the page's.
 */
export function matchWebShortcut(e: KeyLike, mac: boolean): WebCommand | null {
  if (e.isComposing || e.altGraph) return null
  const mod = mac ? e.metaKey : e.ctrlKey
  // The "other" Ctrl/⌘: held only by the sidebar chord on a Mac.
  const extra = mac ? e.ctrlKey : e.metaKey
  const { altKey: alt, shiftKey: shift, code } = e
  const key = e.key.length === 1 ? e.key.toLowerCase() : e.key

  // ⌃⌘S (Mac) / Ctrl+Alt+S: the sidebar.
  if (code === 'KeyS' && !shift && (mac ? mod && e.ctrlKey && !alt : mod && alt && !e.metaKey)) {
    return { cmd: 'toggleSidebar' }
  }
  if (extra) return null

  // ⌘ alone.
  if (mod && !alt && !shift) {
    if (code === 'KeyK' || key === 'k') return { cmd: 'palette' }
    if (code === 'KeyP' || key === 'p') return { cmd: 'quickOpen' }
    if (code === 'Slash' || key === '/') return { cmd: 'shortcuts' }
    if (code === 'Backslash' || key === '\\') return { cmd: 'toggleSplit' }
    if (code === 'KeyB' || key === 'b') return { cmd: 'toggleList' }
    if (code === 'Period' || key === '.') return { cmd: 'toggleFocus' }
    return null
  }
  // ⌘⌥N: a new todo.
  if (mod && alt && !shift) return code === 'KeyN' ? { cmd: 'newTodo' } : null
  if (mod) return null

  // ⌥ alone: the remapped ones.
  if (alt && !shift) {
    const digit = /^Digit([1-9])$/.exec(code)
    if (digit) return { cmd: 'gotoTab', n: Number(digit[1]) }
    if (code === 'Comma') return { cmd: 'settings' }
    if (code === 'KeyN') return { cmd: 'newSession' }
    return null
  }
  if (alt && shift) {
    if (code === 'BracketLeft') return { cmd: 'tabOffset', delta: -1 }
    if (code === 'BracketRight') return { cmd: 'tabOffset', delta: 1 }
    if (code === 'KeyW') return { cmd: 'closeTab' }
  }
  return null
}

/**
 * Keys the browser keeps for itself (no page may rely on them): the reason the
 * remaps above exist. ⌘ = Mod.
 */
export function isWebReserved(keys: readonly ShortcutKey[]): boolean {
  const mods = new Set(keys.slice(0, -1))
  const last = keys[keys.length - 1]
  if (!mods.has('Mod') || mods.has('Alt') || mods.has('Ctrl')) return false
  if (mods.has('Shift')) return last === '[' || last === ']' || last === 'W'
  return ['1…8', '9', 'N', 'W', 'Q', 'T', ',', '=', '-', '0'].includes(last) || /^[1-9]$/.test(last)
}

/** The commands on ⌥ alone (the remaps): ⌥ also types characters (⌥N ñ, ⌥⇧] ’,
 * ⌥1 ¡ on a Mac), so these never fire while typing or behind a dialog. */
const ALT_ONLY: ReadonlySet<WebCommand['cmd']> = new Set(['gotoTab', 'tabOffset', 'closeTab', 'settings', 'newSession'])

export interface ShortcutContext {
  /** The key went to a text field / contenteditable. */
  typing: boolean
  /** A dialog is open over the page. */
  dialogOpen: boolean
}

/** Whether the shell should act on `command` here. ⌘ commands (⌘K, ⌘P, ⌘\…)
 * work everywhere, in fields too, as on the desktop. */
export function webShortcutApplies(command: WebCommand, ctx: ShortcutContext): boolean {
  if (!ALT_ONLY.has(command.cmd)) return true
  return !ctx.typing && !ctx.dialogOpen
}
