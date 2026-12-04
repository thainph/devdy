<script setup lang="ts">
// The project Overview's worktrees card, props only: the base branch and setup
// command new worktrees use (saved on blur, only when changed) and the active
// worktrees with a remove button. The desktop (ProjectWorktreeSettings) and the
// Remote Control web layout each load and save it their own way.
import { ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { FolderGit2, Trash2 } from 'lucide-vue-next'
import { Button, Card, Input } from '@/components/ui'

export interface WorktreeRow {
  id: string
  branch: string
  baseRef: string
}

const props = defineProps<{
  baseBranch: string | null
  setupCmd: string | null
  worktrees: WorktreeRow[]
  /** Set: the setup command is shown read-only with this note (Remote
   * Control edits it on the desktop only). Unset: editable (the desktop). */
  setupCmdReadonlyNote?: string
}>()

const emit = defineEmits<{
  save: [settings: { baseBranch: string | null; setupCmd: string | null }]
  remove: [id: string]
}>()

const { t } = useI18n()

const baseBranch = ref(props.baseBranch ?? '')
const setupCmd = ref(props.setupCmd ?? '')
watch(() => props.baseBranch, (v) => { baseBranch.value = v ?? '' })
watch(() => props.setupCmd, (v) => { setupCmd.value = v ?? '' })

function save() {
  const next = {
    baseBranch: baseBranch.value.trim() || null,
    setupCmd: setupCmd.value.trim() || null,
  }
  if (next.baseBranch === (props.baseBranch ?? null) && next.setupCmd === (props.setupCmd ?? null)) return
  emit('save', next)
}
</script>

<template>
  <Card body-class="p-4 space-y-4">
    <template #header>
      <FolderGit2 class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('projectDetail.worktrees.title') }}</span>
    </template>
    <p class="text-meta text-muted-foreground">{{ t('projectDetail.worktrees.hint') }}</p>
    <div class="space-y-1.5">
      <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('projectDetail.worktrees.baseBranch') }}</label>
      <Input v-model="baseBranch" size="sm" :placeholder="t('projectDetail.worktrees.baseBranchPlaceholder')" @blur="save" />
    </div>
    <div class="space-y-1.5">
      <label class="text-meta font-medium text-muted-foreground uppercase tracking-wider">{{ t('projectDetail.worktrees.setupCmd') }}</label>
      <Input
        v-model="setupCmd"
        size="sm"
        class="font-mono"
        placeholder="pnpm install"
        :readonly="!!setupCmdReadonlyNote"
        data-setup-cmd
        @blur="save"
      />
      <p class="text-meta text-muted-foreground">{{ t('projectDetail.worktrees.setupCmdHint') }}</p>
      <p v-if="setupCmdReadonlyNote" class="text-meta text-muted-foreground" data-setup-cmd-note>{{ setupCmdReadonlyNote }}</p>
    </div>
    <div v-if="worktrees.length" class="border-t border-border/60 pt-3 space-y-1.5">
      <div
        v-for="wt in worktrees"
        :key="wt.id"
        class="flex items-center gap-2 border border-border rounded-md px-3 py-2"
      >
        <div class="min-w-0 flex-1">
          <p class="text-xs font-medium font-mono truncate">{{ wt.branch }}</p>
          <p class="text-meta text-muted-foreground truncate">{{ t('projectDetail.worktrees.from', { base: wt.baseRef }) }}</p>
        </div>
        <Button
          variant="destructive-ghost"
          size="icon-sm"
          class="shrink-0"
          :title="t('projectDetail.worktrees.removeTitle')"
          @click="emit('remove', wt.id)"
        >
          <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
        </Button>
      </div>
    </div>
  </Card>
</template>
