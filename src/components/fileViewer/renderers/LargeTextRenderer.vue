<script setup lang="ts">
import '../ansi.css'
import {
  computed,
  inject,
  nextTick,
  onMounted,
  onUnmounted,
  ref,
  watch,
} from 'vue'
import { Button, Input } from '@/components/ui'
import { invoke } from '@/lib/tauri'
import { missingPageRange } from '@/lib/largeFilePages'
import { createAnsiParser, type AnsiSegment } from '@/lib/ansi'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'

const props = defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const viewer = inject(viewerKey)!
const lineCount = ref(0)
const size = ref(0)
const scrollTop = ref(0)
const height = ref(600)
const raw = ref(false)
const tail = ref(/\.(log|out)$/i.test(props.relPath))
const autoScroll = ref(true)
const error = ref('')
const lineInput = ref('')
const pages = ref(new Map<number, AnsiSegment[][] | null>())
const rawPages = new Map<number, string[]>()
const pageSize = 1024
let parser = createAnsiParser()
let parsedThrough = -1
let ansiSeen = false
const checkpoints = new Map<number, ReturnType<typeof parser.snapshot>>()
let generation = 0
let queue = Promise.resolve()
let timer: ReturnType<typeof setInterval> | undefined
let disposed = false
let observer: ResizeObserver | undefined
const rowHeight = computed(() => Math.ceil(props.fontSize * 1.5))
const first = computed(() =>
  Math.max(0, Math.floor(scrollTop.value / rowHeight.value) - 12),
)
const last = computed(() =>
  Math.min(
    lineCount.value,
    Math.ceil((scrollTop.value + height.value) / rowHeight.value) + 12,
  ),
)
const visible = computed(() =>
  Array.from(
    { length: Math.max(0, last.value - first.value) },
    (_, n) => first.value + n,
  ),
)
const args = computed(() => ({
  projectPath: props.projectPath,
  filePath: props.relPath,
}))
function style(segment: AnsiSegment) {
  const s = segment.style
  return {
    color: s.fgIndex === undefined ? s.fg : `var(--ansi-${s.fgIndex})`,
    backgroundColor:
      s.bgIndex === undefined ? s.bg : `var(--ansi-${s.bgIndex})`,
    fontWeight: s.bold ? 'bold' : undefined,
    fontStyle: s.italic ? 'italic' : undefined,
    textDecoration: s.underline ? 'underline' : undefined,
    opacity: s.dim ? 0.7 : undefined,
  }
}
function onScroll() {
  const el = viewer.viewerBodyEl
  if (!el) return
  scrollTop.value = el.scrollTop
  height.value = el.clientHeight
}
function scrollLine(line: number) {
  const el = viewer.viewerBodyEl
  if (el)
    el.scrollTop = Math.max(0, line * rowHeight.value - el.clientHeight / 2)
  onScroll()
}
function resetPages() {
  generation++
  pages.value = new Map()
  rawPages.clear()
  checkpoints.clear()
  ansiSeen = false
  parser = createAnsiParser()
  parsedThrough = -1
  queue = Promise.resolve()
}
function requestPages() {
  const gen = generation
  queue = queue
    .then(async () => {
      while (gen === generation && last.value > first.value) {
        const start = Math.floor(first.value / pageSize)
        const target = Math.floor((last.value - 1) / pageSize)
        const missing = missingPageRange(start, target, (page) =>
          pages.value.has(page),
        )
        if (!missing) break

        // Never reconstruct state by reading intervening pages after a jump.
        if (missing.start !== parsedThrough + 1) {
          parser = createAnsiParser()
          const checkpoint = checkpoints.get(missing.start)
          if (checkpoint) parser.restore(checkpoint)
        }
        const lines = await invoke<string[]>('read_lines', {
          ...args.value,
          start: missing.start * pageSize,
          count: missing.count * pageSize,
        })
        if (gen !== generation) return
        for (let offset = 0; offset < missing.count; offset++) {
          const page = missing.start + offset
          const chunk = lines.slice(offset * pageSize, (offset + 1) * pageSize)
          checkpoints.set(page, parser.snapshot())
          if (!ansiSeen && chunk.some((line) => line.includes('\x1b[')))
            ansiSeen = true
          pages.value.set(
            page,
            ansiSeen ? chunk.map((line) => parser.parse(line)) : null,
          )
          rawPages.set(page, chunk)
          parsedThrough = page
        }
        for (const page of pages.value.keys()) {
          if (page < start - 8 || page > target + 8) {
            pages.value.delete(page)
            rawPages.delete(page)
          }
        }
        pages.value = new Map(pages.value)
      }
    })
    .catch((e) => {
      if (gen === generation) error.value = String(e)
    })
}

