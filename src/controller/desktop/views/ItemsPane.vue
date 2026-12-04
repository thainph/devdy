<script setup lang="ts">
// Todos / Notes pane. The body is keyed by kind: its list-pane key, filters and
// selection belong to one kind, so a surface switching kind gets a fresh one.
import { computed } from 'vue'
import ItemsPaneBody from './ItemsPaneBody.vue'
import type { PaneProps, PaneEmits } from '../panes'

const props = defineProps<PaneProps>()
defineEmits<PaneEmits>()

const kind = computed<'note' | 'todo'>(() =>
  props.surface.kind === 'surface' && props.surface.surface === 'notes' ? 'note' : 'todo',
)
const selectId = computed(() => {
  const id = props.surface.kind === 'surface' ? props.surface.params?.id : undefined
  return typeof id === 'string' ? id : null
})
</script>

<template>
  <ItemsPaneBody :key="kind" :kind="kind" :select-id="selectId" />
</template>
