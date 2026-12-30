<script setup lang="ts">
// The card stack of pending permission / question requests, anchored
// bottom-right, above content and below modals: the front card holds the full
// shared PermissionPrompt (allow / always / deny, plan review, the
// AskUserQuestion form); up to two more show a one-line summary and come to the
// front on click. Hiding a card does NOT deny: the request stays pending and is
// counted in the chip on top of the stack.
//
// Presentational: the desktop (PermissionInlineStack, over usePermissionDecisions)
// and the Remote Control web client (PermissionCorner, over the controller run
// store) own the queue, the hide / bring-forward state and the answers.
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ChevronDown,
  ChevronUp,
  ClipboardList,
  ExternalLink,
  HelpCircle,
  Maximize2,
  Minimize2,
  Minus,
  ShieldAlert,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import PermissionPrompt, { type PermissionRequest } from '@/components/PermissionPrompt.vue'
import { stackLayout, summarizePermissionInput } from '@/lib/permissionSurface'

/** One pending request, with who is asking. */
export interface PermissionStackEntry {
  runId: string
  requestId: string
  request: PermissionRequest
  /** The session's name and its project. */
  session: { name: string; project?: string | null }
  /** Tools already allowed for good in this session. */
  allowedTools?: string[]
  /** "Always" may be offered (default true). */
  allowAlways?: boolean
}

const props = withDefaults(
  defineProps<{
    entries: readonly PermissionStackEntry[]
    /** Request ids the user hid (still pending). */
    collapsed: ReadonlySet<string>
    /** Run ids brought to the front, most recent first. */
    promoted: readonly string[]
    /** Runs whose prompt is docked in a visible session instead (split view). */
    dockedRunIds?: readonly string[]
    renderText?: (md: string) => string
    /** Show the stack at all (the desktop answers in windows while another
     * window is in front). */
    show?: boolean
  }>(),
  { dockedRunIds: () => [], renderText: undefined, show: true },
)

const emit = defineEmits<{
  decide: [entry: PermissionStackEntry, decision: 'allow' | 'deny', remember: boolean]
  answer: [entry: PermissionStackEntry, answers: Record<string, string>]
  /** Bring a run's request to the front. */
  bring: [runId: string]
  /** Hide a card (the request stays pending). */
  collapse: [requestId: string]
  'open-session': [runId: string]
}>()

const { t } = useI18n()

const MAX_VISIBLE = 3

const stacked = computed(() =>
  props.dockedRunIds.length ? props.entries.filter((e) => !props.dockedRunIds.includes(e.runId)) : props.entries,
)
const layout = computed(() => stackLayout(stacked.value, props.collapsed, props.promoted, MAX_VISIBLE))
const front = computed(() => layout.value.visible[0] ?? null)
// Shown top → bottom above the front card, so the next one sits right on top of it.
const behind = computed(() => layout.value.visible.slice(1).reverse())
const hidden = computed(() => [...layout.value.overflow, ...layout.value.collapsed])
const visible = computed(() => props.show && stacked.value.length > 0)

const hiddenOpen = ref(false)
watch(
  () => hidden.value.length,
  (n) => {
    if (!n) hiddenOpen.value = false
  },
)

function kindIcon(e: PermissionStackEntry) {
  if (e.request.tool_name === 'AskUserQuestion') return HelpCircle
  if (e.request.tool_name === 'ExitPlanMode') return ClipboardList
  return ShieldAlert
}

function kindTone(e: PermissionStackEntry) {
  const info = e.request.tool_name === 'AskUserQuestion' || e.request.tool_name === 'ExitPlanMode'
  return info ? 'text-info' : 'text-warning'
}

function toolLabel(e: PermissionStackEntry): string {
  if (e.request.tool_name === 'AskUserQuestion') return t('permission.inline.question')
  if (e.request.tool_name === 'ExitPlanMode') return t('permission.inline.plan')
  return e.request.display_name || e.request.tool_name
}

function summary(e: PermissionStackEntry): string {
  return summarizePermissionInput(e.request.tool_name, e.request.tool_input)
}

function contextLine(e: PermissionStackEntry): string {
  const s = e.session
  return s.project && s.project !== s.name ? `${s.name} · ${s.project}` : s.name
}

