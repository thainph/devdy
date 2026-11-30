<script setup lang="ts">
import '../ansi.css'
import { inject, toRefs, onMounted, nextTick, computed, ref } from 'vue'
import { Button } from '@/components/ui'
import { hasAnsi, parseAnsiLines, type AnsiStyle } from '@/lib/ansi'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'
const props = defineProps<RendererProps>()
defineEmits<{ unsupported: [reason: string] }>()
const { t, bodyEl, fontSize, lines, curLine, highlightedLines } = toRefs(inject(viewerKey)!)
onMounted(() => nextTick(() => {
  if (curLine.value) bodyEl.value?.querySelector(`[data-line="${curLine.value}"]`)?.scrollIntoView({ block: 'center' })
}))
const raw = ref(false)
const ansi = computed(() => /(?:\.(?:log|out|txt)|^[^./]+)$/i.test(props.relPath.split('/').pop() ?? '') && hasAnsi(props.content ?? ''))
const ansiLines = computed(() => ansi.value ? parseAnsiLines(lines.value) : [])
function ansiStyle(s: AnsiStyle) {
  return { color: s.fgIndex === undefined ? s.fg : `var(--ansi-${s.fgIndex})`, backgroundColor: s.bgIndex === undefined ? s.bg : `var(--ansi-${s.bgIndex})`, fontWeight: s.bold ? 'bold' : undefined, fontStyle: s.italic ? 'italic' : undefined, textDecoration: s.underline ? 'underline' : undefined }
}
const injectReady = inject(viewerKey)!.rendererReady
onMounted(injectReady)
</script>
<template>
      <!-- Raw, line-numbered source -->
      <div
        ref="bodyEl"
        class="ansi-view py-2 leading-relaxed font-mono text-foreground/90"
        :style="{ fontSize: fontSize + 'px' }"
      >
        <div v-if="ansi" class="sticky top-0 z-10 bg-card px-2">
          <Button size="xs" :variant="raw ? 'primary' : 'outline'" :aria-pressed="raw" @click="raw = !raw">{{ t('files.viewer.showRawCodes') }}</Button>
        </div>
        <div
          v-for="(ln, idx) in lines"
          :key="idx"
          :data-line="idx + 1"
          class="flex min-w-max"
          :class="{ 'bg-primary/15': idx + 1 === curLine }"
        >
          <span
            class="search-skip sticky left-0 select-none text-right tabular-nums shrink-0 w-12 pr-3 pl-2 border-r border-border bg-card"
            :class="idx + 1 === curLine ? 'text-primary' : 'text-subtle-foreground'"
          >{{ idx + 1 }}</span>
          <span class="px-3 whitespace-pre flex-1">
            <template v-if="ansi && !raw"><span v-for="(segment, si) in ansiLines[idx]" :key="si" :style="ansiStyle(segment.style)">{{ segment.text }}</span></template>
            <template v-else-if="!ansi && highlightedLines && highlightedLines[idx] && highlightedLines[idx].length">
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
