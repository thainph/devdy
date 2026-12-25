#!/usr/bin/env node
// vps_run of the built-in `devdy` MCP server: it reaches only servers mapped to
// the run's project, through the run's own ssh config + agent (Devdy loads the
// keys from the Keychain into that agent; no private key file exists). Also
// checks migration 0108 (servers.key_storage / public_key).
//
// Builds a throwaway DB from every real migration and puts a fake `ssh` first on
// PATH that records its argv and SSH_AUTH_SOCK, then drives `index.mjs` over
// stdio. No network.
//
// Usage: node sidecar-mcp/test-vps.mjs

import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { chmodSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { hostAlias, sshArgs, unreachableReason } from './lib/ssh.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const SERVER = join(HERE, 'index.mjs');
const MIGRATIONS = join(HERE, '..', 'src-tauri', 'migrations');
const PROJECT = 'proj-1';
const T0 = '2026-01-01T00:00:00Z';

const failures = [];
const check = (ok, label) => {
  if (!ok) failures.push(label);
  process.stdout.write(`${ok ? '  ok  ' : '  FAIL'} ${label}\n`);
};

// ---- Pure helpers ----------------------------------------------------------------

check(hostAlias('0b7e4c1a-3c2d') === 'devdy-0b7e4c1a-3c2d', 'hostAlias: devdy-<id>');
check(hostAlias('a b') === null && hostAlias('') === null && hostAlias('x*') === null, 'hostAlias: unsafe ids refused');
const args = sshArgs({ id: 's1' }, 'uptime', '/run/config');
check(
  JSON.stringify(args) === JSON.stringify(['-F', '/run/config', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=10', 'devdy-s1', 'uptime']),
  'sshArgs: the run config, the server alias, no -i',
);
check(!args.some((a) => a === '-i'), 'sshArgs: never an identity file');
check(/not mapped to this project/.test(unreachableReason({ id: 's', label: 'L' }, { mapped: false })), 'unmapped: refused');
check(/not set up/.test(unreachableReason({ id: 's', label: 'L' }, { mapped: true, env: {} })), 'no run config: refused');

// ---- Fixture -------------------------------------------------------------------

const appData = mkdtempSync(join(tmpdir(), 'devdy-vps-'));
const dbPath = join(appData, 'data.db');
const db = new DatabaseSync(dbPath);
for (const f of readdirSync(MIGRATIONS).filter((f) => /^\d{4}_.*\.sql$/.test(f)).sort()) {
  db.exec(readFileSync(join(MIGRATIONS, f), 'utf8'));
}
db.prepare("INSERT INTO projects (id, name, path, created_at) VALUES (?, 'proj', '/tmp/proj-1', ?)").run(PROJECT, T0);
const ins = db.prepare(
  "INSERT INTO servers (id, label, host, port, username, auth_method, private_key_path, created_at, key_storage) VALUES (?, ?, ?, 22, 'deploy', 'key', NULL, ?, 'keychain')",
);
ins.run('srv-mapped', 'Web', 'web.example.com', T0);
ins.run('srv-other', 'Other', 'other.example.com', T0);
db.prepare("INSERT INTO project_servers (project_id, server_id, role, created_at) VALUES (?, 'srv-mapped', 'production', ?)").run(PROJECT, T0);
const cols = db.prepare('PRAGMA table_info(servers)').all().map((c) => c.name);
check(cols.includes('key_storage') && cols.includes('public_key'), 'migration 0108: key_storage + public_key columns');

// The run's ssh setup (as Devdy writes it) and a fake ssh that records how it was called.
const runDir = join(appData, 'ssh-runs', 'run-1');
const config = join(runDir, 'config');
const sock = join(runDir, 'agent.sock');
const bin = join(appData, 'bin');
const record = join(appData, 'ssh-call.json');
for (const d of [runDir, bin]) {
  await import('node:fs').then((fs) => fs.mkdirSync(d, { recursive: true }));
}
writeFileSync(config, 'Host web devdy-srv-mapped\n    HostName web.example.com\n');
writeFileSync(
  join(bin, 'ssh'),
  `#!${process.execPath}\nrequire('node:fs').writeFileSync(${JSON.stringify(record)}, JSON.stringify({ argv: process.argv.slice(2), sock: process.env.SSH_AUTH_SOCK }));\nprocess.stdout.write('remote-ok\\n');\n`,
);
chmodSync(join(bin, 'ssh'), 0o755);

function drive(calls, extraEnv) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [SERVER], {
      env: { ...process.env, DEVDY_DB_PATH: dbPath, DEVDY_PROJECT_ID: PROJECT, ...extraEnv },
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    let out = '';
    child.stdout.on('data', (d) => (out += d));
    child.on('error', reject);
    child.on('close', () => {
      const byId = new Map();
      for (const line of out.split('\n').filter((l) => l.trim())) {
        const m = JSON.parse(line); // only JSON-RPC frames may reach stdout
        byId.set(m.id, m);
      }
      resolve(Object.fromEntries(calls.map(([label], i) => [label, byId.get(i + 1)?.result?.content?.[0]?.text ?? ''])));
    });
    calls.forEach(([, name, a], i) =>
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: i + 1, method: 'tools/call', params: { name, arguments: a } })}\n`),
    );
    child.stdin.end();
  });
}

const env = { PATH: `${bin}:${process.env.PATH}`, DEVDY_SSH_CONFIG: config, DEVDY_SSH_AUTH_SOCK: sock, SSH_AUTH_SOCK: '/user/agent' };
let out = await drive(
  [
    ['other', 'vps_run', { server_id: 'srv-other', command: 'uptime' }],
    ['mapped', 'vps_run', { server_id: 'srv-mapped', command: 'uptime' }],
  ],
  env,
);
check(/not mapped to this project/.test(out.other) && /map it in Devdy/.test(out.other), 'vps_run: an unmapped server is refused with a hint');
check(out.mapped.includes('remote-ok') && out.mapped.startsWith('✓'), 'vps_run: a mapped server runs');
const call = JSON.parse(readFileSync(record, 'utf8'));
check(call.argv[0] === '-F' && call.argv[1] === config && call.argv.includes('devdy-srv-mapped'), 'vps_run: through the run config');
check(!call.argv.includes('-i'), 'vps_run: no private key file');
check(call.sock === sock, "vps_run: the run's agent");

out = await drive([['no-config', 'vps_run', { server_id: 'srv-mapped', command: 'uptime' }]], { PATH: env.PATH, DEVDY_SSH_CONFIG: '' });
check(/not set up for this run/.test(out['no-config']), 'vps_run: no run ssh setup → clear error');

rmSync(appData, { recursive: true, force: true });
if (failures.length) {
  console.error(`\n${failures.length} failure(s)`);
  process.exit(1);
}
console.log('\nall vps checks passed');
