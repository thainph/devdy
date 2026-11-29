<script setup lang="ts">
import { computed, inject, onMounted, ref, watch } from 'vue'
import { Button, Modal, SegmentedControl } from '@/components/ui'
import { invoke } from '@/lib/tauri'
import type { RendererProps } from '../RendererProps'
import { viewerKey } from '../context'

interface Column { name: string; type: string; pk: number; notnull: boolean }
interface Schema { name: string; kind: 'table' | 'view'; rowCount: number; columns: Column[]; sql: string | null }
interface Truncated { value: string; truncated: true }
type Cell = string | number | boolean | null | Truncated
interface Page { columns: string[]; rows: Cell[][]; total: number }

const props = defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const viewer = inject(viewerKey)!
const { t } = viewer
const schema = ref<Schema[]>([])
const selected = ref('')
const tab = ref<'rows' | 'schema'>('rows')
const page = ref<Page>({ columns: [], rows: [], total: 0 })
const offset = ref(0)
const orderBy = ref<string | null>(null)
const desc = ref(false)
const loading = ref(true)
const error = ref('')
const shownCell = ref<Truncated | null>(null)
const current = computed(() => schema.value.find((item) => item.name === selected.value))
const pageSize = 1000
let request = 0

function isTruncated(cell: Cell): cell is Truncated {
  return typeof cell === 'object' && cell !== null && cell.truncated === true
}

function display(cell: Cell) {
  if (cell === null) return 'NULL'
  if (isTruncated(cell)) return cell.value
  return String(cell)
}

function select(name: string) {
  selected.value = name
  offset.value = 0
  orderBy.value = null
  desc.value = false
}

function sort(column: string) {
  desc.value = orderBy.value === column ? !desc.value : false
  orderBy.value = column
  offset.value = 0
}

async function loadRows() {
  if (!selected.value) return
  const sequence = ++request
  loading.value = true
  error.value = ''
  try {
    const result = await invoke<Page>('sqlite_rows', {
      projectPath: props.projectPath, filePath: props.absPath, table: selected.value,
      offset: offset.value, limit: pageSize, orderBy: orderBy.value, desc: desc.value,
    })
    if (sequence === request) page.value = result
  } catch (e) {
    if (sequence === request) error.value = String(e)
  } finally {
    if (sequence === request) loading.value = false
  }
}

watch([selected, offset, orderBy, desc], () => { void loadRows() })

onMounted(async () => {
  viewer.rendererReady()
  try {
    schema.value = await invoke<Schema[]>('sqlite_schema', { projectPath: props.projectPath, filePath: props.absPath })
    selected.value = schema.value[0]?.name ?? ''
  } catch (e) {
    emit('unsupported', String(e))
  } finally {
    if (!selected.value) loading.value = false
  }
})
</script>

<template>
  <div class="flex min-h-full text-xs">
    <aside class="w-2/5 min-w-28 max-w-72 shrink-0 border-r border-border p-2">
      <p class="px-2 py-1 font-semibold text-muted-foreground">{{ t('files.viewer.sqlite.objects') }}</p>
      <p v-if="!schema.length && !loading" class="px-2 py-2 text-muted-foreground">{{ t('files.viewer.sqlite.empty') }}</p>
      <button
        v-for="item in schema" :key="item.name"
        class="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left hover:bg-accent/50"
        :class="selected === item.name && 'bg-primary/15 text-primary'"
        :aria-pressed="selected === item.name" @click="select(item.name)"
      >
        <span class="min-w-0 flex-1 truncate" :title="item.name">{{ item.name }}</span>
        <span class="text-muted-foreground tabular-nums">{{ item.rowCount.toLocaleString() }}</span>
      </button>
    </aside>
    <section class="min-w-0 flex-1 p-3">
      <template v-if="current">
        <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
          <span class="font-medium break-all">{{ current.name }} <span class="text-muted-foreground">({{ t(`files.viewer.sqlite.${current.kind}`) }})</span></span>
          <SegmentedControl v-model="tab" :stretch="false" :options="[
            { value: 'rows', label: t('files.viewer.sqlite.rows') },
            { value: 'schema', label: t('files.viewer.sqlite.schema') },
          ]" />
        </div>
        <pre v-if="tab === 'schema'" class="overflow-auto whitespace-pre-wrap break-all rounded border border-border bg-muted/20 p-3 font-mono">{{ current.sql || '—' }}</pre>
        <template v-else>
          <p v-if="error" role="alert" class="mb-2 text-destructive break-all">{{ error }}</p>
          <p v-if="loading" class="text-muted-foreground">{{ t('common.loading') }}</p>
          <template v-else>
            <div class="overflow-auto">
              <table class="border-collapse font-mono text-foreground/90" :style="{ fontSize: fontSize + 'px' }">
                <thead><tr>
                  <th v-for="column in page.columns" :key="column" class="sticky top-0 border border-border bg-muted px-3 py-1 text-left whitespace-pre">
                    <button class="cursor-pointer hover:text-primary" @click="sort(column)">{{ column }} {{ orderBy === column ? (desc ? '↓' : '↑') : '' }}</button>
                  </th>
                </tr></thead>
                <tbody>
                  <tr v-for="(row, rowIndex) in page.rows" :key="rowIndex" class="even:bg-muted/20">
                    <td v-for="(cell, index) in row" :key="index" class="border border-border px-3 py-1 whitespace-pre align-top">
                      <button v-if="isTruncated(cell)" class="max-w-72 truncate text-info underline cursor-pointer" @click="shownCell = cell">{{ cell.value }}…</button>
                      <span v-else :class="typeof cell === 'string' && /^<blob \d+ bytes>$/.test(cell) ? 'text-muted-foreground italic' : ''">{{ display(cell) }}</span>
                    </td>
                  </tr>
                </tbody>
              </table>
            </div>
            <p v-if="!page.rows.length" class="py-3 text-muted-foreground">{{ t('files.viewer.sqlite.noRows') }}</p>
            <div class="mt-3 flex flex-wrap items-center gap-2">
              <Button size="xs" variant="outline" :disabled="offset === 0" @click="offset = Math.max(0, offset - pageSize)">{{ t('files.viewer.sqlite.previous') }}</Button>
              <span class="tabular-nums text-muted-foreground">{{ t('files.viewer.sqlite.range', { start: page.total ? offset + 1 : 0, end: Math.min(offset + page.rows.length, page.total), total: page.total }) }}</span>
              <Button size="xs" variant="outline" :disabled="offset + pageSize >= page.total" @click="offset += pageSize">{{ t('files.viewer.sqlite.next') }}</Button>
            </div>
          </template>
        </template>
      </template>
      <p v-else-if="loading" class="text-muted-foreground">{{ t('common.loading') }}</p>
    </section>
    <Modal :open="!!shownCell" :title="t('files.viewer.sqlite.truncatedTitle')" size="lg" scroll-body @close="shownCell = null">
      <div class="p-4">
        <p class="mb-3 text-muted-foreground">{{ t('files.viewer.sqlite.truncatedHint') }}</p>
        <pre class="whitespace-pre-wrap break-all font-mono">{{ shownCell?.value }}</pre>
      </div>
    </Modal>
  </div>
</template>
