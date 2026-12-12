/**
 * Short display label for a model id — used in the run-settings trigger button
 * and chips.
 *
 * Rules (most specific first):
 *   claude-{family}-{major}-{minor}[1m]  →  "Family major.minor[ 1M]"
 *   claude-{family}-{major}[1m]          →  "Family major[ 1M]"
 *   gpt-{version}-{name}                 →  "Name version"
 *   gpt-{version}                        →  "GPT version"
 *   anything else                        →  strip "claude-" prefix
 */
export function shortModelLabel(id: string): string {
  if (!id) return ''

  // claude-opus-5-5[1m] → "Opus 5.5 1M"
  const c2 = id.match(/^claude-([a-z]+)-(\d+)-(\d+)(\[1m\])?$/i)
  if (c2) {
    const [, fam, maj, min, ctx] = c2
    return `${cap(fam)} ${maj}.${min}${ctx ? ' 1M' : ''}`
  }

  // claude-haiku-5[1m] → "Haiku 5[ 1M]"
  const c1 = id.match(/^claude-([a-z]+)-(\d+)(\[1m\])?$/i)
  if (c1) {
    const [, fam, maj, ctx] = c1
    return `${cap(fam)} ${maj}${ctx ? ' 1M' : ''}`
  }

  // gpt-6.1-terra → "Terra 6.1"
  const gptN = id.match(/^gpt-(\d+(?:\.\d+)?)-(.+)$/)
  if (gptN) {
    const [, ver, name] = gptN
    return `${cap(name)} ${ver}`
  }

  // gpt-5.5 → "GPT 5.5"
  const gptV = id.match(/^gpt-(\d+(?:\.\d+)?)$/)
  if (gptV) return `GPT ${gptV[1]}`

  return id.replace(/^claude-/, '')
}

function cap(s: string): string {
  return s.length ? s[0].toUpperCase() + s.slice(1) : s
}
