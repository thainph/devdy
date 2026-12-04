<script setup lang="ts">
// Todos / Notes pane. The body is keyed by kind: its list-pane key, filters and
// selection belong to one kind, so a surface switching kind gets a fresh one.
import { computed } from 'vue'
import ItemsPaneBody from './ItemsPaneBody.vue'
import type { PaneProps, PaneEmits } from '../panes'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

/** The picked item goes into the surface params (and the URL): a reload keeps it. */
function onSelect(id: string): void {
  if (props.surface.kind !== 'surface' || id === selectId.value) return
  emit('set-params', { ...props.surface.params, id })
}

/** A relative link in a note / todo: its project's file, read without a run. */
function onOpenFile(projectId: string, path: string): void {
  emit('open-surface', 'file', { projectId, path })
}

const kind = computed<'note' | 'todo'>(() =>
  props.surface.kind === 'surface' && props.surface.surface === 'notes' ? 'note' : 'todo',
)
const selectId = computed(() => {
  const id = props.surface.kind === 'surface' ? props.surface.params?.id : undefined
  return typeof id === 'string' ? id : null
})
</script>

<template>
  <ItemsPaneBody
    :key="kind"
    :kind="kind"
    :select-id="selectId"
    @select="onSelect"
    @open-file="onOpenFile"
    @open-session="(runId, projectId) => emit('open-session', runId, projectId)"
  />
</template>
