<script setup lang="ts">
// One project on the Projects page — the desktop's (views/ProjectsView.vue)
// and the Remote Control web layout's (controller/desktop/views/ProjectsPane.vue).
// Props only: the name, the path, the footer chips (lib/projectCards) and the
// hover toolbar's buttons (`actions` slot: each app passes what it can do).
// A click anywhere opens the project (`open`); the grip, shown only when
// `reorderable`, starts a drag the parent runs (`grip`).
import { useI18n } from 'vue-i18n'
import { Cloud, CloudCog, FolderOpen, Github, Gitlab, GripVertical, HardDrive } from 'lucide-vue-next'
import { Badge, Card } from '@/components/ui'
import type { ProjectCardChip, ProjectChipKind } from '@/lib/projectCards'

withDefaults(defineProps<{
  name: string
  path: string
  chips: ProjectCardChip[]
  /** Show the drag grip (hidden while searching, and where the order is read-only). */
  reorderable?: boolean
  /** This card is being dragged. */
  dragging?: boolean
}>(), {
  reorderable: false,
  dragging: false,
})

const emit = defineEmits<{
  open: []
  grip: [event: PointerEvent]
}>()

defineSlots<{
  /** Hover toolbar buttons. */
  actions?: () => unknown
}>()

const { t } = useI18n()

const ICONS: Record<ProjectChipKind, typeof Github> = {
  github: Github,
  gitlab: Gitlab,
  server: HardDrive,
  aws: Cloud,
  azure: CloudCog,
}
</script>

<template>
  <Card
    class="group relative flex flex-col cursor-pointer hover:border-primary/40 hover:shadow-[0_1px_3px_0_rgb(0_0_0/0.08)]"
    :class="dragging
      ? 'shadow-xl ring-1 ring-primary/40 cursor-grabbing'
      : 'transition-all duration-150 hover:-translate-y-0.5'"
    body-class="flex flex-col flex-1 p-4"
    @click="emit('open')"
  >
    <!-- hover accent line -->
    <span class="absolute inset-x-0 top-0 h-0.5 origin-left scale-x-0 bg-linear-to-r from-primary to-primary/30 transition-transform duration-200 group-hover:scale-x-100" />

    <!-- Drag handle: appears on hover, starts a pointer-based reorder.
         Hidden while searching — reordering a filtered subset is ambiguous. -->
    <button
      v-if="reorderable"
      class="absolute top-1.5 right-1.5 z-10 flex h-6 w-6 items-center justify-center rounded-md text-subtle-foreground hover:text-foreground hover:bg-accent group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 transition-all cursor-grab active:cursor-grabbing touch-none"
      :class="dragging ? 'opacity-100 text-foreground' : 'opacity-0'"
      :title="t('projects.dragToReorder')"
      :aria-label="t('projects.dragToReorder')"
      @click.stop
      @pointerdown="emit('grip', $event)"
    >
      <GripVertical class="h-4 w-4" :stroke-width="2" />
    </button>

    <!-- Icon + name/path -->
    <div class="flex items-start gap-3 mb-3">
      <div class="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-primary/10 border border-primary/15 text-primary transition-colors group-hover:bg-primary/15 group-hover:border-primary/25">
        <FolderOpen class="h-4.5 w-4.5" :stroke-width="1.75" />
      </div>
      <div class="min-w-0 flex-1">
        <div class="flex items-center gap-1.5">
          <!-- Keyboard entry to the card: its click bubbles to the Card's handler. -->
          <button type="button" class="min-w-0 truncate rounded-sm text-left text-sm font-semibold leading-tight cursor-pointer focus:outline-none focus-visible:ring-2 focus-visible:ring-ring">{{ name }}</button>
        </div>
        <p class="text-xs text-muted-foreground mt-1 line-clamp-2 leading-relaxed font-mono break-all">{{ path }}</p>
      </div>
    </div>

    <!-- Footer -->
    <div class="flex items-start justify-between gap-2 pt-2.5 border-t border-border/60 mt-auto">
      <div class="flex items-center gap-1.5 flex-wrap min-w-0">
        <template v-for="chip in chips" :key="chip.key">
          <!-- Servers past the first few, folded into one "+N". -->
          <Badge
            v-if="chip.kind === 'server-overflow'"
            tone="neutral"
            :title="chip.title"
          >
            <HardDrive class="h-2.5 w-2.5" :stroke-width="2" />
            +{{ chip.count }}
          </Badge>
          <Badge
            v-else
            :tone="chip.tone"
            :title="chip.title"
            class="max-w-[9rem]"
          >
            <component :is="ICONS[chip.kind]" class="h-2.5 w-2.5 shrink-0" :stroke-width="2" />
            <span class="truncate">{{ chip.label }}</span>
            <span v-if="chip.extra > 0" class="shrink-0 opacity-70">+{{ chip.extra }}</span>
          </Badge>
        </template>
      </div>
      <!-- Actions on hover: grouped into a segmented toolbar for a crisper, cohesive look -->
      <div
        v-if="$slots.actions"
        class="flex items-center gap-0.5 rounded-lg border border-border/70 bg-card/80 p-0.5 shadow-sm opacity-0 translate-x-1 group-hover:opacity-100 group-hover:translate-x-0 group-focus-within:opacity-100 group-focus-within:translate-x-0 transition-all duration-150"
        @click.stop
      >
        <slot name="actions" />
      </div>
    </div>
  </Card>
</template>
