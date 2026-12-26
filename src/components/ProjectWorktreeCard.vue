<script setup lang="ts">
// The project Overview's worktrees card, props only: the active worktrees with a
// remove button. The desktop (ProjectWorktreeSettings) and the Remote Control web
// layout each load the list and remove a worktree their own way.
import { useI18n } from 'vue-i18n'
import { FolderGit2, Trash2 } from 'lucide-vue-next'
import { Button, Card } from '@/components/ui'

export interface WorktreeRow {
  id: string
  branch: string
  baseRef: string
}

defineProps<{
  worktrees: WorktreeRow[]
}>()

const emit = defineEmits<{
  remove: [id: string]
}>()

const { t } = useI18n()
</script>

<template>
  <Card body-class="p-4 space-y-4">
    <template #header>
      <FolderGit2 class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="1.5" />
      <span class="text-xs font-semibold">{{ t('projectDetail.worktrees.title') }}</span>
    </template>
    <p class="text-meta text-muted-foreground">{{ t('projectDetail.worktrees.hint') }}</p>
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
