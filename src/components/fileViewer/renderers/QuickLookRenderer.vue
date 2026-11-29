<script setup lang="ts">
import { convertFileSrc } from '@tauri-apps/api/core'
import { ExternalLink, Eye, ZoomIn, ZoomOut } from 'lucide-vue-next'
import { computed, inject, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { Banner, Button } from '@/components/ui'
import { invoke } from '@/lib/tauri'
import { useZoomPan } from '../composables/useZoomPan'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'

const props = defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const { t, onOpenInApp, rendererReady } = inject(viewerKey)!
const {
  ZOOM_MIN, ZOOM_MAX, zoom, panning, imageBoxEl, imageBoxStyle, imageTransform,
  onImageLoad, onWindowResize, onImageWheel, onImageDblClick,
  onPanStart, onPanMove, onPanEnd, resetZoom, zoomIn, zoomOut, disconnect,
} = useZoomPan()

const knownTypes = new Set([
  'doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'odt', 'ods', 'odp', 'rtf',
  'pages', 'numbers', 'key', 'psd', 'ai', 'sketch', 'eps', 'raw', 'cr2',
  'nef', 'arw', 'usdz', 'heic',
])
const loading = ref(true)
const imagePath = ref('')
const openError = ref(false)
const imageUrl = computed(() => imagePath.value ? convertFileSrc(imagePath.value) : '')
let requestId = 0

async function loadPreview() {
  const current = ++requestId
  imagePath.value = ''
  openError.value = false
  resetZoom()
  if (!/Mac/i.test(navigator.platform)) {
    loading.value = false
    emit('unsupported', 'Unsupported')
    return
  }

  loading.value = true
  const extension = props.absPath.split('.').pop()?.toLowerCase() ?? ''
  try {
    const preview = await invoke<{ kind: 'image'; path: string }>('quicklook_preview', {
      projectPath: props.projectPath,
      filePath: props.absPath,
      maxPx: Math.min(8192, Math.max(1, Math.round(1600 * (window.devicePixelRatio || 1)))),
      timeoutMs: knownTypes.has(extension) ? 15000 : 4000,
    })
    if (current !== requestId) return
    if (preview.kind !== 'image' || !preview.path) {
      emit('unsupported', 'Unsupported')
      return
    }
    imagePath.value = preview.path
  } catch (error) {
    if (current === requestId) emit('unsupported', String(error))
  } finally {
    if (current === requestId) loading.value = false
  }
}

async function openQuickLook() {
  openError.value = false
  try {
    await invoke('quicklook_open', { projectPath: props.projectPath, filePath: props.absPath })
  } catch {
    openError.value = true
  }
}

watch(() => [props.projectPath, props.absPath, props.probe?.mtimeMs, props.probe?.size], loadPreview)
onMounted(() => {
  rendererReady()
  window.addEventListener('resize', onWindowResize)
  void loadPreview()
})
onBeforeUnmount(() => {
  requestId++
  window.removeEventListener('resize', onWindowResize)
  disconnect()
})
</script>

<template>
  <div class="flex flex-col gap-2 p-3">
    <div class="flex flex-wrap items-center gap-2">
      <Button size="xs" variant="outline" @click="openQuickLook">
        <Eye class="h-3 w-3" :stroke-width="1.75" />
        {{ t('files.viewer.quickLookFull') }}
      </Button>
      <Button size="xs" variant="outline" @click="onOpenInApp">
        <ExternalLink class="h-3 w-3" :stroke-width="1.75" />
        {{ t('files.viewer.openInDefaultApp') }}
      </Button>
      <div v-if="imagePath" class="ml-auto flex items-center gap-1">
        <Button
          size="icon-xs"
          variant="ghost"
          :title="t('files.viewer.zoomOut')"
          :aria-label="t('files.viewer.zoomOut')"
          :disabled="zoom <= ZOOM_MIN"
          @click="zoomOut"
        >
          <ZoomOut class="h-3 w-3" />
        </Button>
        <Button size="xs" variant="ghost" :title="t('files.viewer.resetZoom')" @click="resetZoom">
          {{ Math.round(zoom * 100) }}%
        </Button>
        <Button
          size="icon-xs"
          variant="ghost"
          :title="t('files.viewer.zoomIn')"
          :aria-label="t('files.viewer.zoomIn')"
          :disabled="zoom >= ZOOM_MAX"
          @click="zoomIn"
        >
          <ZoomIn class="h-3 w-3" />
        </Button>
      </div>
    </div>
    <Banner v-if="openError" tone="destructive" live>{{ t('files.viewer.quickLookOpenError') }}</Banner>
    <div v-if="loading" class="p-4 text-xs text-muted-foreground" role="status">
      {{ t('files.viewer.quickLookLoading') }}
    </div>
    <template v-else-if="imagePath">
      <Banner tone="info">{{ t('files.viewer.quickLookFirstPage') }}</Banner>
      <div
        ref="imageBoxEl"
        class="relative flex items-center justify-center p-4 bg-foreground/5 min-h-[200px] max-h-[85vh] overflow-hidden select-none"
        :style="imageBoxStyle"
        @wheel="onImageWheel"
      >
        <img
          :src="imageUrl"
          :alt="relPath"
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
  </div>
</template>
