<script setup lang="ts">
/**
 * Controller-side permission prompt (FR-006/FR-007). A slim, touch-first
 * counterpart of the app's `PermissionPrompt.vue` (no keyboard hints).
 * Decisions carry an explicit scope (BR-016 / SEC-011 / AC-17 v1.2):
 * `*_once` for this call, `*_always` for the desktop's per-project standing
 * choice, keyed by tool name exactly like the desktop's Always buttons.
 *
 * Two layouts:
 *  - `session` (default): bottom sheet anchored at the bottom of the session
 *    view; starts at ~40 dvh (collapsed) — or expanded (~85 dvh) when there is
 *    a diff or a long command to read. The whole header drags / taps to
 *    toggle, and carries a tap-twice "Stop run" (the composer is hidden while
 *    the sheet is up). Big Deny / Allow; the "Always …" choices sit behind
 *    "More options…" and a confirm dialog, so they are never hit by accident.
 *  - `inbox`: a card in the Inbox list with a 2×2 grid (Deny, Allow, Always
 *    deny, Always allow) and a context line naming the run.
 *
 * For `AskUserQuestion` there is no "allow/deny" — Claude is asking the user to
 * pick from structured options. We mirror the desktop `PermissionPrompt.vue`
 * (single/multi select + a freeform "Other"), then submit the selections as
 * `answers` alongside an `allow_once` decision (the once-only gate is unchanged).
 *
 * For `ExitPlanMode` the prompt renders `input.plan` as markdown and offers
 * "Approve plan" (allow_once) / "Keep planning" (deny_once) instead of the
 * generic Allow/Deny, mirroring the desktop plan-review mode.
 *
 * After tapping any decision button the buttons enter a "Sending…" busy state
 * (disabled + spinner) until the host acks (request_id changes) or an 8 s
 * fallback timer fires (handles delivery_failed).
 *
 * It reuses the shared design tokens, the `Button` primitive and `DiffView` so
 * it stays visually consistent with the main app.
 */
