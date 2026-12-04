// Unit tests for the project administration wire (lib/remoteDesktop/projectAdmin.ts)
// and the project list's conflict count (controller/protocol.ts).
// Run: node --test src/lib/__tests__/remoteProjectAdmin.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { parseStreamPayload } from '../../controller/protocol.ts'
import {
  boardGroups,
  projectAddCmd,
  projectBoardSetCmd,
  projectConflictResolveCmd,
  projectGroupSetCmd,
  projectToolPermSetCmd,
  projectWorktreeSetCmd,
} from '../remoteDesktop/projectAdmin.ts'

test('project_settings narrows every list and keeps unknown fields out', () => {
  const p = parseStreamPayload({
    kind: 'project_settings',
    project_id: 'p1',
    name: 'demo',
    path: '/home/dev/demo',
    repos: [
      { id: 'r1', name: 'demo', provider: 'github', github_owner: 'acme', github_repo: 'demo', token: 'x' },
      { id: 'r2', name: 'infra', provider: 'gitlab', gitlab_project_path: 'acme/infra' },
      { name: 'no-id' },
    ],
    worktrees: [{ id: 'w1', branch: 'devdy/fx', base_ref: 'origin/main', path: '/p', created_at: 'c' }, { id: 'w2' }],
    boards: [{ id: 'b1', title: 'Roadmap', url: 'https://github.com/orgs/acme/projects/1', account_id: 'g1', account_label: 'work' }],
    board_id: 'b1',
    skill_groups: [{ group_id: 'g1', name: 'fe', description: 'd', member_count: 2, applied_count: 1, linked: true, state: 'mixed' }],
    rule_groups: [{ group_id: 'g2', name: 'x', state: 'weird' }],
    conflicts: [{ id: 'k1', kind: 'skill', name: 'git-flow', engine: 'claude', detected_at: 'd' }, { id: 'k2', kind: 'other' }],
    instruction_warnings: [{ code: 'claude_reads_agents_md' }, 'junk'],
    tool_perms: { allow: ['Bash', 3], deny: [] },
  })
  assert.equal(p.kind, 'project_settings')
  assert.deepEqual(p.repos.map((r) => r.id), ['r1', 'r2'])
  assert.equal('token' in p.repos[0], false)
  assert.equal(p.repos[1].provider, 'gitlab')
  assert.deepEqual(p.worktrees.map((w) => w.base_ref), ['origin/main'])
  assert.equal(p.boards[0].account_username, null)
  assert.equal(p.skill_groups[0].state, 'mixed')
  assert.equal(p.rule_groups[0].state, 'off')
  assert.deepEqual(p.conflicts.map((c) => c.id), ['k1'])
  assert.deepEqual(p.instruction_warnings, [{ code: 'claude_reads_agents_md' }])
  assert.deepEqual(p.tool_perms, { allow: ['Bash'], deny: [] })
  assert.equal(p.worktree_base_branch, null)

  const noPerms = parseStreamPayload({ kind: 'project_settings', project_id: 'p1', name: 'n', path: '/p' })
  assert.equal(noPerms.tool_perms, null, 'the desktop window did not answer')
  assert.equal(parseStreamPayload({ kind: 'project_settings', name: 'n', path: '/p' }), null)
})

test('project_detected keeps repos with a name and a folder', () => {
  const p = parseStreamPayload({
    kind: 'project_detected',
    path: '/home/dev/app',
    name: 'app',
    repos: [{ name: 'app', path: '/home/dev/app', provider: 'github', github_owner: 'a', github_repo: 'app' }, { name: 'x' }],
  })
  assert.equal(p.kind, 'project_detected')
  assert.equal(p.repos.length, 1)
  assert.equal(p.repos[0].github_owner, 'a')
})

test('project_list carries a positive conflict count only', () => {
  const p = parseStreamPayload({
    kind: 'project_list',
    projects: [
      { id: 'a', name: 'a', path: '/a', conflicts: 2 },
      { id: 'b', name: 'b', path: '/b', conflicts: 0 },
      { id: 'c', name: 'c', path: '/c', conflicts: 'x' },
    ],
  })
  assert.equal(p.projects[0].conflicts, 2)
  assert.equal('conflicts' in p.projects[1], false)
  assert.equal('conflicts' in p.projects[2], false)
})

test('boards group under their account, in order', () => {
  const b = (id, account) => ({ id, title: id, url: `u/${id}`, account_id: account, account_label: account, account_username: null })
  const groups = boardGroups([b('1', 'work'), b('2', 'oss'), b('3', 'work')])
  assert.deepEqual(groups.map((g) => [g.accountId, g.boards.map((x) => x.id)]), [['work', ['1', '3']], ['oss', ['2']]])
})

test('commands carry ids and the patch the Host reads', () => {
  const add = projectAddCmd({ path: '~/app', name: 'App', repos: [], clientMsgId: 'm1' })
  assert.deepEqual(add, { kind: 'cmd', action: 'project_add', path: '~/app', client_msg_id: 'm1', patch: { name: 'App', repos: [] } })
  assert.deepEqual(projectBoardSetCmd('p', null), { kind: 'cmd', action: 'project_board_set', project_id: 'p' })
  assert.equal(projectBoardSetCmd('p', 'b').item_id, 'b')
  assert.deepEqual(projectGroupSetCmd('p', 'rule', 'g', false), {
    kind: 'cmd', action: 'project_group_set', project_id: 'p', item_id: 'g', enabled: false, patch: { kind: 'rule' },
  })
  assert.deepEqual(projectConflictResolveCmd('p', 'skill', 'k', true).patch, { kind: 'skill', overwrite: true })
  assert.deepEqual(projectToolPermSetCmd('p', 'reset_all').patch, { op: 'reset_all' })
  assert.deepEqual(projectToolPermSetCmd('p', 'deny', 'Bash').patch, { op: 'deny', tool: 'Bash' })
  assert.deepEqual(projectWorktreeSetCmd('p', { baseBranch: null, setupCmd: 'pnpm i' }).patch, { base_branch: null, setup_cmd: 'pnpm i' })
})
