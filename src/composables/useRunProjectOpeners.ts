// The run header's "Open in" actions: the project in VS Code (with the run's
// issue / PR markdown), in Finder, or in the configured terminal app.
import type { Ref } from 'vue'
import { useProjectsStore, type Project } from '@/stores/projects'
import { useRunsStore } from '@/stores/runs'
import { useToast } from '@/composables/useToast'
import { invoke } from '@/lib/tauri'

export function useRunProjectOpeners(deps: {
  project: Readonly<Ref<Project | undefined>>
  currentRunId: Readonly<Ref<string | null>>
}) {
  const { project, currentRunId } = deps
  const projectStore = useProjectsStore()
  const runsStore = useRunsStore()
  const { toast } = useToast()

  async function handleOpenInVscode() {
    if (!project.value) return
    try {
      // Reveal the most recently loaded issue/PR markdown alongside the project folder.
      const run = currentRunId.value
        ? runsStore.runs.find(r => r.id === currentRunId.value)
        : null
      await projectStore.openInVscode(project.value.path, run?.input_path ?? undefined)
    } catch (e) {
      toast.error(String(e))
    }
  }

  async function handleOpenInFolder() {
    if (!project.value) return
    try {
      await projectStore.openInFolder(project.value.path)
    } catch (e) {
      toast.error(String(e))
    }
  }

  async function handleOpenInTerminal() {
    if (!project.value) return
    try {
      const settings = await invoke<{ terminal_app: string }>('get_settings')
      await projectStore.openInTerminal(project.value.path, settings.terminal_app)
    } catch (e) {
      toast.error(String(e))
    }
  }

  return { handleOpenInVscode, handleOpenInFolder, handleOpenInTerminal }
}
