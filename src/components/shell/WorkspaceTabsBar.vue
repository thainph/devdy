<script setup lang="ts">
/**
 * The tab strip of the title bar (presentational): one tab per open project,
 * page and surface (stores/workspaceTabs entries), Chrome-style overflow behind
 * a "+N" list, drag to reorder, a right-click menu (./tabMenu.ts) and the split
 * toggle pinned to the right edge (⌘\). Shared by the desktop app (container:
 * components/WorkspaceTabs.vue) and the Remote Control web client's desktop
 * layout; the container owns the store, the live status and what each action
 * does.
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Check, ChevronDown, Columns2, PanelRightClose, X } from 'lucide-vue-next'
import { Button, ContextMenu, DropdownItem, DropdownMenu, DropdownSeparator } from '@/components/ui'
import WorkspaceTab from '@/components/WorkspaceTab.vue'
import { useDragSort } from '@/composables/useDragSort'
import { entryIcon, TAB_TINTS } from '@/lib/tabMeta'
import { tabStripLayout } from '@/lib/tabStripLayout'
import { TAB_COLORS, tabEntryKey, type TabColor, type TabEntry } from '@/lib/workspaceState'
import type { TabMenuAction, TabMenuEntry } from './tabMenu'

export interface TabLiveState {
  running: boolean
  pending: number
}

const props = defineProps<{
  entries: readonly TabEntry[]
  labelOf: (e: TabEntry) => string
  stateOf: (e: TabEntry) => TabLiveState
  /** The focused tab / shown but not focused / idle. */
  lookOf: (e: TabEntry) => 'active' | 'visible' | 'idle'
  colors: Readonly<Record<string, TabColor>>
  isSplit: boolean
  canSplit: boolean
  splitLabel: string
  /** The right-click menu of a tab (built when it opens). */
  menuFor: (e: TabEntry) => TabMenuEntry[]
}>()

const emit = defineEmits<{
  select: [e: TabEntry]
  close: [e: TabEntry]
  /** Drag-and-drop: strip indices. */
  move: [from: number, to: number]
  menu: [action: TabMenuAction, e: TabEntry]
  color: [e: TabEntry, color: TabColor | null]
  'toggle-split': []
}>()

const { t } = useI18n()

const isActive = (e: TabEntry) => props.lookOf(e) === 'active'
const isVisible = (e: TabEntry) => props.lookOf(e) !== 'idle'

// Right-click menu of a tab.
const menu = ref<{ open: boolean; x: number; y: number; tab: TabEntry | null }>({ open: false, x: 0, y: 0, tab: null })
const menuEntries = computed(() => (menu.value.open && menu.value.tab ? props.menuFor(menu.value.tab) : []))
function openMenu(e: TabEntry, ev: MouseEvent) {
  menu.value = { open: true, x: ev.clientX, y: ev.clientY, tab: e }
}
function closeMenu() {
  menu.value.open = false
}
function runMenu(action: TabMenuAction) {
  const tab = menu.value.tab
  closeMenu()
  if (tab) emit('menu', action, tab)
}
const menuColor = computed(() => (menu.value.tab ? (props.colors[tabEntryKey(menu.value.tab)] ?? null) : null))
function setColor(color: TabColor | null) {
  if (menu.value.tab) emit('color', menu.value.tab, color)
  closeMenu()
}

// --- Overflow (Chrome-style, lib/tabStripLayout) ------------------------------
// Tabs never shrink below TAB_MIN so a title stays readable; the rest hide
// behind the ▾ button, which lists every tab. The tab being opened always
// lands fully on screen (in split view, both halves' tabs do): the layout
// keeps them, and the room it lays out excludes the split button at the end
// of the row — counting it is what used to clip the last slot, exactly where
// a hidden tab is brought back.
const TAB_MIN = 140
const TAB_MAX = 200
const GAP = 4
const MORE_W = 52
/** The split toggle (Button icon-sm, 28px) and the gap before it. */
const CONTROLS_W = 28 + GAP
/** A pinned tab, and the divider after the pinned group. */
const PIN_W = 40
const PIN_SEP_W = 1

const wrapRef = ref<HTMLElement | null>(null)
const avail = ref(0)
let resize: ResizeObserver | null = null
onMounted(() => {
  resize = new ResizeObserver(([entry]) => {
    avail.value = entry.contentRect.width
  })
  if (wrapRef.value) resize.observe(wrapRef.value)
})
onBeforeUnmount(() => resize?.disconnect())
watch(wrapRef, (el, old) => {
  if (old) resize?.unobserve(old)
  if (el) resize?.observe(el)
})

