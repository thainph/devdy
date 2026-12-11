<script setup lang="ts">
// One tab of the main window's strip (components/WorkspaceTabs): a project
// (live status dot + pending-permission count), a page or a surface. Clicks
// and drags are wired by the strip on this button. A pinned tab looks like any
// other (it only keeps its place) with a pin where the close button would be;
// a coloured one is tinted.
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { FolderOpen, Pin, X } from 'lucide-vue-next'
import type { TabColor, TabEntry } from '@/stores/workspaceTabs'
import { entryIcon, TAB_TINTS } from '@/lib/tabMeta'

const props = defineProps<{
  tab: TabEntry
  label: string
  /** Live status of a project tab. */
  running?: boolean
  pending?: number
  /** The look: the focused tab / shown but not focused / idle. */
  look: 'active' | 'visible' | 'idle'
  color?: TabColor | null
}>()

const pinned = computed(() => !!props.tab.pinned)

/** The tint over the look's own fill, as CSS variables read by the classes below. */
const tint = computed(() => (props.color ? { '--tab-tint': TAB_TINTS[props.color] } : undefined))

// Only close lives on the tab; pop-out is in its right-click menu
// (WorkspaceTabs).
const emit = defineEmits<{
  close: []
}>()

const { t } = useI18n()

function onClose(ev: MouseEvent) {
  ev.stopPropagation()
  emit('close')
}

</script>

<template>
  <button
    type="button"
    class="group relative flex shrink-0 items-center gap-2 rounded-md text-body transition-colors select-none touch-none cursor-pointer"
    :class="[
      // Every tab is a visible chip (faint fill + hairline) so its edges show
      // without hovering; the focused one lifts to a card like a split half.
      'h-7 pl-3 pr-2',
      look === 'active'
        ? 'bg-background text-foreground shadow-[0_0_0_var(--hairline)_hsl(var(--border)),0_1px_3px_rgb(0_0_0/0.1)]'
        : look === 'visible'
          ? 'bg-foreground/[0.05] text-foreground shadow-[inset_0_0_0_var(--hairline)_hsl(var(--border))]'
          : 'bg-foreground/[0.045] text-foreground/75 shadow-[inset_0_0_0_var(--hairline)_hsl(var(--border))] hover:bg-foreground/[0.08] hover:text-foreground',
      color &&
        (look === 'active'
          ? '!bg-[color-mix(in_srgb,var(--tab-tint)_10%,hsl(var(--background)))] !shadow-[0_0_0_1px_color-mix(in_srgb,var(--tab-tint)_60%,transparent),0_1px_3px_rgb(0_0_0/0.1)]'
          : '!bg-[color-mix(in_srgb,var(--tab-tint)_16%,transparent)] !shadow-[inset_0_0_0_1px_color-mix(in_srgb,var(--tab-tint)_45%,transparent)] hover:!bg-[color-mix(in_srgb,var(--tab-tint)_24%,transparent)]'),
    ]"
    :style="tint"
  >
    <template v-if="tab.type === 'project'">
      <!-- status dot: running / awaiting permission -->
      <span class="relative flex h-2 w-2 shrink-0">
        <span
          v-if="running"
          class="absolute inline-flex h-full w-full rounded-full bg-primary opacity-60 animate-ping motion-reduce:animate-none"
        />
        <span
          class="relative inline-flex h-full w-full rounded-full"
          :class="(pending ?? 0) > 0 ? 'bg-warning' : running ? 'bg-primary' : 'bg-muted-foreground/40'"
        />
      </span>
      <FolderOpen class="h-[13px] w-[13px] shrink-0 opacity-70" :stroke-width="1.75" />
    </template>
    <component :is="entryIcon(tab)" v-else class="h-[13px] w-[13px] shrink-0 opacity-70" :stroke-width="1.75" />

    <span class="min-w-0 flex-1 truncate text-left">{{ label }}</span>

    <!-- pending-permission badge (summed across the project's runs) -->
    <span
      v-if="tab.type === 'project' && (pending ?? 0) > 0"
      class="flex h-4 min-w-[16px] items-center justify-center rounded-full bg-warning px-1 text-2xs font-medium text-warning-foreground leading-none shrink-0"
    >{{ pending }}</span>

    <!-- a pinned tab closes from its right-click menu -->
    <span v-if="pinned" class="flex h-4 w-4 items-center justify-center shrink-0 opacity-50" aria-hidden="true">
      <Pin class="h-3 w-3" :stroke-width="1.75" />
    </span>
    <span
      v-else
      class="flex h-4 w-4 items-center justify-center rounded shrink-0 opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100 hover:bg-foreground/10 transition-opacity"
      :class="{ 'opacity-60': look === 'active' }"
      role="button"
      :aria-label="t('misc.tabs.closeTab')"
      @pointerdown.stop
      @click="onClose"
    >
      <X class="h-3 w-3" :stroke-width="2" />
    </span>
  </button>
</template>
