// Unit tests for the Skills & Rules library wire (lib/remoteDesktop/library.ts)
// as parsed by controller/protocol.ts.
// Run: node --test src/lib/__tests__/remoteLibrary.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { parseStreamPayload } from '../../controller/protocol.ts'
import {
  applyOutcome,
  itemGroupsMap,
  libraryCreateCmd,
  libraryGroupMembersSetCmd,
  libraryImportCmd,
  libraryReapplyCmd,
  skillFileIssueKey,
  skillFileReadCmd,
} from '../remoteDesktop/library.ts'

test('library frames narrow items, groups and memberships', () => {
  const p = parseStreamPayload({
    kind: 'library',
    item_kind: 'skill',
    items: [
      { id: 's1', name: 'git-flow', description: 'Branching', target: 'codex', updated_at: 'u', source_path: '/host/x' },
      { id: 's2', name: 'x', target: 'gpt' },
      { name: 'no id' },
    ],
    groups: [{ id: 'g1', name: 'Core', color: 'info', position: 0, member_count: 1 }, { id: 'g2', name: 'Odd', color: 'red' }],
    item_groups: [['s1', 'g1'], ['bad'], [1, 2]],
  })
  assert.equal(p.kind, 'library')
  assert.equal(p.item_kind, 'skill')
  assert.deepEqual(p.items.map((i) => [i.id, i.target]), [['s1', 'codex'], ['s2', 'both']])
  assert.equal('source_path' in p.items[0], false, 'a Host path is never kept')
  assert.equal(p.groups[1].color, null)
  assert.deepEqual(p.item_groups, [['s1', 'g1']])
  assert.equal(parseStreamPayload({ kind: 'library', item_kind: 'mcp', items: [] }), null)
})

test('an item frame carries the markdown and the extra files', () => {
  const p = parseStreamPayload({
    kind: 'library_item',
    item_kind: 'skill',
    item: { id: 's1', name: 'git-flow', description: 'd', target: 'both', updated_at: 'u' },
    content: '---\nname: git-flow\n---\n',
    files: [{ path: 'references/a.md', size: 3 }, { size: 1 }],
  })
  assert.equal(p.content.startsWith('---'), true)
  assert.deepEqual(p.files, [{ path: 'references/a.md', size: 3 }])
  assert.equal(parseStreamPayload({ kind: 'library_item', item_kind: 'rule', item: { id: 'r' } }), null)
})

test('a skill file is text or an issue', () => {
  const ok = parseStreamPayload({ kind: 'skill_file', item_id: 's1', path: 'a.md', text: '# A' })
  assert.deepEqual([ok.text, ok.issue], ['# A', null])
  const big = parseStreamPayload({ kind: 'skill_file', item_id: 's1', path: 'b.bin', issue: 'too_large' })
  assert.deepEqual([big.text, big.issue], [null, 'too_large'])
  const odd = parseStreamPayload({ kind: 'skill_file', item_id: 's1', path: 'c', issue: 'weird' })
  assert.equal(odd.issue, 'unreadable')
  assert.equal(skillFileIssueKey('binary'), 'skills.detail.fileBinary')
  assert.equal(skillFileIssueKey('too_large'), 'skills.detail.fileTooLarge')
})

test('outcomes, exports and members', () => {
  const o = parseStreamPayload({ kind: 'library_outcome', command_id: 'c1', applied: 2, failed: ['web', 3], saved_without_folder: ['api'] })
  assert.deepEqual(applyOutcome(o), {
    applied: 2,
    failures: [{ project_id: 'web', project_name: 'web', error: '' }],
    saved_without_folder: [{ project_id: 'api', project_name: 'api' }],
  })
  assert.deepEqual(applyOutcome(null), { applied: 0, failures: [], saved_without_folder: [] })
  const e = parseStreamPayload({ kind: 'library_export', command_id: 'c2', file_name: 'git-flow.zip', data_base64: 'UEs=' })
  assert.equal(e.file_name, 'git-flow.zip')
  const m = parseStreamPayload({ kind: 'library_group_members', item_kind: 'rule', group_id: 'g1', item_ids: ['r1', 2] })
  assert.deepEqual(m.item_ids, ['r1'])
  assert.deepEqual(itemGroupsMap([['a', 'g1'], ['a', 'g2'], ['b', 'g1']]), { a: ['g1', 'g2'], b: ['g1'] })
})

test('commands name the kind and carry what the Host checks', () => {
  assert.deepEqual(
    libraryCreateCmd('rule', { name: 'r', description: 'd', target: 'both', content: 'x' }, 'm1'),
    { kind: 'cmd', action: 'library_create', client_msg_id: 'm1', patch: { kind: 'rule', name: 'r', description: 'd', target: 'both', content: 'x' } },
  )
  assert.deepEqual(libraryReapplyCmd('skill'), { kind: 'cmd', action: 'library_reapply', patch: { kind: 'skill' } })
  assert.equal(libraryReapplyCmd('skill', 's1').item_id, 's1')
  const zip = libraryImportCmd('skill', { name: 'a.zip', dataBase64: 'UEs=' }, 'm2')
  assert.deepEqual([zip.data_base64, zip.content, zip.file_name], ['UEs=', undefined, 'a.zip'])
  const md = libraryImportCmd('rule', { name: 'a.md', text: '# A' }, 'm3')
  assert.deepEqual([md.data_base64, md.content], [undefined, '# A'])
  assert.deepEqual(skillFileReadCmd('s1', 'refs/a.md'), { kind: 'cmd', action: 'skill_file_read', item_id: 's1', path: 'refs/a.md' })
  assert.deepEqual(libraryGroupMembersSetCmd('skill', 'g1', ['s1']).item_ids, ['s1'])
})
