<script setup lang="ts">
import { computed, inject, onMounted, onUnmounted, ref, watch } from 'vue'
import { Button, Input } from '@/components/ui'
import { invoke } from '@/lib/tauri'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'

const props = defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const viewer = inject(viewerKey)!
const pages = ref(new Map<number, Uint8Array>())
const top = ref(0)
const height = ref(600)
const offsetInput = ref('')
const error = ref('')
const pageSize = 4096
const rowHeight = computed(() => Math.ceil(props.fontSize * 1.5))
const rows = computed(() => Math.ceil((props.probe?.size ?? 0) / 16))
const first = computed(() => Math.max(0, Math.floor(top.value / rowHeight.value) - 10))
const last = computed(() => Math.min(rows.value, Math.ceil((top.value + height.value) / rowHeight.value) + 10))
const visible = computed(() => Array.from({ length: Math.max(0, last.value - first.value) }, (_, n) => first.value + n))
const loading = new Set<number>()
let disposed = false
let observer: ResizeObserver | undefined
function onScroll() {
  const el = viewer.viewerBodyEl
  if (el) { top.value = el.scrollTop; height.value = el.clientHeight }
}
async function loadPages() {
  if (last.value <= first.value) return
  const start = Math.floor(first.value * 16 / pageSize)
  const end = Math.floor((last.value * 16 - 1) / pageSize)
  for (let page = start; page <= end; page++) {
    if (pages.value.has(page) || loading.has(page)) continue
    loading.add(page)
    try {
      const data = await invoke<string>('read_bytes', { projectPath: props.projectPath, filePath: props.relPath, offset: page * pageSize, len: pageSize })
      if (disposed) return
      const decoded = atob(data)
      pages.value.set(page, Uint8Array.from(decoded, c => c.charCodeAt(0)))
      for (const key of pages.value.keys()) if (key < start - 8 || key > end + 8) pages.value.delete(key)
      pages.value = new Map(pages.value)
    } catch (e) { error.value = String(e); emit('unsupported', String(e)) }
    finally { loading.delete(page) }
  }
}
function rowBytes(row: number) {
  const offset = row * 16
  return pages.value.get(Math.floor(offset / pageSize))?.slice(offset % pageSize, offset % pageSize + 16)
}
function goToOffset() {
  const value = offsetInput.value.trim()
  const offset = Number(value.startsWith('0x') ? value : `0x${value}`)
  if (!Number.isSafeInteger(offset) || offset < 0 || offset >= (props.probe?.size ?? 0)) return
  if (viewer.viewerBodyEl) viewer.viewerBodyEl.scrollTop = Math.floor(offset / 16) * rowHeight.value
  onScroll()
}
watch([first, last], loadPages)
onMounted(() => {
  const el = viewer.viewerBodyEl
  el?.addEventListener('scroll', onScroll)
  if (el) { observer = new ResizeObserver(onScroll); observer.observe(el) }
  onScroll()
  void loadPages()
  viewer.rendererReady()
})
onUnmounted(() => { disposed = true; observer?.disconnect(); viewer.viewerBodyEl?.removeEventListener('scroll', onScroll) })
</script>
<template>
  <div class="font-mono text-foreground/90" :style="{ fontSize: fontSize + 'px' }">
    <div class="sticky top-0 z-10 flex flex-wrap items-center gap-2 border-b border-border bg-card p-2 text-xs">
      <span>{{ viewer.t('files.viewer.hexInfo', { size: probe?.size ?? 0, type: probe?.sniffed ?? '—', mtime: probe?.mtimeMs ? new Date(probe.mtimeMs).toLocaleString() : '—' }) }}</span>
      <Input v-model="offsetInput" size="xs" class="w-32" :placeholder="viewer.t('files.viewer.hexOffset')" @keydown.enter="goToOffset" />
      <Button size="xs" variant="outline" @click="goToOffset">{{ viewer.t('files.viewer.goToOffset') }}</Button>
    </div>
    <p v-if="error" class="p-3 text-destructive">{{ error }}</p>
    <div :style="{ height: rows * rowHeight + 'px', position: 'relative' }">
      <div v-for="row in visible" :key="row" class="absolute flex min-w-max whitespace-pre px-3" :style="{ top: row * rowHeight + 'px', height: rowHeight + 'px', lineHeight: rowHeight + 'px' }">
        <span class="text-muted-foreground">{{ (row * 16).toString(16).padStart(8, '0') }}  </span>
        <span>{{ Array.from(rowBytes(row) ?? []).map(b => b.toString(16).padStart(2, '0')).join(' ').padEnd(47, ' ') }}  </span>
        <span>{{ Array.from(rowBytes(row) ?? []).map(b => b >= 32 && b <= 126 ? String.fromCharCode(b) : '.').join('') }}</span>
      </div>
    </div>
  </div>
</template>