/** Pinned tabs (always shown, icon-only) lead the strip; only the rest overflow. */
const pinnedCount = computed(() => props.entries.filter((e) => e.pinned).length)

const layout = computed(() => {
  const all = props.entries
  const np = pinnedCount.value
  const rest = all.slice(np)
  // The focused tab first, then the other half's tab in split view.
  const keep = [rest.findIndex(isActive), ...rest.map((e, i) => (isVisible(e) ? i : -1))].filter((i) => i >= 0)
  const pinnedW = np ? np * (PIN_W + GAP) + PIN_SEP_W + GAP : 0
  const l = tabStripLayout(
    rest.map(() => 1),
    avail.value > 0 ? Math.max(1, avail.value - CONTROLS_W - pinnedW) : 0,
    keep,
    { min: TAB_MIN, max: TAB_MAX, gap: GAP, more: MORE_W },
  )
  return {
    shown: [...all.slice(0, np).map((_, i) => i), ...l.shown.map((i) => i + np)],
    hidden: l.hidden.map((i) => i + np),
    width: l.width,
  }
})

const shownTabs = computed(() => layout.value.shown.map((i) => props.entries[i]).filter(Boolean))
const hiddenCount = computed(() => layout.value.hidden.length)

const tabWidth = computed(() => ({ width: `${layout.value.width}px` }))
const pinWidth = { width: `${PIN_W}px` }

// --- Drag & drop reorder ---------------------------------------------------
// The tab strip is a single-row case of the shared sortable; the whole tab is
// the handle, so a press only becomes a drag past a few
// pixels of travel — below that it stays an ordinary click.
const stripRef = ref<HTMLElement | null>(null)
const { dragFrom, start: startDrag, itemStyle: tabStyle, clickWasDrag } = useDragSort({
  container: stripRef,
  // Indices are positions among the SHOWN units; map them back to the strip.
  onDrop: (from, to) => {
    const { shown } = layout.value
    if (shown[from] === undefined || shown[to] === undefined) return
    emit('move', shown[from], shown[to])
  },
})

/** Click after a drag means "drop here", not "switch to this tab". */
function onTabClick(e: TabEntry) {
  if (clickWasDrag()) return
  emit('select', e)
}
</script>

