export type ShellToken = 'plain' | 'command' | 'flag' | 'string' | 'operator' | 'variable'
export interface ShellSegment { text: string; type: ShellToken }

/** Tokenize shell text for display; the original text is always preserved. */
export function shellHighlight(command: string): ShellSegment[] {
  const tokens = /("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')|(2>&1|\|\||&&|>>|[|;><])|(\$\{[\w]+\}|\$[\w]+)|(\s+)|(--?[\w-]+(?:=[^\s|;&<>"']*)?)|([^\s|;&<>"'$]+|.)/gu
  const result: ShellSegment[] = []
  let expectCommand = true
  for (const match of command.matchAll(tokens)) {
    const [text, quote, operator, variable, whitespace, flag] = match
    let type: ShellToken = 'plain'
    if (quote) { type = 'string'; expectCommand = false }
    else if (operator) { type = 'operator'; if (/^(\|\||&&|\||;)$/.test(operator)) expectCommand = true }
    else if (variable) { type = 'variable'; expectCommand = false }
    else if (whitespace) { /* preserve whitespace */ }
    else if (expectCommand && /^[A-Za-z_]\w*=/.test(text)) type = 'variable'
    else if (expectCommand) { type = 'command'; expectCommand = false }
    else if (flag) type = 'flag'
    result.push({ text, type })
  }
  return result
}
