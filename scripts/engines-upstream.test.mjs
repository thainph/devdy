// Offline tests for scripts/engines-upstream.mjs (no network, no model calls).
// Run with: node --test scripts/engines-upstream.test.mjs
import assert from 'node:assert/strict'
import { test } from 'node:test'

import {
  CODEX_KEYWORDS,
  DEVDY_CLAUDE_APIS,
  collectRefClosure,
  compareVersions,
  diffFieldSchema,
  diffJsonSchema,
  findSchemaDefinition,
  highlightCodexNotes,
  parseArgs,
  parseChangelogSections,
} from './engines-upstream.mjs'

// --- compareVersions ---

test('compareVersions: newer > older', () => {
  assert.equal(compareVersions('0.3.347', '0.3.346'), 1)
  assert.equal(compareVersions('1.0.0', '0.9.9'), 1)
  assert.equal(compareVersions('0.178.0', '0.177.4'), 1)
})

test('compareVersions: equal', () => {
  assert.equal(compareVersions('0.3.346', '0.3.346'), 0)
  assert.equal(compareVersions('26.15.0', '26.15.0'), 0)
})

test('compareVersions: older < newer', () => {
  assert.equal(compareVersions('0.3.345', '0.3.346'), -1)
  assert.equal(compareVersions('0.177.4', '0.178.0'), -1)
})

// --- parseChangelogSections ---

const FAKE_CHANGELOG = `
# Changelog

## 0.3.350

### Breaking Changes

- Removed the \`hooks\` option from query()

### Changed

- Updated systemPrompt handling with new behaviour

## 0.3.349

### Deprecated

- The \`allowedTools\` parameter is now deprecated

## 0.3.348

### Changed

- Internal refactoring, no public API changes

## 0.3.346

### Changed

- Previous release, should NOT appear in range
`.trim()

test('parseChangelogSections: extracts sections in (fromVer, toVer] range', () => {
  const sections = parseChangelogSections(FAKE_CHANGELOG, '0.3.346', '0.3.350')
  const versions = sections.map(s => s.version)
  assert.ok(versions.includes('0.3.350'), 'should include toVer')
  assert.ok(versions.includes('0.3.349'), 'should include intermediate')
  assert.ok(versions.includes('0.3.348'), 'should include intermediate')
  assert.ok(!versions.includes('0.3.346'), 'should NOT include fromVer')
})

test('parseChangelogSections: captures relevant lines under matching headers', () => {
  const sections = parseChangelogSections(FAKE_CHANGELOG, '0.3.346', '0.3.350')
  const v350 = sections.find(s => s.version === '0.3.350')
  assert.ok(v350, '0.3.350 section must exist')
  const text = v350.relevantLines.join('\n')
  assert.match(text, /Removed the/, 'Breaking Changes content included')
  assert.match(text, /Updated systemPrompt/, 'Changed content included')
})

test('parseChangelogSections: marks Devdy API matches', () => {
  const sections = parseChangelogSections(FAKE_CHANGELOG, '0.3.346', '0.3.350')
  // 'systemPrompt' is a Devdy API; 'allowedTools' too
  const allMatches = sections.flatMap(s => s.devdyMatches)
  assert.ok(allMatches.some(l => l.includes('systemPrompt')), 'systemPrompt flagged')
  assert.ok(allMatches.some(l => l.includes('allowedTools')), 'allowedTools flagged')
})

test('parseChangelogSections: returns empty when fromVer === toVer', () => {
  const sections = parseChangelogSections(FAKE_CHANGELOG, '0.3.350', '0.3.350')
  assert.equal(sections.length, 0)
})

test('parseChangelogSections: null fromVer returns all up to toVer', () => {
  const sections = parseChangelogSections(FAKE_CHANGELOG, null, '0.3.349')
  const versions = sections.map(s => s.version)
  assert.ok(versions.includes('0.3.349'))
  assert.ok(versions.includes('0.3.348'))
  assert.ok(!versions.includes('0.3.350'), '0.3.350 is above toVer')
})

// --- highlightCodexNotes ---

test('highlightCodexNotes: returns lines matching keywords', () => {
  const text = [
    'Nothing relevant here',
    'The app-server now handles things differently',
    'Added a new approval flow for tools',
    'Completely unrelated change',
    'removed the legacy config option',
    'Internal refactor',
  ].join('\n')
  const { highlighted } = highlightCodexNotes(text)
  assert.ok(highlighted.some(l => l.includes('app-server')), 'app-server matched')
  assert.ok(highlighted.some(l => l.includes('approval')), 'approval matched')
  assert.ok(highlighted.some(l => l.includes('config')), 'config matched')
  assert.ok(highlighted.some(l => l.includes('removed')), 'remove matched')
  assert.ok(!highlighted.some(l => l.includes('Internal refactor')), 'unrelated line excluded')
})

