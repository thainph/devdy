import type { FileProbe } from '@/lib/fileKind'
export interface RendererProps { absPath: string; relPath: string; projectPath: string; probe: FileProbe | null; content?: string; fontSize: number; mode: 'preview' | 'code' }
