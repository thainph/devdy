// Toast timing (composables/useToast.ts). Pure, so it can be unit-tested with
// `node --test`.
//
// A toast stays long enough to be read: a base time plus a per-character
// allowance, capped so a long message doesn't sit there forever. Errors never
// time out — the user dismisses them — so a failure is never missed while
// looking elsewhere.

export type ToastVariant = 'success' | 'error' | 'info'

export const TOAST_BASE_MS = 4000
export const TOAST_PER_CHAR_MS = 50
export const TOAST_MAX_MS = 12_000

/**
 * How long a toast stays, in ms; 0 means "until dismissed". An explicit
 * `requested` duration is a floor (a caller asking for 5s still gets more for a
 * long message); `requested <= 0` asks for a sticky toast.
 */
export function toastDuration(message: string, variant: ToastVariant, requested?: number): number {
  if (variant === 'error') return 0
  if (requested !== undefined && requested <= 0) return 0
  const auto = Math.min(TOAST_MAX_MS, TOAST_BASE_MS + TOAST_PER_CHAR_MS * message.length)
  return Math.max(auto, requested ?? 0)
}

export interface PausableTimer {
  pause(): void
  resume(): void
  clear(): void
}

/** A setTimeout that can be paused (hover / focus) and resumed with the time it had left. */
export function pausableTimeout(fn: () => void, ms: number): PausableTimer {
  let remaining = ms
  let startedAt = 0
  let timer: ReturnType<typeof setTimeout> | null = null
  let done = false

  const start = () => {
    startedAt = Date.now()
    timer = setTimeout(() => {
      timer = null
      done = true
      fn()
    }, remaining)
  }
  start()

  return {
    pause() {
      if (done || !timer) return
      clearTimeout(timer)
      timer = null
      remaining = Math.max(0, remaining - (Date.now() - startedAt))
    },
    resume() {
      if (done || timer) return
      start()
    },
    clear() {
      done = true
      if (timer) clearTimeout(timer)
      timer = null
    },
  }
}
