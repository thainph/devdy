<script setup lang="ts">
/**
 * "More" bottom sheet — opened from the fifth tab-bar slot.
 * Fixed entries: Notes (if host has data), Settings (always).
 * Extra entries can be pushed into `extraEntries` for future features
 * (GitHub Mentions, Dashboard, Slack, Processes, Radar, etc.).
 *
 * The sheet emits `navigate` with the tab the caller should switch to,
 * and `close` to dismiss itself.
 */
import { computed, type Component } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronRight, FileText, Settings2 } from 'lucide-vue-next'
import type { ControllerTab } from './BottomTabBar.vue'
import ControllerSheet from './ControllerSheet.vue'

export interface MoreEntry {
  id: string
  icon: Component
  label: string
  badge?: number
  tab: ControllerTab
}

const props = defineProps<{
  hasData: boolean
  /** Additional entries registered by future features. */
  extraEntries?: MoreEntry[]
}>()

const emit = defineEmits<{
  navigate: [tab: ControllerTab]
  close: []
}>()

const { t } = useI18n()

const entries = computed<MoreEntry[]>(() => {
  const list: MoreEntry[] = []
  if (props.hasData) {
    list.push({ id: 'note', icon: FileText, label: t('controller.more.notes'), tab: 'note' })
  }
  list.push({ id: 'project', icon: Settings2, label: t('controller.more.settings'), tab: 'project' })
  if (props.extraEntries) list.push(...props.extraEntries)
  return list
})

function pick(entry: MoreEntry): void {
  emit('navigate', entry.tab)
  emit('close')
}
</script>

<template>
  <ControllerSheet :title="t('controller.more.title')" @close="emit('close')">
    <ul class="px-2 pb-1">
      <li v-for="entry in entries" :key="entry.id">
        <button
          type="button"
          class="flex min-h-12 w-full items-center gap-3 rounded-xl px-3 text-left text-sm font-medium hover:bg-accent active:bg-accent transition-colors cursor-pointer"
          @click="pick(entry)"
        >
          <component :is="entry.icon" class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="2" />
          <span class="flex-1">{{ entry.label }}</span>
          <span
            v-if="entry.badge && entry.badge > 0"
            class="shrink-0 min-w-5 h-5 px-1.5 rounded-full bg-warning text-2xs leading-5 text-warning-foreground text-center tabular-nums"
          >
            {{ entry.badge > 99 ? '99+' : entry.badge }}
          </span>
          <ChevronRight class="h-4 w-4 shrink-0 text-subtle-foreground" :stroke-width="2" />
        </button>
      </li>
    </ul>
  </ControllerSheet>
</template>
