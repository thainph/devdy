/**
 * Decides how a new app-menu spec reaches the native menu bar (lib/appMenu.ts).
 *
 * Installing a whole menu (`set_app_menu`) rebuilds every native item on the
 * main thread and stalls the webview's paint, yet a navigation usually only
 * flips a label ("Hide" / "Show List") or greys a Session item. When the two
 * specs differ in nothing but the label / enabled state of clickable items,
 * those items are patched in place (`update_app_menu_items`) instead.
 */

export type ItemSpec =
  | { kind: 'item'; id: string; label: string; accelerator?: string; enabled?: boolean }
  | { kind: 'predefined'; role: string; label?: string }
  | { kind: 'submenu'; label: string; items: ItemSpec[] }
  // Replaced in Rust by the open-window list the tray keeps (see tray.rs).
  | { kind: 'windowList' }
  | { kind: 'separator' }

export interface MenuSpec {
  submenus: { label: string; items: ItemSpec[] }[]
}

export interface ItemUpdate {
  id: string
  label?: string
  enabled?: boolean
}

export type MenuChange =
  | { kind: 'none' }
  | { kind: 'install' }
  | { kind: 'update'; updates: ItemUpdate[] }

/** The spec without the patchable fields: equal shapes can be patched in place. */
function shape(items: ItemSpec[]): unknown[] {
  return items.map((item) => {
    if (item.kind === 'item') return { kind: 'item', id: item.id, accelerator: item.accelerator ?? null }
    if (item.kind === 'submenu') return { kind: 'submenu', label: item.label, items: shape(item.items) }
    return item
  })
}

function clickable(items: ItemSpec[], out: Extract<ItemSpec, { kind: 'item' }>[] = []) {
  for (const item of items) {
    if (item.kind === 'item') out.push(item)
    else if (item.kind === 'submenu') clickable(item.items, out)
  }
  return out
}

function allItems(spec: MenuSpec): ItemSpec[] {
  return spec.submenus.map((s): ItemSpec => ({ kind: 'submenu', label: s.label, items: s.items }))
}

/** How to get the menu bar from `prev` (installed, or null) to `next`. */
export function diffMenuSpec(prev: MenuSpec | null, next: MenuSpec): MenuChange {
  if (!prev) return { kind: 'install' }
  const a = allItems(prev)
  const b = allItems(next)
  if (JSON.stringify(shape(a)) !== JSON.stringify(shape(b))) return { kind: 'install' }
  const before = clickable(a)
  const updates: ItemUpdate[] = []
  clickable(b).forEach((item, i) => {
    const old = before[i]
    const update: ItemUpdate = { id: item.id }
    if (item.label !== old.label) update.label = item.label
    if ((item.enabled ?? true) !== (old.enabled ?? true)) update.enabled = item.enabled ?? true
    if (update.label !== undefined || update.enabled !== undefined) updates.push(update)
  })
  return updates.length ? { kind: 'update', updates } : { kind: 'none' }
}
