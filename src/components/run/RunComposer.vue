<script setup lang="ts">
// The session screen's composer: the prompt input on top, run controls in the
// footer below. Presentational — the container owns the text, the palettes'
// state, the attachments and what Send / Cancel do. Slots:
//   banner — liveness notices above the input (desktop: RunAttentionBanner);
//   usage  — the context / plan-usage row (ContextMeter, BudgetBadge / quota);
//   tools  — extra footer pickers after the attach button (saved prompts, …).
import { ref, nextTick, computed } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ChevronDown, FileText, FolderClosed, Maximize2, Minimize2, Paperclip, Play, Send,
  Square, X,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import type { RunMentionItem, RunPendingFile, RunPendingImage } from './types'

/** An AppSelect / chip option. */
export interface RunSelectOption {
  value: string
  label: string
  description?: string
  header?: boolean
}

// Map permission-mode values to their i18n chip label key suffixes.
const PERM_I18N: Record<string, string> = {
  '': 'permModeDefault',
  'default': 'permModeAsk',
  'acceptEdits': 'permModeAcceptEdits',
  'plan': 'permModePlan',
  'auto': 'permModeAuto',
  'bypassPermissions': 'permModeBypass',
}

const props = defineProps<{
  placeholder: string
  /** A turn is being sent: the input and pickers are disabled. */
  sending: boolean
  /** The run's status (`running`, `fetched`, `done`, …), for the controls. */
  status: string
  /** A typed message can be sent / resumed (else Send re-runs the default). */
  chatEligible: boolean
  sendLabel: string
  /** The primary action is a "Run" (play icon) rather than a send. */
  sendIsRun: boolean
  primaryDisabled: boolean
  /** Attach files / images (hidden where there is no file picker). */
  canAttach?: boolean
  /** An OS file is dragged over the window. */
  dragging?: boolean
  expanded: boolean
  // Palettes (anchored above the input).
  slashOpen: boolean
  slashItems: readonly string[]
  mentionOpen: boolean
  mentionItems: readonly RunMentionItem[]
  images: readonly RunPendingImage[]
  files: readonly RunPendingFile[]
  // Run settings: engine, model and permission mode.
  /** Effective engine: 'claude' | 'codex'. Used for dot color and segmented state. */
  engine: string
  /** Display name of the effective engine ('Claude' | 'Codex'). */
  engineLabel: string
  /** Short label of the effective model — shown in the trigger button (e.g. "Opus 5.5 1M"). */
  modelLabel: string
  settingsTitle: string
  settingsOpen: boolean
  /** Currently pinned model id; null = following the Settings default. */
  modelPin: string | null
  /** Per-engine model chips (without the Default entry), label = short label. */
  modelOptions: RunSelectOption[]
  /** Short label of the Settings default model for this engine (shown inside the Default chip). */
  defaultModelLabel: string
  /** True when the run's engine or model differs from Settings defaults. */
  isCustom: boolean
  /** True when the engine cannot be changed (run has started). */
  engineLocked: boolean
  /** When set, shows a dashed handoff hint for this engine inside the popover. */
  otherEngine?: string | null
  permissionOptions: RunSelectOption[]
  /** The attach button's tooltip (the Remote web adds its size limits). */
  attachTitle?: string
}>()

const text = defineModel<string>({ required: true })
const slashIndex = defineModel<number>('slashIndex', { required: true })
const mentionIndex = defineModel<number>('mentionIndex', { required: true })
const permissionMode = defineModel<string>('permissionMode', { required: true })

const emit = defineEmits<{
  keydown: [e: KeyboardEvent]
  input: [e: Event]
  paste: [e: ClipboardEvent]
  blur: []
  'select-slash': [cmd: string]
  'select-mention': [item: RunMentionItem]
  'remove-image': [id: string]
  'remove-file': [id: string]
  attach: []
  'toggle-expand': []
  'toggle-settings': []
  'close-settings': []
  'select-model': [value: string]
  'select-engine': [engine: string]
  'reset-settings': []
  'open-settings': []
  'switch-engine': []
  cancel: []
  primary: []
}>()

const { t } = useI18n()

const textareaEl = ref<HTMLTextAreaElement | null>(null)
const settingsRoot = ref<HTMLElement | null>(null)
const engineGroupEl = ref<HTMLDivElement | null>(null)
const permGroupEl = ref<HTMLDivElement | null>(null)
defineExpose({ textareaEl, settingsRoot })

function permChipLabel(opt: RunSelectOption): string {
  const key = PERM_I18N[opt.value]
  return key ? t(`run.${key}`) : opt.label
}

