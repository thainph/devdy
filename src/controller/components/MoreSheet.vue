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
  <!-- Backdrop -->
  <div
    class="fixed inset-0 z-40 bg-black/30 backdrop-blur-[2px]"
    aria-hidden="true"
    @click="emit('close')"
  />

  <!-- Sheet -->
  <div
    role="dialog"
    :aria-label="t('controller.more.title')"
    class="fixed bottom-0 left-0 right-0 z-50 rounded-t-2xl bg-card border-t border-border shadow-2xl pb-[env(safe-area-inset-bottom)]"
  >
    <!-- Handle -->
    <div class="flex justify-center pt-2.5 pb-1">
      <div class="h-1 w-9 rounded-full bg-border" />
    </div>

    <h2 class="px-4 pt-1 pb-2 text-xs font-semibold uppercase tracking-widest text-subtle-foreground">
      {{ t('controller.more.title') }}
    </h2>

    <ul class="pb-2">
      <li v-for="entry in entries" :key="entry.id">
        <button
          type="button"
          class="flex w-full items-center gap-3 px-4 py-3 text-left text-sm font-medium hover:bg-accent transition-colors cursor-pointer"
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
  </div>
</template>
