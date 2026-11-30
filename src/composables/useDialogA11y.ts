// Keyboard + focus behaviour shared by Modal and Drawer (WAI-ARIA dialog pattern).
//
// - Escape closes only the TOPMOST open dialog (a ConfirmModal over a Modal
//   closes alone), and not when a popup owns the key: a menu / listbox that is
//   open outside the panel (teleported AppSelect, DropdownMenu), or a handler
//   that already called preventDefault.
// - On open, focus moves into the panel unless something inside already took it
//   (an autofocus field); on close, it goes back to what had it before.
// - Tab / Shift+Tab wrap inside the panel. This only reroutes Tab — it never
//   pulls focus back from a teleported menu or select opened from the dialog.
import { nextTick, onBeforeUnmount, watch, type Ref } from 'vue'

const FOCUSABLE = [
  'a[href]',
  'button:not([disabled])',
  'input:not([disabled]):not([type="hidden"])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[contenteditable="true"]',
  '[tabindex]:not([tabindex="-1"])',
].join(',')

/** Open dialogs, oldest first; the last one owns Escape. */
const stack: symbol[] = []

function focusables(root: HTMLElement): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(
    (el) => el.tabIndex >= 0 && el.getClientRects().length > 0,
  )
}

/** A menu / listbox / radix popover open outside `panel` that should get Escape first. */
function popupOwnsEscape(panel: HTMLElement | null): boolean {
  return [...document.querySelectorAll('[role="menu"], [role="listbox"], [data-radix-popper-content-wrapper]')].some(
    (el) => !panel?.contains(el) && el.getClientRects().length > 0,
  )
}

export function useDialogA11y(opts: {
  open: Ref<boolean>
  panel: Ref<HTMLElement | null>
  /** Called on Escape when this dialog is topmost. */
  onEscape: () => void
}) {
  const id = Symbol('dialog')
  let returnFocus: HTMLElement | null = null

  function onKey(e: KeyboardEvent) {
    if (stack[stack.length - 1] !== id) return
    if (e.key === 'Escape') {
      if (e.defaultPrevented || popupOwnsEscape(opts.panel.value)) return
      e.preventDefault()
      opts.onEscape()
    }
  }

  function onPanelKeydown(e: KeyboardEvent) {
    if (e.key !== 'Tab' || e.defaultPrevented) return
    const panel = opts.panel.value
    if (!panel) return
    const items = focusables(panel)
    if (!items.length) {
      e.preventDefault()
      panel.focus()
      return
    }
    const first = items[0]
    const last = items[items.length - 1]
    const active = document.activeElement
    if (e.shiftKey && (active === first || active === panel)) {
      e.preventDefault()
      last.focus()
    } else if (!e.shiftKey && active === last) {
      e.preventDefault()
      first.focus()
    }
  }

  function activate() {
    if (stack.includes(id)) return
    stack.push(id)
    window.addEventListener('keydown', onKey)
    const active = document.activeElement
    returnFocus = active instanceof HTMLElement && active !== document.body ? active : null
    nextTick(() => {
      const panel = opts.panel.value
      if (!panel || panel.contains(document.activeElement)) return
      panel.focus({ preventScroll: true })
    })
  }

  function deactivate() {
    const i = stack.indexOf(id)
    if (i === -1) return
    stack.splice(i, 1)
    window.removeEventListener('keydown', onKey)
    const target = returnFocus
    returnFocus = null
    const panel = opts.panel.value
    const active = document.activeElement
    // Only hand focus back if it was in the dialog (or got dropped to <body>):
    // a click that moved focus elsewhere keeps it there.
    const focusWasInside = !active || active === document.body || !!panel?.contains(active)
    if (target?.isConnected && focusWasInside) {
      nextTick(() => target.focus({ preventScroll: true }))
    }
  }

  watch(opts.open, (v) => (v ? activate() : deactivate()), { immediate: true })
  onBeforeUnmount(deactivate)

  return { onPanelKeydown }
}
