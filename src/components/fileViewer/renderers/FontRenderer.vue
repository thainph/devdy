<script setup lang="ts">
import { computed, inject, onMounted, onUnmounted, ref } from 'vue'
import { convertFileSrc } from '@tauri-apps/api/core'
import { Input } from '@/components/ui'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'

const props = defineProps<RendererProps>()
const emit = defineEmits<{ unsupported: [reason: string] }>()
const { t, rendererReady } = inject(viewerKey)!
const size = ref(32)
const sample = ref('')
const family = `viewer-font-${Math.random().toString(36).slice(2)}`
const face = ref<FontFace | null>(null)
const loaded = ref(false)
let disposed = false
const glyphs = Array.from({ length: 95 }, (_, i) => String.fromCharCode(i + 32))
const fontStyle = computed(() => ({ fontFamily: `"${family}"`, fontSize: `${size.value}px` }))
onMounted(async () => {
  rendererReady()
  try {
    const font = new FontFace(family, `url(${JSON.stringify(convertFileSrc(props.absPath))})`)
    await font.load()
    if (disposed) return
    document.fonts.add(font)
    face.value = font
    loaded.value = true
  } catch {
    if (!disposed) emit('unsupported', 'Font could not be loaded')
  }
})
onUnmounted(() => {
  disposed = true
  if (face.value) document.fonts.delete(face.value)
})
</script>

<template>
  <div v-if="loaded" class="space-y-5 p-4 text-foreground">
    <div class="text-xs text-muted-foreground">
      <p class="font-medium text-foreground">{{ relPath.split('/').pop() }}</p>
      <p>{{ t('files.viewer.fontStyle') }}: {{ face?.style }} · {{ face?.weight }}</p>
    </div>
    <label class="flex items-center gap-3 text-xs">
      <span>{{ t('files.viewer.fontSize') }}: {{ size }}px</span>
      <input v-model.number="size" type="range" min="12" max="72" :aria-label="t('files.viewer.fontSize')" />
    </label>
    <Input v-model="sample" :placeholder="t('files.viewer.fontTry')" :aria-label="t('files.viewer.fontTry')" />
    <div class="space-y-4 break-words" :style="fontStyle">
      <p v-if="sample">{{ sample }}</p>
      <p>ABCDEFGHIJKLMNOPQRSTUVWXYZ<br />abcdefghijklmnopqrstuvwxyz<br />0123456789 !?.,:;()[]{{ '{}' }} +−×÷</p>
      <p>{{ t('files.viewer.fontSampleEn') }}</p>
      <p>{{ t('files.viewer.fontSampleVi') }}</p>
      <p>{{ t('files.viewer.fontSampleJa') }}</p>
    </div>
    <h3 class="text-sm font-medium">{{ t('files.viewer.fontGlyphs') }}</h3>
    <div class="grid grid-cols-[repeat(auto-fill,minmax(3rem,1fr))] border-l border-t border-border">
      <div v-for="(glyph, index) in glyphs" :key="index" class="flex h-12 items-center justify-center border-b border-r border-border" :style="{ fontFamily: family, fontSize: '24px' }">{{ glyph }}</div>
    </div>
  </div>
</template>