function isPlain(line: number): boolean {
  return pages.value.get(Math.floor(line / pageSize)) === null
}
function segments(line: number): AnsiSegment[] {
  return pages.value.get(Math.floor(line / pageSize))?.[line % pageSize] ?? []
}
async function refresh(initial = false) {
  try {
    const result = await invoke<{ lineCount: number; size: number }>(
      'index_lines',
      { ...args.value, encoding: null },
    )
    const changed = result.size !== size.value
    const shrank = result.size < size.value
    if (changed && !initial && !shrank) {
      const affected = Math.max(0, Math.floor((lineCount.value - 1) / pageSize))
      generation++
      queue = Promise.resolve()
      if (parsedThrough >= affected) {
        const checkpoint = checkpoints.get(affected)
        if (checkpoint) {
          parser.restore(checkpoint)
          parsedThrough = affected - 1
        } else resetPages()
      }
      for (const page of pages.value.keys()) {
        if (page >= affected) {
          pages.value.delete(page)
          rawPages.delete(page)
        }
      }
      for (const page of checkpoints.keys())
        if (page >= affected) checkpoints.delete(page)
      pages.value = new Map(pages.value)
    } else if (changed) resetPages()
    size.value = result.size
    lineCount.value = result.lineCount
    if (shrank) scrollLine(0)
    else if (!initial && changed && autoScroll.value)
      await nextTick(() => scrollLine(Math.max(0, result.lineCount - 1)))
    else if (initial && viewer.curLine)
      await nextTick(() => scrollLine(viewer.curLine! - 1))
    requestPages()
  } catch (e) {
    error.value = String(e)
    if (initial) emit('unsupported', String(e))
  }
}
watch([first, last], requestPages)
onMounted(async () => {
  const el = viewer.viewerBodyEl
  el?.addEventListener('scroll', onScroll)
  if (el) {
    observer = new ResizeObserver(onScroll)
    observer.observe(el)
  }
  viewer.registerLargeScroll(scrollLine)
  onScroll()
  await refresh(true)
  // The user may have switched files while the first index was loading.
  if (disposed) return
  viewer.rendererReady()
  timer = setInterval(() => {
    if (tail.value) void refresh()
  }, 1000)
})
onUnmounted(() => {
  disposed = true
  generation++
  viewer.viewerBodyEl?.removeEventListener('scroll', onScroll)
  observer?.disconnect()
  if (timer) clearInterval(timer)
  viewer.registerLargeScroll(null)
})
</script>
<template>
  <div
    class="ansi-view font-mono text-foreground/90"
    :style="{ fontSize: fontSize + 'px' }"
  >
    <div
      class="sticky top-0 z-10 flex flex-wrap items-center gap-2 border-b border-border bg-card px-3 py-1 text-xs"
    >
      <Button
        size="xs"
        :variant="tail ? 'primary' : 'outline'"
        :aria-pressed="tail"
        @click="tail = !tail"
        >{{ viewer.t('files.viewer.tailMode') }}</Button
      >
      <Button
        size="xs"
        :variant="autoScroll ? 'primary' : 'outline'"
        :aria-pressed="autoScroll"
        @click="autoScroll = !autoScroll"
        >{{ viewer.t('files.viewer.autoScroll') }}</Button
      >
      <Input
        v-model="lineInput"
        size="xs"
        class="w-24"
        type="number"
        min="1"
        :max="lineCount"
        :placeholder="viewer.t('files.viewer.lineNumber')"
        @keydown.enter="
          scrollLine(
            Math.max(0, Math.min(lineCount - 1, Number(lineInput) - 1)),
          )
        "
      />
      <Button
        size="xs"
        variant="outline"
        @click="
          scrollLine(
            Math.max(0, Math.min(lineCount - 1, Number(lineInput) - 1)),
          )
        "
        >{{ viewer.t('files.viewer.goToLine') }}</Button
      >
      <Button
        size="xs"
        :variant="raw ? 'primary' : 'outline'"
        :aria-pressed="raw"
        @click="raw = !raw"
        >{{ viewer.t('files.viewer.showRawCodes') }}</Button
      >
    </div>
    <p v-if="error" class="p-3 text-destructive">{{ error }}</p>
    <div
      :style="{ height: lineCount * rowHeight + 'px', position: 'relative' }"
    >
      <div
        v-for="line in visible"
        :key="line"
        class="absolute flex w-full min-w-max whitespace-pre"
        :style="{
          top: line * rowHeight + 'px',
          height: rowHeight + 'px',
          lineHeight: rowHeight + 'px',
        }"
      >
        <span
          class="search-skip sticky left-0 w-14 shrink-0 border-r border-border bg-card px-2 text-right text-muted-foreground"
          >{{ line + 1 }}</span
        >
        <span class="px-3"
          ><template v-if="raw || isPlain(line)">{{
            rawPages.get(Math.floor(line / pageSize))?.[line % pageSize]
          }}</template
          ><template v-else
            ><span
              v-for="(segment, index) in segments(line)"
              :key="index"
              :style="style(segment)"
              >{{ segment.text }}</span
            ></template
          ></span
        >
      </div>
    </div>
  </div>
</template>
