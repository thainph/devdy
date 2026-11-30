// Keyboard model shared by DropdownMenu and ContextMenu (WAI-ARIA menu pattern):
// ↑/↓ move between items (wrapping), Home/End jump to the ends. Items are the
// panel's menuitem* rows (DropdownItem, ListMenuCheck); a text field inside a
// filter menu keeps its own arrow keys.

const ITEM = '[role="menuitem"], [role="menuitemcheckbox"], [role="menuitemradio"]'

export function menuItems(panel: HTMLElement): HTMLElement[] {
  return [...panel.querySelectorAll<HTMLElement>(ITEM)].filter(
    (el) => !(el as HTMLButtonElement).disabled && el.getAttribute('aria-disabled') !== 'true' && el.getClientRects().length > 0,
  )
}

/** Focus the first (or last) item. Returns false when the menu has none. */
export function focusMenuEdge(panel: HTMLElement | null, edge: 'first' | 'last' = 'first'): boolean {
  if (!panel) return false
  const items = menuItems(panel)
  const el = edge === 'first' ? items[0] : items[items.length - 1]
  el?.focus()
  return !!el
}

/** Handle arrow / Home / End inside the menu panel. */
export function onMenuArrowKeys(e: KeyboardEvent, panel: HTMLElement | null) {
  if (!panel || e.defaultPrevented) return
  const t = e.target as HTMLElement | null
  if (t && (t.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(t.tagName))) return
  const items = menuItems(panel)
  if (!items.length) return
  const i = items.indexOf(document.activeElement as HTMLElement)
  let next: number
  switch (e.key) {
    case 'ArrowDown':
      next = i < 0 ? 0 : (i + 1) % items.length
      break
    case 'ArrowUp':
      next = i < 0 ? items.length - 1 : (i - 1 + items.length) % items.length
      break
    case 'Home':
      next = 0
      break
    case 'End':
      next = items.length - 1
      break
    default:
      return
  }
  e.preventDefault()
  items[next].focus()
}
