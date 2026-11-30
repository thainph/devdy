<script setup lang="ts">
import { inject, toRefs, onMounted } from 'vue'
import { viewerKey } from '../context'
import type { RendererProps } from '../RendererProps'
import { FileQuestion, ExternalLink, FolderOpen } from 'lucide-vue-next'
import { Button } from '@/components/ui'
defineProps<RendererProps>()
defineEmits<{ unsupported: [reason: string] }>()
const { t, onOpenInApp, onRevealInFolder } = toRefs(inject(viewerKey)!)
const injectReady = inject(viewerKey)!.rendererReady
onMounted(injectReady)
</script>
<template>
      <!-- Non-previewable (office docs, archives, binaries) -->
      <div class="p-10 flex flex-col items-center gap-3 text-center">
        <FileQuestion class="h-12 w-12 text-subtle-foreground" :stroke-width="1.5" />
        <div>
          <p class="text-sm font-medium text-foreground/80 mb-1">{{ t('files.viewer.previewNotAvailable') }}</p>
          <p class="text-xs text-subtle-foreground">{{ t('files.viewer.previewNotAvailableHint') }}</p>
        </div>
        <div class="flex gap-2">
          <Button size="sm" @click="onOpenInApp">
            <ExternalLink class="h-3.5 w-3.5" :stroke-width="1.75" /> {{ t('files.viewer.openInDefaultApp') }}
          </Button>
          <Button size="sm" variant="outline" @click="onRevealInFolder">
            <FolderOpen class="h-3.5 w-3.5" :stroke-width="1.75" /> {{ t('files.viewer.revealInFolder') }}
          </Button>
        </div>
      </div>
</template>
