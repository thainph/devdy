// Motion preferences for script-driven animation. CSS handles its own via
// `@media (prefers-reduced-motion)` (base.css), but `scrollTo({ behavior })` /
// `scrollIntoView({ behavior })` ignore that, so callers ask here.

export function prefersReducedMotion(): boolean {
  return typeof window !== 'undefined' && !!window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
}

/** `'smooth'`, or `'auto'` (instant) when the user asked for reduced motion. */
export function scrollBehavior(): ScrollBehavior {
  return prefersReducedMotion() ? 'auto' : 'smooth'
}
