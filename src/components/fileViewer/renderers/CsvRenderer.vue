<script setup lang="ts">
import { inject, toRefs, onMounted, onUnmounted, ref, computed } from 'vue'
import { Button } from '@/components/ui'
import { invoke } from '@/lib/tauri'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'
const props = defineProps<RendererProps>()
defineEmits<{ unsupported: [reason: string] }>()
const viewer = inject(viewerKey)!
const { t, fontSize } = toRefs(viewer)
const large = computed(() => (props.probe?.size ?? 0) > 2 * 1024 * 1024)
const loadedRows = ref<string[][]>([])
const totalRows = ref<number | null>(null)
const error = ref('')
const csvRows = computed(() => large.value ? loadedRows.value : viewer.csvRows)
const csvColumnCount = computed(() => csvRows.value.reduce((max, row) => Math.max(max, row.length), 0))
let disposed = false
async function loadLargeCsv() {
  try {
    const args = { projectPath: props.projectPath, filePath: props.relPath }
    const index = await invoke<{ lineCount: number }>('index_lines', { ...args, encoding: null })
    let quoted = false
    let count = 0
    let retained = ''
    for (let start = 0; start < index.lineCount; start += 1024) {
      const lines = await invoke<string[]>('read_lines', { ...args, start, count: 1024 })
      if (disposed) return
      for (const line of lines) {
        if (count < 10000) retained += line + '\n'
        for (let n = 0; n < line.length; n++) {
          if (line[n] === '"') {
            if (quoted && line[n + 1] === '"') n++
            else quoted = !quoted
          }
        }
        if (!quoted) count++
      }
      if (count >= 10000 && loadedRows.value.length === 0) loadedRows.value = viewer.parseDelimited(retained, /\.tsv$/i.test(props.relPath) ? '\t' : ',').slice(0, 10000)
    }
    if (quoted) count++
    if (!loadedRows.value.length) loadedRows.value = viewer.parseDelimited(retained, /\.tsv$/i.test(props.relPath) ? '\t' : ',').slice(0, 10000)
    totalRows.value = count
  } catch (e) { error.value = String(e) }
}
onMounted(() => { if (large.value) void loadLargeCsv() })
onUnmounted(() => { disposed = true })
const injectReady = inject(viewerKey)!.rendererReady
onMounted(injectReady)
</script>
<template>
      <!-- Rendered CSV / TSV table -->
      <div
        class="p-4 overflow-auto"
      >
        <div v-if="large" class="mb-2 flex items-center gap-2 text-xs text-muted-foreground">
          <span>{{ t('files.viewer.csvLoaded', { loaded: csvRows.length, total: totalRows ?? '…' }) }}</span>
          <Button size="xs" variant="outline" @click="viewer.mode = 'code'">{{ t('files.viewer.viewAsText') }}</Button>
        </div>
        <p v-if="error" class="text-xs text-destructive">{{ error }}</p>
        <p v-if="!csvRows.length" class="text-xs text-subtle-foreground">
          {{ t('files.viewer.csvEmpty') }}
        </p>
        <table
          v-else
          class="border-collapse font-mono text-foreground/90"
          :style="{ fontSize: fontSize + 'px' }"
        >
          <thead>
            <tr>
              <th
                class="sticky top-0 z-[1] select-none text-right tabular-nums w-12 px-2 py-1 border border-border bg-card text-subtle-foreground"
              ></th>
              <th
                v-for="col in csvColumnCount"
                :key="col"
                class="sticky top-0 z-[1] text-left font-semibold px-3 py-1 border border-border bg-muted/50 text-foreground whitespace-pre"
              >{{ csvRows[0][col - 1] ?? '' }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="(r, ri) in csvRows.slice(1)" :key="ri" class="even:bg-muted/20">
              <td
                class="select-none text-right tabular-nums px-2 py-1 border border-border bg-card text-subtle-foreground"
              >{{ ri + 1 }}</td>
              <td
                v-for="col in csvColumnCount"
                :key="col"
                class="px-3 py-1 border border-border whitespace-pre align-top"
              >{{ r[col - 1] ?? '' }}</td>
            </tr>
          </tbody>
        </table>
      </div>
</template>
