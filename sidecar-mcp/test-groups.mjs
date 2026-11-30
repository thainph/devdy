#!/usr/bin/env node
// Skill / rule group tools of the built-in `devdy` MCP server (skill_groups_*,
// rule_groups_*): every call goes to the broker (a fake one here, answering
// like runs/broker/groups.rs). Checks the JSON-RPC surface: the tools are
// listed, bad arguments are rejected before the broker, requests carry op /
// kind / payload, and a missing broker fails cleanly. No network.
//
// Usage: node sidecar-mcp/test-groups.mjs

import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import net from 'node:net';

const HERE = dirname(fileURLToPath(import.meta.url));
const SERVER = join(HERE, 'index.mjs');

const failures = [];
const check = (ok, label, detail = '') => {
  if (!ok) failures.push(label);
  process.stdout.write(`${ok ? '  ok  ' : '  FAIL'} ${label}\n`);
  if (!ok && detail) process.stdout.write(`${detail}\n`);
};

const dir = mkdtempSync(join(tmpdir(), 'devdy-groups-'));

// ---- Fake broker ----------------------------------------------------------------

const GROUP = { id: 'g1', name: 'Backend', description: 'api work', color: 'info', position: 0, member_count: 2, updated_at: '' };
const MEMBERS = [{ id: 's1', name: 'sql' }, { id: 's2', name: 'http' }];
const sock = join(dir, 'broker.sock');
const brokerReqs = [];
const broker = net.createServer((c) => {
  let buf = '';
  c.on('data', (d) => {
    buf += d;
    const nl = buf.indexOf('\n');
    if (nl < 0) return;
    const req = JSON.parse(buf.slice(0, nl));
    brokerReqs.push(req);
    const answer = (o) => c.end(`${JSON.stringify(o)}\n`);
    if (req.run_id !== 'r1') return answer({ decision: 'deny', reason: 'no live run for this request' });
    const [op] = req.argv;
    const p = req.payload || {};
    if (p.group === 'ghost') return answer({ decision: 'deny', reason: 'group not found: ghost' });
    const data = {
      list: [GROUP],
      create: GROUP,
      update: { ...GROUP, ...p, color: p.color === undefined ? GROUP.color : p.color },
      delete: GROUP,
      members: { group: GROUP, members: MEMBERS },
      set_members: {
        group: GROUP,
        members: MEMBERS,
        outcome: { applied: 2, failures: [{ item_id: 's2', item_name: 'http', error: 'source missing' }] },
      },
    }[op];
    answer({ decision: 'allow', data });
  });
});
await new Promise((r) => broker.listen(sock, r));

// ---- Drive the server -------------------------------------------------------------

function drive(calls, env = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [SERVER], {
      env: { ...process.env, DEVDY_PROJECT_ID: 'p1', DEVDY_BROKER_SOCK: sock, DEVDY_RUN_ID: 'r1', DEVDY_DB_PATH: join(dir, 'none.db'), ...env },
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    let out = '';
    child.stdout.on('data', (d) => (out += d));
    child.on('error', reject);
    child.on('close', () => {
      const byId = new Map();
      let clean = true;
      for (const line of out.split('\n').filter((l) => l.trim())) {
        try {
          const m = JSON.parse(line);
          if (m.jsonrpc !== '2.0') clean = false;
          byId.set(m.id, m);
        } catch {
          clean = false;
        }
      }
      const res = Object.fromEntries(
        calls.map(([label, method], i) => {
          const m = byId.get(i + 1);
          if (method === 'tools/list') return [label, m?.result];
          const r = m?.result;
          return [label, { text: r?.content?.[0]?.text ?? '', isError: !!r?.isError }];
        }),
      );
      resolve({ res, clean });
    });
    calls.forEach(([, name, args], i) => {
      const msg =
        name === 'tools/list'
          ? { jsonrpc: '2.0', id: i + 1, method: 'tools/list' }
          : { jsonrpc: '2.0', id: i + 1, method: 'tools/call', params: { name, arguments: args } };
      child.stdin.write(`${JSON.stringify(msg)}\n`);
    });
    child.stdin.end();
  });
}

