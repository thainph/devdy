// Unit tests for lib/remoteDesktop/runComposer.ts (the web RunPane composer).
// Run: node --test src/lib/__tests__/runComposer.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  insertMention,
  mentionAt,
  mentionMatches,
  slashMatches,
  slashQuery,
  turnMentions,
  isSendableImage,
  webAllowAlways,
  wireDecision,
} from '../remoteDesktop/runComposer.ts'

test('slash palette: only a lone /word opens it', () => {
  assert.equal(slashQuery('/'), '')
  assert.equal(slashQuery('/comp'), 'comp')
  assert.equal(slashQuery('/compact now'), null)
  assert.equal(slashQuery('say /compact'), null)
  assert.deepEqual(slashMatches(['compact', 'clear', 'Cost'], 'c'), ['compact', 'clear', 'Cost'])
  assert.deepEqual(slashMatches(['compact', 'clear'], 'cl'), ['clear'])
})

test('mention: the @word under the caret', () => {
  assert.deepEqual(mentionAt('see @src/ma', 11), { start: 4, query: 'src/ma' })
  assert.deepEqual(mentionAt('@', 1), { start: 0, query: '' })
  assert.equal(mentionAt('mail@host', 9), null)
  assert.equal(mentionAt('see @src now', 12), null)
  assert.equal(mentionAt('plain', 5), null)
})

test('mention ranking: basename first, then path, then fuzzy', () => {
  const files = ['docs/main.md', 'src/main.ts', 'src/domain/app.ts', 'src/m/a/i/n.ts']
  assert.equal(mentionMatches(files, 'main.ts')[0], 'src/main.ts')
  assert.deepEqual(mentionMatches(files, 'main').slice(0, 2).sort(), ['docs/main.md', 'src/main.ts'])
  assert.ok(mentionMatches(files, 'main').includes('src/domain/app.ts'))
  assert.deepEqual(mentionMatches(files, ''), files)
  assert.deepEqual(mentionMatches(files, 'zzz'), [])
})

test('mention insert replaces the @query with a backticked path', () => {
  const r = insertMention('look at @ma please', 8, 11, 'src/main.ts')
  assert.equal(r.text, 'look at `src/main.ts`  please')
  assert.equal(r.caret, 'look at `src/main.ts` '.length)
})

test('turn mentions: backticked paths that exist, once each', () => {
  const files = ['src/a.ts', 'src/b']
  assert.deepEqual(turnMentions('fix `src/a.ts` and `src/b/` and `nope` and `src/a.ts`', files), ['src/a.ts', 'src/b'])
})

test('prompt answers map to wire decisions', () => {
  assert.equal(wireDecision('allow', false), 'allow_once')
  assert.equal(wireDecision('allow', true), 'allow_always')
  assert.equal(wireDecision('deny', false), 'deny_once')
  assert.equal(wireDecision('deny', true), 'deny_always')
})

test('Always is never offered for a broker prompt or a Host without remember', () => {
  assert.equal(webAllowAlways({}, true), true)
  assert.equal(webAllowAlways({ once_only: true }, true), false)
  assert.equal(webAllowAlways({}, false), false)
  // The Host refuses Always for these tools (handler.rs remember_applies).
  for (const tool_name of ['MCP', 'ExitPlanMode', 'AskUserQuestion']) {
    assert.equal(webAllowAlways({ tool_name }, true), false, tool_name)
  }
  assert.equal(webAllowAlways({ tool_name: 'Bash' }, true), true)
  assert.equal(webAllowAlways({ tool_name: 'mcp__devdy__notes_list' }, true), true)
})

test('only PNG / JPEG / GIF / WebP go with a turn', () => {
  for (const mime of ['image/png', 'image/jpeg', 'IMAGE/GIF', 'image/webp']) assert.equal(isSendableImage(mime), true, mime)
  for (const mime of ['application/pdf', 'application/zip', 'image/svg+xml', 'image/heic', 'text/plain', ''])
    assert.equal(isSendableImage(mime), false, mime)
})
