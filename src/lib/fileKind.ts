export type RendererId =
  | 'code' | 'markdown' | 'html' | 'csv' | 'image' | 'video' | 'audio' | 'pdf' | 'fallback'
  | 'largeText' | 'hex' | 'structured' | 'notebook' | 'diff' | 'font' | 'archive' | 'sqlite' | 'quicklook'
  | 'svg' | 'mermaid'
export interface FileProbe {
  size: number
  mtimeMs: number
  sniffed: string | null
  isText: boolean
  encoding: string | null
  shebang: string | null
}
export interface Classification {
  renderer: RendererId
  lang: string | null
  defaultMode: 'preview' | 'code'
  editable: boolean
}

const IMAGE_EXT = ['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg', 'bmp', 'ico', 'avif', 'apng', 'heic', 'heif', 'tif', 'tiff']
const VIDEO_EXT = ['mp4', 'webm', 'mov', 'm4v', 'ogv', 'mkv']
const AUDIO_EXT = ['mp3', 'wav', 'ogg', 'oga', 'flac', 'm4a', 'aac']
const QUICKLOOK_EXT = [
  'doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'odt', 'ods', 'odp', 'rtf',
  'pages', 'numbers', 'key', 'psd', 'ai', 'sketch', 'eps', 'raw', 'cr2', 'nef', 'arw', 'usdz',
]
const OTHER_EXT = [
  'zip', 'tar', 'gz', 'tgz', 'bz2', 'xz', 'rar', '7z',
  'exe', 'dmg', 'pkg', 'app', 'msi', 'deb', 'bin', 'so', 'dylib', 'dll', 'o', 'a', 'class', 'jar', 'wasm',
  'eot', 'fig', 'xcf',
]
// Compressed formats without a dedicated renderer keep the generic fallback screen.
const DEFERRED_EXT = ['bz2', 'xz', 'rar', '7z', 'eot']
const IMAGE_MIME = [
  'image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/svg+xml', 'image/bmp',
  'image/x-icon', 'image/vnd.microsoft.icon', 'image/avif', 'image/apng',
  'image/heic', 'image/heif', 'image/tiff',
]

/** The explicit argument makes platform-dependent classification easy to test. */
export function isMacPlatform(): boolean {
  return typeof navigator !== 'undefined' && /Macintosh|Mac OS X/i.test(navigator.userAgent)
}

