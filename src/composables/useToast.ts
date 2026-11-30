// App-wide toast notifications. A single <ToastHost> (mounted in App.vue)
// renders the shared queue; any component triggers one via `useToast()`:
//
//   import { useToast } from '@/composables/useToast'
//   const { toast } = useToast()
//   toast.success('Saved')
//   toast.error(String(e))
//
// Mirrors the useConfirm pattern (shared reactive state + one host) so toast
// styling/behaviour lives in exactly one place and stays consistent everywhere.
//
// Timing (lib/toastTiming.ts): success / info stay ~4s plus a little per
// character, errors stay until dismissed, and every timer pauses while the
// pointer or keyboard focus is on the stack.
import { reactive } from 'vue'
import { pausableTimeout, toastDuration, type PausableTimer, type ToastVariant } from '@/lib/toastTiming'

export type { ToastVariant }

export interface ToastItem {
  id: number
  message: string
  variant: ToastVariant
}

/** Oldest toasts beyond this are dropped, so sticky errors can't pile up. */
const MAX_TOASTS = 5

const state = reactive<{ items: ToastItem[] }>({ items: [] })
const timers = new Map<number, PausableTimer>()
let seq = 0
let paused = false

function dismiss(id: number) {
  const i = state.items.findIndex((t) => t.id === id)
  if (i >= 0) state.items.splice(i, 1)
  timers.get(id)?.clear()
  timers.delete(id)
}

function show(message: string, variant: ToastVariant, requested?: number): number {
  const id = ++seq
  state.items.push({ id, message, variant })
  while (state.items.length > MAX_TOASTS) dismiss(state.items[0]!.id)
  const duration = toastDuration(message, variant, requested)
  if (duration > 0) {
    const timer = pausableTimeout(() => dismiss(id), duration)
    if (paused) timer.pause()
    timers.set(id, timer)
  }
  return id
}

/** Hold every timer while the user is reading (hover / focus on the stack). */
function pause() {
  paused = true
  timers.forEach((t) => t.pause())
}

function resume() {
  paused = false
  timers.forEach((t) => t.resume())
}

const toast = {
  show: (message: string, variant: ToastVariant = 'info', duration?: number) =>
    show(message, variant, duration),
  success: (message: string, duration?: number) => show(message, 'success', duration),
  error: (message: string, duration?: number) => show(message, 'error', duration),
  info: (message: string, duration?: number) => show(message, 'info', duration),
}

export function useToast() {
  return { state, toast, dismiss, pause, resume }
}
