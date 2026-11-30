// STUB — owned by the palette worker. Signatures are the contract; keep them.
import type { ResolvedAppearance } from './appearanceContract'

/**
 * Every CSS custom property Tahoe needs for this appearance, keyed by property
 * name. Color tokens use the existing bare HSL triplet format ("211 90% 41%"),
 * as in base.css; glass/material vars (--tahoe-*) are full CSS values.
 * appTheme.ts writes them onto document.documentElement.style.
 */
export function tahoeTokens(_a: ResolvedAppearance): Record<string, string> {
  return {}
}

/** Opaque page background as #rrggbb, for no-flash window/boot painting. */
export function tahoeBackgroundHex(a: ResolvedAppearance): string {
  return a.dark ? '#1c1d21' : '#f7f7f5'
}
