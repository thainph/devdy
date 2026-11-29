<script setup lang="ts">
import { inject, onMounted, ref, watch } from 'vue'
import { invoke } from '@/lib/tauri'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'

const props = defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const { t, rendererReady } = inject(viewerKey)!
const previewUrl = ref('')
let sequence = 0

watch(() => [props.projectPath, props.relPath], async ([projectPath, filePath]) => {
  const current = ++sequence
  previewUrl.value = ''
  try {
    const url = await invoke<string>('preview_url', { projectPath, filePath })
    if (current === sequence) previewUrl.value = url
  } catch (error) {
    if (current === sequence) emit('unsupported', String(error))
  }
}, { immediate: true })

onMounted(rendererReady)
</script>

<template>
  <!-- Popup interception is not configured in Tauri; sandbox blocks new windows. -->
  <iframe
    v-if="previewUrl"
    :src="previewUrl"
    sandbox="allow-scripts allow-forms allow-modals allow-same-origin allow-downloads"
    class="w-full h-full min-h-[400px] bg-white"
    :title="t('files.viewer.htmlPreview')"
  />
</template>
