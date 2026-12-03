<script setup lang="ts">
/**
 * One note, read-only (mockup P22): title, project chip, "edited X ago" chip
 * and the body rendered as Markdown (the same renderer as the todo detail).
 * "Edit" in the header opens the editor; "⋯" holds Delete, confirmed in a
 * sheet. The list only has previews, so the note is fetched in full
 * (`note_get`) with a spinner meanwhile. Full height like the editors.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronLeft, Loader2, Pencil, X } from 'lucide-vue-next'
import { Banner, Button } from '@/components/ui'
import { relativeAge } from '@/lib/itemText'
import { noteDisplayTitle } from '@/lib/remoteTodos'
import { useViewportShellStyle } from '../composables/useViewport'
import ControllerHeader from './ControllerHeader.vue'
import EditorConfirmSheet from './EditorConfirmSheet.vue'
import EditorHeaderActions from './EditorHeaderActions.vue'
import HeaderButton from './HeaderButton.vue'
import MarkdownBody from './MarkdownBody.vue'
import type { NoteInfo, ProjectInfo } from '../protocol'

const props = defineProps<{
  /** null while it loads (or when the load failed). */
  note: NoteInfo | null
  /** Fetching the note failed (refused / no answer). */
  failed: boolean
  projects: ProjectInfo[]
  busy: boolean
  error: string | null
  renderText: (md: string) => string
  remove: (id: string) => Promise<boolean>
}>()

const emit = defineEmits<{
  back: []
  edit: []
  retry: []
  /** Deleted on the Host. */
  deleted: []
  'clear-error': []
}>()

const { t } = useI18n()
const shellStyle = useViewportShellStyle()

const title = computed(() =>
  props.note ? noteDisplayTitle(props.note) || t('controller.notes.untitled') : '',
)
const project = computed(() =>
  props.note?.project_id ? props.projects.find((p) => p.id === props.note!.project_id)?.name ?? null : null,
)
/** The body without a leading "# Title" that only repeats the heading. */
const body = computed(() => {
  const n = props.note
  if (!n) return ''
  const lines = n.content.replace(/^\s*\n/, '').split('\n')
  const first = lines[0]?.match(/^#{1,6}\s+(.*)$/)?.[1]?.trim()
  return first && first === title.value.trim() ? lines.slice(1).join('\n').trim() : n.content.trim()
})

/** "Edited 2h ago" ("Edited just now" under a minute). */
const edited = computed(() => {
  const at = props.note ? Date.parse(props.note.updated_at) : Number.NaN
  if (Number.isNaN(at)) return null
  if (Date.now() - at < 60_000) return t('controller.notes.editedJustNow')
  return t('controller.notes.editedAgo', { age: relativeAge(props.note!.updated_at) })
})

const confirmingDelete = ref(false)
async function onDelete(): Promise<void> {
  if (!props.note || props.busy) return
  const ok = await props.remove(props.note.id)
  confirmingDelete.value = false
  if (ok) emit('deleted')
}

const CHIP = 'inline-flex h-7 items-center rounded-full border border-border px-2.5 text-xs text-muted-foreground'
</script>

<template>
  <div class="app-shell relative flex min-h-0 flex-col bg-background text-foreground" :style="shellStyle">
    <ControllerHeader :title="t('controller.notes.title')">
      <template #leading>
        <HeaderButton class="-ml-1.5" :label="t('controller.data.back')" @click="emit('back')">
          <ChevronLeft class="h-5 w-5" :stroke-width="2" />
        </HeaderButton>
      </template>
      <template v-if="note">
        <Button variant="outline" size="sm" class="h-9 px-3" :disabled="busy" @click="emit('edit')">
          <Pencil class="h-3.5 w-3.5" :stroke-width="2" />
          {{ t('controller.notes.edit') }}
        </Button>
        <EditorHeaderActions
          no-save
          :saving="busy"
          :delete-label="t('controller.notes.delete')"
          @delete="confirmingDelete = true"
        />
      </template>
    </ControllerHeader>

    <Banner v-if="error" tone="destructive" class="shrink-0 gap-2 rounded-none border-x-0 border-t-0 px-3 py-2 text-xs">
      {{ error }}
      <template #actions>
        <button
          class="shrink-0 cursor-pointer text-destructive"
          :title="t('controller.data.dismiss')"
          :aria-label="t('controller.data.dismiss')"
          @click="emit('clear-error')"
        >
          <X class="h-3.5 w-3.5" :stroke-width="2" />
        </button>
      </template>
    </Banner>

    <main class="flex-1 min-h-0 overflow-auto pt-3 pb-[max(1rem,env(safe-area-inset-bottom))]">
      <div v-if="!note && failed" class="flex flex-col items-center gap-3 py-10 text-sm text-subtle-foreground">
        {{ t('controller.data.loadFailed') }}
        <Button variant="outline" size="sm" @click="emit('retry')">{{ t('controller.data.retry') }}</Button>
      </div>
      <p v-else-if="!note" class="flex items-center justify-center gap-2 py-10 text-sm text-subtle-foreground">
        <Loader2 class="h-4 w-4 animate-spin" :stroke-width="2" /> {{ t('controller.data.loading') }}
      </p>
      <template v-else>
        <h2 class="px-4 pb-2 text-lg font-semibold leading-snug break-words">{{ title }}</h2>
        <div class="flex flex-wrap gap-1.5 px-4 pb-3">
          <span v-if="project" :class="CHIP">{{ project }}</span>
          <span v-if="edited" :class="CHIP">{{ edited }}</span>
        </div>
        <div class="border-t border-border/60 px-4 pt-3">
          <MarkdownBody v-if="body" :source="body" :render-text="renderText" />
          <p v-else class="text-sm text-subtle-foreground">{{ t('controller.notes.emptyBody') }}</p>
        </div>
      </template>
    </main>

    <EditorConfirmSheet
      :open="confirmingDelete"
      :title="t('controller.notes.deleteTitle')"
      :body="t('controller.notes.deleteBody', { title })"
      :confirm-label="t('controller.notes.delete')"
      :cancel-label="t('controller.data.cancel')"
      :busy="busy"
      trash
      @confirm="onDelete"
      @cancel="confirmingDelete = false"
    />
  </div>
</template>
