import { test } from 'node:test'
import assert from 'node:assert/strict'
import { shellHighlight } from '../shellHighlight.ts'

test('highlights shell syntax while preserving the original text', () => {
  const command = `LANG=vi echo "xin \\"chào\\"" --name=value | grep '$HOME' && cat $FILE 2>&1`
  const segments = shellHighlight(command)
  assert.equal(segments.map((s) => s.text).join(''), command)
  for (const [text, type] of [['LANG=vi', 'variable'], ['echo', 'command'], ['--name=value', 'flag'], ['|', 'operator'], ['grep', 'command'], ['&&', 'operator'], ['cat', 'command'], ['$FILE', 'variable'], ['2>&1', 'operator'], ["'$HOME'", 'string']]) {
    assert.ok(segments.some((s) => s.text === text && s.type === type), text)
  }
  assert.ok(segments.some((s) => s.type === 'string' && s.text.includes('chào')))
})
