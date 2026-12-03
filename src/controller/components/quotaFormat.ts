/**
 * Wording for the quota surfaces (pill, sheet, card): countdowns, ages and
 * tone classes, so every component says it the same way.
 */
import { ageParts, countdownParts, type QuotaTone } from '@/lib/controllerQuota'

type T = (key: string, values?: Record<string, unknown>) => string

/** "3 h 40 min", "5 d 2 h", "38 min"; null once due or unknown. */
export function formatCountdown(t: T, target: number | null, now: number): string | null {
  const p = countdownParts(target, now)
  if (!p) return null
  if ('d' in p) return p.h ? t('controller.quota.dur.dh', p) : t('controller.quota.dur.d', p)
  if ('h' in p) return p.m ? t('controller.quota.dur.hm', p) : t('controller.quota.dur.h', p)
  return t('controller.quota.dur.m', p)
}

/** "3 min ago", "just now"; null when unknown. */
export function formatAge(t: T, at: number | null, now: number): string | null {
  const p = ageParts(at, now)
  return p ? t(`controller.quota.age.${p.unit}`, { n: p.n }) : null
}

export const BAR_FILL: Record<QuotaTone, string> = {
  ok: 'bg-success',
  warning: 'bg-warning',
  over: 'bg-destructive',
  none: 'bg-muted-foreground/40',
}

export const TONE_TEXT: Record<QuotaTone, string> = {
  ok: 'text-foreground',
  warning: 'text-warning',
  over: 'text-destructive',
  none: 'text-muted-foreground',
}
