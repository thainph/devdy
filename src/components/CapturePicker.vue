<script setup lang="ts">
// "Insert Slack thread / note / todo" picker for the desktop composer: the
// props-only CapturePickerMenu fed from the desktop stores, warmed on mount when
// empty, refreshed each time it opens (and on a Slack change while open).
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { LinkTarget } from '@/lib/sessionLinks'
import { SLACK_THREADS_CHANGED, useSlackThreadsStore } from '@/stores/slackThreads'
import { useNotesStore } from '@/stores/notes'
import { useTodosStore } from '@/stores/todos'
import CapturePickerMenu from './CapturePickerMenu.vue'

defineProps<{
  /** The run's project: its items are listed first. */
  projectId?: string | null
  disabled?: boolean
}>()

const emit = defineEmits<{
  /** The reference text to insert into the composer. */
  insert: [text: string]
  /** The picked item (after `insert`). */
  picked: [target: LinkTarget]
}>()

const slack = useSlackThreadsStore()
const notes = useNotesStore()
const todos = useTodosStore()
const open = ref(false)
let unlisten: UnlistenFn[] = []

function onOpen(value: boolean) {
  open.value = value
  if (!value) return
  void slack.fetchList(null)
  void notes.fetchNotes()
  void todos.fetchTodos()
}

onMounted(async () => {
  // Warm the stores no screen has loaded yet, so the first open shows its rows
  // straight away instead of an empty menu that fills (and grows) a moment
  // later. Every open still refreshes them.
  if (!slack.threads.length) void slack.fetchList(null)
  if (!notes.notes.length) void notes.fetchNotes()
  if (!todos.todos.length) void todos.fetchTodos()
  try {
    unlisten.push(
      await listen(SLACK_THREADS_CHANGED, () => {
        if (open.value) void slack.fetchList(null)
      }),
    )
  } catch {
    /* running outside the Tauri shell */
  }
})

onBeforeUnmount(() => {
  unlisten.forEach((off) => off())
  unlisten = []
})
</script>

<template>
  <CapturePickerMenu
    :threads="slack.threads"
    :notes="notes.notes"
    :todos="todos.todos"
    :project-id="projectId"
    :disabled="disabled"
    @update:open="onOpen"
    @insert="(text) => emit('insert', text)"
    @picked="(target) => emit('picked', target)"
  />
</template>
