/**
 * The desktop layout's keyboard: the desktop app's shortcuts (lib/shortcuts)
 * with the browser-reserved ones moved from ⌘ to ⌥ (lib/shortcutsWeb). Only
 * the keys the page owns are taken (`preventDefault`), so ⌘W, ⌘Q, ⌘1…9 and
 * zoom stay the browser's. Screen keys (the composer's, a permission prompt's,
 * the Dashboard's j / k) belong to their panes.
 */
import { matchWebShortcut, webShortcutApplies, type WebCommand } from '@/lib/shortcutsWeb'

/** ⌘ is the Mod key (else Ctrl). */
export function isMacPlatform(): boolean {
  const nav = navigator as Navigator & { userAgentData?: { platform?: string } }
  const platform = nav.userAgentData?.platform || navigator.platform || navigator.userAgent
  return /mac|iphone|ipad|ipod/i.test(platform)
}

export type WebCommandHandler = (command: WebCommand) => void

/** A dialog or menu that owns the keyboard is open. The pending-request cards
 * in the corner (`data-permission-stack`) are not modal: they wait while the
 * user keeps working, so they never count. */
export function modalOpen(menus = false): boolean {
  const sel = menus ? '[role="dialog"], [role="menu"]' : '[role="dialog"]'
  return [...document.querySelectorAll(sel)].some((el) => !el.closest('[data-permission-stack]'))
}

/** Listen for the shell's shortcuts on `window`. Returns the unbind function. */
export function installKeymap(handle: WebCommandHandler, mac = isMacPlatform()): () => void {
  const onKeydown = (e: KeyboardEvent) => {
    if (e.defaultPrevented) return
    const altGraph = typeof e.getModifierState === 'function' && e.getModifierState('AltGraph')
    const command = matchWebShortcut(
      {
        key: e.key,
        code: e.code,
        metaKey: e.metaKey,
        ctrlKey: e.ctrlKey,
        altKey: e.altKey,
        shiftKey: e.shiftKey,
        isComposing: e.isComposing,
        altGraph,
      },
      mac,
    )
    if (!command) return
    // ⌥ alone types characters: leave it to a field, and to an open dialog.
    const ctx = { typing: isEditableTarget(e.target), dialogOpen: modalOpen() }
    if (!webShortcutApplies(command, ctx)) return
    e.preventDefault()
    handle(command)
  }
  window.addEventListener('keydown', onKeydown)
  return () => window.removeEventListener('keydown', onKeydown)
}

/** True when the event target edits text (Backspace / Esc belong to it). */
export function isEditableTarget(el: EventTarget | null): boolean {
  const node = el as HTMLElement | null
  if (!node || typeof node.closest !== 'function') return false
  if (node.isContentEditable) return true
  return !!node.closest('input, textarea, select, [contenteditable=""], [contenteditable="true"]')
}
