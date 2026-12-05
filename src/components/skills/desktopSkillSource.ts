// SkillDetail's source on the desktop (lib/ports/library): the skills store,
// the skill folder read through the fs plugin, Finder through a command.
import { readDir, readTextFile, stat } from '@tauri-apps/plugin-fs'
import { invoke } from '@/lib/tauri'
import { useSkillsStore, type Skill } from '@/stores/skills'
import type { SkillDetailSource, SkillFileRead } from '@/lib/ports/library'

const MAX_FILES = 200
const MAX_PREVIEW_BYTES = 512 * 1024
const SKILL_MD = 'SKILL.md'

async function walk(root: string, rel: string, out: string[]) {
  const entries = await readDir(rel ? `${root}/${rel}` : root)
  entries.sort((a, b) => a.name.localeCompare(b.name))
  for (const e of entries) {
    if (out.length >= MAX_FILES) return
    if (e.name.startsWith('.')) continue
    const path = rel ? `${rel}/${e.name}` : e.name
    if (e.isDirectory) await walk(root, path, out)
    else if (path !== SKILL_MD) out.push(path)
  }
}

export function useDesktopSkillSource(): SkillDetailSource {
  const store = useSkillsStore()
  return {
    getSkill: store.getSkill,
    createSkill: store.createSkill,
    updateSkill: store.updateSkill,
    async listFiles(skill: Skill): Promise<string[]> {
      if (!skill.source_path) return []
      const out: string[] = []
      try {
        await walk(skill.source_path, '', out)
      } catch {
        /* outside the readable scope or gone: what was read so far */
      }
      return out
    },
    async readFile(skill: Skill, path: string): Promise<SkillFileRead> {
      const full = `${skill.source_path}/${path}`
      try {
        const info = await stat(full)
        if (info.size > MAX_PREVIEW_BYTES) return { issue: 'skills.detail.fileTooLarge' }
        const text = await readTextFile(full)
        return text.includes('\u0000') ? { issue: 'skills.detail.fileBinary' } : { text }
      } catch {
        return { issue: 'skills.detail.fileUnreadable' }
      }
    },
    openFolder: (id: string) => invoke('open_skill_folder', { id }),
  }
}
