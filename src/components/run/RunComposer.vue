<script setup lang="ts">
// The session screen's composer: the prompt input on top, run controls in the
// footer below. Presentational — the container owns the text, the palettes'
// state, the attachments and what Send / Cancel do. Slots:
//   banner — liveness notices above the input (desktop: RunAttentionBanner);
//   usage  — the context / plan-usage row (ContextMeter, BudgetBadge / quota);
//   tools  — extra footer pickers after the attach button (saved prompts, …).
import { ref, type Component } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  ArrowLeftRight, ChevronDown, FileText, FolderClosed, Maximize2, Minimize2, Paperclip, Pin, Play, Send,
  Settings, ShieldQuestion, Sparkles, Square, X,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import AppSelect from '@/components/AppSelect.vue'
import type { RunMentionItem, RunPendingFile, RunPendingImage } from './types'

/** An AppSelect option. */
export interface RunSelectOption {
  value: string
  label: string
  description?: string
  header?: boolean
}

defineProps<{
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
  // Run settings menu: model · permission mode.
  engineIcon: Component
  engineLabel: string
  modelLabel: string
  settingsTitle: string
  settingsOpen: boolean
  model: string
  modelOptions: RunSelectOption[]
  /** True when the model is pinned on this session (shows 📌 badge + unpin button). */
  modelPinned?: boolean
  showAccountSelect?: boolean
  account?: string
  accountOptions?: RunSelectOption[]
  accountDisabled?: boolean
  accountTitle?: string
  permissionOptions: RunSelectOption[]
  /** When set, a "Switch to {engine}" button appears in the settings popover. */
  otherEngine?: string | null
  /** Disable the model picker independently of the run status. */
  modelDisabled?: boolean
  /** The attach button's tooltip (the Remote web adds its size limits);
   * unset: the desktop's. */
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
  'select-account': [value: string]
  'open-settings': []
  'switch-engine': []
  cancel: []
  primary: []
}>()

const { t } = useI18n()

