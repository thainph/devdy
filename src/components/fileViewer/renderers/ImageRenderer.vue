<script setup lang="ts">
import { inject, toRefs, onMounted } from 'vue'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'
defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const { imageBoxEl, imageBoxStyle, onImageWheel, assetUrl, curPath, panning, imageTransform, onImageLoad, onPanStart, onPanMove, onPanEnd, onImageDblClick } = toRefs(inject(viewerKey)!)
const injectReady = inject(viewerKey)!.rendererReady
onMounted(injectReady)
</script>
<template>
      <!-- Image -->
      <div
        ref="imageBoxEl"
        class="relative flex items-center justify-center p-4 bg-foreground/5 min-h-[200px] max-h-[85vh] overflow-hidden select-none"
        :style="imageBoxStyle"
        @wheel="onImageWheel"
      >
        <img
          :src="assetUrl"
          :alt="curPath"
          class="shrink-0 object-contain"
          :class="{ 'transition-transform duration-75': !panning }"
          :style="imageTransform"
          decoding="async"
          draggable="false"
          @load="onImageLoad"
          @error="emit('unsupported', 'Image could not be decoded')"
          @pointerdown="onPanStart"
          @pointermove="onPanMove"
          @pointerup="onPanEnd"
          @pointercancel="onPanEnd"
          @dblclick="onImageDblClick"
        />
      </div>
</template>
