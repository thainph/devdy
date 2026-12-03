<script setup lang="ts">
/**
 * Controller bottom navigation: Inbox · Sessions · PR · Mention · More.
 * "More" opens a sheet (MoreSheet) rather than switching tabs; it stays
 * highlighted when the sheet is open or when the active tab lives in the More
 * sheet (todo, note, project…).
 *
 * Hidden while a session is open (that screen is full height). The Inbox badge
 * shows pending prompt count; the PR badge shows PRs awaiting review; the
 * Mention badge shows mentions waiting for a reply.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Bell, GitPullRequest, Inbox, MessageSquare, MoreHorizontal } from 'lucide-vue-next'

export type ControllerTab =
  | 'inbox'
  | 'runs'
  | 'pr'
  | 'todo'
  | 'note'
  | 'project'
  | 'radar'
  | 'mentions'
  | 'slack'
  | 'processes'

const props = defineProps<{
  tab: ControllerTab
  /** Prompts waiting across all runs (the Inbox badge). */
  inboxCount: number
  /** Tabs the Host cannot serve (an older Host has no data screens). */
  hidden?: ControllerTab[]
  /** Whether the More sheet is currently open. */
  moreOpen?: boolean
  /** PRs awaiting review (PR tab badge). */
  prCount?: number
  /** Mentions waiting for a reply (Mention tab badge). */
  mentionCount?: number
}>()

const emit = defineEmits<{
  'update:tab': [tab: ControllerTab]
  'open-more': []
}>()

const { t } = useI18n()

/** Primary tabs shown as dedicated slots; the rest live in the More sheet. */
const PRIMARY_TABS = [
  { id: 'inbox' as ControllerTab, icon: Inbox },
  { id: 'runs' as ControllerTab, icon: MessageSquare },
  { id: 'pr' as ControllerTab, icon: GitPullRequest },
  { id: 'mentions' as ControllerTab, icon: Bell },
] as const

const visible = computed(() => PRIMARY_TABS.filter((item) => !props.hidden?.includes(item.id)))

/** Badge count for a primary tab (0 = no badge). */
function badgeFor(id: ControllerTab): number {
  if (id === 'inbox') return props.inboxCount
  if (id === 'pr') return props.prCount ?? 0
  if (id === 'mentions') return props.mentionCount ?? 0
  return 0
}

/** More tab is active when the sheet is open or the active tab is in the sheet. */
const moreActive = computed(() => props.moreOpen || !PRIMARY_TABS.some((item) => item.id === props.tab))

/** Total visible slots (primary tabs + More button). */
const totalSlots = computed(() => visible.value.length + 1)
</script>

<template>
  <nav
    class="ctl-tabbar shrink-0 grid border-t border-border bg-card pb-[env(safe-area-inset-bottom)]"
    :style="{ gridTemplateColumns: `repeat(${totalSlots}, minmax(0, 1fr))` }"
    role="tablist"
  >
    <!-- Primary tabs -->
    <button
      v-for="item in visible"
      :key="item.id"
      type="button"
      role="tab"
      :aria-selected="tab === item.id && !moreOpen"
      class="relative flex flex-col items-center gap-0.5 pt-2 pb-1.5 text-2xs font-medium transition-colors cursor-pointer"
      :class="tab === item.id && !moreOpen ? 'is-active text-primary' : 'text-subtle-foreground hover:text-foreground'"
      @click="emit('update:tab', item.id)"
    >
      <span class="relative">
        <component :is="item.icon" class="h-5 w-5" :stroke-width="2" />
        <span
          v-if="badgeFor(item.id) > 0"
          class="absolute -top-1.5 -right-2.5 min-w-4 h-4 px-1 rounded-full bg-warning text-2xs leading-4 text-warning-foreground text-center tabular-nums"
        >
          {{ badgeFor(item.id) > 99 ? '99+' : badgeFor(item.id) }}
        </span>
      </span>
      {{ t(`controller.tabs.${item.id}`) }}
    </button>

    <!-- More tab -->
    <button
      type="button"
      role="tab"
      :aria-selected="moreActive"
      class="relative flex flex-col items-center gap-0.5 pt-2 pb-1.5 text-2xs font-medium transition-colors cursor-pointer"
      :class="moreActive ? 'is-active text-primary' : 'text-subtle-foreground hover:text-foreground'"
      @click="emit('open-more')"
    >
      <MoreHorizontal class="h-5 w-5" :stroke-width="2" />
      {{ t('controller.tabs.more') }}
    </button>
  </nav>
</template>