/** Index of the active permission chip (−1 when no option matches the current
 * value — e.g. a custom mode string). Used for roving tabindex fallback. */
const activePermIdx = computed(() =>
  props.permissionOptions.findIndex(o => o.value === permissionMode.value),
)

function onEngineKey(e: KeyboardEvent): void {
  if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return
  if (props.engineLocked) return
  e.preventDefault()
  const engines = ['claude', 'codex']
  const idx = engines.indexOf(props.engine)
  const nextIdx = (idx + (e.key === 'ArrowRight' ? 1 : -1) + engines.length) % engines.length
  const next = engines[nextIdx]
  if (next !== props.engine) {
    emit('select-engine', next)
    // Move keyboard focus to the newly selected button once the prop updates.
    nextTick(() => {
      const btns = engineGroupEl.value?.querySelectorAll<HTMLElement>('[role="radio"]')
      btns?.[nextIdx]?.focus()
    })
  }
}

function onPermKey(e: KeyboardEvent): void {
  if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return
  if (props.sending || props.status === 'running') return
  e.preventDefault()
  const opts = props.permissionOptions
  if (!opts.length) return
  const cur = activePermIdx.value
  const baseIdx = cur < 0 ? 0 : cur
  const nextIdx = (baseIdx + (e.key === 'ArrowRight' ? 1 : -1) + opts.length) % opts.length
  permissionMode.value = opts[nextIdx].value
  // Move keyboard focus to the newly selected button once Vue re-renders.
  nextTick(() => {
    const btns = permGroupEl.value?.querySelectorAll<HTMLElement>('[role="radio"]')
    btns?.[nextIdx]?.focus()
  })
}
</script>

