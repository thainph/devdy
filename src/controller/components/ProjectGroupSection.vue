<script setup lang="ts">
/**
 * One project's group in a phone list grouped by project (PR, Mentions, Todo,
 * Notes, Slack, Radar): a header that collapses it — chevron, folder icon (an
 * inbox for a special group: no project, repos not in Devdy, bots), the name,
 * the item count and an optional "to do" pill — over the group's rows.
 */
import { ChevronDown, Folder, Inbox } from 'lucide-vue-next'

defineProps<{
  /** The collapsed state's key (also `data-group`, for tests). */
  groupKey: string
  label: string
  count: number
  /** "2 to review", "1 overdue"…; none hides it. */
  pill?: string | null
  /** No project, repos not in Devdy, bots. */
  special?: boolean
  collapsed: boolean
}>()

const emit = defineEmits<{ toggle: [] }>()
</script>

<template>
  <section :data-group="groupKey">
    <button
      type="button"
      class="flex w-full cursor-pointer items-center gap-1.5 px-1 pt-3.5 pb-1.5 text-left text-[12.5px] font-semibold text-foreground"
      :aria-expanded="!collapsed"
      @click="emit('toggle')"
    >
      <ChevronDown
        class="h-4 w-4 shrink-0 text-muted-foreground transition-transform"
        :class="collapsed && '-rotate-90'"
        :stroke-width="2"
      />
      <component
        :is="special ? Inbox : Folder"
        class="h-4 w-4 shrink-0"
        :class="special ? 'text-muted-foreground' : 'text-primary'"
        :stroke-width="2"
      />
      <span class="min-w-0 truncate">{{ label }}</span>
      <span class="shrink-0 font-medium tabular-nums text-muted-foreground">{{ count }}</span>
      <span
        v-if="pill"
        class="ml-auto shrink-0 rounded-full bg-warning/20 px-2 py-px text-2xs font-semibold text-warning"
      >{{ pill }}</span>
    </button>
    <div v-show="!collapsed">
      <slot />
    </div>
  </section>
</template>