test('highlightCodexNotes: empty text gives empty result', () => {
  assert.deepEqual(highlightCodexNotes('').highlighted, [])
})

// --- diffJsonSchema ---

const makeSchema = (defs) => ({ $defs: defs })

test('diffJsonSchema: no diff when schemas are identical', () => {
  const schema = makeSchema({
    Foo: { type: 'object', properties: { a: { type: 'string' }, b: { type: 'number' } }, required: ['a'] },
  })
  const result = diffJsonSchema(schema, schema, ['Foo'])
  assert.deepEqual(result, {})
})

test('diffJsonSchema: reports removed fields', () => {
  const old = makeSchema({ Foo: { type: 'object', properties: { a: {}, b: {} } } })
  const nw  = makeSchema({ Foo: { type: 'object', properties: { a: {} } } })
  const result = diffJsonSchema(old, nw, ['Foo'])
  assert.ok(result.Foo, 'Foo should have diff')
  assert.ok(result.Foo.removedFields.includes('b'), 'b removed')
})

test('diffJsonSchema: reports new required fields', () => {
  const old = makeSchema({ Foo: { type: 'object', properties: { a: {}, b: {} }, required: ['a'] } })
  const nw  = makeSchema({ Foo: { type: 'object', properties: { a: {}, b: {} }, required: ['a', 'b'] } })
  const result = diffJsonSchema(old, nw, ['Foo'])
  assert.ok(result.Foo, 'Foo should have diff')
  assert.ok(result.Foo.newRequiredFields.some(f => f.includes('b')), 'b now required')
})

test('diffJsonSchema: ignores position shifts in anyOf', () => {
  const varA = { type: 'object', properties: { x: { type: 'string' } } }
  const varB = { type: 'object', properties: { y: { type: 'number' } } }
  const old = makeSchema({ Msg: { anyOf: [varA, varB] } })
  // Same variants but in opposite order — should be no diff
  const nw  = makeSchema({ Msg: { anyOf: [varB, varA] } })
  const result = diffJsonSchema(old, nw, ['Msg'])
  assert.deepEqual(result, {}, 'position shift in anyOf must not appear as diff')
})

test('diffJsonSchema: reports removed anyOf variant', () => {
  const varA = { type: 'object', properties: { x: { type: 'string' } } }
  const varB = { type: 'object', properties: { y: { type: 'number' } } }
  const old = makeSchema({ Msg: { anyOf: [varA, varB] } })
  const nw  = makeSchema({ Msg: { anyOf: [varA] } })
  const result = diffJsonSchema(old, nw, ['Msg'])
  assert.ok(result.Msg, 'Msg should have diff')
  assert.ok(result.Msg.removedFields.some(f => f.includes('anyOf variant removed')), 'removed variant reported')
})

test('diffJsonSchema: marks type as added when missing in old schema', () => {
  const old = makeSchema({})
  const nw  = makeSchema({ NewType: { type: 'object', properties: { z: {} } } })
  const result = diffJsonSchema(old, nw, ['NewType'])
  assert.ok(result.NewType?.added, 'NewType should be marked added')
})

test('diffJsonSchema: marks type as removed when missing in new schema', () => {
  const old = makeSchema({ OldType: { type: 'object', properties: { z: {} } } })
  const nw  = makeSchema({})
  const result = diffJsonSchema(old, nw, ['OldType'])
  assert.ok(result.OldType?.removed, 'OldType should be marked removed')
})

test('diffJsonSchema: skips types absent from both schemas', () => {
  const schema = makeSchema({ Foo: { type: 'object' } })
  const result = diffJsonSchema(schema, schema, ['NonExistent'])
  assert.deepEqual(result, {})
})

// --- diffFieldSchema (recursive field-schema comparison) ---

test('diffFieldSchema: reports removed enum value in a field', () => {
  // e.g. approvalPolicy loses the 'on-request' option
  const old = { type: 'string', enum: ['on-request', 'untrusted', 'never'] }
  const nw  = { type: 'string', enum: ['untrusted', 'never'] }
  const changes = diffFieldSchema(old, nw, 'approvalPolicy', null, null)
  assert.ok(changes.some(c => c.includes('on-request')), `expected on-request removal in ${JSON.stringify(changes)}`)
  assert.ok(!changes.some(c => c.includes('untrusted')), 'untrusted still present, must not be reported')
})

test('diffFieldSchema: does not report when enum order changes but all values present', () => {
  const old = { type: 'string', enum: ['a', 'b', 'c'] }
  const nw  = { type: 'string', enum: ['c', 'a', 'b'] }
  const changes = diffFieldSchema(old, nw, 'field', null, null)
  assert.deepEqual(changes, [], `unexpected changes: ${JSON.stringify(changes)}`)
})

