<script setup lang="ts">
import { computed, inject, onMounted, ref } from 'vue'
import { ChevronDown, ChevronRight, File, Folder } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import { invoke } from '@/lib/tauri'
import type { RendererProps } from '../RendererProps'
import { viewerKey } from '../context'

interface Entry { path: string; size: number; compressedSize: number | null; mtime: number | null; isDir: boolean }
interface Node { name: string; path: string; entry?: Entry; children: Map<string, Node> }
interface Row { node: Node; depth: number }

const props = defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const viewer = inject(viewerKey)!
const { t } = viewer
const entries = ref<Entry[]>([])
const expanded = ref(new Set<string>())
const loading = ref(true)
const error = ref('')
const gzip = ref(false)

const rows = computed(() => {
  const root: Node = { name: '', path: '', children: new Map() }
  for (const entry of entries.value) {
    let parent = root
    const parts = entry.path.split('/').filter(part => part && part !== '.')
    for (const [index, name] of parts.entries()) {
      let child = parent.children.get(name)
      if (!child) {
        child = { name, path: parts.slice(0, index + 1).join('/'), children: new Map() }
        parent.children.set(name, child)
      }
      if (index === parts.length - 1) child.entry = entry
      parent = child
    }
  }
  const result: Row[] = []
  function visit(node: Node, depth: number) {
    const children = [...node.children.values()].sort((a, b) => {
      const aDir = a.entry?.isDir || a.children.size > 0
      const bDir = b.entry?.isDir || b.children.size > 0
      return Number(bDir) - Number(aDir) || a.name.localeCompare(b.name)
    })
    for (const child of children) {
      result.push({ node: child, depth })
      if (expanded.value.has(child.path)) visit(child, depth + 1)
    }
  }
  visit(root, 0)
  return result
})

function toggle(path: string) {
  const next = new Set(expanded.value)
  if (next.has(path)) next.delete(path)
  else next.add(path)
  expanded.value = next
}

async function openGzip() {
  loading.value = true
  error.value = ''
  try {
    const path = await invoke<string>('decompress_gz', { projectPath: props.projectPath, filePath: props.absPath })
    viewer.openArchiveFile(path)
  } catch (e) {
    error.value = String(e)
  } finally {
    loading.value = false
  }
}

async function openEntry(node: Node) {
  if (node.entry?.isDir || node.children.size) {
    toggle(node.path)
    return
  }
  if (!node.entry) return
  loading.value = true
  error.value = ''
  try {
    const path = await invoke<string>('extract_archive_entry', {
      projectPath: props.projectPath, filePath: props.absPath, entry: node.entry.path,
    })
    viewer.openArchiveFile(path)
  } catch (e) {
    error.value = String(e)
  } finally {
    loading.value = false
  }
}

onMounted(async () => {
  viewer.rendererReady()
  try {
    entries.value = await invoke<Entry[]>('list_archive', { projectPath: props.projectPath, filePath: props.absPath })
  } catch (e) {
    if (String(e).includes('Single-file gzip is not an archive')) {
      gzip.value = true
      if (viewer.claimGzip(props.absPath)) {
        await openGzip()
        return
      }
    } else {
      emit('unsupported', String(e))
    }
  } finally {
    loading.value = false
  }
})
</script>

<template>
  <div class="p-4 text-xs">
    <p v-if="error" role="alert" class="mb-3 text-destructive break-all">{{ error }}</p>
    <p v-if="loading" class="text-muted-foreground">{{ t('common.loading') }}</p>
    <Button v-else-if="gzip" size="sm" variant="outline" @click="openGzip">
      {{ t('files.viewer.archive.openGzip') }}
    </Button>
    <p v-else-if="!rows.length" class="text-muted-foreground">{{ t('files.viewer.archive.empty') }}</p>
    <div v-else class="overflow-auto">
      <table class="w-full border-collapse text-left">
        <thead class="text-muted-foreground">
          <tr>
            <th class="border-b border-border px-2 py-1">{{ t('files.viewer.archive.name') }}</th>
            <th class="border-b border-border px-2 py-1 text-right">{{ t('files.viewer.archive.size') }}</th>
            <th class="border-b border-border px-2 py-1 whitespace-nowrap">{{ t('files.viewer.archive.modified') }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="{ node, depth } in rows" :key="node.path" class="border-b border-border/50 hover:bg-accent/50">
            <td class="py-1" :style="{ paddingLeft: `${depth * 16 + 8}px` }">
              <button class="flex items-center gap-1 text-left cursor-pointer hover:text-primary" @click="openEntry(node)">
                <template v-if="node.entry?.isDir || node.children.size">
                  <component :is="expanded.has(node.path) ? ChevronDown : ChevronRight" class="h-3 w-3 shrink-0" />
                  <Folder class="h-3.5 w-3.5 shrink-0" />
                </template>
                <File v-else class="h-3.5 w-3.5 ml-3 shrink-0" />
                <span class="break-all">{{ node.name }}</span>
              </button>
            </td>
            <td class="px-2 py-1 text-right tabular-nums whitespace-nowrap">{{ node.entry && !node.entry.isDir ? node.entry.size.toLocaleString() : '—' }}</td>
            <td class="px-2 py-1 text-muted-foreground whitespace-nowrap">
              {{ node.entry?.mtime != null ? new Date(node.entry.mtime * 1000).toLocaleString() : '—' }}
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</template>
