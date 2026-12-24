<script setup lang="ts">
// One row of the session screen's History list (desktop RunView and the web
// RunPane). Row layout follows the list density, in the Dashboard History's
// language: a kind tile on the left, the status dot + relative time on the
// right, unread = a bar + bold name.
//   comfortable = name · ref/workers · account · model · exact time,
//   compact     = name · ref/workers · account (model in the tooltip),
//   dense       = one line; the rest lives in the row tooltip.
// Actions: right-click (or Menu / Shift+F10) emits `menu`.
import type { ComponentPublicInstance } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  Check, GitBranch, GripVertical, MessageCircleQuestion, Pencil, Pin, Shield, ShieldQuestion, X,
} from 'lucide-vue-next'
import { Button } from '@/components/ui'
import SessionKindTile from '@/components/dashboard/SessionKindTile.vue'
import type { RunDot, RunHistoryDensity, RunHistoryRowView } from './types'

defineProps<{
  row: RunHistoryRowView
  density: RunHistoryDensity
  /** The session on screen. */
  selected: boolean
  /** Its right-click menu is open (and it is not the selected row). */
  menuOpen?: boolean
  /** Inline rename over the row title. */
  renaming?: boolean
  /** Ref callback for the rename input (the container focuses it). */
  renameInputRef?: (el: Element | ComponentPublicInstance | null) => void
  /** Show a drag handle on hover (the rail lets rows be dragged). */
  grip?: boolean
}>()

const renameDraft = defineModel<string>('renameDraft', { default: '' })

const emit = defineEmits<{
  select: []
  menu: [e: MouseEvent]
  'rename-commit': []
  'rename-cancel': []
}>()

const { t } = useI18n()

const RUN_DOT: Record<RunDot, string> = {
  running: 'bg-success',
  // Idle (turn finished) stays neutral so only a live run reads as green.
  done: 'bg-muted-foreground/45',
  failed: 'bg-destructive',
  cancelled: 'bg-warning',
  interrupted: 'bg-warning ring-2 ring-warning/30',
  draft: 'border-[1.5px] border-muted-foreground/60',
}
</script>

