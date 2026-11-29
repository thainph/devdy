<script setup lang="ts">
import { inject, toRefs, onMounted } from 'vue'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'
import { vMermaid } from '@/lib/mermaid'
import { vCopyCode } from '@/lib/copyCode'
defineProps<RendererProps>()
defineEmits<{ unsupported: [reason: string] }>()
const { vFileLinks, renderMarkdownFile, content, fontSize, onProseClick } = toRefs(inject(viewerKey)!)
const injectReady = inject(viewerKey)!.rendererReady
onMounted(injectReady)
</script>
<template>
      <!-- Rendered markdown preview -->
      <div
        v-file-links
        v-mermaid
        v-copy-code
        v-html="renderMarkdownFile(content)"
        class="markdown-output p-4 leading-relaxed text-foreground"
        :style="{ fontSize: fontSize + 'px' }"
        @click="onProseClick"
      />
</template>
