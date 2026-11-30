<script setup lang="ts">
import { inject, toRefs, watch, onMounted, nextTick } from 'vue'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'
defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const { t, pdfError, pdfLoading, pdfPageCount, setPdfCanvas, setPdfTextLayer, scheduleRenderPdf } = toRefs(inject(viewerKey)!)
onMounted(() => {
  if (pdfError.value) emit('unsupported', pdfError.value)
  void nextTick(scheduleRenderPdf.value)
})
watch(pdfError, (reason) => { if (reason) emit('unsupported', reason) })
watch(pdfPageCount, () => nextTick(scheduleRenderPdf.value))
const injectReady = inject(viewerKey)!.rendererReady
onMounted(injectReady)
</script>
<template>
      <!-- PDF (rendered to <canvas> by pdf.js so zoom stays sharp) -->
      <div
        class="w-full h-full min-h-[400px] overflow-auto bg-foreground/5"
        :title="t('files.viewer.pdfPreview')"
      >
        <div v-if="pdfError" class="p-10 flex items-center justify-center text-sm text-destructive">
          {{ pdfError }}
        </div>
        <div v-else-if="pdfLoading" class="p-10 flex items-center justify-center text-sm text-subtle-foreground">
          {{ t('files.viewer.loadingPdf') }}
        </div>
        <div v-else class="flex flex-col items-center gap-3 p-4">
          <div
            v-for="n in pdfPageCount"
            :key="n"
            class="pdf-page relative shadow-sm bg-white max-w-none"
          >
            <canvas :ref="(el) => setPdfCanvas(n, el)" class="block" />
            <div :ref="(el) => setPdfTextLayer(n, el)" class="textLayer" />
          </div>
        </div>
      </div>
</template>
