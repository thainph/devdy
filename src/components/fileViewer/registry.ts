import { defineAsyncComponent } from 'vue'
export const registry = {
  largeText: defineAsyncComponent(() => import('./renderers/LargeTextRenderer.vue')),
  hex: defineAsyncComponent(() => import('./renderers/HexRenderer.vue')),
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
  largeText: ['code'], hex: ['preview'], code: ['code'], markdown: ['preview', 'code'], html: ['preview', 'code'], csv: ['preview', 'code'],
  image: ['preview'], video: ['preview'], audio: ['preview'], pdf: ['preview'], fallback: ['preview'],
} as const