const textareaEl = ref<HTMLTextAreaElement | null>(null)
const settingsRoot = ref<HTMLElement | null>(null)
defineExpose({ textareaEl, settingsRoot })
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

      <!-- Usage row: this run's context window on the left, the account
           plan-usage chips filling the width that used to sit empty.
           Both parts self-hide, so the row collapses when there is
           nothing to report. -->
      <div class="flex flex-wrap items-center gap-x-2 gap-y-1 px-1 pb-1.5 min-w-0">
        <slot name="usage" />
      </div>

      <!-- Prompt input card: textarea on top, controls toolbar below -->
      <div class="run-composer-input relative rounded-lg border border-border bg-background focus-within:ring-1 focus-within:ring-ring transition-colors">
        <!-- Drag-and-drop hint: shown while an OS file is dragged over the window -->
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

        <!-- Footer toolbar: attachments/actions plus compact run settings menu -->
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
          <div
            ref="settingsRoot"
            class="relative inline-flex shrink-0"
            @keydown.esc.stop="emit('close-settings')"
          >
            <Button
              variant="ghost"
              size="sm"
              class="px-2.5 text-foreground/70"
              :title="settingsTitle"
              :aria-label="settingsTitle"
              aria-haspopup="dialog"
              :aria-expanded="settingsOpen"
              @click.stop="emit('toggle-settings')"
            >
              <component :is="engineIcon" class="h-3.5 w-3.5 shrink-0" :stroke-width="1.75" />
              <span class="text-xs font-medium shrink-0">{{ engineLabel }}</span>
              <span
                v-if="modelLabel"
                class="max-w-[9rem] truncate font-mono text-2xs text-muted-foreground"
                :title="modelLabel"
              >· {{ modelLabel }}</span>
              <ChevronDown
                class="h-3 w-3 shrink-0 text-muted-foreground transition-transform duration-200"
                :class="{ 'rotate-180': settingsOpen }"
                :stroke-width="2"
              />
            </Button>
            <transition
              enter-active-class="transition duration-150 ease-out"
              enter-from-class="opacity-0 translate-y-1"
              leave-active-class="transition duration-100 ease-in"
              leave-to-class="opacity-0 translate-y-1"
            >
              <div
                v-if="settingsOpen"
                role="dialog"
                class="absolute bottom-full left-0 z-30 mb-2 w-72 max-w-[calc(100vw-2rem)] rounded-md border border-border bg-popover p-3 shadow-lg shadow-black/20 @[30rem]/run:left-1/2 @[30rem]/run:-translate-x-1/2"
                :aria-label="t('run.runSettingsMenu')"
              >
                <div class="space-y-3">
                  <div class="space-y-1.5">
                    <div class="flex items-center gap-1.5 text-2xs font-medium uppercase text-muted-foreground">
                      <Sparkles class="h-3 w-3 shrink-0" :stroke-width="1.5" />
                      <span>{{ t('run.modelSetting') }}</span>
                      <span v-if="modelPinned" class="ml-auto flex items-center gap-1 text-primary/80">
                        <Pin class="h-2.5 w-2.5" :stroke-width="2" />
                        <button
                          class="text-2xs text-primary hover:underline cursor-pointer"
                          :title="t('run.modelUnpinTitle')"
                          @click="emit('select-model', '')"
                        >{{ t('run.modelUnpin') }}</button>
                      </span>
                    </div>
                    <AppSelect
                      :model-value="model"
                      size="sm"
                      :options="modelOptions"
                      :disabled="status === 'running' || modelDisabled"
                      class="w-full"
                      :title="t('run.modelTitle')"
                      @update:model-value="emit('select-model', $event)"
                    >
                      <template #leading>
                        <Sparkles class="h-3 w-3 text-muted-foreground shrink-0" :stroke-width="1.5" />
                      </template>
                    </AppSelect>
                  </div>
                  <div class="space-y-1.5">
                    <div class="flex items-center gap-1.5 text-2xs font-medium uppercase text-muted-foreground">
                      <ShieldQuestion class="h-3 w-3 shrink-0" :stroke-width="1.5" />
                      <span>{{ t('run.permissionSetting') }}</span>
                    </div>
                    <AppSelect
                      v-model="permissionMode"
                      size="sm"
                      :options="permissionOptions"
                      :disabled="status === 'running'"
                      class="w-full"
                      :title="t('run.permissionModeTitle')"
                    >
                      <template #leading>
                        <span class="text-2xs font-mono text-muted-foreground shrink-0">{{ t('run.perm') }}</span>
                      </template>
                    </AppSelect>
                  </div>
                  <button
                    class="flex w-full items-center gap-1 text-2xs text-muted-foreground hover:text-foreground transition-colors cursor-pointer pt-1"
                    :title="t('run.openSettingsTitle')"
                    @click="emit('open-settings')"
                  >
                    <Settings class="h-3 w-3 shrink-0" :stroke-width="1.5" />
                    {{ t('run.openSettings') }}
                  </button>
                  <button
                    v-if="otherEngine"
                    class="flex w-full items-center gap-1 text-2xs text-muted-foreground hover:text-foreground transition-colors cursor-pointer pt-0.5"
                    :title="t('run.switchToEngine', { engine: otherEngine })"
                    @click="emit('switch-engine'); emit('close-settings')"
                  >
                    <ArrowLeftRight class="h-3 w-3 shrink-0" :stroke-width="1.5" />
                    {{ t('run.switchToEngine', { engine: otherEngine }) }}
                  </button>
                </div>
              </div>
            </transition>
          </div>

          <div class="ml-auto flex items-center gap-1.5 shrink-0">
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
            <!-- While running, Cancel is the only action unless there is a
                 follow-up typed — a disabled Send next to it is just noise. -->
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
          </div>
        </div>
      </div>
    </div>
  </div>
</template>
