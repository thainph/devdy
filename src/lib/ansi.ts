/** CSS fallback colors for the standard 16 ANSI palette indices. */
export const ANSI_PALETTE = [
  '#4b5563',
  '#dc2626',
  '#16a34a',
  '#a16207',
  '#2563eb',
  '#c026d3',
  '#0891b2',
  '#d1d5db',
  '#6b7280',
  '#f87171',
  '#4ade80',
  '#facc15',
  '#60a5fa',
  '#e879f9',
  '#22d3ee',
  '#f9fafb',
] as const
export interface AnsiStyle {
  fg?: string
  bg?: string
  fgIndex?: number
  bgIndex?: number
  bold?: boolean
  dim?: boolean
  italic?: boolean
  underline?: boolean
}
export interface AnsiSegment {
  text: string
  style: AnsiStyle
}
const escape = /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[()][0-2A-Z]|[@-_])/g
/** Remove ANSI control sequences from text. */
export function stripAnsi(s: string): string {
  return s.replace(escape, '')
}
/** Detect ANSI CSI or OSC sequences. */
export function hasAnsi(s: string): boolean {
  return /\x1b(?:\[|\])/.test(s)
}
function color(n: number): string {
  if (n < 16) return ANSI_PALETTE[n]
  if (n < 232) {
    const v = n - 16
    const c = (x: number) => (x === 0 ? 0 : 55 + x * 40)
    return `rgb(${c(Math.floor(v / 36))}, ${c(Math.floor(v / 6) % 6)}, ${c(v % 6)})`
  }
  const c = 8 + (n - 232) * 10
  return `rgb(${c}, ${c}, ${c})`
}
/** Create a parser that retains SGR style between calls. */
export function createAnsiParser() {
  let state: AnsiStyle = {}
  let inverse = false
  function parse(input: string): AnsiSegment[] {
    const out: AnsiSegment[] = []
    let pos = 0
    const emit = (text: string) => {
      if (!text) return
      const style = { ...state }
      if (inverse) {
        ;[style.fg, style.bg] = [
          style.bg ?? 'var(--ansi-default-bg, #ffffff)',
          style.fg ?? 'var(--ansi-default-fg, #111827)',
        ]
        ;[style.fgIndex, style.bgIndex] = [style.bgIndex, style.fgIndex]
      }
      out.push({ text, style })
    }
    for (const match of input.matchAll(escape)) {
      emit(input.slice(pos, match.index))
      pos = match.index + match[0].length
      if (!match[0].startsWith('\x1b[') || !match[0].endsWith('m')) continue
      const codes = match[0]
        .slice(2, -1)
        .split(';')
        .map((x) => (x === '' ? 0 : Number(x)))
      for (let i = 0; i < codes.length; i++) {
        const n = codes[i]
        if (n === 0) {
          state = {}
          inverse = false
        } else if (n === 1) state.bold = true
        else if (n === 2) state.dim = true
        else if (n === 3) state.italic = true
        else if (n === 4) state.underline = true
        else if (n === 7) inverse = true
        else if (n === 22) {
          delete state.bold
          delete state.dim
        } else if (n === 23) delete state.italic
        else if (n === 24) delete state.underline
        else if (n === 27) inverse = false
        else if (n === 39) {
          delete state.fg
          delete state.fgIndex
        } else if (n === 49) {
          delete state.bg
          delete state.bgIndex
        } else {
          const bg = n === 48 || (n >= 40 && n <= 47) || (n >= 100 && n <= 107)
          const key = bg ? 'bg' : 'fg'
          const idx = bg ? 'bgIndex' : 'fgIndex'
          let index: number | undefined
          let value: string | undefined
          if (n >= 30 && n <= 37) index = n - 30
          else if (n >= 40 && n <= 47) index = n - 40
          else if (n >= 90 && n <= 97) index = n - 90 + 8
          else if (n >= 100 && n <= 107) index = n - 100 + 8
          else if (n === 38 || n === 48) {
            if (codes[i + 1] === 5 && codes[i + 2] >= 0 && codes[i + 2] <= 255) {
              index = codes[i + 2]
              i += 2
            } else if (
              codes[i + 1] === 2 &&
              codes.slice(i + 2, i + 5).length === 3 &&
              codes.slice(i + 2, i + 5).every((x) => x >= 0 && x <= 255)
            ) {
              value = `rgb(${codes[i + 2]}, ${codes[i + 3]}, ${codes[i + 4]})`
              i += 4
            }
          }
          if (index !== undefined) {
            state[key] = color(index)
            state[idx] = index
          } else if (value) {
            state[key] = value
            delete state[idx]
          }
        }
      }
    }
    emit(input.slice(pos))
    return out
  }
  return {
    parse,
    snapshot() { return { state: { ...state }, inverse } },
    restore(snapshot: { state: AnsiStyle; inverse: boolean }) {
      state = { ...snapshot.state }
      inverse = snapshot.inverse
    },
    reset() {
      state = {}
      inverse = false
    },
  }
}
/** Parse ANSI styled text with a fresh parser. */
export function parseAnsi(s: string): AnsiSegment[] {
  return createAnsiParser().parse(s)
}
/** Parse lines while retaining style across line boundaries. */
export function parseAnsiLines(lines: string[]): AnsiSegment[][] {
  const parser = createAnsiParser()
  return lines.map((line) => parser.parse(line))
}
