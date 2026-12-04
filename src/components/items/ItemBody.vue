<script setup lang="ts">
// Body of the Notes / Todos window's detail pane: the item as it reads (its
// markdown) or, while `editing`, its inline editor — a note's title + body, a
// todo's text — plus the save itself. The project (and a todo's deadline) are
// picked in the header (ItemHeader).
//
// ⌘/Ctrl+Enter saves, Esc cancels (both only inside the fields). The host
// drives it through `editing` and the exposed `save()` / `reset()` / `focus()`.
//
// Markdown links never navigate the webview (useMarkdownLinks).
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Input, Textarea } from '@/components/ui'
import { useMarkdown } from '@/lib/markdown'
import { useToast } from '@/composables/useToast'
import { usePlatform } from '@/lib/platform'
import type { Note } from '@/stores/notes'
import type { Todo } from '@/stores/todos'

const props = defineProps<{
  kind: 'note' | 'todo'
  item: Note | Todo
  /** false renders the item as it reads; true renders the fields. */
  editing: boolean
  /** Save callback: returns null on success, or an error string. */
  saveFn: (title: string, content: string) => Promise<string | null>
  /** Override link-click handling; absent = default platform behaviour. */
  onBodyLinkClick?: (e: MouseEvent) => void
}>()

const emit = defineEmits<{
  /** Written to the DB; the host leaves editing and broadcasts. */
  saved: []
  /** Esc inside the fields. */
  cancel: []
}>()

const { t } = useI18n()
const { toast } = useToast()
const platform = usePlatform()
const { renderText, loadMarkdown } = useMarkdown()

const isNote = computed(() => props.kind === 'note')

// What is stored — the yardstick for `dirty` and `reset`.
const storedTitle = computed(() => (isNote.value ? (props.item as Note).title : ''))
const storedContent = computed(() =>
  isNote.value ? (props.item as Note).content : (props.item as Todo).text,
)
const done = computed(() => !isNote.value && (props.item as Todo).done)

// Draft fields: `title` is note-only; `content` is the note body / todo text.
const title = ref('')
const content = ref('')
const saving = ref(false)
const titleRef = ref<InstanceType<typeof Input> | null>(null)
const contentRef = ref<InstanceType<typeof Textarea> | null>(null)

const dirty = computed(
  () => title.value !== storedTitle.value || content.value !== storedContent.value,
)

// A note may lose its title or its body, but not both; a todo must keep text —
// saving it empty would delete the row (see the todos store), and Delete is the
// only thing allowed to do that.
const canSave = computed(() =>
  isNote.value ? !!(title.value.trim() || content.value.trim()) : content.value.trim().length > 0,
)

/** Reload the fields from what is stored, dropping unsaved edits. */
function reset() {
  title.value = storedTitle.value
  content.value = storedContent.value
}

function focus() {
  nextTick(() => {
    // With a title already there, the body is where the user wants to land.
    const el = isNote.value && !title.value ? titleRef.value?.$el : contentRef.value?.$el
    ;(el as HTMLElement | undefined)?.focus()
  })
}

async function save() {
  if (!canSave.value || saving.value) return
  if (!dirty.value) {
    emit('saved')
    return
  }
  saving.value = true
  try {
    const err = await props.saveFn(title.value, content.value)
    if (err) {
      toast.error(t('item.saveFailed', { error: err }))
      return
    }
    emit('saved')
  } finally {
    saving.value = false
  }
}

function onKeydown(e: KeyboardEvent) {
  if (e.isComposing || e.keyCode === 229) return
  if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
    e.preventDefault()
    void save()
  } else if (e.key === 'Escape') {
    e.preventDefault()
    emit('cancel')
  }
}

function handleLinkClick(e: MouseEvent) {
  if (props.onBodyLinkClick) {
    props.onBodyLinkClick(e)
    return
  }
  const anchor = (e.target as HTMLElement).closest('a') as HTMLAnchorElement | null
  if (!anchor) return
  e.preventDefault()
  const href = anchor.getAttribute('href') ?? ''
  if (/^(https?:|mailto:)/i.test(href)) platform.openExternal(href)
}

// Another item starts clean; entering the fields starts from what is stored.
watch(() => props.item.id, reset, { immediate: true })
watch(
  () => props.editing,
  (on) => {
    if (on) {
      reset()
      focus()
    }
  },
)

onMounted(loadMarkdown)

/** The unsaved fields as markdown (a note's title as its heading). */
function draftText(): string {
  return title.value.trim() ? `# ${title.value.trim()}\n\n${content.value}` : content.value
}

defineExpose({ canSave, dirty, saving, save, reset, focus, draftText })
</script>

<template>
  <!-- Editing: the fields fill the pane. -->
  <div v-if="editing" class="flex min-h-0 flex-1 flex-col px-5 py-4">
    <Input
      v-if="isNote"
      ref="titleRef"
      v-model="title"
      class="mb-2 shrink-0 font-medium"
      :aria-label="t('item.titlePlaceholder')"
      :placeholder="t('item.titlePlaceholder')"
      @keydown="onKeydown"
    />
    <Textarea
      ref="contentRef"
      v-model="content"
      class="min-h-[8rem] flex-1 resize-none font-mono leading-relaxed"
      :aria-label="isNote ? t('item.notePlaceholder') : t('item.todoPlaceholder')"
      :placeholder="isNote ? t('item.notePlaceholder') : t('item.todoPlaceholder')"
      @keydown="onKeydown"
    />
    <p class="mt-2 shrink-0 text-meta text-muted-foreground">
      {{ t('item.hint', { save: '⌘/Ctrl+Enter', esc: 'Esc' }) }}
    </p>
  </div>

  <!-- Reading: the markdown. -->
  <div v-else class="min-h-0 flex-1 overflow-y-auto px-5 py-4">
    <!-- Delegated: only <a> clicks are handled, and Enter on a focused link fires click. -->
    <!-- eslint-disable-next-line vuejs-accessibility/click-events-have-key-events, vuejs-accessibility/no-static-element-interactions -->
    <div
      v-if="storedContent.trim()"
      class="markdown-output text-sm"
      :class="done ? 'opacity-60 line-through decoration-muted-foreground/60' : ''"
      @click="handleLinkClick"
      v-html="renderText(storedContent)"
    />
    <p v-else class="text-sm italic text-muted-foreground">{{ t('item.empty') }}</p>
  </div>
</template>
