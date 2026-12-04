/**
 * The desktop layout's keyboard: the desktop app's shortcuts (lib/shortcuts)
 * with the browser-reserved ones moved from ⌘ to ⌥ (lib/shortcutsWeb). Only
 * the keys the page owns are taken (`preventDefault`), so ⌘W, ⌘Q, ⌘1…9 and
 * zoom stay the browser's. Screen keys (the composer's, a permission prompt's,
 * the Dashboard's j / k) belong to their panes.
 */
import { matchWebShortcut, type WebCommand } from '@/lib/shortcutsWeb'

/** ⌘ is the Mod key (else Ctrl). */
export function isMacPlatform(): boolean {
  const nav = navigator as Navigator & { userAgentData?: { platform?: string } }
  const platform = nav.userAgentData?.platform || navigator.platform || navigator.userAgent
  return /mac|iphone|ipad|ipod/i.test(platform)
}

export type WebCommandHandler = (command: WebCommand) => void

/** Listen for the shell's shortcuts on `window`. Returns the unbind function. */
export function installKeymap(handle: WebCommandHandler, mac = isMacPlatform()): () => void {
  const onKeydown = (e: KeyboardEvent) => {
    if (e.defaultPrevented) return
    const command = matchWebShortcut(e, mac)
    if (!command) return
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