function extOf(path: string): string {
  const base = (path.split('/').pop() ?? path).toLowerCase()
  return base.includes('.') ? base.slice(base.lastIndexOf('.') + 1) : ''
}
const LANG_BY_EXT: Record<string, string> = {
  ts: 'typescript', tsx: 'tsx', mts: 'typescript', cts: 'typescript',
  js: 'javascript', jsx: 'jsx', mjs: 'javascript', cjs: 'javascript',
  vue: 'vue', svelte: 'svelte',
  rs: 'rust', go: 'go', py: 'python', rb: 'ruby', php: 'php',
  java: 'java', kt: 'kotlin', kts: 'kotlin', swift: 'swift', scala: 'scala',
  c: 'c', h: 'c', cpp: 'cpp', cc: 'cpp', cxx: 'cpp', hpp: 'cpp', hh: 'cpp',
  cs: 'csharp', m: 'objective-c', mm: 'objective-cpp',
  json: 'json', jsonc: 'jsonc', json5: 'json5',
  yaml: 'yaml', yml: 'yaml', toml: 'toml', ini: 'ini',
  xml: 'xml', html: 'html', htm: 'html',
  css: 'css', scss: 'scss', sass: 'sass', less: 'less',
  sh: 'bash', bash: 'bash', zsh: 'bash', fish: 'fish',
  sql: 'sql', graphql: 'graphql', gql: 'graphql',
  lua: 'lua', dart: 'dart', r: 'r', pl: 'perl',
  md: 'markdown', markdown: 'markdown', mdx: 'mdx',
  proto: 'proto', diff: 'diff', patch: 'diff',
}
export function langFromPath(path: string): string | null {
  const base = (path.split('/').pop() ?? path).toLowerCase()
  if (base === 'dockerfile') return 'docker'
  if (base === 'makefile') return 'make'
  const ext = base.includes('.') ? base.slice(base.lastIndexOf('.') + 1) : ''
  return LANG_BY_EXT[ext] ?? null
}
export function classify(path: string, probe: FileProbe | null, isMac = isMacPlatform()): Classification {
  const ext = extOf(path)
  const base = (path.split('/').pop() ?? path).toLowerCase()
  const special = base === 'dockerfile' || base === 'makefile' || base.startsWith('.env')
  const command = probe?.shebang
    ?.match(/^#!\s*(?:\S*\/env\s+(?:-S\s+)?|\S*\/)([\w.+-]+)/)?.[1]
    ?.toLowerCase()
  const shebangLang: Record<string, string> = {
    python: 'python', python3: 'python', node: 'javascript', nodejs: 'javascript',
    bash: 'bash', sh: 'bash', zsh: 'bash', ruby: 'ruby', perl: 'perl',
  }
  const lang = (special ? langFromPath(path) : (command && shebangLang[command]) || langFromPath(path)) || null
  let renderer: RendererId = 'code'
  if (ext === 'svg') renderer = 'svg'
  else if (['json', 'jsonl', 'ndjson', 'yaml', 'yml', 'toml'].includes(ext)) renderer = 'structured'
  else if (['diff', 'patch'].includes(ext)) renderer = 'diff'
  else if (['mmd', 'mermaid'].includes(ext)) renderer = 'mermaid'
  else if (QUICKLOOK_EXT.includes(ext)) renderer = isMac ? 'quicklook' : 'hex'
  else if (
    ['zip', 'tar', 'gz', 'tgz'].includes(ext)
    || (
      // Packaged formats (jar, apk) are zips too; they keep the Quick Look / hex
      // route and offer "View as archive" from the menu instead.
      !['jar', 'apk'].includes(ext)
      && ['application/zip', 'application/x-tar', 'application/gzip', 'application/x-gzip'].includes(probe?.sniffed ?? '')
    )
  ) renderer = 'archive'
  else if (['db', 'sqlite', 'sqlite3'].includes(ext) || probe?.sniffed === 'application/vnd.sqlite3') renderer = 'sqlite'
  else if (OTHER_EXT.includes(ext)) {
    renderer = probe && !probe.isText && !DEFERRED_EXT.includes(ext)
      ? (isMac ? 'quicklook' : 'hex')
      : 'fallback'
  } else if (probe?.sniffed && IMAGE_MIME.includes(probe.sniffed)) renderer = 'image'
  else if (probe?.sniffed === 'application/pdf') renderer = 'pdf'
  else if (IMAGE_EXT.includes(ext)) renderer = 'image'
  else if (VIDEO_EXT.includes(ext)) renderer = 'video'
  else if (AUDIO_EXT.includes(ext)) renderer = 'audio'
  else if (ext === 'pdf') renderer = 'pdf'
  else if (ext === 'ipynb') renderer = 'notebook'
  else if (['ttf', 'otf', 'woff', 'woff2'].includes(ext)) renderer = 'font'
  else if (probe && !probe.isText) renderer = isMac ? 'quicklook' : 'hex'
  else if (!special && command && shebangLang[command]) renderer = 'code'
  else if (['md', 'markdown', 'mdx'].includes(ext)) renderer = 'markdown'
  else if (['html', 'htm', 'xhtml'].includes(ext)) renderer = 'html'
  else if (['csv', 'tsv'].includes(ext)) renderer = 'csv'
  if (probe?.isText && probe.size > 2 * 1024 * 1024 && ['code', 'markdown', 'html', 'structured', 'diff', 'svg', 'mermaid', 'notebook'].includes(renderer)) renderer = 'largeText'

  const previewDefault: RendererId[] = [
    'markdown', 'html', 'csv', 'notebook', 'font', 'structured', 'diff', 'svg', 'mermaid',
    'archive', 'sqlite',
  ]
  const editableRenderers: RendererId[] = [
    'code', 'markdown', 'html', 'csv', 'structured', 'diff', 'svg', 'mermaid',
  ]
  return {
    renderer,
    lang: ext === 'ipynb' ? 'json' : lang,
    defaultMode: previewDefault.includes(renderer) ? 'preview' : 'code',
    editable: editableRenderers.includes(renderer) && !(renderer === 'csv' && (probe?.size ?? 0) > 2 * 1024 * 1024),
  }

}

/** Quick Look and Hex can be registered independently without changing the chain. */
export function nextRenderer(
  current: RendererId,
  probe: FileProbe | null,
  isMac = isMacPlatform(),
): RendererId | null {
  if (current === 'hex' || current === 'fallback') return null
  if (current === 'code') return 'hex'
  if (current !== 'quicklook' && isMac) return 'quicklook'
  if (probe?.isText) return 'code'
  return 'hex'
}