import { computed, onUnmounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ShieldAlert, FileEdit, HelpCircle, Check, CheckCheck, Ban,
  ChevronRight, ChevronUp, X, Loader2, ClipboardList, Square,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import ControllerConfirmDialog from './ControllerConfirmDialog.vue'
import { createTapConfirm, permissionStartsExpanded, splitFilePath } from '@/lib/controllerComposer'

const { t } = useI18n()
import DiffView from '@/components/DiffView.vue'
import type { PermissionRequest } from '@/components/PermissionPrompt.vue'
import type { QuestionAnswers, RemoteDecision } from '../protocol'
import { sheetHeight } from '@/lib/controllerSheet'

const props = withDefaults(
  defineProps<{
    request: PermissionRequest
    variant?: 'session' | 'inbox'
    /** Inbox only: which run is asking (project · run · age). */
    context?: string
    /** The Host accepts Always from a Controller (an older one does not). */
    allowAlways?: boolean
    /** Markdown renderer — used for ExitPlanMode plan text. */
    renderText?: ((md: string) => string) | null
    /** Session only: the visible (visual-viewport) height the sheet sizes to. */
    viewportHeight?: number | null
    /** Session only: the run is executing — offer Stop in the sheet header. */
    canStop?: boolean
  }>(),
  { variant: 'session', context: '', allowAlways: true, renderText: null, viewportHeight: null, canStop: false },
)
const inbox = computed(() => props.variant === 'inbox')
const emit = defineEmits<{
  decide: [decision: RemoteDecision]
  answer: [answers: QuestionAnswers]
  /** Inbox only: the context line was tapped — open the asking run. */
  open: []
  /** Session only: stop the run (confirmed by a second tap). */
  stop: []
}>()

// --- helpers ----------------------------------------------------------------
function asObject(v: unknown): Record<string, unknown> {
  return v && typeof v === 'object' ? (v as Record<string, unknown>) : {}
}
function str(v: unknown): string {
  return typeof v === 'string' ? v : ''
}

const input = computed(() => asObject(props.request.tool_input))

const filePath = computed(() => {
  const p = input.value['file_path'] ?? input.value['path']
  return typeof p === 'string' ? p : ''
})

// --- Busy state after tapping a decision -----------------------------------
// Cleared when the host acks (request_id changes) or after an 8 s fallback.
const submitting = ref<RemoteDecision | 'answer' | null>(null)
let submitTimer: ReturnType<typeof setTimeout> | null = null

function clearSubmitting(): void {
  submitting.value = null
  if (submitTimer !== null) {
    clearTimeout(submitTimer)
    submitTimer = null
  }
}

function decide(d: RemoteDecision): void {
  if (submitting.value !== null) return
  submitting.value = d
  submitTimer = setTimeout(clearSubmitting, 8000)
  emit('decide', d)
}

// --- Bottom sheet (session variant) ----------------------------------------
const expanded = ref(false)
let dragStartY = 0

let dragging = false

// The whole header is the handle; its own buttons (Stop) are not.
function onHandlePointerDown(e: PointerEvent): void {
  dragging = !(e.target as HTMLElement | null)?.closest('button')
  dragStartY = e.clientY
}
function onHandlePointerUp(e: PointerEvent): void {
  if (!dragging) return
  dragging = false
  const delta = e.clientY - dragStartY
  if (delta < -30) expanded.value = true
  else if (delta > 30) expanded.value = false
  else expanded.value = !expanded.value
}

// --- Stop run (session header) -----------------------------------------------
const stopArmed = ref(false)
const stopConfirm = createTapConfirm({
  onConfirm: () => emit('stop'),
  onChange: (armed) => { stopArmed.value = armed },
})
onUnmounted(() => stopConfirm.reset())

// --- "More options…": the Always choices, each confirmed ---------------------
const moreOpen = ref(false)
const confirmAlways = ref<'allow_always' | 'deny_always' | null>(null)

function pickAlways(d: 'allow_always' | 'deny_always'): void {
  moreOpen.value = false
  confirmAlways.value = d
}
function confirmAlwaysDecision(): void {
  const d = confirmAlways.value
  confirmAlways.value = null
  if (d) decide(d)
}

// --- ExitPlanMode plan review -----------------------------------------------
const isPlan = computed(() => props.request.tool_name === 'ExitPlanMode')
const planText = computed(() => str(input.value['plan']))
const planHtml = computed(() =>
  props.renderText && planText.value ? props.renderText(planText.value) : '',
)

// --- AskUserQuestion --------------------------------------------------------
const isQuestions = computed(() => props.request.tool_name === 'AskUserQuestion')

interface QuestionOption {
  label: string
  description: string
}
interface Question {
  question: string
  header: string
  multiSelect: boolean
  options: QuestionOption[]
}

const questions = computed<Question[]>(() => {
  if (!isQuestions.value) return []
  const raw = input.value['questions']
  if (!Array.isArray(raw)) return []
  return raw.map((q) => {
    const o = asObject(q)
    const opts = Array.isArray(o['options'])
      ? (o['options'] as unknown[])
          .map((x) => {
            const oo = asObject(x)
            return { label: str(oo['label']), description: str(oo['description']) }
          })
          .filter((x) => x.label)
      : []
    return {
      question: str(o['question']),
      header: str(o['header']),
      multiSelect: o['multiSelect'] === true,
      options: opts,
    }
  })
})

// Per-question selected labels + freeform "Other" text, indexed by question.
const selected = ref<string[][]>([])
const other = ref<string[]>([])

watch(
  questions,
  (qs) => {
    selected.value = qs.map(() => [])
    other.value = qs.map(() => '')
  },
  { immediate: true },
)

function isSelected(qi: number, label: string): boolean {
  return (selected.value[qi] ?? []).includes(label)
}

function toggleOption(qi: number, label: string): void {
  const q = questions.value[qi]
  if (!q) return
  const cur = selected.value[qi] ?? []
  if (q.multiSelect) {
    selected.value[qi] = cur.includes(label) ? cur.filter((l) => l !== label) : [...cur, label]
  } else {
    selected.value[qi] = cur.includes(label) ? [] : [label]
  }
}

/** Combined answer for a question: selected labels plus any "Other" text. */
function answerFor(qi: number): string {
  const parts = [...(selected.value[qi] ?? [])]
  const free = (other.value[qi] ?? '').trim()
  if (free) parts.push(free)
  return parts.join(', ')
}

const canSubmit = computed(
  () => questions.value.length > 0 && questions.value.every((_, i) => answerFor(i).length > 0),
)

function submitAnswers(): void {
  if (!canSubmit.value || submitting.value !== null) return
  submitting.value = 'answer'
  submitTimer = setTimeout(clearSubmitting, 8000)
  const answers: QuestionAnswers = {}
  questions.value.forEach((q, i) => {
    answers[q.question] = answerFor(i)
  })
  emit('answer', answers)
}

// --- Generic tool permission (Edit/Write/Bash/…) ---------------------------
// "Always" needs a stable key, as on the desktop: bare `MCP` (an engine that
// could not name the server/tool) would allow every MCP call, and a plan review
// is not a tool to remember. Those stay once-only.
// A broker prompt (gh / ssh / aws …) is once-only, and an older Host refuses
// Always outright.
const canRemember = computed(
  () =>
    props.allowAlways &&
    !props.request.once_only &&
    !['MCP', 'ExitPlanMode', 'AskUserQuestion'].includes(props.request.tool_name),
)
// Codex keys Google MCP prompts on the whole server (Drive + Gmail + Calendar).
const broadRememberWarning = computed(
  () => canRemember.value && props.request.tool_name === 'mcp__google',
)

interface DiffPart {
  before: string
  after: string
}
const diffParts = computed<DiffPart[]>(() => {
  const name = props.request.tool_name
  const inp = input.value
  if (name === 'Edit') {
    const before = str(inp['old_string'])
    const after = str(inp['new_string'])
    if (before || after) return [{ before, after }]
  }
  if (name === 'MultiEdit' && Array.isArray(inp['edits'])) {
    return (inp['edits'] as unknown[])
      .map((e) => asObject(e))
      .map((e) => ({ before: str(e['old_string']), after: str(e['new_string']) }))
      .filter((d) => d.before || d.after)
  }
  if (name === 'Write') {
    const after = str(inp['content'])
    if (after) return [{ before: '', after }]
  }
  return []
})
const hasDiff = computed(() => diffParts.value.length > 0)

const commandPreview = computed(() => {
  const inp = input.value
  for (const k of ['command', 'url', 'pattern', 'query']) {
    if (typeof inp[k] === 'string') return inp[k] as string
  }
  return ''
})

const inputPreview = computed(() => {
  const inp = props.request.tool_input
  if (inp == null) return ''
  if (typeof inp === 'string') return inp
  try {
    return JSON.stringify(inp, null, 2)
  } catch {
    return String(inp)
  }
})

/** Session header: file name first, its folder (relative to cwd) dimmed. */
const fileParts = computed(() => (filePath.value ? splitFilePath(filePath.value, props.request.cwd ?? '') : null))

// Reset submitting + sheet state when the host sends a new request; a diff or
// a long command opens the sheet expanded straight away.
watch(
  () => props.request.request_id,
  () => {
    clearSubmitting()
    stopConfirm.reset()
    moreOpen.value = false
    confirmAlways.value = null
    expanded.value = permissionStartsExpanded({ hasDiff: hasDiff.value, command: commandPreview.value })
  },
  { immediate: true, flush: 'sync' },
)

</script>

<template>
  <div
    class="flex min-h-0 flex-col bg-card"
    :class="[
      inbox ? 'rounded-lg border border-border border-l-2' : 'border-t-2 overflow-hidden transition-[height] duration-300 ease-out',
      inbox
        ? (isQuestions ? 'border-l-info/70' : isPlan ? 'border-l-primary/70' : 'border-l-warning/70')
        : (isQuestions ? 'border-t-info/70' : isPlan ? 'border-t-primary/70' : 'border-t-warning/70'),
    ]"
    :style="!inbox ? { height: sheetHeight(viewportHeight, expanded) } : undefined"
    role="dialog"
    :aria-label="isQuestions ? t('permission.controller.questionAria') : isPlan ? t('permission.controller.planTitle') : t('permission.controller.requestAria')"
  >
    <!-- Session: the whole header is the drag handle (tap toggles, drag up /
         down expands / collapses); Stop in it works while the composer is hidden. -->
    <div
      v-if="!inbox"
      class="shrink-0 border-b border-border cursor-pointer select-none"
      style="touch-action: none"
      role="button"
      :aria-label="expanded ? t('permission.controller.collapseSheet') : t('permission.controller.expandSheet')"
      :aria-expanded="expanded"
      @pointerdown="onHandlePointerDown"
      @pointerup="onHandlePointerUp"
      @pointercancel="dragging = false"
    >
      <div class="flex justify-center pt-2 pb-1">
        <div class="w-10 h-1 rounded-full bg-foreground/25" />
      </div>
      <div class="flex items-center gap-2.5 pl-4 pr-2 pb-2.5">
        <component
          :is="isQuestions ? HelpCircle : isPlan ? ClipboardList : hasDiff ? FileEdit : ShieldAlert"
          class="h-5 w-5 shrink-0"
          :class="isQuestions ? 'text-info' : isPlan ? 'text-primary' : 'text-warning'"
          :stroke-width="1.75"
        />
        <div class="flex-1 min-w-0">
          <template v-if="!isQuestions && !isPlan">
            <div class="flex min-w-0 items-baseline gap-1.5">
              <span class="shrink-0 font-mono text-meta font-semibold text-primary">{{ request.tool_name }}</span>
              <h2 class="truncate text-sm font-semibold text-foreground">
                {{ fileParts ? fileParts.name : t('permission.controller.requestTitle') }}
              </h2>
            </div>
            <p v-if="fileParts?.dir" class="truncate font-mono text-meta text-subtle-foreground">{{ fileParts.dir }}</p>
            <p v-else-if="!fileParts" class="truncate text-meta text-subtle-foreground">{{ t('permission.controller.requestHint') }}</p>
          </template>
          <template v-else>
            <h2 class="text-sm font-medium text-foreground">
              {{ isQuestions ? t('permission.controller.questionTitle') : t('permission.controller.planTitle') }}
            </h2>
            <p class="truncate text-meta text-subtle-foreground">
              {{ isQuestions ? t('permission.controller.questionHint') : t('permission.controller.planHint') }}
            </p>
          </template>
        </div>
        <Button
          v-if="canStop"
          variant="destructive"
          class="h-11 shrink-0 px-3 transition-colors"
          :class="stopArmed ? 'bg-destructive text-destructive-foreground hover:bg-destructive' : ''"
          :aria-label="stopArmed ? t('controllerSession.permission.stopConfirm') : t('controllerSession.permission.stopRun')"
          @click="stopConfirm.tap()"
        >
          <Square class="h-3.5 w-3.5" :stroke-width="2" fill="currentColor" />
          {{ stopArmed ? t('controllerSession.permission.stopConfirm') : t('controllerSession.permission.stopRun') }}
        </Button>
      </div>
    </div>

    <div v-else class="flex items-start gap-2.5 border-b border-border shrink-0 px-3 py-2.5">
      <component
        :is="isQuestions ? HelpCircle : isPlan ? ClipboardList : hasDiff ? FileEdit : ShieldAlert"
        class="h-5 w-5 mt-0.5 shrink-0"
        :class="isQuestions ? 'text-info' : isPlan ? 'text-primary' : 'text-warning'"
        :stroke-width="1.75"
      />
      <div class="flex-1 min-w-0">
        <h2 class="text-sm font-medium text-foreground">
          {{
            isQuestions
              ? t('permission.controller.questionTitle')
              : isPlan
              ? t('permission.controller.planTitle')
              : t('permission.controller.requestTitle')
          }}
        </h2>
        <button
          v-if="context"
          type="button"
          class="flex w-full items-center gap-0.5 text-left text-xs text-subtle-foreground mt-0.5 hover:text-foreground cursor-pointer"
          @click="emit('open')"
        >
          <span class="truncate">{{ context }}</span>
          <ChevronRight class="h-3 w-3 shrink-0" :stroke-width="2" />
        </button>
        <p v-else class="text-xs text-subtle-foreground mt-0.5">
          <template v-if="isQuestions">{{ t('permission.controller.questionHint') }}</template>
          <template v-else-if="isPlan">{{ t('permission.controller.planHint') }}</template>
          <template v-else>{{ t('permission.controller.requestHint') }}</template>
        </p>
      </div>
    </div>

    <!-- AskUserQuestion: structured options (single/multi select + Other). -->
    <div
      v-if="isQuestions"
      class="flex-1 min-h-0 space-y-4 overflow-auto"
      :class="inbox ? 'px-3 py-3 max-h-[50dvh]' : 'px-4 py-4'"
    >
      <div v-for="(q, qi) in questions" :key="qi" class="space-y-2">
        <div class="flex items-center gap-2 flex-wrap">
          <span
            v-if="q.header"
            class="text-2xs uppercase tracking-wider rounded bg-info/15 text-info px-1.5 py-0.5"
            >{{ q.header }}</span
          >
          <span class="text-2xs uppercase tracking-wider text-subtle-foreground">
            {{ q.multiSelect ? t('permission.selectAll') : t('permission.selectOne') }}
          </span>
        </div>
        <p class="text-sm font-medium text-foreground">{{ q.question }}</p>
        <div class="space-y-1.5">
          <button
            v-for="(opt, oi) in q.options"
            :key="oi"
            type="button"
            class="w-full text-left rounded-md border px-3 py-2 transition-colors"
            :class="
              isSelected(qi, opt.label)
                ? 'border-primary bg-primary/10'
                : 'border-border bg-foreground/5 hover:bg-foreground/10'
            "
            @click="toggleOption(qi, opt.label)"
          >
            <div class="flex items-start gap-2.5">
              <span
                class="mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center border"
                :class="[
                  q.multiSelect ? 'rounded' : 'rounded-full',
                  isSelected(qi, opt.label)
                    ? 'border-primary bg-primary text-primary-foreground'
                    : 'border-foreground/30',
                ]"
              >
                <Check v-if="isSelected(qi, opt.label)" class="h-3 w-3" :stroke-width="3" />
              </span>
              <span class="min-w-0 flex-1">
                <span class="block text-sm text-foreground">{{ opt.label }}</span>
                <span v-if="opt.description" class="block text-xs text-subtle-foreground mt-0.5">
                  {{ opt.description }}
                </span>
              </span>
            </div>
          </button>
          <input
            v-model="other[qi]"
            type="text"
            :placeholder="t('permission.otherPlaceholder')"
            class="w-full rounded-md border border-border bg-foreground/5 px-3 py-2 text-sm text-foreground placeholder:text-subtle-foreground focus:border-primary focus:outline-none"
          />
        </div>
      </div>
    </div>

    <!-- ExitPlanMode: render the plan as markdown, not raw JSON. -->
    <div
      v-else-if="isPlan"
      class="flex-1 min-h-0 overflow-auto"
      :class="inbox ? 'px-3 py-3 max-h-[40dvh]' : 'px-4 py-4'"
    >
      <div
        v-if="planHtml"
        v-html="planHtml"
        class="markdown-output text-sm leading-relaxed text-foreground"
      />
      <pre
        v-else
        class="text-xs font-mono text-foreground/80 whitespace-pre-wrap break-words"
      >{{ planText || t('permission.noPlanDetails') }}</pre>
    </div>

    <!-- Generic tool permission. -->
    <div
      v-else
      class="flex-1 min-h-0 space-y-3 overflow-auto"
      :class="inbox ? 'px-3 py-3 max-h-[40dvh]' : 'px-4 py-4'"
    >
      <div v-if="inbox" class="flex items-center gap-2 flex-wrap">
        <span class="text-2xs uppercase tracking-wider text-subtle-foreground">{{ t('permission.tool') }}</span>
        <span class="font-mono text-sm text-primary">{{ request.tool_name }}</span>
        <span v-if="filePath" class="font-mono text-xs text-subtle-foreground truncate">{{ filePath }}</span>
      </div>
      <span v-if="request.cwd" class="block font-mono text-meta text-subtle-foreground truncate">
        cwd: {{ request.cwd }}
      </span>

      <div v-if="hasDiff" class="space-y-3">
        <!-- The sheet scrolls: no second scroller inside it. -->
        <DiffView
          v-for="(part, i) in diffParts"
          :key="i"
          :before="part.before"
          :after="part.after"
          :class="inbox ? '' : 'max-h-none!'"
        />
      </div>

      <div
        v-else-if="commandPreview"
        class="rounded-md bg-foreground/5 border border-border px-3 py-2"
      >
        <div class="text-2xs uppercase tracking-wider text-subtle-foreground mb-1">{{ t('permission.commandTarget') }}</div>
        <pre class="text-xs font-mono text-foreground whitespace-pre-wrap break-words">{{ commandPreview }}</pre>
      </div>

      <details class="rounded-md bg-foreground/5 border border-border">
        <summary class="px-3 py-2 text-xs text-subtle-foreground cursor-pointer select-none">{{ t('permission.fullInput') }}</summary>
        <pre class="px-3 pb-2 text-meta font-mono text-foreground/70 whitespace-pre-wrap break-words max-h-80 overflow-auto">{{ inputPreview }}</pre>
      </details>

      <p v-if="broadRememberWarning && inbox" class="text-meta text-warning">
        {{ t('permission.broadScopeWarning') }}
      </p>
    </div>

    <!-- Footer: AskUserQuestion — cancel + submit. -->
    <div
      v-if="isQuestions"
      class="border-t border-border shrink-0 flex flex-col gap-2 sm:flex-row sm:justify-end"
      :class="inbox ? 'px-3 py-2.5' : 'px-4 pt-3 pb-[max(1.25rem,calc(env(safe-area-inset-bottom)+0.75rem))]'"
    >
      <Button size="md" variant="destructive" class="w-full sm:w-auto" :disabled="submitting !== null" @click="decide('deny_once')">
        <Loader2 v-if="submitting === 'deny_once'" class="h-4 w-4 animate-spin" :stroke-width="2" />
        <X v-else class="h-4 w-4" :stroke-width="2" />
        {{ submitting === 'deny_once' ? t('permission.controller.sending') : t('permission.controller.cancel') }}
      </Button>
      <Button size="md" variant="primary" :disabled="!canSubmit || submitting !== null" class="w-full sm:w-auto" @click="submitAnswers">
        <Loader2 v-if="submitting === 'answer'" class="h-4 w-4 animate-spin" :stroke-width="2" />
        <Check v-else class="h-4 w-4" :stroke-width="2" />
        {{ submitting === 'answer' ? t('permission.controller.sending') : t('permission.submit') }}
      </Button>
    </div>

    <!-- Footer: ExitPlanMode — keep planning (deny) + approve plan (allow). -->
    <div
      v-else-if="isPlan"
      class="border-t border-border shrink-0 flex gap-2"
      :class="inbox ? 'px-3 py-2.5 flex-row' : 'px-4 pt-3 pb-[max(1.25rem,calc(env(safe-area-inset-bottom)+0.75rem))] flex-col sm:flex-row sm:justify-end'"
    >
      <Button size="md" variant="outline" class="w-full sm:w-auto" :disabled="submitting !== null" @click="decide('deny_once')">
        <Loader2 v-if="submitting === 'deny_once'" class="h-4 w-4 animate-spin" :stroke-width="2" />
        <X v-else class="h-4 w-4" :stroke-width="2" />
        {{ submitting === 'deny_once' ? t('permission.controller.sending') : t('permission.keepPlanning') }}
      </Button>
      <Button size="md" variant="primary" class="w-full sm:w-auto" :disabled="submitting !== null" @click="decide('allow_once')">
        <Loader2 v-if="submitting === 'allow_once'" class="h-4 w-4 animate-spin" :stroke-width="2" />
        <Check v-else class="h-4 w-4" :stroke-width="2" />
        {{ submitting === 'allow_once' ? t('permission.controller.sending') : t('permission.controller.approvePlan') }}
      </Button>
    </div>

    <!-- Footer: Inbox — 2×2 grid of Deny / Allow / Always deny / Always allow. -->
    <div v-else-if="inbox" class="px-3 py-2.5 border-t border-border shrink-0 grid grid-cols-2 gap-2">
      <Button size="md" variant="destructive" class="w-full" :disabled="submitting !== null" @click="decide('deny_once')">
        <Loader2 v-if="submitting === 'deny_once'" class="h-4 w-4 animate-spin" :stroke-width="2" />
        <X v-else class="h-4 w-4" :stroke-width="2" />
        {{ submitting === 'deny_once' ? t('permission.controller.sending') : t('permission.deny') }}
      </Button>
      <Button size="md" variant="primary" class="w-full" :disabled="submitting !== null" @click="decide('allow_once')">
        <Loader2 v-if="submitting === 'allow_once'" class="h-4 w-4 animate-spin" :stroke-width="2" />
        <Check v-else class="h-4 w-4" :stroke-width="2" />
        {{ submitting === 'allow_once' ? t('permission.controller.sending') : t('permission.allow') }}
      </Button>
      <template v-if="canRemember">
        <Button size="md" variant="outline" class="w-full" :title="t('permission.denyAlwaysTitle')" :disabled="submitting !== null" @click="decide('deny_always')">
          <Loader2 v-if="submitting === 'deny_always'" class="h-4 w-4 animate-spin" :stroke-width="2" />
          <Ban v-else class="h-4 w-4" :stroke-width="2" />
          {{ submitting === 'deny_always' ? t('permission.controller.sending') : t('permission.denyAlways') }}
        </Button>
        <Button size="md" variant="outline" class="w-full" :title="t('permission.allowAlwaysTitle')" :disabled="submitting !== null" @click="decide('allow_always')">
          <Loader2 v-if="submitting === 'allow_always'" class="h-4 w-4 animate-spin" :stroke-width="2" />
          <CheckCheck v-else class="h-4 w-4" :stroke-width="2" />
          {{ submitting === 'allow_always' ? t('permission.controller.sending') : t('permission.controller.allowAlways') }}
        </Button>
      </template>
    </div>

    <!-- Footer: Session — big Deny / Allow; "Always …" behind More options. -->
    <div v-else class="px-4 pt-3 pb-[max(1rem,calc(env(safe-area-inset-bottom)+0.5rem))] border-t border-border shrink-0 flex flex-col gap-1">
      <div class="grid grid-cols-2 gap-2">
        <Button
          variant="outline"
          class="h-13 w-full text-base text-destructive hover:text-destructive"
          :disabled="submitting !== null"
          @click="decide('deny_once')"
        >
          <Loader2 v-if="submitting === 'deny_once'" class="h-4 w-4 animate-spin" :stroke-width="2" />
          <X v-else class="h-4 w-4" :stroke-width="2" />
          {{ submitting === 'deny_once' ? t('permission.controller.sending') : t('permission.deny') }}
        </Button>
        <Button
          variant="primary"
          class="h-13 w-full text-base"
          :disabled="submitting !== null"
          @click="decide('allow_once')"
        >
          <Loader2 v-if="submitting === 'allow_once'" class="h-4 w-4 animate-spin" :stroke-width="2" />
          <Check v-else class="h-4 w-4" :stroke-width="2" />
          {{ submitting === 'allow_once' ? t('permission.controller.sending') : t('permission.allow') }}
        </Button>
      </div>
      <button
        v-if="canRemember"
        type="button"
        class="mx-auto inline-flex min-h-11 items-center gap-1 px-3 text-sm text-muted-foreground hover:text-foreground cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
        :disabled="submitting !== null"
        @click="moreOpen = true"
      >
        <Loader2 v-if="submitting === 'allow_always' || submitting === 'deny_always'" class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
        {{ t('controllerSession.permission.moreOptions') }}
        <ChevronUp class="h-3.5 w-3.5" :stroke-width="2" />
      </button>
    </div>

    <!-- "More options": the two standing (per-project) choices. -->
    <div v-if="moreOpen" class="fixed inset-0 z-40 flex flex-col justify-end">
      <button
        type="button"
        class="absolute inset-0 bg-black/50 cursor-default"
        tabindex="-1"
        :aria-label="t('controllerSession.permission.cancel')"
        @click="moreOpen = false"
      />
      <div
        class="relative rounded-t-2xl border-t border-border bg-card pt-2.5 pb-[max(1rem,env(safe-area-inset-bottom))] shadow-2xl"
        role="dialog"
        :aria-label="t('controllerSession.permission.moreOptionsTitle')"
      >
        <div class="mx-auto mb-2 h-1.5 w-10 rounded-full bg-foreground/20" />
        <p class="px-4 pb-2 text-meta font-medium text-muted-foreground">{{ t('controllerSession.permission.moreOptionsTitle') }}</p>
        <button
          type="button"
          class="flex min-h-13 w-full items-center gap-3 border-t border-border/60 px-4 text-left text-sm font-medium text-foreground active:bg-muted/60 cursor-pointer"
          @click="pickAlways('allow_always')"
        >
          <CheckCheck class="h-5 w-5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
          <span class="min-w-0 flex-1">{{ t('permission.controller.allowAlwaysFor', { tool: request.tool_name }) }}</span>
        </button>
        <button
          type="button"
          class="flex min-h-13 w-full items-center gap-3 border-t border-border/60 px-4 text-left text-sm font-medium text-destructive active:bg-muted/60 cursor-pointer"
          @click="pickAlways('deny_always')"
        >
          <Ban class="h-5 w-5 shrink-0" :stroke-width="1.75" />
          <span class="min-w-0 flex-1">{{ t('permission.controller.denyAlwaysFor', { tool: request.tool_name }) }}</span>
        </button>
        <p v-if="broadRememberWarning" class="px-4 pt-2 text-meta text-warning">
          {{ t('permission.broadScopeWarning') }}
        </p>
      </div>
    </div>

    <ControllerConfirmDialog
      :open="confirmAlways !== null"
      :title="confirmAlways === 'deny_always'
        ? t('controllerSession.permission.confirmDenyTitle', { tool: request.tool_name })
        : t('controllerSession.permission.confirmAllowTitle', { tool: request.tool_name })"
      :message="confirmAlways === 'deny_always'
        ? t('controllerSession.permission.confirmDenyBody', { tool: request.tool_name })
        : t('controllerSession.permission.confirmAllowBody', { tool: request.tool_name })"
      :confirm-label="confirmAlways === 'deny_always' ? t('permission.denyAlways') : t('permission.controller.allowAlways')"
      :cancel-label="t('controllerSession.permission.cancel')"
      :destructive="confirmAlways === 'deny_always'"
      @confirm="confirmAlwaysDecision"
      @cancel="confirmAlways = null"
    />
  </div>
</template>
