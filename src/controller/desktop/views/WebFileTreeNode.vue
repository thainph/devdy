<script setup lang="ts">
// Recursive tree node for the web controller's file browser. Visually matches
// FileTreeNode.vue (same indent formula, same icon set, same ARIA attributes),
// but reads state from provide/inject instead of useFileTreeStore — no Tauri.
import { computed, inject } from 'vue'
import { ChevronRight, ChevronDown, Folder, FolderOpen, File } from 'lucide-vue-next'
import type { WebFileNode } from '@/lib/webFileTree'
import type { WebFileTreeCtx } from './WebFileTree.vue'

const props = defineProps<{
  node: WebFileNode
  depth: number
}>()

const ctx = inject<WebFileTreeCtx>('web-file-tree')!
const expanded = computed(() => ctx.expanded.value.has(props.node.path))
const isActive = computed(() => !props.node.is_dir && props.node.path === ctx.activePath.value)

// Same indent formula as FileTreeNode: depth * 12 + 6 px
const indent = computed(() => `${props.depth * 12 + 6}px`)

function onClick() {
  if (props.node.is_dir) ctx.toggleExpanded(props.node.path)
  else ctx.openFile(props.node.path)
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
    class="group flex items-center gap-1 py-0.5 pr-2 text-xs rounded cursor-pointer select-none focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
    :class="isActive
      ? 'bg-primary/15 text-foreground'
      : 'text-muted-foreground hover:bg-accent/60 hover:text-foreground'"
    :style="{ paddingLeft: indent }"
    @click="onClick"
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
    <span class="truncate">{{ node.name }}</span>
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
