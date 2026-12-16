<script setup lang="ts">
/**
 * Controller bottom navigation: every screen has its own tab in one capsule
 * that scrolls sideways — Inbox · Project · PR · Mention · Todo · Notes ·
 * Slack & Discord · Radar · Processes, then (past a divider) Setting. Tabs are a fixed
 * width (Slack & Discord as wide as its name), so five or six show at once; the selected one scrolls to the middle,
 * and an edge fades out while more tabs sit beyond it.
 *
 * Hidden while a session is open (that screen is full height). Badges: the
 * Inbox's pending prompts, PRs awaiting review, mentions waiting for a reply,
 * overdue todos (destructive).
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch, type Component } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  Activity,
  BarChart2,
  Bell,
  CheckSquare,
  FileText,
  Folder,
  GitPullRequest,
  Inbox,
  MessageSquareDashed,
  Settings2,
} from 'lucide-vue-next'

export type ControllerTab =
  | 'inbox'
  | 'project'
  | 'pr'
  | 'mentions'
  | 'todo'
  | 'note'
  | 'slack'
  | 'radar'
  | 'processes'
  | 'settings'

const props = defineProps<{
  tab: ControllerTab
  /** Prompts waiting across all runs (the Inbox badge). */
  inboxCount: number
  /** Tabs the Host cannot serve. */
  hidden?: ControllerTab[]
  /** PRs awaiting review (PR tab badge). */
  prCount?: number
  /** Mentions waiting for a reply (Mention tab badge). */
  mentionCount?: number
  /** Overdue todos (Todo tab badge). */
  overdueCount?: number
}>()

const emit = defineEmits<{
  'update:tab': [tab: ControllerTab]
}>()

const { t } = useI18n()

const TABS: { id: ControllerTab; icon: Component }[] = [
  { id: 'inbox', icon: Inbox },
  { id: 'project', icon: Folder },
  { id: 'pr', icon: GitPullRequest },
  { id: 'mentions', icon: Bell },
  { id: 'todo', icon: CheckSquare },
  { id: 'note', icon: FileText },
  { id: 'slack', icon: MessageSquareDashed },
  { id: 'radar', icon: BarChart2 },
  { id: 'processes', icon: Activity },
  { id: 'settings', icon: Settings2 },
]

const visible = computed(() => TABS.filter((item) => !props.hidden?.includes(item.id)))

/** Badge count and tone for a tab (0 = no badge). */
function badgeFor(id: ControllerTab): number {
  if (id === 'inbox') return props.inboxCount
  if (id === 'pr') return props.prCount ?? 0
  if (id === 'mentions') return props.mentionCount ?? 0
  if (id === 'todo') return props.overdueCount ?? 0
  return 0
}

// ── scrolling: the selected tab centred, the edges faded while more is beyond ──
const scroller = ref<HTMLElement | null>(null)
const fadeLeft = ref(false)
const fadeRight = ref(false)

function updateFades(): void {
  const el = scroller.value
  if (!el) return
  const max = el.scrollWidth - el.clientWidth
  fadeLeft.value = el.scrollLeft > 4
  fadeRight.value = el.scrollLeft < max - 4
}

function centreActive(smooth: boolean): void {
  const el = scroller.value
  const active = el?.querySelector<HTMLElement>('[aria-selected="true"]')
  if (!el || !active) return
  const reduce = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
  const box = el.getBoundingClientRect()
  const tabBox = active.getBoundingClientRect()
  el.scrollTo({
    left: el.scrollLeft + tabBox.left - box.left - (box.width - tabBox.width) / 2,
    behavior: smooth && !reduce ? 'smooth' : 'auto',
  })
}

watch(
  () => props.tab,
  () => void nextTick(() => centreActive(true)),
)
watch(
  () => visible.value.length,
  () =>
    void nextTick(() => {
      centreActive(false)
      updateFades()
    }),
)

let resize: ResizeObserver | null = null
onMounted(() => {
  centreActive(false)
  updateFades()
  if (typeof ResizeObserver !== 'undefined' && scroller.value) {
    resize = new ResizeObserver(updateFades)
    resize.observe(scroller.value)
  }
})
onBeforeUnmount(() => resize?.disconnect())
</script>

<template>
  <nav class="ctl-tabbar shrink-0 overflow-hidden border-t border-border bg-card pb-[env(safe-area-inset-bottom)]">
    <div
      ref="scroller"
      class="ctl-tabbar-scroll flex snap-x snap-proximity overflow-x-auto scrollbar-none"
      :class="{ 'fade-l': fadeLeft, 'fade-r': fadeRight }"
      role="tablist"
      @scroll.passive="updateFades"
    >
      <template v-for="item in visible" :key="item.id">
        <span v-if="item.id === 'settings'" class="mx-1 my-3.5 w-px shrink-0 bg-border" aria-hidden="true" />
        <button
          type="button"
          role="tab"
          :aria-selected="tab === item.id"
          :data-tab="item.id"
          class="relative flex shrink-0 snap-center flex-col items-center gap-0.5 pt-2 pb-1.5 text-2xs font-medium transition-colors cursor-pointer"
          :class="[item.id === 'slack' ? 'min-w-16 px-0.5' : 'w-16', tab === item.id ? 'is-active text-primary' : 'text-subtle-foreground hover:text-foreground']"
          @click="emit('update:tab', item.id)"
        >
          <span class="relative">
            <component :is="item.icon" class="h-5 w-5" :stroke-width="2" />
            <span
              v-if="badgeFor(item.id) > 0"
              class="absolute -top-1.5 -right-2.5 min-w-4 h-4 px-1 rounded-full text-2xs leading-4 text-center tabular-nums"
              :class="item.id === 'todo' ? 'bg-destructive text-destructive-foreground' : 'bg-warning text-warning-foreground'"
            >
              {{ badgeFor(item.id) > 99 ? '99+' : badgeFor(item.id) }}
            </span>
          </span>
          <span class="max-w-full truncate px-0.5">{{ t(`controller.tabs.${item.id}`) }}</span>
        </button>
      </template>
    </div>
  </nav>
</template>

<style scoped>
/* An edge fades out while more tabs sit beyond it. */
.ctl-tabbar-scroll {
  --fade-l: 0px;
  --fade-r: 0px;
  -webkit-mask-image: linear-gradient(90deg, transparent 0, #000 var(--fade-l), #000 calc(100% - var(--fade-r)), transparent 100%);
  mask-image: linear-gradient(90deg, transparent 0, #000 var(--fade-l), #000 calc(100% - var(--fade-r)), transparent 100%);
}
/* Centred while every tab fits; auto margins (unlike justify-content) keep
   the first tabs reachable once they overflow. */
.ctl-tabbar-scroll > :first-child {
  margin-left: auto;
}
.ctl-tabbar-scroll > :last-child {
  margin-right: auto;
}
.ctl-tabbar-scroll.fade-l {
  --fade-l: 28px;
}
.ctl-tabbar-scroll.fade-r {
  --fade-r: 28px;
}
</style>