test('diffFieldSchema: reports type change in a field', () => {
  const changes = diffFieldSchema({ type: 'string' }, { type: 'number' }, 'count', null, null)
  assert.ok(changes.some(c => c.includes("'string' →") || c.includes("'number'")), JSON.stringify(changes))
})

test('diffFieldSchema: reports nested property enum removal', () => {
  // A nested property schema with an enum change
  const old = { type: 'object', properties: { policy: { type: 'string', enum: ['on-request', 'never'] } } }
  const nw  = { type: 'object', properties: { policy: { type: 'string', enum: ['never'] } } }
  const changes = diffFieldSchema(old, nw, 'parent', null, null)
  assert.ok(changes.some(c => c.includes('on-request')), `expected on-request removal: ${JSON.stringify(changes)}`)
})

test('diffFieldSchema: does not report when field-level anyOf order shifts (same content)', () => {
  const varA = { type: 'string' }
  const varB = { type: 'number' }
  const old = { anyOf: [varA, varB] }
  const nw  = { anyOf: [varB, varA] }   // reversed, same content
  const changes = diffFieldSchema(old, nw, 'field', null, null)
  assert.deepEqual(changes, [], `anyOf index shift must not appear as diff: ${JSON.stringify(changes)}`)
})

test('diffJsonSchema: reports removed enum value via recursive field scan', () => {
  // Simulates approvalPolicy.enum losing 'on-request'
  const old = makeSchema({ Params: { type: 'object', properties: {
    approvalPolicy: { type: 'string', enum: ['on-request', 'untrusted', 'never'] },
  } } })
  const nw = makeSchema({ Params: { type: 'object', properties: {
    approvalPolicy: { type: 'string', enum: ['untrusted', 'never'] },
  } } })
  const result = diffJsonSchema(old, nw, ['Params'])
  assert.ok(result.Params, 'Params should have diff')
  const all = [...(result.Params.changedFields ?? []), ...(result.Params.removedFields ?? [])]
  assert.ok(all.some(c => c.includes('on-request')), `expected on-request in changedFields: ${JSON.stringify(all)}`)
})

test('diffJsonSchema: does not report diff when field anyOf index changes (same variants)', () => {
  const varA = { type: 'object', properties: { x: { type: 'string' } } }
  const varB = { type: 'object', properties: { y: { type: 'number' } } }
  const old = makeSchema({ Msg: { type: 'object', properties: { status: { anyOf: [varA, varB] } } } })
  const nw  = makeSchema({ Msg: { type: 'object', properties: { status: { anyOf: [varB, varA] } } } })
  const result = diffJsonSchema(old, nw, ['Msg'])
  assert.deepEqual(result, {}, `field-level anyOf index shift must not report diff: ${JSON.stringify(result)}`)
})

// --- findSchemaDefinition ---

test('findSchemaDefinition: finds in $defs', () => {
  const schema = { $defs: { Foo: { type: 'object' } } }
  assert.deepEqual(findSchemaDefinition(schema, 'Foo'), { type: 'object' })
})

test('findSchemaDefinition: finds in definitions', () => {
  const schema = { definitions: { Bar: { type: 'string' } } }
  assert.deepEqual(findSchemaDefinition(schema, 'Bar'), { type: 'string' })
})

test('findSchemaDefinition: finds by root title', () => {
  const schema = { title: 'Root', type: 'object' }
  assert.deepEqual(findSchemaDefinition(schema, 'Root'), schema)
})

test('findSchemaDefinition: returns null when not found', () => {
  assert.equal(findSchemaDefinition({}, 'Missing'), null)
  assert.equal(findSchemaDefinition(null, 'X'), null)
})

// --- parseArgs ---

test('parseArgs: defaults', () => {
  const o = parseArgs([])
  assert.equal(o.engine, null)
  assert.equal(o.apply, false)
  assert.equal(o.report, null)
  assert.equal(o.summary, null)
})

test('parseArgs: all flags', () => {
  const o = parseArgs(['--engine', 'codex', '--apply', '--report', 'out.md', '--summary', 'sum.json', '--artifact-dir', '/tmp/art', '--manifest', '/tmp/m.json'])
  assert.equal(o.engine, 'codex')
  assert.equal(o.apply, true)
  assert.equal(o.report, 'out.md')
  assert.equal(o.summary, 'sum.json')
  assert.equal(o.artifactDir, '/tmp/art')
  assert.equal(o.manifest, '/tmp/m.json')
})

test('parseArgs: rejects invalid engine', () => {
  assert.throws(() => parseArgs(['--engine', 'ruby']))
})

test('parseArgs: rejects unknown flag', () => {
  assert.throws(() => parseArgs(['--frobnicate']))
})

