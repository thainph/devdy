// Click handler for rendered markdown (a `v-html` block): links never navigate
// the webview. URLs go to the OS browser; a relative link is a file in the
// item's project, opened in the app's own file viewer window.
import { useI18n } from 'vue-i18n'
import { openUrl } from '@tauri-apps/plugin-opener'
import { openSurface } from '@/lib/surfaceOpen'
import { useToast } from '@/composables/useToast'
import { useProjectsStore } from '@/stores/projects'

export function useMarkdownLinks(projectId: () => string | null | undefined) {
  const { t } = useI18n()
  const { toast } = useToast()
  const projects = useProjectsStore()

  const projectPath = () => projects.projects.find((p) => p.id === projectId())?.path ?? null

  async function onLinkClick(e: MouseEvent) {
    const anchor = (e.target as HTMLElement).closest('a') as HTMLAnchorElement | null
    if (!anchor) return
    e.preventDefault()
    const href = anchor.getAttribute('href') ?? ''
    if (!href) return
    if (/^(https?:|mailto:)/i.test(href)) {
      openUrl(href).catch(() => {
        /* opener unavailable */
      })
      return
    }
    // A file path: strip any #fragment, decode %-escapes, then resolve against the
    // project root unless it is already absolute.
    let rel = href.replace(/#.*$/, '')
    try {
      rel = decodeURIComponent(rel)
    } catch {
      /* keep raw on malformed escapes */
    }
    if (!rel) return
    let root = projectPath()
    if (!root) {
      await projects.fetchProjects()
      root = projectPath()
    }
    if (!root) {
      toast.error(t('item.noProjectPath'))
      return
    }
    const abs = rel.startsWith('/') ? rel : `${root.replace(/\/$/, '')}/${rel}`
    try {
      await openSurface('file', { projectPath: root, path: abs })
    } catch (err) {
      toast.error(t('item.openFileFailed', { path: abs, error: String(err) }))
    }
  }

  return { onLinkClick }
}
