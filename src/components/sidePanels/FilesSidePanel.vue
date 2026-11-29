<script setup lang="ts">
/**
 * Changed files side panel: what the displayed session wrote, grouped
 * Created / Edited (derivation in `lib/toolFiles` → `changedFiles`). A click
 * opens the file in the app.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { FilePen, FilePlus2 } from 'lucide-vue-next'
import type { ChangedFile } from '@/lib/toolFiles'
import SidePanelHeader from './SidePanelHeader.vue'

const props = defineProps<{
  files: ChangedFile[]
  session?: string | null
}>()
const emit = defineEmits<{ close: []; openFile: [path: string] }>()
const { t } = useI18n()

const groups = computed(() =>
  [
    { key: 'write', label: t('sidePanels.files.created'), icon: FilePlus2, iconClass: 'text-info' },
    { key: 'edit', label: t('sidePanels.files.edited'), icon: FilePen, iconClass: 'text-warning' },
  ]
    .map((g) => ({ ...g, files: props.files.filter((f) => f.action === g.key) }))
    .filter((g) => g.files.length),
)
</script>

<template>
  <SidePanelHeader
    :icon="FilePen"
    :title="t('sidePanels.files.name')"
    :count="files.length"
    :session="session"
    @close="emit('close')"
  />
  <div class="min-h-0 flex-1 overflow-y-auto pb-1">
    <p v-if="!files.length" class="px-3 py-6 text-center text-[11px] text-muted-foreground">
      {{ t('sidePanels.files.empty') }}
    </p>
    <template v-for="g in groups" :key="g.key">
      <div class="px-2.5 pb-1 pt-2 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
        {{ g.label }}
      </div>
      <button
        v-for="f in g.files"
        :key="f.path"
        type="button"
        class="flex w-full cursor-pointer items-center gap-2 px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-accent/50 focus:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
        :title="f.path"
        @click="emit('openFile', f.path)"
      >
        <component :is="g.icon" class="h-3.5 w-3.5 shrink-0" :class="g.iconClass" :stroke-width="1.75" />
        <span class="shrink-0 truncate max-w-[60%] font-medium text-foreground/90">{{ f.name }}</span>
        <span class="min-w-0 flex-1 truncate text-[11px] text-muted-foreground">{{ f.dir }}</span>
        <span v-if="f.count > 1" class="shrink-0 text-[10px] text-muted-foreground">
          {{ t('sidePanels.files.times', { n: f.count }) }}
        </span>
      </button>
    </template>
  </div>
</template>
