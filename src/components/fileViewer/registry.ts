import { defineAsyncComponent } from 'vue'
import type { RendererId } from '@/lib/fileKind'
export const registry = {
  code: defineAsyncComponent(() => import('./renderers/CodeRenderer.vue')),
  markdown: defineAsyncComponent(() => import('./renderers/MarkdownRenderer.vue')),
  html: defineAsyncComponent(() => import('./renderers/HtmlRenderer.vue')),
  csv: defineAsyncComponent(() => import('./renderers/CsvRenderer.vue')),
  image: defineAsyncComponent(() => import('./renderers/ImageRenderer.vue')),
  video: defineAsyncComponent(() => import('./renderers/MediaRenderer.vue')),
  audio: defineAsyncComponent(() => import('./renderers/MediaRenderer.vue')),
  pdf: defineAsyncComponent(() => import('./renderers/PdfRenderer.vue')),
  fallback: defineAsyncComponent(() => import('./renderers/FallbackRenderer.vue')),
}

export const supportedModes = {
  code: ['code'],
  markdown: ['preview', 'code'],
  html: ['preview', 'code'],
  csv: ['preview', 'code'],
  image: ['preview'],
  video: ['preview'],
  audio: ['preview'],
  pdf: ['preview'],
  fallback: ['preview'],
} as const

// Missing entries default to false so new binary renderers never read text by accident.
export const needsContent: Partial<Record<RendererId, boolean>> = {
  code: true,
  markdown: true,
  html: true,
  csv: true,
}
