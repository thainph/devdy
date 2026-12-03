/**
 * One recipe for every chip on the session status line and the folded chip
 * row: 24px tall, 8px side padding, 5px inner gap, vertically centred. The
 * ::before pads the tap target to 44px tall. Rows put 6px (gap-1.5) between.
 */
export const STATUS_CHIP =
  'relative inline-flex h-6 shrink-0 items-center gap-[5px] rounded-full border px-2 text-[11.5px] font-medium leading-none whitespace-nowrap cursor-pointer transition-colors before:absolute before:inset-x-0 before:-inset-y-2.5'

/** Neutral surface of a chip (warning / error chips swap the colors).
 *  `ctl-glass-fill`: solid under Reduce transparency (skin.css). */
export const STATUS_CHIP_NEUTRAL = 'ctl-glass-fill border-border/80 bg-card/85 text-foreground hover:bg-accent'
