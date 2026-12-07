<script setup lang="ts">
import { computed, inject, onMounted, ref, watch } from 'vue'
import { parseAnsi, type AnsiSegment } from '@/lib/ansi'
import { vMermaid } from '@/lib/mermaid'
import { vCopyCode } from '@/lib/copyCode'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'

type Text = string | string[]
type Output = { output_type: string; text?: Text; data?: Record<string, Text>; ename?: string; evalue?: string; traceback?: string[] }
type Cell = { cell_type: string; source?: Text; input?: Text; execution_count?: number | null; outputs?: Output[] }
type Notebook = { nbformat?: number; cells?: Cell[]; worksheets?: { cells: Cell[] }[]; metadata?: { language_info?: { name?: string }; kernelspec?: { language?: string; name?: string } } }
type Token = { content: string; color?: string }
const props = defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const viewer = inject(viewerKey)!
const vFileLinks = viewer.vFileLinks
const notebook = ref<Notebook | null>(null)
const highlighted = ref<Record<number, Token[][]>>({})
const cells = computed(() => notebook.value?.cells ?? notebook.value?.worksheets?.flatMap((sheet) => sheet.cells) ?? [])
const text = (value?: Text) => Array.isArray(value) ? value.join('') : value ?? ''
const source = (cell: Cell) => text(cell.source ?? cell.input)
const outputText = (output: Output) => output.output_type === 'error'
  ? [output.ename, output.evalue].filter(Boolean).join(': ') + '\n' + (output.traceback ?? []).join('\n')
  : text(output.text ?? output.data?.['text/plain'])
const ansiStyle = (segment: AnsiSegment) => ({ color: segment.style.fg, backgroundColor: segment.style.bg, fontWeight: segment.style.bold ? 'bold' : undefined, fontStyle: segment.style.italic ? 'italic' : undefined, textDecoration: segment.style.underline ? 'underline' : undefined, opacity: segment.style.dim ? 0.7 : undefined })
const imageUrl = (output: Output) => {
  const data = output.data
  if (!data) return ''
  for (const mime of ['image/png', 'image/jpeg', 'image/svg+xml']) {
    if (data[mime]) return mime === 'image/svg+xml'
      ? `data:${mime};charset=utf-8,${encodeURIComponent(text(data[mime]))}`
      : `data:${mime};base64,${text(data[mime]).replace(/\s/g, '')}`
  }
  return ''
}
let generation = 0
watch(() => props.content, async (content) => {
  const current = ++generation
  highlighted.value = {}
  try {
    const parsed = JSON.parse(content || '') as Notebook
    if (!Array.isArray(parsed.cells) && !Array.isArray(parsed.worksheets)) throw new Error('Invalid notebook')
    notebook.value = parsed
  } catch {
    notebook.value = null
    emit('unsupported', 'Invalid notebook')
    return
  }
  const lang = notebook.value.metadata?.language_info?.name || notebook.value.metadata?.kernelspec?.language || notebook.value.metadata?.kernelspec?.name || 'python'
  try {
    const dark = document.documentElement.classList.contains('dark')
    const theme = dark ? 'github-dark' : 'github-light'
    const [{ createHighlighterCore }, { createJavaScriptRegexEngine }, { bundledLanguages }, { bundledThemes }] = await Promise.all([
      import('shiki/core'),
      import('shiki/engine/javascript'),
      import('shiki/langs'),
      import('shiki/themes'),
    ])
    if (current !== generation) return
    const langLoader = bundledLanguages[lang as keyof typeof bundledLanguages]
    if (!langLoader) return
    const hl = await createHighlighterCore({
      themes: [bundledThemes[theme as keyof typeof bundledThemes]],
      langs: [langLoader],
      engine: createJavaScriptRegexEngine(),
    })
    for (const [index, cell] of cells.value.entries()) {
      if (current !== generation) { hl.dispose(); return }
      if (cell.cell_type !== 'code' || source(cell).length > 100_000) continue
      await new Promise<void>(r => setTimeout(r, 0))
      if (current !== generation) { hl.dispose(); return }
      try {
        const result = hl.codeToTokens(source(cell), { lang, theme })
        highlighted.value[index] = result.tokens.map((line) => line.map((token) => ({ content: token.content, color: token.color })))
      } catch { /* Unsupported cell remains plain text. */ }
    }
    hl.dispose()
  } catch { /* Highlighting is optional. */ }
}, { immediate: true })
onMounted(viewer.rendererReady)
</script>

<template>
  <div class="space-y-4 p-4" :style="{ fontSize: `${fontSize}px` }">
    <section v-for="(cell, index) in cells" :key="index" class="notebook-cell">
      <div v-if="cell.cell_type === 'markdown' || cell.cell_type === 'heading'" v-file-links v-mermaid v-copy-code class="markdown-output leading-relaxed text-foreground" v-html="viewer.renderMarkdownFile(source(cell))" @click="viewer.onProseClick" />
      <template v-else-if="cell.cell_type === 'code'">
        <div class="flex gap-3">
          <span class="shrink-0 font-mono text-xs text-muted-foreground">In [{{ cell.execution_count ?? ' ' }}]:</span>
          <pre class="min-w-0 flex-1 overflow-x-auto rounded-md bg-muted p-3 font-mono"><template v-if="highlighted[index]"><template v-for="(line, lineIndex) in highlighted[index]" :key="lineIndex"><span v-for="(token, tokenIndex) in line" :key="tokenIndex" :style="{ color: token.color }">{{ token.content }}</span>{{ lineIndex < highlighted[index].length - 1 ? '\n' : '' }}</template></template><template v-else>{{ source(cell) }}</template></pre>
        </div>
        <div v-for="(output, outputIndex) in cell.outputs ?? []" :key="outputIndex" class="mt-2 overflow-auto pl-4">
          <img v-if="imageUrl(output)" :src="imageUrl(output)" alt="" class="max-w-full" />
          <iframe v-else-if="output.data?.['text/html']" :srcdoc="text(output.data['text/html'])" sandbox="" :title="viewer.t('files.viewer.notebookOutput', { number: outputIndex + 1 })" class="min-h-40 w-full border border-border" />
          <pre v-else class="whitespace-pre-wrap break-words font-mono"><span v-for="(segment, segmentIndex) in parseAnsi(outputText(output))" :key="segmentIndex" :style="ansiStyle(segment)">{{ segment.text }}</span></pre>
        </div>
      </template>
      <pre v-else class="whitespace-pre-wrap">{{ source(cell) }}</pre>
    </section>
  </div>
</template>

<style scoped>
.notebook-cell { content-visibility: auto; contain-intrinsic-size: auto 120px; }
</style>
