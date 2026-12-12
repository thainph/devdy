<script setup lang="ts">
// Web controller's file browser — mirrors the desktop FileTree.vue layout and
// keyboard behaviour but reads state from a flat path list (the Host's
// list_project_files response) instead of Tauri's list_dir + FS watcher.
// Tree is built in-memory from the flat paths; expand/collapse is local state.
// When Host has file_git_status, `statuses` carries path → letter colour codes.
// When Host has file_ops, New File / New Folder / Rename / Delete are shown.
import { computed, nextTick, onMounted, onUpdated, provide, ref, watch, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { FilePlus, FolderPlus, ListCollapse, RotateCw, Search } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import ListSidebarHeader from '@/components/listDetail/ListSidebarHeader.vue'
import WebFileTreeNode from './WebFileTreeNode.vue'
import { allDirPaths, buildFileTree } from '@/lib/webFileTree'
import { useConfirm } from '@/composables/useConfirm'

export interface WebFileTreeCtx {
  expanded: Ref<Set<string>>
  activePath: Ref<string | null>
  toggleExpanded: (path: string) => void
  openFile: (path: string) => void
  /** git status letter per path (empty when flag absent). */
  statuses: Ref<Record<string, string>>
  /** Whether file-ops UI is shown (host flag `file_ops`). */
  canFileOps: Ref<boolean>
  /** Path currently being renamed; null when no rename in progress. */
  renaming: Ref<string | null>
  startRename: (path: string) => void
  commitRename: (path: string, newName: string) => void
  cancelRename: () => void
  confirmDelete: (path: string, isDir: boolean) => void
}

const props = defineProps<{
  paths: string[]
  /** All directories including empty ones (from `project_file_list.dirs`). */
  dirs?: string[]
  activePath?: string | null
  title: string
  /** Whether the Host supports reading file content (disables open when false). */
  canOpenFile?: boolean
  reloading?: boolean
  /** git status letter per path (host feature `file_git_status`). */
  statuses?: Record<string, string>
  /** Whether the Host supports file mutations (host feature `file_ops`). */
  canFileOps?: boolean
}>()

const emit = defineEmits<{
  'open-file': [path: string]
  reload: []
  'create-file': [path: string]
  'create-dir': [path: string]
  rename: [from: string, to: string]
  delete: [path: string]
}>()

const { t } = useI18n()
const { confirm: showConfirm } = useConfirm()
const treeEl = ref<HTMLElement | null>(null)
const searchQuery = ref('')
const expanded = ref(new Set<string>())

// ── Context dir: where new items are created ────────────────────────────────
// Tracks the last dir the user interacted with. Defaults to '' (root).
// Updated when a dir is expanded/collapsed or a file is opened.
const contextDir = ref('')

function parentOf(path: string): string {
  const i = path.lastIndexOf('/')
  return i === -1 ? '' : path.slice(0, i)
}

// ── New-item inline input ───────────────────────────────────────────────────
const newItemKind = ref<'file' | 'dir' | null>(null)
const newItemName = ref('')
const newItemInputEl = ref<HTMLInputElement | null>(null)

function startNew(kind: 'file' | 'dir') {
  newItemKind.value = kind
  newItemName.value = ''
  nextTick(() => newItemInputEl.value?.focus())
}

function commitNew() {
  const kind = newItemKind.value
  const name = newItemName.value.trim()
  if (kind && name) {
    const prefix = contextDir.value ? contextDir.value + '/' : ''
    const path = prefix + name
    if (kind === 'file') emit('create-file', path)
    else emit('create-dir', path)
  }
  newItemKind.value = null
  newItemName.value = ''
}

function cancelNew() {
  newItemKind.value = null
  newItemName.value = ''
}

// ── Inline rename ───────────────────────────────────────────────────────────
const renaming = ref<string | null>(null)

function startRename(path: string) {
  renaming.value = path
}

function commitRename(path: string, newName: string) {
  const name = newName.trim()
  if (name && name !== path.split('/').pop()) {
    const dir = path.includes('/') ? path.slice(0, path.lastIndexOf('/') + 1) : ''
    emit('rename', path, dir + name)
  }
  renaming.value = null
}

function cancelRename() {
  renaming.value = null
}

// ── Delete ──────────────────────────────────────────────────────────────────
async function confirmDelete(path: string, isDir: boolean) {
  const name = path.split('/').pop() ?? path
  const ok = await showConfirm({
    title: t('remoteRun.files.deleteTitle'),
    message: isDir
      ? t('remoteRun.files.deleteConfirmDir', { name })
      : t('remoteRun.files.deleteConfirmFile', { name }),
    confirmLabel: t('remoteRun.files.deleteConfirm'),
    variant: 'destructive',
  })
  if (ok) emit('delete', path)
}

// ── Error notice ────────────────────────────────────────────────────────────

// ── Filter + tree ───────────────────────────────────────────────────────────
const filteredPaths = computed(() => {
  const q = searchQuery.value.trim().toLowerCase()
  return q ? props.paths.filter((p) => p.toLowerCase().includes(q)) : props.paths
})

const tree = computed(() => buildFileTree(filteredPaths.value, props.dirs ?? []))

// Auto-expand all dirs while a search is active
watch(searchQuery, (q) => {
  if (q.trim()) expanded.value = allDirPaths(tree.value)
})

function toggleExpanded(path: string) {
  const s = new Set(expanded.value)
  if (s.has(path)) s.delete(path)
  else s.add(path)
  expanded.value = s
  // Track this dir as the context for new-item creation.
  contextDir.value = path
}

function collapseAll() {
  expanded.value = new Set()
}

function openFile(path: string) {
  if (props.canOpenFile !== false) emit('open-file', path)
  // New items will be created alongside the opened file.
  contextDir.value = parentOf(path)
}

const activePath = computed(() => props.activePath ?? null)
const statuses = computed(() => props.statuses ?? {})
const canFileOps = computed(() => !!props.canFileOps)

// Sync contextDir when the viewer prop changes externally (e.g. link click).
watch(() => props.activePath, (p) => {
  if (p) contextDir.value = parentOf(p)
})

provide<WebFileTreeCtx>('web-file-tree', {
  expanded,
  activePath,
  toggleExpanded,
  openFile,
  statuses,
  canFileOps,
  renaming,
  startRename,
  commitRename,
  cancelRename,
  confirmDelete,
})

// ── Keyboard nav (WAI-ARIA tree) — mirrors FileTree.vue ────────────────────
let rovingPath: string | null = null

function rows(): HTMLElement[] {
  return [...(treeEl.value?.querySelectorAll<HTMLElement>('[role="treeitem"]') ?? [])]
}

function syncTabStop() {
  const all = rows()
  if (!all.length) return
  const stop =
    all.find((r) => r.dataset.treePath === rovingPath) ??
    all.find((r) => r.getAttribute('aria-selected') === 'true') ??
    all[0]
  for (const r of all) r.tabIndex = r === stop ? 0 : -1
}

onMounted(syncTabStop)
onUpdated(syncTabStop)
watch(() => props.activePath, () => nextTick(syncTabStop))

function onTreeFocusin(e: FocusEvent) {
  const row = (e.target as HTMLElement).closest<HTMLElement>('[role="treeitem"]')
  if (!row || row !== e.target) return
  rovingPath = row.dataset.treePath ?? null
  syncTabStop()
}

function onTreeKeydown(e: KeyboardEvent) {
  const row = e.target as HTMLElement
  if (row.getAttribute('role') !== 'treeitem') return
  const all = rows()
  const i = all.indexOf(row)
  const level = Number(row.getAttribute('aria-level'))
  const isExpanded = row.getAttribute('aria-expanded')
  let next: HTMLElement | undefined
  switch (e.key) {
    case 'ArrowDown': next = all[i + 1]; break
    case 'ArrowUp': next = all[i - 1]; break
    case 'Home': next = all[0]; break
    case 'End': next = all[all.length - 1]; break
    case 'ArrowRight':
      if (isExpanded === 'false') row.click()
      else if (isExpanded === 'true') next = all[i + 1]
      break
    case 'ArrowLeft':
      if (isExpanded === 'true') row.click()
      else next = all.slice(0, i).reverse().find((r) => Number(r.getAttribute('aria-level')) < level)
      break
    case 'Enter':
    case ' ':
      row.click()
      break
    case 'F10':
    case 'ContextMenu':
      if (e.key === 'F10' && !e.shiftKey) return
      break
    default:
      return
  }
  e.preventDefault()
  next?.focus()
}
</script>

<template>
  <div class="flex flex-col h-full min-h-0">
    <!-- Header: same chrome as the Session tab -->
    <div class="run-history-head shrink-0 border-b border-border/40">
      <ListSidebarHeader :title="title">
        <template #actions>
          <template v-if="canFileOps">
            <Button
              variant="ghost"
              size="icon-sm"
              :title="t('remoteRun.files.newFile')"
              :aria-label="t('remoteRun.files.newFile')"
              @click="startNew('file')"
            >
              <FilePlus class="h-3.5 w-3.5" :stroke-width="1.75" />
            </Button>
            <Button
              variant="ghost"
              size="icon-sm"
              :title="t('remoteRun.files.newFolder')"
              :aria-label="t('remoteRun.files.newFolder')"
              @click="startNew('dir')"
            >
              <FolderPlus class="h-3.5 w-3.5" :stroke-width="1.75" />
            </Button>
          </template>
          <Button
            variant="ghost"
            size="icon-sm"
            :title="t('remoteRun.files.collapseAll')"
            :aria-label="t('remoteRun.files.collapseAll')"
            @click="collapseAll"
          >
            <ListCollapse class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>
          <Button
            variant="ghost"
            size="icon-sm"
            :title="t('remoteRun.files.reload')"
            :aria-label="t('remoteRun.files.reload')"
            :class="reloading && 'opacity-50 pointer-events-none'"
            @click="emit('reload')"
          >
            <RotateCw class="h-3.5 w-3.5" :class="reloading && 'animate-spin'" :stroke-width="1.75" />
          </Button>
        </template>
      </ListSidebarHeader>
    </div>

    <!-- Search box -->
    <div class="shrink-0 px-2.5 py-1.5">
      <label class="flex h-7 items-center gap-2 rounded-md border border-border bg-background px-2.5 text-xs focus-within:ring-1 focus-within:ring-ring">
        <Search class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
        <input
          v-model="searchQuery"
          type="search"
          class="min-w-0 flex-1 bg-transparent outline-none placeholder:text-muted-foreground"
          :placeholder="t('remoteRun.files.filter')"
          :aria-label="t('remoteRun.files.filterLabel')"
        />
      </label>
    </div>

    <!-- New-item inline input (shown at the top of the tree) -->
    <div v-if="newItemKind" class="shrink-0 flex items-center gap-1.5 px-2.5 py-1">
      <input
        ref="newItemInputEl"
        v-model="newItemName"
        type="text"
        class="flex-1 h-6 rounded border border-ring bg-background px-1.5 text-xs outline-none focus:ring-1 focus:ring-ring"
        :placeholder="newItemKind === 'file' ? t('remoteRun.files.newFilePlaceholder') : t('remoteRun.files.newFolderPlaceholder')"
        :aria-label="newItemKind === 'file' ? t('remoteRun.files.newFile') : t('remoteRun.files.newFolder')"
        @keydown.enter.prevent="commitNew"
        @keydown.escape.prevent="cancelNew"
        @blur="cancelNew"
      />
    </div>

    <!-- Tree body -->
    <div
      ref="treeEl"
      role="tree"
      :aria-label="title"
      class="flex-1 min-h-0 overflow-y-auto py-1"
      @keydown="onTreeKeydown"
      @focusin="onTreeFocusin"
    >
      <div v-if="paths.length === 0" class="px-3 py-6 text-center text-xs text-muted-foreground">
        {{ t('remoteRun.files.empty') }}
      </div>
      <div v-else-if="filteredPaths.length === 0" class="px-3 py-6 text-center text-xs text-muted-foreground">
        {{ t('remoteRun.files.noMatch') }}
      </div>
      <WebFileTreeNode
        v-for="node in tree"
        :key="node.path"
        :node="node"
        :depth="0"
      />
    </div>
  </div>
</template>
