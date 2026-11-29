import { defineAsyncComponent } from 'vue'
export const registry = {
  code: defineAsyncComponent(() => import('./renderers/CodeRenderer.vue')),
  markdown: defineAsyncComponent(() => import('./renderers/MarkdownRenderer.vue')),
  html: defineAsyncComponent(() => import('./renderers/HtmlRenderer.vue')),
  csv: defineAsyncComponent(() => import('./renderers/CsvRenderer.vue')),
  image: defineAsyncComponent(() => import('./renderers/ImageRenderer.vue')),
  video: defineAsyncComponent(() => import('./renderers/MediaRenderer.vue')),
  audio: defineAsyncComponent(() => import('./renderers/MediaRenderer.vue')),
  pdf: defineAsyncComponent(() => import('./renderers/PdfRenderer.vue')),
  archive: defineAsyncComponent(() => import('./renderers/ArchiveRenderer.vue')),
  sqlite: defineAsyncComponent(() => import('./renderers/SqliteRenderer.vue')),
  fallback: defineAsyncComponent(() => import('./renderers/FallbackRenderer.vue')),
}

export const supportedModes = {
  code: ['code'], markdown: ['preview', 'code'], html: ['preview', 'code'], csv: ['preview', 'code'],
  archive: ['preview'], sqlite: ['preview'],
  image: ['preview'], video: ['preview'], audio: ['preview'], pdf: ['preview'], fallback: ['preview'],
} as const
