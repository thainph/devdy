export interface UnifiedLine {
  kind: 'add' | 'del' | 'ctx' | 'meta'
  text: string
  oldNo?: number
  newNo?: number
}
export interface UnifiedHunk {
  header: string
  oldStart: number
  oldLines: number
  newStart: number
  newLines: number
  lines: UnifiedLine[]
}
export interface UnifiedFile {
  oldPath: string
  newPath: string
  status: 'modified' | 'added' | 'deleted' | 'renamed'
  binary: boolean
  additions: number
  deletions: number
  hunks: UnifiedHunk[]
}
function path(s: string): string {
  let p = s.split('\t')[0]
  if (p.startsWith('"') && p.endsWith('"')) {
    try {
      p = JSON.parse(p)
    } catch {
      p = p.slice(1, -1)
    }
  }
  return p === '/dev/null' ? p : p.replace(/^[ab]\//, '')
}
/** Parse unified diffs and git format-patch messages into files and hunks. */
export function parseUnifiedDiff(text: string): { files: UnifiedFile[] } {
  const files: UnifiedFile[] = []
  let file: UnifiedFile | undefined
  let hunk: UnifiedHunk | undefined
  let oldNo = 0
  let newNo = 0
  let oldRemaining = 0
  let newRemaining = 0
  const make = (oldPath = '', newPath = '') => {
    file = {
      oldPath,
      newPath,
      status: 'modified',
      binary: false,
      additions: 0,
      deletions: 0,
      hunks: [],
    }
    files.push(file)
    hunk = undefined
  }
  const lines = text.split(/\r?\n/)
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]
    if (line.startsWith('diff --git ')) {
      const m = /^diff --git (?:"a\/(.+?)"|a\/(.+?)) (?:"b\/(.+?)"|b\/(.+))$/.exec(line)
      make(m?.[1] ?? m?.[2] ?? '', m?.[3] ?? m?.[4] ?? '')
      continue
    }
    if (
      line.startsWith('--- ') &&
      lines[i + 1]?.startsWith('+++ ') &&
      (!hunk || (oldRemaining === 0 && newRemaining === 0))
    ) {
      if (
        !file ||
        file.hunks.length ||
        (file.oldPath &&
          file.newPath &&
          file.oldPath !== path(line.slice(4)) &&
          file.status === 'modified')
      )
        make()
      file!.oldPath = path(line.slice(4))
      file!.newPath = path(lines[++i].slice(4))
      if (file!.oldPath === '/dev/null') file!.status = 'added'
      if (file!.newPath === '/dev/null') file!.status = 'deleted'
      hunk = undefined
      continue
    }
    if (!file) continue
    if (line.startsWith('new file mode ')) file.status = 'added'
    else if (line.startsWith('deleted file mode ')) file.status = 'deleted'
    else if (line.startsWith('rename from ')) {
      file.status = 'renamed'
      file.oldPath = line.slice(12)
    } else if (line.startsWith('rename to ')) {
      file.status = 'renamed'
      file.newPath = line.slice(10)
    } else if (line.startsWith('Binary files ') || line === 'GIT binary patch') {
      file.binary = true
      hunk = undefined
    } else {
      const m = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(line)
      if (m) {
        hunk = {
          header: line,
          oldStart: +m[1],
          oldLines: m[2] === undefined ? 1 : +m[2],
          newStart: +m[3],
          newLines: m[4] === undefined ? 1 : +m[4],
          lines: [],
        }
        file.hunks.push(hunk)
        oldNo = hunk.oldStart
        newNo = hunk.newStart
        oldRemaining = hunk.oldLines
        newRemaining = hunk.newLines
        continue
      }
      if (!hunk) continue
      if (line.startsWith('\\')) hunk.lines.push({ kind: 'meta', text: line })
      else if (line.startsWith('+') && newRemaining > 0) {
        hunk.lines.push({ kind: 'add', text: line.slice(1), newNo: newNo++ })
        newRemaining--
        file.additions++
      } else if (line.startsWith('-') && oldRemaining > 0) {
        hunk.lines.push({ kind: 'del', text: line.slice(1), oldNo: oldNo++ })
        oldRemaining--
        file.deletions++
      } else if (line.startsWith(' ') && oldRemaining > 0 && newRemaining > 0) {
        hunk.lines.push({
          kind: 'ctx',
          text: line.slice(1),
          oldNo: oldNo++,
          newNo: newNo++,
        })
        oldRemaining--
        newRemaining--
      }
    }
  }
  return { files }
}
