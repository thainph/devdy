<script setup lang="ts">
import { computed, inject, onMounted } from 'vue'
import { vMermaid } from '@/lib/mermaid'
import type { RendererProps } from '../RendererProps'
import { viewerKey } from '../context'
const props = defineProps<RendererProps>()
defineEmits<{ unsupported: [reason: string] }>()
const { rendererReady } = inject(viewerKey)!
onMounted(rendererReady)
const encoded = computed(() => encodeURIComponent(props.content ?? ''))
</script>
<template>
  <div v-mermaid class="markdown-output p-4">
    <div :key="encoded" class="mermaid-diagram" :data-mermaid="encoded">
      <div class="mermaid-render">
        <pre class="mermaid-src">{{ content }}</pre>
      </div>
    </div>
  </div>
</template>
