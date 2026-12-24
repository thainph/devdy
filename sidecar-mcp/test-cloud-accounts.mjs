#!/usr/bin/env node
// `cloud_accounts_list` of the built-in `devdy` MCP server: the AWS / Azure /
// Cloudflare accounts enabled for the run's project, with the default marked —
// and never a secret, a signed-in email, OAuth scopes or a Devdy-internal id.
//
// Builds a throwaway DB from every real migration, then drives `index.mjs`
// over stdio. No network.
//
// Usage: node sidecar-mcp/test-cloud-accounts.mjs

import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';

const HERE = dirname(fileURLToPath(import.meta.url));
const SERVER = join(HERE, 'index.mjs');
const MIGRATIONS = join(HERE, '..', 'src-tauri', 'migrations');
const T0 = '2026-01-01T00:00:00Z';

const failures = [];
const check = (ok, label, detail = '') => {
  if (!ok) failures.push(label);
  process.stdout.write(`${ok ? '  ok  ' : '  FAIL'} ${label}\n`);
  if (!ok && detail) process.stdout.write(`${detail}\n`);
};

// ---- Fixture -------------------------------------------------------------------

const appData = mkdtempSync(join(tmpdir(), 'devdy-cloud-'));
const dbPath = join(appData, 'data.db');
const db = new DatabaseSync(dbPath);
for (const f of readdirSync(MIGRATIONS).filter((f) => /^\d{4}_.*\.sql$/.test(f)).sort()) {
  db.exec(readFileSync(join(MIGRATIONS, f), 'utf8'));
}
for (const [id, name] of [['p1', 'Alpha'], ['p2', 'Beta'], ['p3', 'Empty']]) {
  db.prepare('INSERT INTO projects (id, name, path, created_at) VALUES (?, ?, ?, ?)').run(id, name, `/tmp/${id}`, T0);
}
const run = (sql, ...args) => db.prepare(sql).run(...args);

run(`INSERT INTO aws_accounts (id, label, auth_method, account_id, region, profile_name, created_at)
     VALUES ('aws-internal-1', 'aws-dev', 'profile', '123456789012', 'eu-west-1', 'dev', ?)`, T0);
run("INSERT INTO project_aws_accounts (project_id, account_id, created_at) VALUES ('p1', 'aws-internal-1', ?)", T0);
run("UPDATE projects SET aws_account_id = 'aws-internal-1' WHERE id = 'p1'");

const cf = (id, label, cfId, cfName) =>
  run(`INSERT INTO cloudflare_accounts (id, label, cf_account_id, cf_account_name, user_email, scopes, created_at)
       VALUES (?, ?, ?, ?, 'owner-SECRET@example.com', '["scope-SECRET"]', ?)`, id, label, cfId, cfName, T0);
cf('cf-internal-1', 'edge', 'cfacc0001', 'Acme Corp');
cf('cf-internal-2', 'staging', null, null);
cf('cf-internal-3', 'other-project', 'cfacc0003', 'Elsewhere');
for (const id of ['cf-internal-1', 'cf-internal-2']) {
  run("INSERT INTO project_cloudflare_accounts (project_id, account_id, created_at) VALUES ('p1', ?, ?)", id, T0);
}
run("UPDATE projects SET cloudflare_account_id = 'cf-internal-1' WHERE id = 'p1'");
run("INSERT INTO project_cloudflare_accounts (project_id, account_id, created_at) VALUES ('p2', 'cf-internal-3', ?)", T0);

// ---- Drive the server -------------------------------------------------------------

function drive(calls, env = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [SERVER], {
      env: { ...process.env, DEVDY_DB_PATH: dbPath, DEVDY_PROJECT_ID: 'p1', DEVDY_BROKER_SOCK: '', DEVDY_RUN_ID: '', ...env },
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    let out = '';
    child.stdout.on('data', (d) => (out += d));
    child.on('error', reject);
    child.on('close', () => {
      const byId = new Map();
      for (const line of out.split('\n').filter((l) => l.trim())) {
        const m = JSON.parse(line);
        byId.set(m.id, m);
      }
      resolve(Object.fromEntries(calls.map(([label], i) => [label, byId.get(i + 1)?.result?.content?.[0]?.text ?? ''])));
    });
    calls.forEach(([, name, args], i) =>
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: i + 1, method: 'tools/call', params: { name, arguments: args } })}\n`),
    );
    child.stdin.end();
  });
}

const listTools = () =>
  new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [SERVER], {
      env: { ...process.env, DEVDY_DB_PATH: dbPath, DEVDY_PROJECT_ID: 'p1', DEVDY_BROKER_SOCK: '', DEVDY_RUN_ID: '' },
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    let out = '';
    child.stdout.on('data', (d) => (out += d));
    child.on('error', reject);
    child.on('close', () => {
      const m = out.split('\n').filter((l) => l.trim()).map((l) => JSON.parse(l)).find((m) => m.id === 1);
      resolve(m?.result?.tools ?? []);
    });
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} })}\n`);
    child.stdin.end();
  });

const tool = (await listTools()).find((t) => t.name === 'cloud_accounts_list');
check(Boolean(tool), 'tool is listed');
check(/AWS \/ Azure \/ Cloudflare/.test(tool?.description ?? ''), 'description names Cloudflare', tool?.description);
check((tool?.description ?? '').includes('DEVDY_CLOUDFLARE_ACCOUNT=<label>'), 'description gives the Cloudflare selector', tool?.description);
check((tool?.description ?? '').includes("DEVDY_AWS_ACCOUNTS='<default-label>,<label>,<tf-profile>=<label>'"), 'description gives the multi-account terraform syntax', tool?.description);

let out = await drive([['list', 'cloud_accounts_list', {}]]);
const lines = out.list.split('\n');
check(lines.includes('- Cloudflare: "edge" · account Acme Corp (cfacc0001) · default'), 'default Cloudflare account, with its target', out.list);
check(lines.includes('- Cloudflare: "staging"'), 'enabled, not yet validated account', out.list);
check(!out.list.includes('other-project'), "another project's account is not listed", out.list);
check(lines.some((l) => l.startsWith('- AWS: "aws-dev"')), 'AWS still listed', out.list);
check(
  lines.includes('- AWS: "aws-dev" · account 123456789012 · region eu-west-1 · profile dev · default · terraform profiles: aws-dev, dev'),
  'AWS line lists the terraform profile names',
  out.list,
);
check(!/SECRET|cf-internal|aws-internal/.test(out.list), 'no email, scopes or internal id', out.list);

out = await drive([['list', 'cloud_accounts_list', {}]], { DEVDY_PROJECT_ID: 'p2' });
check(out.list === '- Cloudflare: "other-project" · account Elsewhere (cfacc0003)', 'Cloudflare only, no default', out.list);

out = await drive([['list', 'cloud_accounts_list', {}]], { DEVDY_PROJECT_ID: 'p3' });
check(out.list === 'No AWS, Azure or Cloudflare accounts are enabled for this project.', 'nothing enabled', out.list);

out = await drive([['list', 'cloud_accounts_list', {}]], { DEVDY_PROJECT_ID: '' });
check(out.list === 'No AWS, Azure or Cloudflare accounts are enabled for this project.', 'no project', out.list);

db.close();
rmSync(appData, { recursive: true, force: true });
if (failures.length) {
  process.stdout.write(`\n${failures.length} failure(s)\n`);
  process.exit(1);
}
process.stdout.write('\nall cloud account checks passed\n');
