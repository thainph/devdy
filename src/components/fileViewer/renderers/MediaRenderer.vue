<script setup lang="ts">
import { inject, toRefs, onMounted } from 'vue'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'
defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const { assetUrl, kind } = toRefs(inject(viewerKey)!)
const injectReady = inject(viewerKey)!.rendererReady
onMounted(injectReady)
</script>
<template>
  <div v-if="kind === 'video'" class="flex items-center justify-center bg-black">
    <video :src="assetUrl" controls class="max-w-full max-h-[85vh]" @error="emit('unsupported', 'Video could not be decoded')" />
  </div>
  <div v-else class="p-8 flex items-center justify-center">
    <audio :src="assetUrl" controls class="w-full max-w-lg" @error="emit('unsupported', 'Audio could not be decoded')" />
  </div>
</template>
