<script setup lang="ts">
import { ref, computed } from 'vue'
import { useI18n } from 'vue-i18n'
import type { RunInfo } from '../protocol'

const props = defineProps<{
  run: RunInfo | null
  hasRunActions: boolean
}>()

const emit = defineEmits<{
  close: []
  rename: [title: string]
  togglePin: []
  markUnread: []
  rerun: []
  delete: []
}>()

const { t } = useI18n()

const renaming = ref(false)
const renameValue = ref('')
const confirmingDelete = ref(false)

const isSession = computed(() => props.run?.type === 'session')
const isFinished = computed(() => {
  const s = props.run?.status
  return s && s !== 'running' && s !== 'streaming' && s !== 'fetched'
})

function openRename() {
  renameValue.value = props.run?.title ?? ''
  renaming.value = true
  confirmingDelete.value = false
}

function saveRename() {
  emit('rename', renameValue.value)
  renaming.value = false
}

function askDelete() {
  confirmingDelete.value = true
  renaming.value = false
}

function confirmDelete() {
  emit('delete')
  confirmingDelete.value = false
}

function handleClose() {
  renaming.value = false
  confirmingDelete.value = false
  emit('close')
}

const btn = 'flex w-full items-center gap-3 px-4 py-3.5 text-sm font-medium border-b border-border/60 last:border-b-0 text-left active:bg-muted/60'
const destructiveBtn = `${btn} text-destructive`
</script>

<template>
  <div v-if="run" class="absolute inset-0 z-20 flex flex-col justify-end">
    <div class="absolute inset-0 bg-black/50" @click="handleClose" />
    <div
      class="relative flex max-h-[75%] flex-col rounded-t-2xl border-t border-border bg-card pt-2.5 pb-[max(1rem,env(safe-area-inset-bottom))] shadow-2xl"
    >
      <div class="mx-auto mb-2 h-1.5 w-10 shrink-0 rounded-full bg-foreground/20" />

      <template v-if="renaming">
        <div class="px-4 py-2 flex gap-2 items-center">
          <input
            v-model="renameValue"
            :placeholder="t('controller.browser.runMenu.renamePlaceholder')"
            class="flex-1 rounded-lg border border-border bg-background px-3 py-2 text-sm focus:outline-none focus:ring-2 focus:ring-primary"
            autofocus
            @keydown.enter="saveRename"
            @keydown.escape="renaming = false"
          />
          <button class="text-sm font-semibold text-primary px-2 py-1" @click="saveRename">
            {{ t('controller.browser.runMenu.renameSave') }}
          </button>
        </div>
      </template>

      <template v-else-if="confirmingDelete">
        <p class="px-4 py-3 text-sm font-semibold text-destructive">
          {{ t('controller.browser.runMenu.confirmDelete') }}
        </p>
        <div class="flex gap-3 px-4 pb-2">
          <button
            class="flex-1 rounded-lg border border-destructive py-2 text-sm font-semibold text-destructive active:bg-destructive/10"
            @click="confirmDelete"
          >
            {{ t('controller.browser.runMenu.confirmDeleteYes') }}
          </button>
          <button
            class="flex-1 rounded-lg border border-border py-2 text-sm font-semibold active:bg-muted/60"
            @click="confirmingDelete = false"
          >
            {{ t('controller.browser.runMenu.confirmDeleteNo') }}
          </button>
        </div>
      </template>

      <template v-else>
        <div class="overflow-y-auto overscroll-contain">
          <button v-if="hasRunActions" :class="btn" @click="openRename">
            {{ t('controller.browser.runMenu.rename') }}
          </button>
          <button v-if="hasRunActions" :class="btn" @click="emit('togglePin')">
            {{ run.pinned ? t('controller.browser.runMenu.unpin') : t('controller.browser.runMenu.pin') }}
          </button>
          <button v-if="hasRunActions && isFinished" :class="btn" @click="emit('markUnread')">
            {{ t('controller.browser.runMenu.markUnread') }}
          </button>
          <button v-if="hasRunActions && !isSession" :class="btn" @click="emit('rerun')">
            {{ t('controller.browser.runMenu.rerun') }}
          </button>
          <template v-if="hasRunActions">
            <p v-if="run.protected" class="px-4 py-2 text-xs text-muted-foreground">
              {{ t('controller.browser.runMenu.protectedHint') }}
            </p>
            <button v-else :class="destructiveBtn" @click="askDelete">
              {{ t('controller.browser.runMenu.delete') }}
            </button>
          </template>
        </div>
      </template>
    </div>
  </div>
</template>
