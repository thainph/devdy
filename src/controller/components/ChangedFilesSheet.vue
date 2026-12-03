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
import ControllerSheet from './ControllerSheet.vue'
import HeaderButton from './HeaderButton.vue'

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
  'flex min-h-13 w-full cursor-pointer items-center gap-2.5 px-3 py-2 border-b border-border/60 last:border-b-0 text-left'
</script>

<template>
  <ControllerSheet
    :title="selected ? undefined : t('controllerFiles.changedTitle', changes.length)"
    :label="selected?.name"
    :back="false"
    @close="emit('close')"
  >
    <!-- One file: back + its name in the header -->
    <template v-if="selected" #header>
      <HeaderButton class="-ml-3" :label="t('controllerFiles.back')" @click="selectedPath = null">
        <ChevronLeft class="h-5 w-5" :stroke-width="2" />
      </HeaderButton>
      <div class="min-w-0 flex-1">
        <p class="truncate text-sm font-semibold font-mono">{{ selected.name }}</p>
        <p v-if="selected.dir" class="truncate text-2xs text-muted-foreground font-mono" dir="rtl">&lrm;{{ selected.dir }}</p>
      </div>
      <button
        v-if="canOpen"
        type="button"
        class="ui-btn relative inline-flex h-8 shrink-0 items-center gap-1 rounded-md border border-border px-2.5 text-xs font-medium hover:bg-accent cursor-pointer before:absolute before:-inset-y-1.5 before:inset-x-0"
        @click="emit('open', selected.path)"
      >
        <FileText class="h-3.5 w-3.5" :stroke-width="2" /> {{ t('controllerFiles.openFile') }}
      </button>
    </template>

    <!-- One file: its edits -->
    <div v-if="selected" class="space-y-2 px-3 pb-1">
      <DiffView v-for="(p, i) in selected.parts" :key="i" :before="p.before" :after="p.after" />
      <p v-if="!selected.parts.length" class="py-6 text-center text-sm text-subtle-foreground">
        {{ t('controllerFiles.noDiff') }}
      </p>
    </div>

    <!-- The list -->
    <div v-else class="px-3 pb-1">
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
  </ControllerSheet>
</template>
