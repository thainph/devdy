/** Result of inserting a block at a caret position. */
export interface InsertResult { value: string; caret: number }

/** Insert `body` at `caret` in `text`, placed on its own line.
 * Returns the new string value and the caret position after the insertion. */
export function insertAtCaret(text: string, caret: number, body: string): InsertResult {
  const before = text.slice(0, caret)
  const after = text.slice(caret)
  const sep = before.length && !/\n$/.test(before) ? '\n' : ''
  const insert = `${sep}${body}`
  return { value: before + insert + after, caret: (before + insert).length }
}