test('parseArgs: rejects flag without value', () => {
  assert.throws(() => parseArgs(['--report']))
})

// --- constants sanity ---

test('DEVDY_CLAUDE_APIS has expected entries', () => {
  const required = ['query', 'permissionMode', 'mcpServers', 'resume', 'systemPrompt', 'allowedTools']
  for (const k of required) assert.ok(DEVDY_CLAUDE_APIS.includes(k), `${k} must be in DEVDY_CLAUDE_APIS`)
})

test('CODEX_KEYWORDS has expected entries', () => {
  const required = ['app-server', 'approval', 'deprecat', 'remove']
  for (const k of required) assert.ok(CODEX_KEYWORDS.includes(k), `${k} must be in CODEX_KEYWORDS`)
})

// --- collectRefClosure ---

test('collectRefClosure: includes directly tracked types', () => {
  const schema = {
    $defs: {
      Foo: { type: 'object', properties: { x: { type: 'string' } } },
      Bar: { type: 'string' },
    },
  }
  const result = collectRefClosure(schema, ['Foo'])
  assert.ok('Foo' in result, 'tracked type Foo must be in closure')
  assert.ok(!('Bar' in result), 'unrelated type Bar must NOT be in closure')
})

test('collectRefClosure: pulls in $ref dependencies transitively', () => {
  const schema = {
    $defs: {
      Params: {
        type: 'object',
        properties: { policy: { $ref: '#/$defs/ApprovalPolicy' } },
      },
      ApprovalPolicy: { type: 'string', enum: ['on-request', 'deny', 'untrusted'] },
      Unrelated: { type: 'boolean' },
    },
  }
  const result = collectRefClosure(schema, ['Params'])
  assert.ok('Params' in result, 'tracked type must be included')
  assert.ok('ApprovalPolicy' in result, 'transitively referenced type must be included')
  assert.ok(!('Unrelated' in result), 'unreferenced type must be excluded')
})

// Regression: without collectRefClosure, this case was silently ignored because
// ApprovalPolicy was absent from oldMerged/newMerged, making resolveRef return
// the raw $ref object whose enum was never diffed.
test('diffJsonSchema: detects enum removal in a secondary ($ref) type', () => {
  const makeSchemaWithRef = (enumValues) => ({
    $defs: {
      Params: {
        type: 'object',
        properties: { policy: { $ref: '#/$defs/ApprovalPolicy' } },
      },
      ApprovalPolicy: { type: 'string', enum: enumValues },
    },
  })
  const old = makeSchemaWithRef(['on-request', 'deny', 'untrusted'])
  const nw  = makeSchemaWithRef(['on-request', 'untrusted'])  // 'deny' removed

  // Build closure the same way analyzeCodexBinaries does after the fix.
  const oldClosure = collectRefClosure(old, ['Params'])
  const newClosure = collectRefClosure(nw,  ['Params'])
  const result = diffJsonSchema({ $defs: oldClosure }, { $defs: newClosure }, ['Params'])

  assert.ok(result.Params, 'Params should have diff')
  const all = [...(result.Params.changedFields ?? []), ...(result.Params.removedFields ?? [])]
  assert.ok(all.some(c => c.includes('deny')), `expected "deny" removal in diff: ${JSON.stringify(all)}`)
})

// --- diffFieldSchema: recursive schema (cycle detection) ---

test('diffFieldSchema: does not stack-overflow on self-referential schema', () => {
  const recursiveSchema = {
    $defs: {
      Node: {
        type: 'object',
        properties: {
          value: { type: 'string' },
          children: { type: 'array', items: { $ref: '#/$defs/Node' } },
        },
      },
    },
  }
  // Should not throw RangeError; identical schemas must produce no diff.
  assert.doesNotThrow(() => {
    const result = diffJsonSchema(recursiveSchema, recursiveSchema, ['Node'])
    assert.deepEqual(result, {}, `identical recursive schemas must have no diff: ${JSON.stringify(result)}`)
  }, 'RangeError')
})

test('diffFieldSchema: detects property change in recursive schema without overflow', () => {
  const makeRecursive = (valueType) => ({
    $defs: {
      Node: {
        type: 'object',
        properties: {
          value: { type: valueType },
          children: { type: 'array', items: { $ref: '#/$defs/Node' } },
        },
      },
    },
  })
  const old = makeRecursive('string')
  const nw  = makeRecursive('number')
  assert.doesNotThrow(() => {
    const result = diffJsonSchema(old, nw, ['Node'])
    assert.ok(result.Node, 'Node should have diff')
    assert.ok(result.Node.changedFields.some(c => c.includes('value')), `value type change must be reported: ${JSON.stringify(result.Node.changedFields)}`)
  }, 'RangeError')
})
