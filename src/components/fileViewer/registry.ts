import { defineAsyncComponent } from 'vue'
export const registry = {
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
  fallback: defineAsyncComponent(() => import('./renderers/FallbackRenderer.vue')),
}

export const supportedModes = {
  structured: ['preview', 'code'], diff: ['preview', 'code'],
  svg: ['preview', 'code'], mermaid: ['preview', 'code'],
  code: ['code'], markdown: ['preview', 'code'], html: ['preview', 'code'], csv: ['preview', 'code'],
  notebook: ['preview', 'code'], font: ['preview'], quicklook: ['preview'],
  image: ['preview'], video: ['preview'], audio: ['preview'], pdf: ['preview'], fallback: ['preview'],
} as const
