<script setup lang="ts">
import { inject, toRefs, onMounted } from 'vue'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'
defineProps<RendererProps>()
defineEmits<{ unsupported: [reason: string] }>()
const { assetUrl, t } = toRefs(inject(viewerKey)!)
const injectReady = inject(viewerKey)!.rendererReady
onMounted(injectReady)
</script>
<template>
      <!-- Rendered HTML preview: an iframe over the real file on disk, so its
           own styles, scripts and relative assets load like in a browser.
           Sandboxed to keep the page out of the app window. -->
      <iframe
        :src="assetUrl"
        sandbox="allow-scripts allow-forms allow-popups allow-modals allow-same-origin"
        class="w-full h-full min-h-[400px] bg-white"
        :title="t('files.viewer.htmlPreview')"
      />
</template>
