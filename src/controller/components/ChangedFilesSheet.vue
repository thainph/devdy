<script setup lang="ts">
/**
 * "Changed files" bottom sheet of a Remote Control session: every file the
 * session wrote (from its own Edit / Write / patch tool calls) with +/− counts;
 * a tap shows that file's edits as diffs ({@link DiffView}) and, when the Host
 * serves files, "Open file" for its current content.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronLeft, ChevronRight, FileText } from 'lucide-vue-next'
import DiffView from '@/components/DiffView.vue'
import type { SessionChange } from '@/lib/sessionChanges'

const props = defineProps<{
  changes: SessionChange[]
  /** The Host can open files (`file_read`). */
  canOpen: boolean
}>()
const emit = defineEmits<{ close: []; open: [path: string] }>()

const { t } = useI18n()

const selectedPath = ref<string | null>(null)
const selected = computed(() => props.changes.find((c) => c.path === selectedPath.value) ?? null)

const row =
  'flex w-full cursor-pointer items-center gap-2.5 px-3 py-2.5 border-b border-border/60 last:border-b-0 text-left'
</script>

<template>
  <div class="fixed inset-0 z-30 flex flex-col justify-end">
    <div class="ui-backdrop absolute inset-0 bg-black/50" @click="emit('close')" />
    <div
      class="ctl-sheet relative flex max-h-[85%] flex-col rounded-t-2xl border-t border-border bg-card pt-2.5 pb-[max(1rem,env(safe-area-inset-bottom))] shadow-2xl"
    >
      <div class="mx-auto mb-2 h-1.5 w-10 shrink-0 rounded-full bg-foreground/20" />

      <!-- One file: its edits -->
      <template v-if="selected">
        <div class="flex items-center gap-1.5 px-2 pb-2">
          <button
            type="button"
            class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-subtle-foreground hover:bg-accent hover:text-foreground cursor-pointer"
            :aria-label="t('controllerFiles.back')"
            @click="selectedPath = null"
          >
            <ChevronLeft class="h-4 w-4" :stroke-width="2" />
          </button>
          <div class="min-w-0 flex-1">
            <p class="truncate text-sm font-semibold font-mono">{{ selected.name }}</p>
            <p v-if="selected.dir" class="truncate text-2xs text-muted-foreground font-mono" dir="rtl">&lrm;{{ selected.dir }}</p>
          </div>
          <button
            v-if="canOpen"
            type="button"
            class="ui-btn inline-flex shrink-0 items-center gap-1 rounded-md border border-border px-2.5 py-1 text-xs font-medium hover:bg-accent cursor-pointer"
            @click="emit('open', selected.path)"
          >
            <FileText class="h-3.5 w-3.5" :stroke-width="2" /> {{ t('controllerFiles.openFile') }}
          </button>
        </div>
        <div class="min-h-0 overflow-auto px-3 pb-1 space-y-2">
          <DiffView v-for="(p, i) in selected.parts" :key="i" :before="p.before" :after="p.after" />
          <p v-if="!selected.parts.length" class="py-6 text-center text-sm text-subtle-foreground">
            {{ t('controllerFiles.noDiff') }}
          </p>
        </div>
      </template>

      <!-- The list -->
      <template v-else>
        <p class="px-4 pb-2 text-sm font-semibold">{{ t('controllerFiles.changedTitle', changes.length) }}</p>
        <div class="min-h-0 overflow-auto px-3 pb-1">
          <div class="ui-card overflow-hidden rounded-xl border border-border bg-card">
            <button v-for="c in changes" :key="c.path" type="button" :class="row" @click="selectedPath = c.path">
              <span class="min-w-0 flex-1">
                <span class="block truncate text-sm font-medium font-mono">{{ c.name }}</span>
                <span v-if="c.dir" class="block truncate text-2xs text-muted-foreground font-mono" dir="rtl">&lrm;{{ c.dir }}</span>
              </span>
              <span class="shrink-0 text-xs font-mono tabular-nums">
                <span class="text-success">+{{ c.added }}</span>
                <span class="ml-1 text-destructive">−{{ c.removed }}</span>
              </span>
              <ChevronRight class="h-4 w-4 shrink-0 text-subtle-foreground" :stroke-width="2" />
            </button>
          </div>
          <p class="px-1 pt-2 text-2xs text-subtle-foreground">{{ t('controllerFiles.fromStream') }}</p>
        </div>
      </template>
    </div>
  </div>
</template>
