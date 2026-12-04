<script setup lang="ts">
/**
 * The app sidebar: the top-level destinations in groups (rows: ./sidebar.ts,
 * order: lib/sidebarLayout), a footer slot below the nav. Shared by the desktop
 * app (src/App.vue) and the Remote Control web client's desktop layout.
 *
 * Hidden by the parent (`visible`: the user hid it, or Focus mode). It
 * collapses by animating its own width to zero while the inner column keeps a
 * fixed 220px, so the nav slides out of view instead of the labels reflowing
 * into a squashed mess on the way. While split it shrinks to its icons
 * (`compact`): labels move to the rows' tooltips, counts to corner pips.
 */
import type { SidebarRow } from './sidebar'

defineProps<{
  rows: SidebarRow[]
  visible: boolean
  compact?: boolean
}>()

const emit = defineEmits<{
  /** A row was clicked (its `key`). */
  select: [key: string]
}>()

const ROW = 'relative flex items-center gap-2.5 px-3 py-[7px] rounded-md text-sm transition-colors cursor-pointer select-none'
const ACTIVE = 'is-active bg-accent text-foreground font-medium'
const IDLE = 'text-muted-foreground hover:text-foreground hover:bg-accent/50'
const BADGE =
  'nav-badge flex h-4 min-w-[16px] items-center justify-center rounded-full px-1 text-2xs font-medium leading-none'
const TONE = {
  primary: 'bg-primary text-primary-foreground',
  warning: 'bg-warning text-warning-foreground',
  destructive: 'bg-destructive text-destructive-foreground',
} as const
</script>

<template>
  <Transition name="sidebar">
    <aside
      v-if="visible"
      class="app-sidebar shrink-0 overflow-hidden bg-sidebar border-r border-border/50"
      :class="{ 'is-compact': compact }"
    >
      <div class="app-sidebar-inner h-full flex flex-col">
        <!-- No brand header: the logo is in the title bar, so the nav starts
             at the very top and a view's header owns the first line alone. -->
        <nav class="flex-1 min-h-0 overflow-y-auto px-2 py-2.5 space-y-0.5">
          <template v-for="row in rows" :key="row.key">
            <!-- Divider between nav groups (daily work / agent config / app). -->
            <div v-if="row.kind === 'divider'" class="mx-3 !my-2 border-t border-border/50" />
            <!-- Pages: links (sub-paths keep them lit). -->
            <a
              v-else-if="row.href"
              :href="row.href"
              :class="[ROW, row.active ? ACTIVE : IDLE]"
              :title="row.label"
              @click.prevent="emit('select', row.key)"
            >
              <span
                v-if="row.indicator && row.active"
                class="app-nav-indicator absolute left-0 inset-y-[6px] w-[2px] rounded-r-full bg-primary"
              />
              <component :is="row.icon" class="h-4 w-4 shrink-0" :stroke-width="1.75" />
              <span class="nav-label flex-1 truncate">{{ row.label }}</span>
              <span v-if="row.badge && row.badge.count > 0" :class="[BADGE, TONE[row.badge.tone]]" :title="row.badge.title">
                {{ row.badge.count }}
              </span>
            </a>
            <!-- Surfaces and list screens: buttons. -->
            <button
              v-else
              type="button"
              :class="[ROW, 'w-full', row.active ? ACTIVE : IDLE]"
              :title="row.label"
              @click="emit('select', row.key)"
            >
              <span
                v-if="row.indicator && row.active"
                class="app-nav-indicator absolute left-0 inset-y-[6px] w-[2px] rounded-r-full bg-primary"
              />
              <component :is="row.icon" class="h-4 w-4 shrink-0" :stroke-width="1.75" />
              <span class="nav-label flex-1 truncate text-left">{{ row.label }}</span>
              <span v-if="row.badge && row.badge.count > 0" :class="[BADGE, TONE[row.badge.tone]]" :title="row.badge.title">
                {{ row.badge.count }}
              </span>
            </button>
          </template>
        </nav>

        <slot name="footer" :compact="!!compact" />
      </div>
    </aside>
  </Transition>
</template>

<style scoped>
/* Width is set here rather than as a Tailwind class so the transition classes
   below can override it without a specificity fight. */
.app-sidebar {
  width: 220px;
}

.app-sidebar-inner {
  width: 220px;
  transition: width 180ms ease;
}

/* Split view: icons only, labels in the rows' tooltips, counts as corner pips. */
.app-sidebar.is-compact,
.app-sidebar.is-compact .app-sidebar-inner {
  width: 52px;
}
.app-sidebar {
  transition: width 180ms ease;
}
.app-sidebar.is-compact nav :is(a, button) {
  justify-content: center;
  padding-left: 0;
  padding-right: 0;
}
.app-sidebar.is-compact .nav-label {
  display: none;
}
.app-sidebar.is-compact .nav-badge {
  position: absolute;
  top: 1px;
  right: 3px;
  height: 15px;
  min-width: 15px;
  font-size: 10px;
}

.sidebar-enter-active,
.sidebar-leave-active {
  transition: width 180ms ease, opacity 180ms ease;
}

.sidebar-enter-from,
.sidebar-leave-to {
  width: 0;
  /* The border would otherwise linger as a 1px line at the very end. */
  border-right-width: 0;
  opacity: 0;
}

@media (prefers-reduced-motion: reduce) {
  .sidebar-enter-active,
  .sidebar-leave-active,
  .app-sidebar,
  .app-sidebar-inner {
    transition: none;
  }
}
</style>
