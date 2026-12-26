<script setup lang="ts">
// Project overview card for per-task worktrees: the active ones, to clean them up.
import { onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { invoke } from '@/lib/tauri'
import ProjectWorktreeCard from '@/components/ProjectWorktreeCard.vue'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'

interface Worktree {
  id: string
  path: string
  branch: string
  baseRef: string
  createdAt: string
}

const props = defineProps<{ projectId: string }>()
const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()

const worktrees = ref<Worktree[]>([])

async function load() {
  worktrees.value = await invoke<Worktree[]>('worktrees_list', { projectId: props.projectId })
}

async function remove(id: string) {
  const wt = worktrees.value.find((w) => w.id === id)
  if (!wt) return
  if (!(await confirm({
    title: t('projectDetail.worktrees.removeTitle'),
    message: t('projectDetail.worktrees.removeMessage', { branch: wt.branch }),
    confirmLabel: t('common.delete'),
  }))) return
  try {
    await invoke('worktree_remove', { id: wt.id, deleteBranch: true })
    worktrees.value = worktrees.value.filter((w) => w.id !== wt.id)
  } catch (e) {
    toast.error(String(e))
  }
}

onMounted(() => void load().catch((e) => toast.error(String(e))))
watch(() => props.projectId, () => void load().catch((e) => toast.error(String(e))))
</script>

<template>
  <ProjectWorktreeCard :worktrees="worktrees" @remove="remove" />
</template>
