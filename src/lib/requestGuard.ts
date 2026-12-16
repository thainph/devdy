// Drops late async replies: only the newest request of a guard is current, and
// none is after `cancel()` (dialog closed) or `dispose()` (unmounted).

export interface RequestGuard {
  /** Start a request; the returned check is true while it is still the newest. */
  begin(): () => boolean
  cancel(): void
  /** Cancel, and keep every later request stale too. */
  dispose(): void
  isDisposed(): boolean
}

export function createRequestGuard(): RequestGuard {
  let latest = 0
  let disposed = false
  return {
    begin() {
      const mine = ++latest
      return () => !disposed && mine === latest
    },
    cancel() {
      latest++
    },
    dispose() {
      disposed = true
    },
    isDisposed: () => disposed,
  }
}
