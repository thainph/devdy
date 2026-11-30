import { defineAsyncComponent } from 'vue'
import type { RendererId } from '@/lib/fileKind'
export const registry = {
  largeText: defineAsyncComponent(() => import('./renderers/LargeTextRenderer.vue')),
  hex: defineAsyncComponent(() => import('./renderers/HexRenderer.vue')),
  structured: defineAsyncComponent(() => import('./renderers/StructuredRenderer.vue')),
  diff: defineAsyncComponent(() => import('./renderers/DiffRenderer.vue')),
  svg: defineAsyncComponent(() => import('./renderers/SvgRenderer.vue')),
  mermaid: defineAsyncComponent(() => import('./renderers/MermaidRenderer.vue')),

  code: defineAsyncComponent(() => import('./renderers/CodeRenderer.vue')),
  markdown: defineAsyncComponent(() => import('./renderers/MarkdownRenderer.vue')),
  html: defineAsyncComponent(() => import('./renderers/HtmlRenderer.vue')),
  csv: defineAsyncComponent(() => import('./renderers/CsvRenderer.vue')),
  quicklook: defineAsyncComponent(() => import('./renderers/QuickLookRenderer.vue')),
  image: defineAsyncComponent(() => import('./renderers/ImageRenderer.vue')),
  video: defineAsyncComponent(() => import('./renderers/MediaRenderer.vue')),
  audio: defineAsyncComponent(() => import('./renderers/MediaRenderer.vue')),
  pdf: defineAsyncComponent(() => import('./renderers/PdfRenderer.vue')),
  notebook: defineAsyncComponent(() => import('./renderers/NotebookRenderer.vue')),
  font: defineAsyncComponent(() => import('./renderers/FontRenderer.vue')),
  archive: defineAsyncComponent(() => import('./renderers/ArchiveRenderer.vue')),
  sqlite: defineAsyncComponent(() => import('./renderers/SqliteRenderer.vue')),
  fallback: defineAsyncComponent(() => import('./renderers/FallbackRenderer.vue')),
}

export const supportedModes = {
  largeText: ['code'],
  hex: ['preview'],
  code: ['code'],
  markdown: ['preview', 'code'],
  html: ['preview', 'code'],
  csv: ['preview', 'code'],
  structured: ['preview', 'code'],
  diff: ['preview', 'code'],
  svg: ['preview', 'code'],
  mermaid: ['preview', 'code'],
  notebook: ['preview', 'code'],
  font: ['preview'],
  quicklook: ['preview'],
  image: ['preview'],
  video: ['preview'],
  audio: ['preview'],
  pdf: ['preview'],
  fallback: ['preview'],
  archive: ['preview'],
  sqlite: ['preview'],
} as const

// Missing entries default to false so new binary renderers never read text by accident.
export const needsContent: Partial<Record<RendererId, boolean>> = {
  largeText: false,
  hex: false,
  code: true,
  markdown: true,
  html: true,
  csv: true,
  structured: true,
  diff: true,
  svg: true,
  mermaid: true,
  notebook: true,
}