// Questions and plans are reading material: a wider card, and an expand toggle
// that moves the front card to a large centered sheet. The choice is remembered
// so the next question opens the same way.
function isReading(e: PermissionStackEntry | null): boolean {
  return e?.request.tool_name === 'AskUserQuestion' || e?.request.tool_name === 'ExitPlanMode'
}
const EXPAND_KEY = 'devdy.permission.expandReading'
function readExpandPref(): boolean {
  try {
    return localStorage.getItem(EXPAND_KEY) === '1'
  } catch {
    return false
  }
}
const expandPref = ref(readExpandPref())
const expanded = computed(() => expandPref.value && isReading(front.value))
function setExpanded(v: boolean) {
  expandPref.value = v
  try {
    localStorage.setItem(EXPAND_KEY, v ? '1' : '0')
  } catch {
    // preference only; ignore storage failures
  }
  void nextTick(() => promptRef.value?.focus())
}
// Esc in the sheet shrinks it back to the corner; it must not reach the prompt,
// where Esc means cancel / deny.
function onSheetEsc(ev: KeyboardEvent) {
  if (!expanded.value) return
  ev.preventDefault()
  ev.stopPropagation()
  setExpanded(false)
}

function bring(e: PermissionStackEntry) {
  emit('bring', e.runId)
  hiddenOpen.value = false
}

const promptRef = ref<InstanceType<typeof PermissionPrompt> | null>(null)
defineExpose({
  /** Move keyboard focus into the front card's prompt (after it rendered). */
  focusFront: async () => {
    await nextTick()
    promptRef.value?.focus()
  },
})
</script>