const OPS = ['list', 'members', 'create', 'update', 'delete', 'set_members'];
let { res: out, clean } = await drive([
  ['tools', 'tools/list'],
  ['list', 'skill_groups_list', {}],
  ['list-item', 'rule_groups_list', { item: 'git-flow' }],
  ['members', 'skill_groups_members', { group: 'Backend' }],
  ['create', 'skill_groups_create', { name: 'Backend', color: 'info', items: ['sql', 'http'] }],
  ['update', 'rule_groups_update', { group: 'g1', name: 'Server', color: 'none' }],
  ['delete', 'skill_groups_delete', { group: 'g1' }],
  ['set', 'skill_groups_set_members', { group: 'g1', add: ['http'], remove: ['old'] }],
  ['ghost', 'skill_groups_members', { group: 'ghost' }],
  ['bad-missing-group', 'skill_groups_members', {}],
  ['bad-empty-name', 'rule_groups_create', { name: '  ' }],
  ['bad-color', 'skill_groups_update', { group: 'g1', color: 'pink' }],
  ['bad-items', 'skill_groups_set_members', { group: 'g1', items: 'sql' }],
  ['bad-nothing', 'skill_groups_set_members', { group: 'g1' }],
]);

check(clean, 'stdout carries only JSON-RPC frames');
const names = (out.tools?.tools || []).map((t) => t.name);
for (const kind of ['skill', 'rule']) {
  for (const op of OPS) check(names.includes(`${kind}_groups_${op}`), `tools/list has ${kind}_groups_${op}`);
}
check(!names.some((n) => /groups_(enable|disable|project)/.test(n)), 'no project enable/disable tools');

check(out.list.text === '- [g1] Backend · 2 skill(s) · info — api work', 'list: one line per group', out.list.text);
check(out['list-item'].text.includes('rule(s)'), 'list: rule noun', out['list-item'].text);
check(out.members.text.includes('# Backend (g1) — 2 skill(s)') && out.members.text.includes('- [s2] http'), 'members: listed', out.members.text);
check(out.create.text.startsWith("Created skill group 'Backend' (g1)."), 'create: plain group result', out.create.text);
check(out.update.text.includes('[g1] Server · 2 rule(s) — api work') && !out.update.text.includes('info'), 'update: colour cleared', out.update.text);
check(out.delete.text === "Deleted skill group 'Backend' (g1).", 'delete', out.delete.text);
check(
  out.set.text.includes('has 2 skill(s): sql, http') && out.set.text.includes('Applied 2 newly added') && out.set.text.includes('! http: source missing'),
  'set_members: members, applied count, failures',
  out.set.text,
);
check(out.ghost.isError && out.ghost.text === 'Error: group not found: ghost', 'broker deny surfaces as a tool error', out.ghost.text);

for (const [label, why] of [
  ['bad-missing-group', 'group is required'],
  ['bad-empty-name', 'name is required'],
  ['bad-color', 'color must be one of'],
  ['bad-items', 'items must be a list of strings'],
  ['bad-nothing', 'pass items, add or remove'],
]) {
  check(out[label].isError && out[label].text.includes(why), `rejected: ${label}`, out[label].text);
}

const sent = (op) => brokerReqs.find((r) => r.tool === 'groups' && r.argv[0] === op);
check(
  JSON.stringify(sent('list')?.argv) === '["list","skill"]' && sent('list')?.project_id === 'p1' && sent('list')?.run_id === 'r1',
  'broker: op, kind, project and run sent',
);
check(JSON.stringify(sent('create')?.payload) === '{"name":"Backend","color":"info","items":["sql","http"]}', 'broker: create payload', JSON.stringify(sent('create')?.payload));
check(sent('update')?.payload?.color === null && !('description' in sent('update').payload), 'broker: "none" clears colour, omitted fields not sent');
check(JSON.stringify(sent('set_members')?.payload) === '{"group":"g1","add":["http"],"remove":["old"]}', 'broker: set_members payload');
check(brokerReqs.length === 8, 'bad arguments never reach the broker', String(brokerReqs.length));

// No broker configured: a clean tool error, nothing else on stdout.
({ res: out, clean } = await drive([['nobroker', 'skill_groups_list', {}]], { DEVDY_BROKER_SOCK: '' }));
check(clean, 'no broker: stdout still only JSON-RPC');
check(
  out.nobroker.isError && out.nobroker.text === 'Error: Devdy credential broker not configured for this server.',
  'no broker: clean error',
  out.nobroker.text,
);

broker.close();
rmSync(dir, { recursive: true, force: true });
if (failures.length) {
  process.stdout.write(`\n${failures.length} failure(s)\n`);
  process.exit(1);
}
process.stdout.write('\nall group tool checks passed\n');
