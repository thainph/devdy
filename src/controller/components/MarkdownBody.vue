<script setup lang="ts">
/**
 * A read-only Markdown body (todo / note detail, P21–P22): the app's shared
 * renderer (markdown-it with raw HTML off, so nothing in the text becomes
 * markup) plus checklists shown as disabled boxes. Images show as links, so
 * the phone never fetches them, and a tapped link opens in a new tab (https
 * only) instead of navigating the controller away.
 */
import { computed } from 'vue'
import { isOpenableLink, withImagesAsLinks, withTaskBoxes } from '@/lib/markdownTasks'

const props = defineProps<{
  source: string
  renderText: (md: string) => string
}>()

const html = computed(() => withTaskBoxes(withImagesAsLinks(props.renderText(props.source))))

function onClick(e: MouseEvent): void {
  const anchor = (e.target as HTMLElement | null)?.closest('a')
  if (!anchor) return
  e.preventDefault()
  const href = anchor.getAttribute('href')
  if (isOpenableLink(href)) window.open(href, '_blank', 'noopener,noreferrer')
}
</script>

<template>
  <!-- eslint-disable-next-line vuejs-accessibility/click-events-have-key-events, vuejs-accessibility/no-static-element-interactions -- delegates taps on the rendered links, which stay focusable and keyboard-activatable -->
  <div class="md-body markdown-output text-sm leading-relaxed text-foreground break-words" @click="onClick" v-html="html" />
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
