/** Lightweight file-tree node used by the web controller's file browser. */
export interface WebFileNode {
  name: string
  path: string
  is_dir: boolean
  children?: WebFileNode[]
}

function parentOf(path: string): string {
  const i = path.lastIndexOf('/')
  return i === -1 ? '' : path.slice(0, i)
}

function nameOf(path: string): string {
  const i = path.lastIndexOf('/')
  return i === -1 ? path : path.slice(i + 1)
}

/**
 * Build a sorted directory tree from a flat list of relative file paths.
 * Directories are inferred from path segments — only files appear in `paths`.
 * Pass `dirs` (from the Host's `project_file_list.dirs`) to surface empty or
 * newly-created directories that have no files yet.
 * Each level is sorted: directories first, then files, both alphabetically.
 */
export function buildFileTree(paths: string[], dirs: string[] = []): WebFileNode[] {
  if (!paths.length && !dirs.length) return []

  const dirSet = new Set<string>()
  const fileSet = new Set<string>(paths)

  // Seed with any explicitly provided dirs (may be empty dirs not inferable from files).
  for (const d of dirs) if (d) dirSet.add(d)

  // Also infer parent dirs from file paths.
  for (const p of paths) {
    const parts = p.split('/')
    for (let i = 1; i < parts.length; i++) {
      dirSet.add(parts.slice(0, i).join('/'))
    }
  }

  // Also infer ancestor dirs of explicitly-provided dirs.
  for (const d of dirs) {
    const parts = d.split('/')
    for (let i = 1; i < parts.length; i++) {
      dirSet.add(parts.slice(0, i).join('/'))
    }
  }

  function buildLevel(prefix: string): WebFileNode[] {
    const nodes: WebFileNode[] = []

    for (const dir of dirSet) {
      if (parentOf(dir) === prefix) {
        nodes.push({ name: nameOf(dir), path: dir, is_dir: true, children: buildLevel(dir) })
      }
    }
    for (const file of fileSet) {
      if (parentOf(file) === prefix) {
        nodes.push({ name: nameOf(file), path: file, is_dir: false })
      }
    }

    return nodes.sort((a, b) => {
      if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1
      return a.name.localeCompare(b.name)
    })
  }

  return buildLevel('')
}

/** Collect all directory paths in a tree (recursive). */
export function allDirPaths(nodes: WebFileNode[]): Set<string> {
  const result = new Set<string>()
  function walk(ns: WebFileNode[]) {
    for (const n of ns) {
      if (n.is_dir) { result.add(n.path); if (n.children) walk(n.children) }
    }
  }
  walk(nodes)
  return result
}
