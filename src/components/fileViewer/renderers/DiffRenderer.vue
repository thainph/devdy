<script setup lang="ts">
import { computed, inject, onMounted, ref } from 'vue'
import { parseUnifiedDiff } from '@/lib/unifiedDiff'
import type { RendererProps } from '../RendererProps'
import { viewerKey } from '../context'
const props = defineProps<RendererProps>()
defineEmits<{ unsupported: [reason: string] }>()
const { t, rendererReady } = inject(viewerKey)!
onMounted(rendererReady)
const files = computed(() => parseUnifiedDiff(props.content ?? '').files)
const collapsed = ref(new Set<number>())
function toggle(index: number) {
  const next = new Set(collapsed.value)
  if (next.has(index)) next.delete(index)
  else next.add(index)
  collapsed.value = next
}
</script>
<template>
  <div class="p-4 space-y-3 font-mono text-xs">
    <p v-if="!files.length" class="text-muted-foreground">{{ t('files.viewer.diffEmpty') }}</p>
    <section
      v-for="(file, index) in files"
      :key="index"
      class="rounded-md border border-border overflow-hidden"
    >
      <button
        class="flex gap-2 w-full items-center p-2 text-left hover:bg-accent/50"
        :aria-expanded="!collapsed.has(index)"
        @click="toggle(index)"
      >
        <span>{{ collapsed.has(index) ? '▸' : '▾' }}</span
        ><span class="truncate flex-1">{{
          file.newPath === '/dev/null' ? file.oldPath : file.newPath
        }}</span>
        <span class="text-success">+{{ file.additions }}</span
        ><span class="text-destructive">−{{ file.deletions }}</span>
      </button>
      <div v-if="!collapsed.has(index)" class="overflow-x-auto">
        <p v-if="file.binary" class="p-2 text-muted-foreground">
          {{ t('files.viewer.binaryDiff') }}
        </p>
        <template v-for="(hunk, hunkIndex) in file.hunks" :key="hunkIndex">
          <div class="px-2 py-1 bg-muted text-muted-foreground whitespace-pre">
            {{ hunk.header }}
          </div>
          <div
            v-for="(line, lineIndex) in hunk.lines"
            :key="lineIndex"
            class="flex"
            :class="{
              'bg-success/10': line.kind === 'add',
              'bg-destructive/10': line.kind === 'del',
            }"
          >
            <span class="w-9 shrink-0 px-1 text-right text-subtle-foreground">{{
              line.oldNo ?? ''
            }}</span>
            <span class="w-9 shrink-0 px-1 text-right text-subtle-foreground border-r border-border">{{
              line.newNo ?? ''
            }}</span>
            <span class="w-4 shrink-0 text-center">{{
              line.kind === 'add' ? '+' : line.kind === 'del' ? '−' : ''
            }}</span>
            <span class="px-2 whitespace-pre">{{ line.text }}</span>
          </div>
        </template>
      </div>
    </section>
  </div>
</template>
