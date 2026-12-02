// The Remote Control handoff builds its transcript on the Host, in Rust
// (src-tauri/src/remote/handoff.rs `transcript_from_log`), from the same run log
// the desktop renders with parseStreamLogWindow → entriesToPlainText. Both sides
// render one fixture log and must equal the same expected text (the Rust test
// `fixture_matches_the_desktop_expected_text` asserts it too).
// Run: node --test src/lib/__tests__/handoffParity.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { register } from 'node:module'

// streamEvents.ts imports siblings without an extension (Vite style); resolve
// those to `.ts` so Node's type stripping can load the module graph.
register(
  'data:text/javascript,' +
    encodeURIComponent(`
      export async function resolve(spec, ctx, next) {
        try { return await next(spec, ctx) } catch (e) {
          if (spec.startsWith('.') && !/\\.[cm]?[jt]s$/.test(spec)) return next(spec + '.ts', ctx)
          throw e
        }
      }`),
)
const { entriesToPlainText, parseStreamLogWindow } = await import('../streamEvents.ts')

const dir = new URL('../../../src-tauri/src/remote/testdata/', import.meta.url)

test('desktop transcript of the handoff fixture equals the expected text', () => {
  // Records as the run-log pages hand them over: one per line, `\r` trimmed,
  // empty lines dropped.
  const records = readFileSync(new URL('handoff_fixture.log', dir), 'utf8')
    .split('\n')
    .map((l) => l.replace(/\r+$/, ''))
    .filter((l) => l.length > 0)
  const expected = readFileSync(new URL('handoff_fixture.expected.txt', dir), 'utf8').replace(/\n$/, '')
  assert.equal(entriesToPlainText(parseStreamLogWindow(records).entries), expected)
})
