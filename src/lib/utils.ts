import { type ClassValue, clsx } from 'clsx'
import { extendTailwindMerge } from 'tailwind-merge'

// The named font sizes from the `@theme` block in assets/base.css. Without
// them tailwind-merge reads `text-meta` as a text color and drops it when a
// `text-muted-foreground` follows (or the reverse).
const twMerge = extendTailwindMerge({
  extend: {
    theme: { text: ['micro', '2xs', 'caption', 'meta', 'label', 'body', 'title'] },
  },
})

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs))
}
