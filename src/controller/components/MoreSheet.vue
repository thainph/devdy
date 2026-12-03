<script setup lang="ts">
/**
 * "More" bottom sheet — opened from the fifth tab-bar slot.
 * Grouped (mockup P11, P18): Work (Todo and Notes if the host has data, then
 * the gated work screens) · Monitor (the gated monitoring screens) · Settings last, also
 * reachable from the gear in the sheet header. Gated entries come in
 * `extraEntries`, each tagged with its group.
 *
 * The sheet emits `navigate` with the tab the caller should switch to,
 * and `close` to dismiss itself.
 */
import { computed, type Component } from 'vue'
import { useI18n } from 'vue-i18n'
import { CheckSquare, ChevronRight, FileText, Settings2 } from 'lucide-vue-next'
import HeaderButton from './HeaderButton.vue'
import type { ControllerTab } from './BottomTabBar.vue'
import ControllerSheet from './ControllerSheet.vue'

export interface MoreEntry {
  id: string
  icon: Component
  label: string
  badge?: number
  /** Badge colour: warning (the default) or destructive (overdue). */
  badgeTone?: 'warning' | 'destructive'
  tab: ControllerTab
  /** Which group of the sheet it sits in. */
  group: MoreGroup
}

export type MoreGroup = 'work' | 'track'
const GROUPS: MoreGroup[] = ['work', 'track']

const props = defineProps<{
  hasData: boolean
  /** Overdue todos (the Todo entry's badge). */
  overdueCount?: number
  /** Additional entries registered by future features. */
  extraEntries?: MoreEntry[]
}>()

const emit = defineEmits<{
  navigate: [tab: ControllerTab]
  close: []
}>()

const { t } = useI18n()

const groups = computed(() => {
  const list: MoreEntry[] = []
  if (props.hasData) {
    list.push({
      id: 'todo', icon: CheckSquare, label: t('controller.more.todo'), tab: 'todo', group: 'work',
      badge: props.overdueCount, badgeTone: 'destructive',
    })
    list.push({ id: 'note', icon: FileText, label: t('controller.more.notes'), tab: 'note', group: 'work' })
  }
  if (props.extraEntries) list.push(...props.extraEntries)
  return GROUPS.map((group) => ({ group, entries: list.filter((e) => e.group === group) })).filter(
    (g) => g.entries.length,
  )
})

const settings: MoreEntry = { id: 'project', icon: Settings2, label: '', tab: 'project', group: 'track' }

function pick(entry: MoreEntry): void {
  emit('navigate', entry.tab)
  emit('close')
}
</script>

<template>
  <ControllerSheet :label="t('controller.more.title')" :back="false" @close="emit('close')">
    <template #header>
      <h2 class="min-w-0 flex-1 truncate text-base font-semibold">{{ t('controller.more.title') }}</h2>
      <HeaderButton :label="t('controller.more.settings')" @click="pick(settings)">
        <Settings2 class="h-4 w-4" :stroke-width="2" />
      </HeaderButton>
    </template>

    <template v-for="g in groups" :key="g.group">
      <h3 class="px-4 pt-2 pb-1 text-2xs font-semibold uppercase tracking-wider text-subtle-foreground">
        {{ t(`controller.more.groups.${g.group}`) }}
      </h3>
      <ul class="px-2">
        <li v-for="entry in g.entries" :key="entry.id">
          <button
            type="button"
            class="flex min-h-12 w-full items-center gap-3 rounded-xl px-3 text-left text-sm font-medium hover:bg-accent active:bg-accent transition-colors cursor-pointer"
            @click="pick(entry)"
          >
            <component :is="entry.icon" class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="2" />
            <span class="flex-1">{{ entry.label }}</span>
            <span
              v-if="entry.badge && entry.badge > 0"
              class="shrink-0 min-w-5 h-5 px-1.5 rounded-full text-2xs leading-5 text-center tabular-nums"
              :class="entry.badgeTone === 'destructive' ? 'bg-destructive text-destructive-foreground' : 'bg-warning text-warning-foreground'"
            >
              {{ entry.badge > 99 ? '99+' : entry.badge }}
            </span>
            <ChevronRight class="h-4 w-4 shrink-0 text-subtle-foreground" :stroke-width="2" />
          </button>
        </li>
      </ul>
    </template>

    <div class="mx-2 mt-1 border-t border-border/60 pt-1 pb-1">
      <button
        type="button"
        class="flex min-h-12 w-full items-center gap-3 rounded-xl px-3 text-left text-sm font-medium hover:bg-accent active:bg-accent transition-colors cursor-pointer"
        @click="pick(settings)"
      >
        <Settings2 class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="2" />
        <span class="flex-1">{{ t('controller.more.settings') }}</span>
        <span class="shrink-0 text-xs text-muted-foreground">{{ t('controller.more.settingsHint') }}</span>
        <ChevronRight class="h-4 w-4 shrink-0 text-subtle-foreground" :stroke-width="2" />
      </button>
    </div>
  </ControllerSheet>
</template>
