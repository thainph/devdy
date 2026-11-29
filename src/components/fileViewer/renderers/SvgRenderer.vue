<script setup lang="ts">
import { computed, inject, onMounted } from 'vue'
import type { RendererProps } from '../RendererProps'
import { viewerKey } from '../context'
const props = defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const { rendererReady } = inject(viewerKey)!
onMounted(rendererReady)
const source = computed(
  () => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(props.content ?? '')}`,
)
</script>
<template>
  <div class="flex justify-center p-4 bg-foreground/5">
    <img
      :src="source"
      :alt="relPath"
      class="max-w-full object-contain"
      @error="emit('unsupported', 'Image could not be decoded')"
    />
  </div>
</template>
