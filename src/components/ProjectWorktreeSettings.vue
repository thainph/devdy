<script setup lang="ts">
// Project overview card for per-task worktrees: the base branch and setup
// command new worktrees use, plus the active ones (to clean them up).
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
interface WorktreeSettings {
  baseBranch: string | null
  setupCmd: string | null
}

const props = defineProps<{ projectId: string }>()
const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()

const saved = ref<WorktreeSettings>({ baseBranch: null, setupCmd: null })
const worktrees = ref<Worktree[]>([])

async function load() {
  const [s, list] = await Promise.all([
    invoke<WorktreeSettings>('get_project_worktree_settings', { projectId: props.projectId }),
    invoke<Worktree[]>('worktrees_list', { projectId: props.projectId }),
  ])
  saved.value = s
  worktrees.value = list
}

/** The card saves on blur, only when something changed. */
async function save(next: WorktreeSettings) {
  try {
    await invoke('set_project_worktree_settings', { projectId: props.projectId, settings: next })
    saved.value = next
    toast.success(t('projectDetail.worktrees.saved'))
  } catch (e) {
    toast.error(String(e))
  }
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
  <ProjectWorktreeCard
    :base-branch="saved.baseBranch"
    :setup-cmd="saved.setupCmd"
    :worktrees="worktrees"
    @save="save"
    @remove="remove"
  />
</template>
