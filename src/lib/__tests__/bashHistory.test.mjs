// Unit tests for lib/bashHistory.ts (Bash commands side panel) and the
// `resultTs` lib/streamEvents.ts stamps on a tool entry when its result lands.
// Run: node --test src/lib/__tests__/bashHistory.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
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
const { parseStreamLogWindow } = await import('../streamEvents.ts')
const {
  bashHistory,
  bashMatches,
  bashSummary,
  filterBashCommands,
  highlightSegments,
  parseExitCode,
} = await import('../bashHistory.ts')

const T0 = Date.UTC(2026, 10, 30, 10, 0, 0)
const bash = (id, input, result, ts = T0, resultTs) => ({
  kind: 'tool',
  id,
  name: 'Bash',
  input,
  ts,
  ...(result ? { result } : {}),
  ...(resultTs !== undefined ? { resultTs } : {}),
})

test('a successful command: output, exit 0, duration', () => {
  const [c] = bashHistory([
    bash('t1', { command: 'git status', description: 'Show status' }, { content: ' M a.ts', is_error: false }, T0, T0 + 120),
  ])
  assert.equal(c.id, 't1')
  assert.equal(c.command, 'git status')
  assert.equal(c.description, 'Show status')
  assert.equal(c.status, 'success')
  assert.equal(c.exitCode, 0)
  assert.equal(c.output, ' M a.ts')
  assert.equal(c.startedAt, T0)
  assert.equal(c.endedAt, T0 + 120)
  assert.equal(c.durationMs, 120)
})

test('a Claude error result carries its exit code', () => {
  const [c] = bashHistory([
    bash('t1', { command: 'pnpm typecheck' }, { content: 'Exit code 2\nsrc/a.ts:1 error', is_error: true }, T0, T0 + 3400),
  ])
  assert.equal(c.status, 'failed')
  assert.equal(c.exitCode, 2)
  assert.equal(c.durationMs, 3400)
  assert.equal(parseExitCode('Exit code 127\nnot found'), 127)
  assert.equal(parseExitCode('boom'), null)
})

test('a Codex-style error (is_error only) has no exit code', () => {
  const [c] = bashHistory([bash('t1', { command: 'false' }, { content: 'something broke', is_error: true })])
  assert.equal(c.status, 'failed')
  assert.equal(c.exitCode, null)
})

test('no result yet: running while live, interrupted once the session ended', () => {
  const entries = [bash('t1', { command: 'sleep 10' })]
  const [live] = bashHistory(entries, { live: true })
  assert.equal(live.status, 'running')
  assert.equal(live.durationMs, null)
  assert.equal(live.exitCode, null)
  assert.equal(bashHistory(entries)[0].status, 'interrupted')
})

test('a background command absorbs its BashOutput polls by shell id', () => {
  const cmds = bashHistory([
    bash(
      'bg',
      { command: 'pnpm dev', run_in_background: true },
      { content: 'Command running in background with ID: shell_7', is_error: false },
      T0,
      T0 + 50,
    ),
    { kind: 'tool', id: 'x', name: 'Read', input: { file_path: '/a' }, result: { content: 'body', is_error: false } },
    {
      kind: 'tool',
      id: 'p1',
      name: 'BashOutput',
      input: { bash_id: 'shell_7' },
      ts: T0 + 1000,
      result: { content: '<status>running</status>\n\n<stdout>\nVITE ready\n</stdout>', is_error: false },
    },
    {
      kind: 'tool',
      id: 'p2',
      name: 'BashOutput',
      input: { bash_id: 'other' },
      result: { content: 'ignored', is_error: false },
    },
  ])
  assert.equal(cmds.length, 1, 'BashOutput polls are not rows of their own')
  const [c] = cmds
  assert.equal(c.background, true)
  assert.equal(c.status, 'interrupted')
  assert.equal(bashHistory([bash('bg', { command: 'x', run_in_background: true }, { content: 'started', is_error: false })], { live: true })[0].status, 'background')
  assert.equal(c.durationMs, null)
  assert.equal(c.output, 'Command running in background with ID: shell_7\nVITE ready')
})

