<script setup lang="ts">
/**
 * "More" bottom sheet — opened from the fifth tab-bar slot.
 * Grouped (mockup P11): Work (Notes if the host has data, then the gated work
 * screens) · Monitor (the gated monitoring screens) · Settings last, also
 * reachable from the gear in the sheet header. Gated entries come in
 * `extraEntries`, each tagged with its group.
 *
 * The sheet emits `navigate` with the tab the caller should switch to,
 * and `close` to dismiss itself.
 */
import { computed, type Component } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronRight, FileText, Settings2 } from 'lucide-vue-next'
import HeaderButton from './HeaderButton.vue'
import type { ControllerTab } from './BottomTabBar.vue'

export interface MoreEntry {
  id: string
  icon: Component
  label: string
  badge?: number
  tab: ControllerTab
  /** Which group of the sheet it sits in. */
  group: MoreGroup
}

export type MoreGroup = 'work' | 'track'
const GROUPS: MoreGroup[] = ['work', 'track']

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

const groups = computed(() => {
  const list: MoreEntry[] = []
  if (props.hasData) {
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

    <div class="flex items-center gap-2 pl-4 pr-2 pb-1">
      <h2 class="flex-1 text-xs font-semibold uppercase tracking-widest text-subtle-foreground">
        {{ t('controller.more.title') }}
      </h2>
      <HeaderButton :label="t('controller.more.settings')" @click="pick(settings)">
        <Settings2 class="h-4 w-4" :stroke-width="2" />
      </HeaderButton>
    </div>

    <template v-for="g in groups" :key="g.group">
      <h3 class="px-4 pt-2 pb-1 text-2xs font-semibold uppercase tracking-wider text-subtle-foreground">
        {{ t(`controller.more.groups.${g.group}`) }}
      </h3>
      <ul>
        <li v-for="entry in g.entries" :key="entry.id">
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
    </template>

    <div class="mt-1 border-t border-border/60 pb-2">
      <button
        type="button"
        class="flex w-full items-center gap-3 px-4 py-3 text-left text-sm font-medium hover:bg-accent transition-colors cursor-pointer"
        @click="pick(settings)"
      >
        <Settings2 class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="2" />
        <span class="flex-1">{{ t('controller.more.settings') }}</span>
        <span class="shrink-0 text-xs text-muted-foreground">{{ t('controller.more.settingsHint') }}</span>
        <ChevronRight class="h-4 w-4 shrink-0 text-subtle-foreground" :stroke-width="2" />
      </button>
    </div>
  </div>
</template>
