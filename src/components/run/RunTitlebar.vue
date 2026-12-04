<script setup lang="ts">
// The conversation's title row: the current session's title and which repo /
// PR it is about. Fixed h-8 (= the rail tab bar's height) so it never grows
// when its controls appear. While History is out of sight (narrow pane, or
// hidden) its toggle replaces the icon, with an orange dot while a session waits.
import { useI18n } from 'vue-i18n'
import { FileText, History, MessageSquare } from 'lucide-vue-next'
import { Button } from '@/components/ui'

defineProps<{
  /** The session's title (null: "no run selected"). */
  title: string | null
  refText?: string | null
  /** History is not docked beside the chat: show its toggle. */
  historyToggle?: boolean
  historyOpen?: boolean
  /** Some session waits on the user (dot on the toggle). */
  anyWaiting?: boolean
  /** An issue / PR run: its fetched Content can open as a column. */
  canToggleContent?: boolean
  contentVisible?: boolean
}>()

const emit = defineEmits<{
  'toggle-history': []
  'toggle-content': []
}>()

const { t } = useI18n()
</script>

<template>
  <div class="run-titlebar bg-card border-b border-border shrink-0">
    <div class="flex items-center gap-2 px-3 h-8 min-w-0">
      <Button
        v-if="historyToggle"
        variant="ghost"
        size="icon-xs"
        class="relative -ml-1.5 shrink-0"
        data-list-peek
        :aria-pressed="historyOpen"
        :aria-expanded="historyOpen"
        :title="anyWaiting && !historyOpen ? t('run.historyToggleWaiting') : t('run.historyToggle')"
        :aria-label="anyWaiting && !historyOpen ? t('run.historyToggleWaiting') : t('run.historyToggle')"
        @click="emit('toggle-history')"
      >
        <History class="h-3.5 w-3.5" :stroke-width="1.75" />
        <span
          v-if="anyWaiting && !historyOpen"
          class="absolute right-0.5 top-0.5 h-[7px] w-[7px] rounded-full bg-warning ring-2 ring-card"
          aria-hidden="true"
        />
      </Button>
      <MessageSquare v-else class="h-3.5 w-3.5 text-subtle-foreground shrink-0" :stroke-width="1.5" />
      <span class="text-xs font-medium text-foreground/90 truncate">
        {{ title ?? t('run.noRunSelected') }}
      </span>
      <!-- Which repo / PR / author this run is about. -->
      <span
        v-if="refText"
        class="hidden shrink-0 max-w-[45%] truncate font-mono text-meta text-muted-foreground @[30rem]/run:inline"
        :title="refText ?? undefined"
      >
        {{ refText }}
      </span>
      <div class="ml-auto flex items-center gap-1.5 shrink-0">
        <!-- Issue / PR runs only: opens the fetched Content as a left split
             column. Sessions have no Content to show. -->
        <button
          v-if="canToggleContent"
          type="button"
          class="flex items-center gap-1 rounded h-6 px-1.5 text-meta font-medium transition-colors cursor-pointer"
          :class="contentVisible ? 'bg-primary/15 text-primary' : 'text-subtle-foreground hover:text-foreground/80 hover:bg-accent/60'"
          :title="t('run.toggleContentPanel')"
          :aria-label="t('run.toggleContentPanel')"
          :aria-pressed="contentVisible"
          @click="emit('toggle-content')"
        >
          <FileText class="h-3.5 w-3.5" :stroke-width="1.75" />
          <span class="hidden @[30rem]/run:inline">{{ t('run.content') }}</span>
        </button>
      </div>
    </div>
  </div>
</template>
