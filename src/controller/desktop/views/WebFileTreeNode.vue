<script setup lang="ts">
// Recursive tree node for the web controller's file browser. Visually matches
// FileTreeNode.vue (same indent formula, same icon set, same ARIA attributes),
// but reads state from provide/inject instead of useFileTreeStore — no Tauri.
// When the ctx carries statuses, files show a coloured git-status badge.
// When canFileOps, Rename and Delete actions appear on hover.
import { computed, inject, nextTick, ref } from 'vue'
import { ChevronRight, ChevronDown, Folder, FolderOpen, File, Pencil, Trash2 } from 'lucide-vue-next'
import type { WebFileNode } from '@/lib/webFileTree'
import type { WebFileTreeCtx } from './WebFileTree.vue'

const props = defineProps<{
  node: WebFileNode
  depth: number
}>()

const ctx = inject<WebFileTreeCtx>('web-file-tree')!
const expanded = computed(() => ctx.expanded.value.has(props.node.path))
const isActive = computed(() => !props.node.is_dir && props.node.path === ctx.activePath.value)
const isRenaming = computed(() => ctx.renaming.value === props.node.path)
const gitStatus = computed(() => ctx.statuses.value[props.node.path] ?? null)

// Same indent formula as FileTreeNode: depth * 12 + 6 px
const indent = computed(() => `${props.depth * 12 + 6}px`)

// Git status colours — M=yellow, A=green, D=red, R=blue, ?=grey
const statusClass = computed(() => {
  switch (gitStatus.value) {
    case 'M': return 'text-yellow-500 dark:text-yellow-400'
    case 'A': return 'text-green-500 dark:text-green-400'
    case 'D': return 'text-red-500 dark:text-red-400'
    case 'R': return 'text-blue-500 dark:text-blue-400'
    case '?': return 'text-muted-foreground'
    default:  return ''
  }
})

function onClick() {
  if (isRenaming.value) return
  if (props.node.is_dir) ctx.toggleExpanded(props.node.path)
  else ctx.openFile(props.node.path)
}

// ── Inline rename ───────────────────────────────────────────────────────────
const renameInputEl = ref<HTMLInputElement | null>(null)
const renameValue = ref('')

function onRenameStart() {
  if (!ctx.canFileOps.value) return
  renameValue.value = props.node.name
  ctx.startRename(props.node.path)
  nextTick(() => {
    renameInputEl.value?.select()
  })
}

function onRenameCommit() {
  ctx.commitRename(props.node.path, renameValue.value)
}

function onRenameCancel() {
  ctx.cancelRename()
}

function onRenameBlur() {
  // Slight delay so a click on the commit button doesn't fire blur first
  setTimeout(() => {
    if (ctx.renaming.value === props.node.path) ctx.cancelRename()
  }, 120)
}
</script>

<template>
  <div
    role="treeitem"
    tabindex="-1"
    :aria-level="depth + 1"
    :aria-expanded="node.is_dir ? expanded : undefined"
    :aria-selected="isActive"
    :aria-label="node.name"
    :data-tree-path="node.path"
    class="group flex items-center gap-1 py-0.5 pr-1 text-xs rounded cursor-pointer select-none focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
    :class="isActive
      ? 'bg-primary/15 text-foreground'
      : 'text-muted-foreground hover:bg-accent/60 hover:text-foreground'"
    :style="{ paddingLeft: indent }"
    @click="onClick"
    @dblclick.stop="!node.is_dir && ctx.canFileOps.value && onRenameStart()"
  >
    <!-- Chevron column -->
    <span class="w-3.5 shrink-0 flex items-center justify-center">
      <template v-if="node.is_dir">
        <ChevronDown v-if="expanded" class="h-3.5 w-3.5" :stroke-width="2" />
        <ChevronRight v-else class="h-3.5 w-3.5" :stroke-width="2" />
      </template>
    </span>
    <!-- Type icon -->
    <FolderOpen v-if="node.is_dir && expanded" class="h-3.5 w-3.5 shrink-0 text-primary/80" :stroke-width="2" />
    <Folder v-else-if="node.is_dir" class="h-3.5 w-3.5 shrink-0 text-primary/80" :stroke-width="2" />
    <File v-else class="h-3.5 w-3.5 shrink-0 opacity-70" :stroke-width="2" />

    <!-- Name or inline rename input -->
    <template v-if="isRenaming">
      <input
        ref="renameInputEl"
        v-model="renameValue"
        type="text"
        class="flex-1 min-w-0 h-5 rounded border border-ring bg-background px-1 text-xs outline-none focus:ring-1 focus:ring-ring"
        @keydown.enter.prevent="onRenameCommit"
        @keydown.escape.prevent="onRenameCancel"
        @blur="onRenameBlur"
        @click.stop
      />
    </template>
    <template v-else>
      <span
        class="truncate flex-1"
        :class="gitStatus ? statusClass : ''"
      >{{ node.name }}</span>
      <!-- git status badge -->
      <span
        v-if="gitStatus"
        class="ml-auto shrink-0 font-mono text-2xs font-semibold"
        :class="statusClass"
        :aria-label="gitStatus"
      >{{ gitStatus }}</span>
      <!-- File-ops action buttons (visible on hover) -->
      <template v-if="ctx.canFileOps.value">
        <button
          class="invisible group-hover:visible shrink-0 rounded p-0.5 hover:bg-accent focus:outline-none focus-visible:visible focus-visible:ring-1 focus-visible:ring-ring"
          :aria-label="`Rename ${node.name}`"
          @click.stop="onRenameStart"
        >
          <Pencil class="h-3 w-3" :stroke-width="1.75" />
        </button>
        <button
          class="invisible group-hover:visible shrink-0 rounded p-0.5 hover:bg-destructive/15 hover:text-destructive focus:outline-none focus-visible:visible focus-visible:ring-1 focus-visible:ring-ring"
          :aria-label="`Delete ${node.name}`"
          @click.stop="ctx.confirmDelete(node.path, node.is_dir)"
        >
          <Trash2 class="h-3 w-3" :stroke-width="1.75" />
        </button>
      </template>
    </template>
  </div>

  <!-- Children (recursive, same as FileTreeNode) -->
  <template v-if="node.is_dir && expanded">
    <div
      v-if="!node.children?.length"
      class="py-0.5 text-meta text-subtle-foreground"
      :style="{ paddingLeft: `${(depth + 1) * 12 + 22}px` }"
    >empty</div>
    <WebFileTreeNode
      v-for="child in node.children"
      :key="child.path"
      :node="child"
      :depth="depth + 1"
    />
  </template>
</template>