<template>
  <div class="run-composer border-t border-border bg-card/40 px-3 py-2 shrink-0">
    <slot name="banner" />
    <div class="relative">
      <!-- Slash-command palette (anchored above the textarea) -->
      <div
        v-if="slashOpen && slashItems.length"
        class="absolute bottom-full left-0 mb-1 max-h-60 w-72 max-w-full overflow-y-auto rounded-md border border-border bg-popover shadow-lg z-20"
      >
        <ul class="py-1 text-xs">
          <li
            v-for="(cmd, i) in slashItems"
            :key="cmd"
            class="flex items-center gap-2 px-3 py-1.5 cursor-pointer font-mono"
            :class="i === slashIndex ? 'bg-primary/15 text-foreground' : 'text-foreground/80 hover:bg-muted'"
            @mousedown.prevent="emit('select-slash', cmd)"
            @mouseenter="slashIndex = i"
          >
            <span class="text-primary">/</span>
            <span class="truncate">{{ cmd }}</span>
          </li>
        </ul>
      </div>

      <!-- @-mention autocomplete popup (anchored above the textarea) -->
      <div
        v-if="mentionOpen && mentionItems.length"
        class="absolute bottom-full left-0 mb-1 max-h-60 w-[28rem] max-w-full overflow-y-auto rounded-md border border-border bg-popover shadow-lg z-20"
      >
        <ul class="py-1 text-xs">
          <li
            v-for="(item, i) in mentionItems"
            :key="item.path"
            class="flex items-center gap-2 px-3 py-1.5 cursor-pointer font-mono"
            :class="i === mentionIndex ? 'bg-primary/15 text-foreground' : 'text-foreground/80 hover:bg-muted'"
            @mousedown.prevent="emit('select-mention', item)"
            @mouseenter="mentionIndex = i"
          >
            <component :is="item.is_dir ? FolderClosed : FileText" class="h-3.5 w-3.5 shrink-0 opacity-60" :stroke-width="2" />
            <span class="truncate">{{ item.path }}{{ item.is_dir ? '/' : '' }}</span>
          </li>
        </ul>
      </div>

      <!-- Pasted/attached image thumbnails -->
      <div v-if="images.length" class="flex flex-wrap gap-2 mb-2">
        <div
          v-for="img in images"
          :key="img.id"
          class="relative h-16 w-16 rounded-md border border-border group"
        >
          <img :src="img.url" class="h-full w-full rounded-md object-cover" :alt="t('run.attachedImage')" />
          <button
            type="button"
            class="absolute top-0.5 right-0.5 h-4 w-4 rounded-full bg-background/80 border border-border flex items-center justify-center text-foreground/70 hover:text-foreground hover:bg-background cursor-pointer opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 transition-opacity before:absolute before:-inset-1"
            :title="t('run.removeImage')"
            :aria-label="t('run.removeImage')"
            @click="emit('remove-image', img.id)"
          >
            <X class="h-2.5 w-2.5" :stroke-width="2.5" />
          </button>
        </div>
      </div>

      <!-- Attached files referenced by path (drag-dropped non-images) -->
      <div v-if="files.length" class="flex flex-wrap gap-1.5 mb-2">
        <div
          v-for="file in files"
          :key="file.id"
          class="group flex items-center gap-1.5 h-7 pl-2 pr-1 rounded-md border border-border bg-muted/40 text-xs max-w-64"
          :title="file.path"
        >
          <FileText class="h-3.5 w-3.5 shrink-0 opacity-60" :stroke-width="2" />
          <span class="truncate font-mono">{{ file.name }}</span>
          <button
            type="button"
            class="relative h-4 w-4 rounded-full flex items-center justify-center text-subtle-foreground hover:text-foreground hover:bg-background cursor-pointer shrink-0 before:absolute before:-inset-1"
            :title="t('run.removeFile')"
            :aria-label="t('run.removeFile')"
            @click="emit('remove-file', file.id)"
          >
            <X class="h-2.5 w-2.5" :stroke-width="2.5" />
          </button>
        </div>
      </div>

      <!-- Usage row -->
      <div class="flex flex-wrap items-center gap-x-2 gap-y-1 px-1 pb-1.5 min-w-0">
        <slot name="usage" />
      </div>

      <!-- Prompt input card: textarea on top, controls toolbar below -->
      <!-- Focus draws a soft primary ring (`.run-composer-input`, chat-motion.css). -->
      <div class="run-composer-input relative rounded-lg border border-border bg-background">
        <!-- Drag-and-drop hint -->
        <div
          v-if="dragging"
          class="absolute inset-0 z-10 flex items-center justify-center gap-2 rounded-lg border-2 border-dashed border-primary bg-primary/10 text-xs font-medium text-primary pointer-events-none"
        >
          <Paperclip class="h-4 w-4" :stroke-width="2" />
          {{ t('run.dropFileToAttach') }}
        </div>
        <textarea
          ref="textareaEl"
          v-model="text"
          rows="2"
          :placeholder="placeholder"
          class="w-full resize-none px-3 pt-2.5 pb-1 bg-transparent text-xs focus:outline-none font-mono min-h-[2.75rem] leading-relaxed"
          :disabled="sending"
          @keydown="emit('keydown', $event)"
          @input="emit('input', $event)"
          @click="emit('input', $event)"
          @compositionend="emit('input', $event)"
          @paste="emit('paste', $event)"
          @blur="emit('blur')"
        />

        <!-- Footer toolbar -->
        <div class="flex flex-wrap items-center gap-1.5 px-1.5 pb-1.5">
          <Button
            v-if="canAttach"
            variant="ghost"
            size="icon"
            class="shrink-0"
            :disabled="sending"
            :title="attachTitle ?? t('run.attachFile')"
            :aria-label="attachTitle ?? t('run.attachFile')"
            @click="emit('attach')"
          >
            <Paperclip class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>
          <slot name="tools" />
          <Button
            variant="ghost"
            size="icon"
            class="shrink-0"
            :title="expanded ? t('run.collapseComposer') : t('run.expandComposer')"
            :aria-label="expanded ? t('run.collapseComposer') : t('run.expandComposer')"
            @click="emit('toggle-expand')"
          >
            <component :is="expanded ? Minimize2 : Maximize2" class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>

          <!-- Run settings trigger + popover -->
          <div
            ref="settingsRoot"
            class="relative inline-flex shrink-0"
            @keydown.esc.stop="emit('close-settings')"
          >
            <!-- Trigger button: colored dot · Engine · Model ▾ [custom dot] -->
            <Button
              variant="ghost"
              size="sm"
              class="px-2.5 text-foreground/70 gap-1.5"
              :title="settingsTitle"
              :aria-label="isCustom ? settingsTitle + ' (' + t('run.sessionCustomized') + ')' : settingsTitle"
              aria-haspopup="dialog"
              :aria-expanded="settingsOpen"
              @click.stop="emit('toggle-settings')"
            >
              <!-- Engine color dot -->
              <span
                class="inline-block w-2 h-2 rounded-full shrink-0"
                :class="engine === 'codex' ? 'engine-dot--codex' : 'bg-primary'"
              />
              <span class="text-xs font-semibold shrink-0">{{ engineLabel }}</span>
              <span v-if="modelLabel" class="shrink-0 text-xs text-muted-foreground">· {{ modelLabel }}</span>
              <!-- Customized indicator -->
              <span
                v-if="isCustom"
                class="inline-block w-1.5 h-1.5 rounded-full shrink-0 bg-primary"
                :title="t('run.sessionCustomized')"
              />
              <ChevronDown
                class="h-3 w-3 shrink-0 text-muted-foreground transition-transform duration-200"
                :class="{ 'rotate-180': settingsOpen }"
                :stroke-width="2"
              />
            </Button>

            <!-- Settings popover -->
            <transition
              enter-active-class="transition duration-150 ease-out"
              enter-from-class="opacity-0 translate-y-1"
              leave-active-class="transition duration-100 ease-in"
              leave-to-class="opacity-0 translate-y-1"
            >
              <div
                v-if="settingsOpen"
                role="dialog"
                class="absolute bottom-full left-0 z-30 mb-2 w-80 max-w-[calc(100vw-2rem)] rounded-xl border border-border bg-popover p-3.5 shadow-lg shadow-black/20 @[30rem]/run:left-1/2 @[30rem]/run:-translate-x-1/2"
                :aria-label="t('run.runSettingsMenu')"
              >
                <div class="space-y-3.5">

                  <!-- Engine section -->
                  <div class="space-y-2">
                    <div class="text-2xs font-semibold uppercase tracking-wide text-muted-foreground">
                      {{ t('run.engineSetting') }}
                    </div>
                    <!-- Segmented control -->
                    <div
                      ref="engineGroupEl"
                      role="radiogroup"
                      :aria-label="t('run.engineSetting')"
                      class="grid grid-cols-2 bg-muted rounded-lg p-0.5 gap-0.5"
                      @keydown="onEngineKey($event)"
                    >
                      <button
                        v-for="eng in ['claude', 'codex']"
                        :key="eng"
                        role="radio"
                        :aria-checked="engine === eng"
                        :tabindex="engine === eng ? 0 : -1"
                        :disabled="engineLocked && engine !== eng"
                        class="flex items-center justify-center gap-1.5 rounded-md py-1.5 px-2 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:outline-primary focus-visible:outline-offset-1 cursor-pointer disabled:opacity-40 disabled:cursor-default"
                        :class="engine === eng
                          ? 'bg-card shadow-sm font-semibold text-foreground'
                          : 'text-muted-foreground hover:text-foreground'"
                        @click="!engineLocked && engine !== eng && emit('select-engine', eng)"
                      >
                        <span
                          class="inline-block w-1.5 h-1.5 rounded-full shrink-0"
                          :class="eng === 'codex' ? 'engine-dot--codex' : 'bg-primary'"
                        />
                        {{ eng === 'codex' ? 'Codex' : 'Claude' }}
                      </button>
                    </div>
                    <!-- Engine hint or handoff box -->
                    <p v-if="!engineLocked" class="text-2xs text-muted-foreground leading-snug">
                      {{ t('run.engineChangeHint') }}
                    </p>
                    <div
                      v-else-if="otherEngine"
                      class="flex items-center justify-between gap-2 rounded-lg border border-dashed border-border px-2.5 py-2 text-2xs"
                    >
                      <span class="text-muted-foreground">{{ t('run.engineHandoffHint', { engine: otherEngine }) }}</span>
                      <button
                        class="shrink-0 font-semibold text-primary hover:underline cursor-pointer"
                        @click="emit('switch-engine'); emit('close-settings')"
                      >
                        {{ t('run.switchToEngine', { engine: otherEngine }) }}
                      </button>
                    </div>
                  </div>

                  <!-- Model section -->
                  <div class="space-y-2">
                    <div class="flex items-baseline gap-2">
                      <span class="text-2xs font-semibold uppercase tracking-wide text-muted-foreground">
                        {{ t('run.modelSetting') }}
                      </span>
                      <span class="text-2xs text-muted-foreground/70">{{ t('run.modelAppliesNext') }}</span>
                    </div>
                    <div
                      role="radiogroup"
                      :aria-label="t('run.modelSetting')"
                      class="flex flex-wrap gap-1.5"
                    >
                      <!-- Default chip -->
                      <button
                        role="radio"
                        :aria-checked="modelPin === null"
                        class="rounded-full border px-2.5 py-1 text-2xs font-medium transition-colors cursor-pointer focus-visible:outline-2 focus-visible:outline-primary focus-visible:outline-offset-1"
                        :class="modelPin === null
                          ? 'bg-primary border-primary text-primary-foreground'
                          : 'border-border bg-card text-foreground hover:bg-muted'"
                        @click="emit('select-model', '')"
                      >
                        {{ t('run.modelChipDefault') }}<span
                          v-if="defaultModelLabel"
                          class="ml-1 opacity-75 text-[10px]"
                        >{{ defaultModelLabel }}</span>
                      </button>
                      <!-- Per-engine model chips -->
                      <button
                        v-for="opt in modelOptions"
                        :key="opt.value"
                        role="radio"
                        :aria-checked="modelPin === opt.value"
                        :title="opt.value"
                        class="rounded-full border px-2.5 py-1 text-2xs font-medium transition-colors cursor-pointer focus-visible:outline-2 focus-visible:outline-primary focus-visible:outline-offset-1"
                        :class="modelPin === opt.value
                          ? 'bg-primary border-primary text-primary-foreground'
                          : 'border-border bg-card text-foreground hover:bg-muted'"
                        @click="emit('select-model', opt.value)"
                      >
                        {{ opt.label }}
                      </button>
                    </div>
                  </div>

                  <!-- Permission section -->
                  <div class="space-y-2">
                    <div class="text-2xs font-semibold uppercase tracking-wide text-muted-foreground">
                      {{ t('run.permissionSetting') }}
                    </div>
                    <div
                      ref="permGroupEl"
                      role="radiogroup"
                      :aria-label="t('run.permissionSetting')"
                      class="flex flex-wrap gap-1.5"
                      @keydown="onPermKey($event)"
                    >
                      <button
                        v-for="(opt, i) in permissionOptions"
                        :key="opt.value"
                        role="radio"
                        :aria-checked="permissionMode === opt.value"
                        :tabindex="i === activePermIdx || (activePermIdx < 0 && i === 0) ? 0 : -1"
                        :disabled="sending || status === 'running'"
                        class="rounded-full border px-2.5 py-1 text-2xs font-medium transition-colors cursor-pointer focus-visible:outline-2 focus-visible:outline-primary focus-visible:outline-offset-1 disabled:opacity-40 disabled:cursor-default"
                        :class="permissionMode === opt.value
                          ? 'bg-primary border-primary text-primary-foreground'
                          : 'border-border bg-card text-foreground hover:bg-muted'"
                        @click="!sending && status !== 'running' && (permissionMode = opt.value)"
                      >
                        {{ permChipLabel(opt) }}
                      </button>
                    </div>
                  </div>

                  <!-- Footer -->
                  <div class="flex items-center justify-between border-t border-border pt-2.5 text-2xs">
                    <button
                      v-if="isCustom"
                      class="text-muted-foreground hover:text-foreground transition-colors cursor-pointer"
                      :title="t('run.resetToDefault')"
                      @click="emit('reset-settings')"
                    >
                      ↺ {{ t('run.resetToDefault') }}
                    </button>
                    <span v-else class="text-muted-foreground/60">{{ t('run.followingSettings') }}</span>
                    <button
                      class="text-muted-foreground hover:text-foreground transition-colors cursor-pointer"
                      :title="t('run.openSettingsTitle')"
                      @click="emit('open-settings')"
                    >
                      {{ t('run.openSettingsArrow') }}
                    </button>
                  </div>
                </div>
              </div>
            </transition>
          </div>

          <!-- Send <-> Stop: the button that appears fades in, its icon turning
               into place (`composer-swap`, chat-motion.css). -->
          <div class="ml-auto flex items-center gap-1.5 shrink-0">
            <Transition name="composer-swap" enter-active-class="composer-swap-enter-active composer-swap--stop">
            <Button
              v-if="status === 'running'"
              variant="destructive"
              class="shrink-0"
              :title="t('run.cancelRunningTurn')"
              @click="emit('cancel')"
            >
              <Square class="h-3.5 w-3.5" :stroke-width="2" fill="currentColor" />
              {{ t('run.cancel') }}
            </Button>
            </Transition>
            <Transition name="composer-swap" enter-active-class="composer-swap-enter-active composer-swap--send">
            <Button
              v-if="status !== 'running' || !primaryDisabled"
              class="shrink-0"
              :disabled="primaryDisabled"
              :title="status === 'running'
                ? t('run.sendMessageEnter')
                : status === 'fetched'
                  ? t('run.startRunEnter')
                  : chatEligible
                    ? t('run.resumeAndSend')
                    : t('run.rerunWithDefault')"
              @click="emit('primary')"
            >
              <component :is="sendIsRun ? Play : Send" class="h-3.5 w-3.5" :stroke-width="2" />
              {{ sendLabel }}
            </Button>
            </Transition>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
/* Codex engine color — a semantic token so "emerald" isn't scattered across the
 * template. Matches Tailwind's emerald-600 (light) / emerald-500 (dark). */
.engine-dot--codex {
  background-color: oklch(0.596 0.145 163.225);
}
:global(.dark) .engine-dot--codex {
  background-color: oklch(0.696 0.17 162.48);
}
</style>
