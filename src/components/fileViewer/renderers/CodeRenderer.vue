<script setup lang="ts">
import { inject, toRefs, onMounted, nextTick } from 'vue'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'
defineProps<RendererProps>()
defineEmits<{ unsupported: [reason: string] }>()
const { bodyEl, fontSize, lines, curLine, highlightedLines } = toRefs(inject(viewerKey)!)
onMounted(() => nextTick(() => {
  if (curLine.value) bodyEl.value?.querySelector(`[data-line="${curLine.value}"]`)?.scrollIntoView({ block: 'center' })
}))
const injectReady = inject(viewerKey)!.rendererReady
onMounted(injectReady)
</script>
<template>
      <!-- Raw, line-numbered source -->
      <div
        ref="bodyEl"
        class="py-2 leading-relaxed font-mono text-foreground/90"
        :style="{ fontSize: fontSize + 'px' }"
      >
        <div
          v-for="(ln, idx) in lines"
          :key="idx"
          :data-line="idx + 1"
          class="flex min-w-max"
          :class="{ 'bg-primary/15': idx + 1 === curLine }"
        >
          <span
            class="search-skip sticky left-0 select-none text-right tabular-nums shrink-0 w-12 pr-3 pl-2 border-r border-border bg-card"
            :class="idx + 1 === curLine ? 'text-primary' : 'text-foreground/30'"
          >{{ idx + 1 }}</span>
          <span class="px-3 whitespace-pre flex-1">
            <template v-if="highlightedLines && highlightedLines[idx] && highlightedLines[idx].length">
              <span
                v-for="(t, ti) in highlightedLines[idx]"
                :key="ti"
                :style="t.color ? { color: t.color } : undefined"
              >{{ t.content }}</span>
            </template>
            <template v-else>{{ ln || ' ' }}</template>
          </span>
        </div>
      </div>
</template>