<template>
  <div
    :data-run-id="row.id"
    class="run-history-row group relative border-b border-border/30 transition-colors hover:bg-accent/40 focus-within:bg-accent/40"
    :class="{ 'is-selected bg-accent/60': selected, 'is-menu bg-accent/40': menuOpen && !selected }"
  >
    <!-- Selected indicator bar -->
    <span
      v-if="selected"
      class="run-history-bar absolute left-0 inset-y-0 w-0.5 bg-primary"
    />
    <!-- Drag affordance: the whole row drags; the handle only shows it can. -->
    <span
      v-if="grip"
      class="run-history-grip pointer-events-none absolute left-0 inset-y-0 z-10 flex w-3 items-center justify-center text-muted-foreground opacity-0 transition-opacity group-hover:opacity-70"
      :title="t('run.dragToReorder')"
      aria-hidden="true"
    >
      <GripVertical class="h-3 w-3" :stroke-width="2" />
    </span>
    <button
      class="relative flex w-full min-w-0 cursor-pointer items-center text-left rounded-sm focus:outline-none focus-visible:ring-1 focus-visible:ring-ring focus-visible:ring-inset"
      :class="density === 'comfortable' ? 'gap-3 py-3.5 pl-3 pr-3' : density === 'compact' ? 'gap-2.5 py-2.5 pl-3 pr-3' : 'gap-2 py-1.5 pl-3 pr-3'"
      :title="density === 'dense' ? row.denseTooltip : [row.label, row.statusTitle, row.accountModelLine].filter(Boolean).join(' · ')"
      @click="emit('select')"
      @contextmenu.prevent="emit('menu', $event)"
    >
      <span v-if="row.unread" class="absolute inset-y-2 left-[3px] w-[3px] rounded-full bg-primary" aria-hidden="true" />
      <SessionKindTile
        :kind="row.kind"
        :size="density === 'comfortable' ? 'lg' : density === 'compact' ? 'md' : 'xs'"
      />
      <span class="flex min-w-0 flex-1 flex-col gap-[3px]">
        <!-- Name · pin / protect / worktree markers -->
        <span class="flex min-w-0 items-center gap-1">
          <span
            class="min-w-0 truncate leading-tight text-foreground"
            :class="[density === 'dense' ? 'text-xs' : 'text-body', row.unread ? 'font-semibold' : 'font-medium']"
          >{{ row.label }}</span>
          <Pin v-if="row.pinned" class="h-3 w-3 shrink-0 text-primary" :stroke-width="2" :aria-label="t('run.pinned')" />
          <Shield v-if="row.protected" class="h-3 w-3 shrink-0 text-success" :stroke-width="2" :aria-label="t('run.protected')" />
          <Shield
            v-else-if="row.protectedByConductor"
            class="h-3 w-3 shrink-0 text-success/50"
            :stroke-width="2"
            :aria-label="t('run.protectedByConductor')"
            :title="t('run.protectedByConductor')"
          />
          <GitBranch
            v-if="row.worktreeBranch"
            class="h-3 w-3 shrink-0 text-muted-foreground"
            :stroke-width="1.75"
            :aria-label="t('run.inWorktree', { branch: row.worktreeBranch })"
          />
        </span>
        <!-- Second line (not dense): owner/repo #N or N workers · account (· model when comfortable) -->
        <span
          v-if="density !== 'dense'"
          class="flex min-w-0 items-center gap-[5px] text-meta leading-tight text-muted-foreground"
          :class="{ invisible: !row.started && !row.refText }"
        >
          <span v-if="row.refText" class="min-w-0 truncate font-mono text-caption">{{ row.refText }}</span>
          <span v-else-if="row.workerCount" class="shrink-0">{{ t('dashboard.history.workers', { n: row.workerCount }, row.workerCount) }}</span>
          <template v-if="row.started && row.accountText">
            <span v-if="row.refText || row.workerCount" class="opacity-45" aria-hidden="true">·</span>
            <span class="min-w-0 truncate">{{ row.accountText }}</span>
          </template>
          <template v-if="density === 'comfortable' && row.started && row.modelShort">
            <span class="opacity-45" aria-hidden="true">·</span>
            <span class="min-w-0 truncate font-mono text-caption">{{ row.modelShort }}</span>
          </template>
          <template v-if="!row.refText && !row.workerCount && !(row.started && row.accountText)">&nbsp;</template>
        </span>
        <span
          v-if="density === 'comfortable'"
          class="font-mono text-2xs text-muted-foreground"
          :title="t('run.lastActivity')"
        >{{ row.timestamp }}</span>
      </span>
      <!-- Status: waiting-for-you marker, dot, relative time -->
      <span
        class="flex shrink-0 items-center gap-1.5"
        :class="density === 'dense' ? '' : 'flex-col-reverse items-end self-start pt-0.5'"
      >
        <span class="flex items-center gap-1.5">
          <!-- Waiting for a permission / question answer. -->
          <span
            v-if="row.pending"
            class="relative flex h-4 w-4 shrink-0 items-center justify-center text-warning"
            :title="row.pending === 'question' ? t('run.waitingForAnswer') : t('run.waitingForPermission')"
          >
            <span class="absolute inset-0 animate-ping rounded-full bg-warning/30 motion-reduce:animate-none" />
            <component
              :is="row.pending === 'question' ? MessageCircleQuestion : ShieldQuestion"
              class="relative h-3.5 w-3.5"
              :stroke-width="2"
            />
          </span>
          <span class="relative flex h-2 w-2 shrink-0" :title="row.statusTitle">
            <span
              v-if="row.dot === 'running'"
              class="absolute inline-flex h-full w-full animate-ping rounded-full bg-success opacity-60 motion-reduce:animate-none"
            />
            <span class="relative inline-flex h-2 w-2 rounded-full" :class="RUN_DOT[row.dot]" />
          </span>
        </span>
        <span
          class="whitespace-nowrap tabular-nums"
          :class="[
            density === 'dense' ? 'font-mono text-2xs' : 'text-caption',
            row.unread ? 'font-semibold text-primary' : 'text-muted-foreground',
          ]"
          :title="row.timestamp"
        >{{ density === 'dense' ? row.relativeTime : row.ago }}</span>
      </span>
    </button>

    <!-- Inline rename: overlays the row title while editing. -->
    <div
      v-if="renaming"
      class="absolute inset-0 z-20 flex items-center gap-2 px-3 bg-card"
      @click.stop
    >
      <Pencil class="h-3.5 w-3.5 shrink-0 text-muted-foreground" :stroke-width="1.75" />
      <input
        :ref="renameInputRef"
        v-model="renameDraft"
        type="text"
        class="flex-1 min-w-0 bg-transparent text-body font-medium leading-tight outline-none border-b border-primary/60 pb-0.5"
        :placeholder="t('run.runNamePlaceholder')"
        @keyup.enter="emit('rename-commit')"
        @keyup.esc="emit('rename-cancel')"
        @blur="emit('rename-commit')"
      />
      <Button variant="ghost" size="icon-sm" :aria-label="t('run.saveName')" :title="t('common.save')" @mousedown.prevent @click.stop="emit('rename-commit')">
        <Check class="h-3.5 w-3.5" :stroke-width="2" />
      </Button>
      <Button variant="ghost" size="icon-sm" :aria-label="t('run.cancelRename')" :title="t('common.cancel')" @mousedown.prevent @click.stop="emit('rename-cancel')">
        <X class="h-3.5 w-3.5" :stroke-width="2" />
      </Button>
    </div>
  </div>
</template>