<template>
  <!-- The stack fades out with its last card; each front card slides up with
       one amber pulse (`motion-perm-*`, chat-motion.css). -->
  <Transition name="motion-perm-stack">
  <div
    v-if="visible"
    class="pointer-events-none fixed bottom-4 right-4 z-40 flex max-w-[calc(100vw-2rem)] flex-col items-stretch gap-2"
    :class="isReading(front) ? 'w-[600px]' : 'w-[420px]'"
    role="region"
    :aria-label="t('permission.inline.regionLabel')"
    data-permission-stack
  >
    <!-- Requests not on screen: beyond the visible limit, or hidden by the user. -->
    <div v-if="hidden.length" class="pointer-events-auto flex flex-col items-end gap-1">
      <button
        type="button"
        class="inline-flex items-center gap-1 rounded-full border border-warning/30 bg-warning/15 px-2.5 py-1 text-2xs font-medium text-warning shadow-md hover:bg-warning/25 cursor-pointer"
        :aria-expanded="hiddenOpen"
        @click="hiddenOpen = !hiddenOpen"
      >
        <ShieldAlert class="h-3 w-3" :stroke-width="2" />
        {{
          front
            ? t('permission.inline.more', { n: hidden.length })
            : t('permission.inline.waiting', { n: hidden.length })
        }}
        <component :is="hiddenOpen ? ChevronDown : ChevronUp" class="h-3 w-3" :stroke-width="2" />
      </button>
      <ul
        v-if="hiddenOpen"
        class="ui-popover w-full max-h-60 overflow-auto rounded-lg border border-border bg-popover p-1 shadow-lg"
      >
        <li v-for="e in hidden" :key="e.requestId">
          <button
            type="button"
            class="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left hover:bg-accent/50 cursor-pointer"
            @click="bring(e)"
          >
            <component :is="kindIcon(e)" class="h-3.5 w-3.5 shrink-0" :class="kindTone(e)" :stroke-width="1.75" />
            <span class="min-w-0 flex-1">
              <span class="block truncate text-xs text-foreground">{{ e.session.name }}</span>
              <span class="block truncate text-meta text-muted-foreground">
                <span class="font-mono">{{ toolLabel(e) }}</span>
                <template v-if="summary(e)"> · {{ summary(e) }}</template>
              </span>
            </span>
          </button>
        </li>
      </ul>
    </div>

    <!-- Cards behind the front one: a one-line summary, click to bring forward. -->
    <div
      v-for="e in behind"
      :key="e.requestId"
      class="ui-card pointer-events-auto flex items-center gap-2 rounded-lg border border-border bg-card px-3 py-2 shadow-md hover:bg-accent/50 cursor-pointer"
      role="button"
      tabindex="0"
      :title="t('permission.inline.bringToFront')"
      @click="bring(e)"
      @keydown.enter.self.prevent="bring(e)"
      @keydown.space.self.prevent="bring(e)"
    >
      <component :is="kindIcon(e)" class="h-3.5 w-3.5 shrink-0" :class="kindTone(e)" :stroke-width="1.75" />
      <span class="min-w-0 flex-1">
        <span class="block truncate text-xs font-medium text-foreground">
          {{ e.session.name }}
          <span v-if="e.session.project && e.session.project !== e.session.name" class="font-normal text-muted-foreground">
            · {{ e.session.project }}
          </span>
        </span>
        <span class="block truncate text-meta text-muted-foreground">
          <span class="font-mono">{{ toolLabel(e) }}</span>
          <template v-if="summary(e)"> · {{ summary(e) }}</template>
        </span>
      </span>
      <Button
        variant="ghost"
        size="icon-xs"
        :title="t('permission.inline.hide')"
        :aria-label="t('permission.inline.hide')"
        @click.stop="emit('collapse', e.requestId)"
      >
        <Minus class="h-3 w-3" :stroke-width="2" />
      </Button>
    </div>

    <!-- Expanded sheet: dim the app behind it; a click outside shrinks it back
         (never answers the request). -->
    <div
      v-if="front && expanded"
      class="pointer-events-auto fixed inset-0 bg-black/30"
      aria-hidden="true"
      @click="setExpanded(false)"
    />

    <!-- Front card: the full shared prompt, its header naming who is asking.
         Its Enter / Esc hotkeys (allow / deny) are handled by the prompt and stop
         here, so they never also reach app-wide shortcuts. -->
    <Transition name="motion-perm">
    <div
      v-if="front"
      :key="`front-${front.runId}`"
      @keydown.enter.stop
      @keydown.esc.stop
      @keydown.esc.capture="onSheetEsc"
      class="ui-card motion-perm-card pointer-events-auto flex flex-col overflow-hidden rounded-lg border border-border bg-card shadow-lg"
      :class="
        expanded
          ? 'fixed left-1/2 top-1/2 h-[calc(100vh-6rem)] w-[min(780px,calc(100vw-3rem))] -translate-x-1/2 -translate-y-1/2'
          : isReading(front)
            ? 'relative max-h-[min(720px,calc(100vh-5rem))]'
            : 'relative max-h-[min(560px,calc(100vh-7rem))]'
      "
    >
      <PermissionPrompt
        ref="promptRef"
        :key="front.requestId"
        class="min-h-0 flex-1"
        :request="front.request"
        :allowed-tools="front.allowedTools ?? []"
        :render-text="renderText"
        :context="contextLine(front)"
        :expanded="expanded"
        :allow-always="front.allowAlways ?? true"
        no-autofocus
        @decide="(d, r) => emit('decide', front!, d, r)"
        @answer="(a) => emit('answer', front!, a)"
      >
        <template #header-actions>
          <Button
            variant="ghost"
            size="icon-sm"
            :title="t('permission.inline.openSession')"
            :aria-label="t('permission.inline.openSession')"
            @click="emit('open-session', front.runId)"
          >
            <ExternalLink class="h-3.5 w-3.5" :stroke-width="2" />
          </Button>
          <Button
            v-if="isReading(front)"
            variant="ghost"
            size="icon-sm"
            :title="expanded ? t('permission.inline.shrink') : t('permission.inline.expand')"
            :aria-label="expanded ? t('permission.inline.shrink') : t('permission.inline.expand')"
            @click="setExpanded(!expanded)"
          >
            <component :is="expanded ? Minimize2 : Maximize2" class="h-3.5 w-3.5" :stroke-width="2" />
          </Button>
          <Button
            variant="ghost"
            size="icon-sm"
            :title="t('permission.inline.hide')"
            :aria-label="t('permission.inline.hide')"
            @click="emit('collapse', front.requestId)"
          >
            <Minus class="h-3.5 w-3.5" :stroke-width="2" />
          </Button>
        </template>
      </PermissionPrompt>
    </div>
    </Transition>
  </div>
  </Transition>
</template>
