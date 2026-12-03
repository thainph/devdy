<script setup lang="ts">
/**
 * The confirmation bottom sheet of the Controller's editors (P8): Delete this
 * todo / note?, Discard unsaved changes? — a title, a line of context and two
 * big stacked buttons, the confirming one first. Built on the shared
 * {@link ControllerSheet} (so the phone's Back cancels it); the soft keyboard
 * is dropped as it opens, or the window-anchored sheet would sit under it.
 */
import { watch } from 'vue'
import { Trash2 } from 'lucide-vue-next'
import { Button } from '@/components/ui'
import ControllerSheet from './ControllerSheet.vue'

const props = defineProps<{
  open: boolean
  title: string
  body?: string
  confirmLabel: string
  cancelLabel: string
  /** Show the trash icon on the confirm button (deletes). */
  trash?: boolean
  busy?: boolean
}>()

const emit = defineEmits<{ confirm: []; cancel: [] }>()

watch(
  () => props.open,
  (open) => {
    if (open) (document.activeElement as HTMLElement | null)?.blur?.()
  },
)
</script>

<template>
  <ControllerSheet
    v-if="open"
    role="alertdialog"
    :title="title"
    :closable="false"
    @close="!busy && emit('cancel')"
  >
    <div class="px-4 pb-2">
      <p v-if="body" class="text-sm leading-snug break-words text-muted-foreground">{{ body }}</p>
      <div class="mt-4 grid gap-2">
        <Button
          variant="destructive"
          size="md"
          class="h-11 w-full text-base"
          :disabled="busy"
          @click="emit('confirm')"
        >
          <Trash2 v-if="trash" class="h-4 w-4" :stroke-width="2" />
          {{ confirmLabel }}
        </Button>
        <Button variant="outline" size="md" class="h-11 w-full text-base" :disabled="busy" @click="emit('cancel')">
          {{ cancelLabel }}
        </Button>
      </div>
    </div>
  </ControllerSheet>
</template>
