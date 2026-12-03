<script setup lang="ts">
/**
 * The confirmation bottom sheet of the Controller's editors (P8): Delete this
 * todo / note?, Discard unsaved changes? — a title, a line of context and two
 * big stacked buttons, the confirming one first.
 *
 * Local stand-in for the shared ControllerSheet (P13): the frame (scrim,
 * grabber, panel) is all in this file, so swapping it for that component only
 * touches the template; callers keep this props / events API.
 */
import { Trash2 } from 'lucide-vue-next'
import { Button } from '@/components/ui'

defineProps<{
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
</script>

<template>
  <Transition
    enter-active-class="transition-opacity duration-150"
    enter-from-class="opacity-0"
    leave-active-class="transition-opacity duration-150"
    leave-to-class="opacity-0"
  >
    <div v-if="open" class="absolute inset-0 z-30 flex flex-col justify-end">
      <div class="ui-backdrop absolute inset-0 bg-black/50" @click="!busy && emit('cancel')" />
      <div
        role="alertdialog"
        aria-modal="true"
        :aria-label="title"
        class="ctl-sheet relative rounded-t-2xl border-t border-border bg-card px-4 pt-2.5 pb-[max(1rem,env(safe-area-inset-bottom))] shadow-2xl"
      >
        <div class="mx-auto mb-3 h-1.5 w-10 rounded-full bg-foreground/20" />
        <h3 class="text-base font-semibold text-foreground">{{ title }}</h3>
        <p v-if="body" class="mt-1 text-sm leading-snug break-words text-muted-foreground">{{ body }}</p>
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
    </div>
  </Transition>
</template>