<template>
  <!-- Lives inside the app title bar (shell/AppTitlebar), which owns the row's
       height, background and bottom border — hence none of those here. -->
  <div
    v-if="entries.length > 0"
    ref="wrapRef"
    class="flex items-center gap-1 min-w-0 flex-1 h-full overflow-hidden"
  >
  <div ref="stripRef" class="flex items-center gap-1 min-w-0 h-full overflow-hidden">
    <template v-for="(tab, index) in shownTabs" :key="tabEntryKey(tab)">
      <!-- divider after the pinned group -->
      <span v-if="pinnedCount > 0 && index === pinnedCount" class="h-4 w-px shrink-0 bg-border" aria-hidden="true" />
      <WorkspaceTab
        :data-drag-index="index"
        :tab="tab"
        :label="labelOf(tab)"
        :running="stateOf(tab).running"
        :pending="stateOf(tab).pending"
        :color="colors[tabEntryKey(tab)] ?? null"
        :look="dragFrom === index ? 'active' : lookOf(tab)"
        :class="dragFrom === index ? 'shadow-md !cursor-grabbing' : ''"
        :style="[tab.pinned ? pinWidth : tabWidth, tabStyle(index)]"
        :title="`${labelOf(tab)} — ${t('misc.tabs.dragToReorder')}`"
        @pointerdown="startDrag(index, $event)"
        @click="onTabClick(tab)"
        @contextmenu.prevent="openMenu(tab, $event)"
        @close="emit('close', tab)"
      />
    </template>
  </div>

  <ContextMenu :open="menu.open" :x="menu.x" :y="menu.y" @close="closeMenu">
    <template v-for="(m, i) in menuEntries" :key="i">
      <DropdownSeparator v-if="m.kind === 'separator'" />
      <div v-else-if="m.kind === 'colors'" class="flex items-center gap-2 px-2.5 py-1.5 text-body text-popover-foreground">
        <span class="flex-1">{{ t('misc.tabs.color') }}</span>
        <button
          type="button"
          role="menuitem"
          class="flex h-4 w-4 items-center justify-center rounded-full text-muted-foreground shadow-[inset_0_0_0_1px_hsl(var(--border))] cursor-pointer focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          :class="!menuColor && 'ring-2 ring-foreground/70 ring-offset-1 ring-offset-popover'"
          :title="t('misc.tabs.noColor')"
          :aria-label="t('misc.tabs.noColor')"
          @click="setColor(null)"
        >
          <X class="h-2.5 w-2.5" :stroke-width="2.5" />
        </button>
        <button
          v-for="c in TAB_COLORS"
          :key="c"
          type="button"
          role="menuitem"
          class="h-4 w-4 rounded-full shadow-[inset_0_0_0_1px_rgb(0_0_0/0.12)] cursor-pointer focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          :class="menuColor === c && 'ring-2 ring-foreground/70 ring-offset-1 ring-offset-popover'"
          :style="{ background: TAB_TINTS[c] }"
          :title="t(`misc.tabs.colors.${c}`)"
          :aria-label="t(`misc.tabs.colors.${c}`)"
          @click="setColor(c)"
        />
      </div>
      <DropdownItem
        v-else-if="m.checked !== undefined"
        role="menuitemcheckbox"
        :aria-checked="m.checked"
        :data-menu-action="m.id"
        @click="runMenu(m.id)"
      >
        <span class="flex h-3.5 w-3.5 shrink-0 items-center justify-center">
          <Check v-if="m.checked" class="h-3.5 w-3.5" :stroke-width="2" />
        </span>
        {{ m.label }}
      </DropdownItem>
      <DropdownItem v-else :disabled="m.disabled" :data-menu-action="m.id" @click="runMenu(m.id)">
        <component :is="m.icon" class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
        <template v-if="m.count !== undefined">
          <span class="flex-1">{{ m.label }}</span>
          <span v-if="m.count" class="text-meta text-muted-foreground tabular-nums">{{ m.count }}</span>
        </template>
        <template v-else>{{ m.label }}</template>
      </DropdownItem>
    </template>
  </ContextMenu>

  <!-- Every tab, for the ones hidden past the edge (Chrome's tab list). -->
  <DropdownMenu v-if="hiddenCount > 0" align="right" class="shrink-0">
    <template #trigger>
      <button
        type="button"
        class="flex h-7 items-center gap-1 rounded-md px-2 text-meta font-medium text-muted-foreground hover:bg-accent/50 hover:text-foreground cursor-pointer"
        :title="t('misc.tabs.allTabs', { n: hiddenCount })"
        :aria-label="t('misc.tabs.allTabs', { n: hiddenCount })"
      >
        +{{ hiddenCount }}
        <ChevronDown class="h-3.5 w-3.5" :stroke-width="2" />
      </button>
    </template>
    <div class="max-h-[60vh] w-72 overflow-y-auto">
      <DropdownItem
        v-for="entry in entries"
        :key="tabEntryKey(entry)"
        :class="isActive(entry) ? 'bg-accent' : ''"
        @click="emit('select', entry)"
      >
        <component :is="entryIcon(entry)" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
        <span class="min-w-0 flex-1 truncate">{{ labelOf(entry) }}</span>
        <span
          v-if="stateOf(entry).pending > 0"
          class="flex h-4 min-w-[16px] items-center justify-center rounded-full bg-warning px-1 text-2xs font-medium text-warning-foreground leading-none shrink-0"
        >{{ stateOf(entry).pending }}</span>
        <span
          class="flex h-4 w-4 items-center justify-center rounded shrink-0 text-muted-foreground hover:bg-foreground/10 hover:text-foreground"
          role="button"
          :aria-label="t('misc.tabs.closeTab')"
          @click.stop="emit('close', entry)"
        >
          <X class="h-3 w-3" :stroke-width="2" />
        </span>
      </DropdownItem>
    </div>
  </DropdownMenu>

  <!-- Split view on / off (⌘\) — pinned to the strip's right edge, however
       few tabs are open. -->
  <Button
    variant="ghost"
    size="icon-sm"
    class="ml-auto shrink-0"
    :class="isSplit && 'bg-primary/15 text-primary hover:bg-primary/25 hover:text-primary'"
    :disabled="!canSplit"
    :title="splitLabel"
    :aria-label="splitLabel"
    :aria-pressed="isSplit"
    @click="emit('toggle-split')"
  >
    <component :is="isSplit ? PanelRightClose : Columns2" class="h-3.5 w-3.5" :stroke-width="1.75" />
  </Button>
  </div>
</template>
