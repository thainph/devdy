<script setup lang="ts">
import { computed, inject, onMounted, ref, shallowRef, watch } from 'vue'
import { Button, Input, Badge } from '@/components/ui'
import { invoke } from '@/lib/tauri'
import {
  buildJsonTree,
  flattenVisible,
  expandToLevel,
  search,
  parseJsonl,
  claudeEventType,
} from '@/lib/jsonTree'
import type { JsonNode } from '@/lib/jsonTree'
import type { RendererProps } from '../RendererProps'
import { viewerKey } from '../context'

const props = defineProps<RendererProps>()
defineEmits<{ unsupported: [reason: string] }>()
const viewer = inject(viewerKey)!
const { t, rendererReady } = viewer
const roots = shallowRef<
  { label: string; root?: JsonNode; error?: string; event?: string | null }[]
>([])
const expanded = ref(new Set<string>())
const query = ref('')
const level = ref('1')
const error = ref('')
const scrollTop = ref(0)
const viewport = ref<HTMLElement | null>(null)
const rowHeight = 32
let generation = 0

async function load() {
  const current = ++generation
  roots.value = []
  expanded.value = new Set()
  error.value = ''
  const ext = props.relPath.split('.').pop()?.toLowerCase()
  try {
    if (ext === 'yaml' || ext === 'yml' || ext === 'toml') {
      const result = await invoke<{ documents: unknown[] }>('parse_structured', {
        projectPath: props.projectPath,
        filePath: props.relPath,
        format: ext === 'toml' ? 'toml' : 'yaml',
        encoding: viewer.fileEncoding || null,
      })
      if (current !== generation) return
      roots.value = result.documents.map((value, index) => ({
        label: `${index + 1}`,
        root: buildJsonTree(value),
      }))
    } else if (ext === 'jsonl' || ext === 'ndjson') {
      roots.value = parseJsonl(props.content ?? '').map((item) => ({
        label: String(item.line),
        error: item.error,
        root: item.error ? undefined : buildJsonTree(item.value),
        event: claudeEventType(item.value),
      }))
    } else {
      roots.value = [{ label: '1', root: buildJsonTree(JSON.parse(props.content ?? '')) }]
    }
  } catch (cause) {
    if (current === generation) error.value = String(cause)
  }
}
watch(() => [props.relPath, props.content], load, { immediate: true })
onMounted(rendererReady)

type TreeRow = { id: string; label: string; node?: JsonNode; error?: string; event?: string | null }
const rows = computed<TreeRow[]>(() =>
  roots.value.flatMap<TreeRow>((item, index) => {
    const prefix = `${index}:`
    if (!item.root)
      return [
        { id: prefix, label: item.label, error: item.error, node: undefined, event: item.event },
      ]
    const local = new Set(
      [...expanded.value]
        .filter((path) => path.startsWith(prefix))
        .map((path) => path.slice(prefix.length)),
    )
    if (query.value) {
      const matches = search(item.root, query.value)
      if (!matches.length) return []
      for (const match of matches) {
        for (let i = 1; i < match.length; i++) {
          if (match[i] === '.' || match[i] === '[') local.add(match.slice(0, i))
        }
      }
      return flattenVisible(item.root, local)
        .filter((node) =>
          matches.some(
            (match) =>
              match === node.path ||
              match.startsWith(`${node.path}.`) ||
              match.startsWith(`${node.path}[`),
          ),
        )
        .map((node) => ({
          id: prefix + node.path,
          label: item.label,
          node,
          event: node.path === '$' ? item.event : null,
          error: undefined,
        }))
    }
    return flattenVisible(item.root, local).map((node) => ({
      id: prefix + node.path,
      label: item.label,
      node,
      event: node.path === '$' ? item.event : null,
      error: undefined,
    }))
  }),
)
const start = computed(() => Math.max(0, Math.floor(scrollTop.value / rowHeight) - 5))
const visible = computed(() =>
  rows.value.slice(
    start.value,
    start.value + Math.ceil((viewport.value?.clientHeight ?? 480) / rowHeight) + 10,
  ),
)
function toggle(id: string) {
  const next = new Set(expanded.value)
  if (next.has(id)) next.delete(id)
  else next.add(id)
  expanded.value = next
}
function expand() {
  const next = new Set<string>()
  roots.value.forEach((item, index) => {
    if (item.root)
      for (const path of expandToLevel(
        item.root,
        Math.max(0, Math.min(10, Number(level.value) || 0)),
      ))
        next.add(`${index}:${path}`)
  })
  expanded.value = next
}
function copy(value: string) {
  void navigator.clipboard.writeText(value)
}
</script>

<template>
  <div class="flex flex-col h-full min-h-0">
    <div class="flex flex-wrap gap-2 p-2 border-b border-border">
      <Input
        v-model="query"
        size="xs"
        class="w-48"
        :placeholder="t('files.viewer.treeSearch')"
        :aria-label="t('files.viewer.treeSearch')"
      />
      <Input
        v-model="level"
        size="xs"
        type="number"
        min="0"
        max="10"
        class="w-16"
        :aria-label="t('files.viewer.expandLevel')"
      />
      <Button size="xs" variant="outline" @click="expand">{{
        t('files.viewer.expandLevel')
      }}</Button>
    </div>
    <p v-if="error" class="p-4 text-xs text-destructive">{{ error }}</p>
    <div
      v-else
      ref="viewport"
      class="flex-1 min-h-0 overflow-auto font-mono text-xs"
      @scroll="scrollTop = ($event.target as HTMLElement).scrollTop"
    >
      <div :style="{ height: rows.length * rowHeight + 'px', position: 'relative' }">
        <div
          v-for="(row, index) in visible"
          :key="row.id"
          class="absolute left-0 right-0 flex items-center h-8 gap-2 px-2 whitespace-nowrap hover:bg-accent/50"
          :style="{ top: (start + index) * rowHeight + 'px' }"
        >
          <span class="text-muted-foreground shrink-0">{{ row.label }}</span>
          <template v-if="row.node">
            <button
              v-if="row.node.childCount"
              class="shrink-0 cursor-pointer"
              :aria-expanded="expanded.has(row.id)"
              @click="toggle(row.id)"
            >
              {{ expanded.has(row.id) ? '▾' : '▸' }}
            </button>
            <span v-else class="w-3 shrink-0" />
            <span class="truncate" :title="row.node.path"
              >{{ row.node.path }}: {{ row.node.preview }}</span
            >
            <span class="text-muted-foreground shrink-0"
              >{{ row.node.type
              }}<template v-if="row.node.childCount"> ({{ row.node.childCount }})</template></span
            >
            <Badge v-if="row.event" size="xs">{{ row.event }}</Badge>
            <Button size="xs" variant="ghost" @click="copy(row.node.path)">{{
              t('files.viewer.copyPath')
            }}</Button>
            <Button
              size="xs"
              variant="ghost"
              @click="copy(JSON.stringify(row.node.value, null, 2) ?? '')"
              >{{ t('files.viewer.copyValue') }}</Button
            >
          </template>
          <span v-else class="text-destructive truncate">{{ row.error }}</span>
        </div>
      </div>
    </div>
  </div>
</template>
