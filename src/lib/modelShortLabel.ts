const KNOWN: Record<string, string> = {
  'claude-opus-5-5[1m]': 'Opus 5.5 1M',
  'claude-opus-5-5': 'Opus 5.5',
  'claude-opus-4-8[1m]': 'Opus 4.8 1M',
  'claude-opus-4-8': 'Opus 4.8',
  'claude-sonnet-4-6[1m]': 'Sonnet 4.6 1M',
  'claude-sonnet-4-6': 'Sonnet 4.6',
  'claude-fable-5-1': 'Fable 5.1',
  'claude-haiku-4-5': 'Haiku 4.5',
  'gpt-6.1-terra': 'Terra 6.1',
  'gpt-6.1-sol': 'Sol 6.1',
  'gpt-6-astra': 'Astra 6',
  'gpt-6-luna': 'Luna 6',
}

export function shortModelLabel(id: string): string {
  if (!id) return id
  const known = KNOWN[id]
  if (known) return known
  return id.replace(/^claude-/, '').replace(/\[[^\]]*\]$/, '')
}
