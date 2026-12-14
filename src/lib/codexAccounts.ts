/** Returns the Tailwind text-color class for a Codex account status string. */
export function codexStatusTone(status: string): string {
  switch (status) {
    case 'ready': return 'text-success'
    case 'needs_login': return 'text-warning'
    case 'error': return 'text-destructive'
    default: return 'text-muted-foreground'
  }
}

/** Returns a short display label for a Codex plan type string. */
export function codexPlanLabel(planType: string | null | undefined): string {
  if (!planType) return ''
  // Capitalize first letter; e.g. 'plus' → 'Plus', 'pro' → 'Pro'
  return planType.charAt(0).toUpperCase() + planType.slice(1)
}

/** Parses a {"code","message"} Tauri error string and extracts the code. */
export function codexErrorCode(err: unknown): string | null {
  try {
    const obj = JSON.parse(String(err))
    return typeof obj?.code === 'string' ? obj.code : null
  } catch {
    return null
  }
}

/** Returns remaining seconds until `expiresAt` ISO timestamp; null if already expired. */
export function codexDeviceSecsLeft(expiresAt: string | null | undefined): number | null {
  if (!expiresAt) return null
  const ms = new Date(expiresAt).getTime() - Date.now()
  return ms > 0 ? Math.ceil(ms / 1000) : null
}

/** Formats remaining seconds as MM:SS. */
export function formatSecsAsMMSS(secs: number): string {
  const m = Math.floor(secs / 60)
  const s = secs % 60
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
}
