<script setup lang="ts">
import { ref, computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Button } from '@/components/ui'
import type { RunInfo } from '../protocol'
import ControllerSheet from './ControllerSheet.vue'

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

const btn = 'flex min-h-12 w-full items-center gap-3 px-4 text-sm font-medium border-b border-border/60 last:border-b-0 text-left active:bg-muted/60 cursor-pointer'
const destructiveBtn = `${btn} text-destructive`
</script>

<template>
  <ControllerSheet
    v-if="run"
    :title="run.title || t('controller.browser.runMenu.title')"
    :role="confirmingDelete ? 'alertdialog' : 'dialog'"
    @close="handleClose"
  >
    <template v-if="renaming">
      <div class="flex items-center gap-2 px-4 pt-1 pb-2">
        <input
          v-model="renameValue"
          :placeholder="t('controller.browser.runMenu.renamePlaceholder')"
          class="ui-field h-11 min-w-0 flex-1 rounded-lg border border-border bg-background px-3 text-sm focus:outline-none focus:ring-2 focus:ring-primary"
          autofocus
          @keydown.enter="saveRename"
          @keydown.escape.stop="renaming = false"
        />
        <Button class="h-11 px-4" @click="saveRename">
          {{ t('controller.browser.runMenu.renameSave') }}
        </Button>
      </div>
    </template>

    <template v-else-if="confirmingDelete">
      <p class="px-4 pb-3 text-sm text-muted-foreground">
        {{ t('controller.browser.runMenu.confirmDelete') }}
      </p>
      <div class="grid gap-2 px-4 pb-2">
        <Button variant="destructive" class="h-11 w-full" @click="confirmDelete">
          {{ t('controller.browser.runMenu.confirmDeleteYes') }}
        </Button>
        <Button variant="outline" class="h-11 w-full" @click="confirmingDelete = false">
          {{ t('controller.browser.runMenu.confirmDeleteNo') }}
        </Button>
      </div>
    </template>

    <div v-else class="mx-3 mb-1 ui-card overflow-hidden rounded-xl border border-border bg-card">
      <button v-if="hasRunActions" type="button" :class="btn" @click="openRename">
        {{ t('controller.browser.runMenu.rename') }}
      </button>
      <button v-if="hasRunActions" type="button" :class="btn" @click="emit('togglePin')">
        {{ run.pinned ? t('controller.browser.runMenu.unpin') : t('controller.browser.runMenu.pin') }}
      </button>
      <button v-if="hasRunActions && isFinished" type="button" :class="btn" @click="emit('markUnread')">
        {{ t('controller.browser.runMenu.markUnread') }}
      </button>
      <button v-if="hasRunActions && !isSession" type="button" :class="btn" @click="emit('rerun')">
        {{ t('controller.browser.runMenu.rerun') }}
      </button>
      <template v-if="hasRunActions">
        <p v-if="run.protected" class="px-4 py-2 text-xs text-muted-foreground">
          {{ t('controller.browser.runMenu.protectedHint') }}
        </p>
        <button v-else type="button" :class="destructiveBtn" @click="askDelete">
          {{ t('controller.browser.runMenu.delete') }}
        </button>
      </template>
    </div>
  </ControllerSheet>
</template>