test('a poll that sees the background command finish settles it', () => {
  const [c] = bashHistory([
    bash(
      'bg',
      { command: 'cargo build', run_in_background: true },
      { content: 'Command running in background with ID: b1', is_error: false },
      T0,
    ),
    {
      kind: 'tool',
      id: 'p1',
      name: 'BashOutput',
      input: { bash_id: 'b1' },
      ts: T0 + 5000,
      resultTs: T0 + 5100,
      result: { content: '<status>failed</status>\n<exit_code>101</exit_code>\n<stderr>error[E0425]</stderr>', is_error: false },
    },
  ])
  assert.equal(c.status, 'failed')
  assert.equal(c.exitCode, 101)
  assert.equal(c.durationMs, 5100)
  assert.match(c.output, /error\[E0425\]$/)
})

test('duration comes from the result timestamp of a parsed log', () => {
  const lines = [
    JSON.stringify({
      type: 'assistant',
      timestamp: '2026-11-30T10:00:00.000Z',
      message: { content: [{ type: 'tool_use', id: 't1', name: 'Bash', input: { command: 'ls' } }] },
    }),
    JSON.stringify({
      type: 'user',
      timestamp: '2026-11-30T10:00:02.500Z',
      message: { content: [{ type: 'tool_result', tool_use_id: 't1', is_error: false, content: 'a\nb' }] },
    }),
  ]
  const [c] = bashHistory(parseStreamLogWindow(lines).entries)
  assert.equal(c.durationMs, 2500)
  assert.equal(c.output, 'a\nb')
})

test('search and filters', () => {
  const cmds = bashHistory([
    bash('a', { command: 'git status', description: 'Show status' }, { content: 'clean', is_error: false }),
    bash('b', { command: 'pnpm lint' }, { content: 'Exit code 1\n1 problem', is_error: true }),
    bash('c', { command: 'pnpm dev', run_in_background: true }, { content: 'started', is_error: false }),
  ])
  const ids = (list) => list.map((c) => c.id)
  assert.ok(bashMatches(cmds[0], 'STATUS'), 'matches the command, any case')
  assert.ok(bashMatches(cmds[1], 'problem'), 'matches the output')
  assert.ok(bashMatches(cmds[0], 'show'), 'matches the description')
  assert.ok(!bashMatches(cmds[0], 'lint'))
  assert.deepEqual(ids(filterBashCommands(cmds, { query: '', onlyFailed: false, hideBackground: false })), ['a', 'b', 'c'])
  assert.deepEqual(ids(filterBashCommands(cmds, { query: 'pnpm', onlyFailed: false, hideBackground: true })), ['b'])
  assert.deepEqual(ids(filterBashCommands(cmds, { query: '', onlyFailed: true, hideBackground: false })), ['b'])
  assert.deepEqual(ids(filterBashCommands(cmds, { query: 'nothing', onlyFailed: false, hideBackground: false })), [])
})

test('highlightSegments splits out every match', () => {
  assert.deepEqual(highlightSegments('Error: an error', 'error'), [
    { text: 'Error', match: true },
    { text: ': an ', match: false },
    { text: 'error', match: true },
  ])
  assert.deepEqual(highlightSegments('abc', ''), [{ text: 'abc', match: false }])
  assert.deepEqual(highlightSegments('', 'x'), [])
})

test('summary counts failures and sums known durations', () => {
  const cmds = bashHistory([
    bash('a', { command: 'a' }, { content: '', is_error: false }, T0, T0 + 1500),
    bash('b', { command: 'b' }, { content: 'Exit code 1', is_error: true }, T0, T0 + 500),
    bash('c', { command: 'c' }, undefined, T0),
  ], { live: true })
  assert.deepEqual(bashSummary(cmds), { count: 3, failed: 1, totalMs: 2000 })
})

test('capOutput keeps both ends of a long output', async () => {
  const { capOutput } = await import('../bashHistory.ts')
  assert.deepEqual(capOutput('short', 10), { head: 'short', tail: '', omitted: 0 })
  assert.deepEqual(capOutput('a'.repeat(5) + 'm'.repeat(20) + 'z'.repeat(5), 5), {
    head: 'aaaaa',
    tail: 'zzzzz',
    omitted: 20,
  })
})


test('structured exit code survives parsing and takes precedence over output text', () => {
  const records = [
    JSON.stringify({ type: 'assistant', message: { content: [{ type: 'tool_use', id: 'codex', name: 'Bash', input: { command: 'false' } }] } }),
    JSON.stringify({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'codex', content: 'Exit code 99', is_error: true, exit_code: 7 }] } }),
  ]
  assert.equal(bashHistory(parseStreamLogWindow(records).entries)[0].exitCode, 7)
})
