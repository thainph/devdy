<script setup lang="ts">
/**
 * A read-only Markdown body (todo / note detail, P21–P22): the app's shared
 * renderer (markdown-it with raw HTML off, so nothing in the text becomes
 * markup) plus checklists shown as disabled boxes.
 */
import { computed } from 'vue'
import { withTaskBoxes } from '@/lib/markdownTasks'

const props = defineProps<{
  source: string
  renderText: (md: string) => string
}>()

const html = computed(() => withTaskBoxes(props.renderText(props.source)))
</script>

<template>
  <div class="md-body markdown-output text-sm leading-relaxed text-foreground break-words" v-html="html" />
</template>

<style scoped>
.md-body :deep(li.md-task) {
  list-style: none;
  margin-left: -1.1em;
}
.md-body :deep(li.md-task input) {
  margin: 0 0.4em 0 0;
  vertical-align: -0.1em;
  accent-color: hsl(var(--success));
}
</style>
