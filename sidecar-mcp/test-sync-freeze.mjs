#!/usr/bin/env node
// Device sync freeze in the built-in `devdy` MCP server: while the Devdy app applies / undoes a
// device sync it sets the `device_sync_frozen` setting, and every tool that writes Devdy data
// (SQLite rows and skill / rule files) is refused with `sync_in_progress`, changing nothing —
// not even the rule file written before its row. Without the flag, the same calls go through.
//
// Builds a throwaway DB from every real migration, then drives `index.mjs` over stdio. No network.
//
// Usage: node sidecar-mcp/test-sync-freeze.mjs

import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';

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

// ---- Fixture -------------------------------------------------------------------

const appData = mkdtempSync(join(tmpdir(), 'devdy-freeze-'));
const dbPath = join(appData, 'data.db');
const db = new DatabaseSync(dbPath);
for (const f of readdirSync(MIGRATIONS).filter((f) => /^\d{4}_.*\.sql$/.test(f)).sort()) {
  db.exec(readFileSync(join(MIGRATIONS, f), 'utf8'));
}
db.prepare("INSERT INTO projects (id, name, path, created_at) VALUES (?, 'proj', '/tmp/proj-1', ?)").run(PROJECT, T0);
db.prepare("INSERT INTO notes (id, title, content, position, created_at, updated_at) VALUES ('n1', 'Note', 'before', 0, ?, ?)").run(T0, T0);
db.prepare(
  "INSERT INTO slack_threads (id, title, position, created_at, updated_at, channel_id, thread_ts, fetch_status, search_text) \
   VALUES ('st1', 'Thread', 0, ?, ?, 'C1', '1.0', 'ready', '')",
).run(T0, T0);

function drive(calls) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [SERVER], {
      env: { ...process.env, DEVDY_DB_PATH: dbPath, DEVDY_PROJECT_ID: PROJECT },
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
      resolve(Object.fromEntries(calls.map(([label], i) => [label, byId.get(i + 1)?.result ?? {}])));
    });
    calls.forEach(([, name, args], i) =>
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: i + 1, method: 'tools/call', params: { name, arguments: args } })}\n`),
    );
    child.stdin.end();
  });
}

const text = (r) => r?.content?.[0]?.text ?? '';
const refused = (r) => r.isError === true && text(r).includes('sync_in_progress');
const count = (sql) => db.prepare(sql).get().n;
const ruleFile = join(appData, 'rules', 'git.md');
const calls = [
  ['note-create', 'notes_create', { title: 'New', content: 'x' }],
  ['note-update', 'notes_update', { id: 'n1', content: 'after' }],
  ['todo-add', 'todos_add', { text: 'Ship it' }],
  ['rule-create', 'rules_create', { name: 'git', description: 'd', content: 'Commit in English.' }],
  ['thread-rename', 'slack_threads_rename', { id: 'st1', title: 'Renamed' }],
  ['note-read', 'notes_read', { id: 'n1' }],
];

// ---- Frozen: every write refused, nothing changed (rows and files) ----------------

db.prepare("INSERT OR REPLACE INTO settings (key, value) VALUES ('device_sync_frozen', ?)").run(JSON.stringify({ pid: 1, started_at: T0 }));
let out = await drive(calls);
for (const label of ['note-create', 'note-update', 'todo-add', 'rule-create', 'thread-rename']) {
  check(refused(out[label]), `frozen: ${label} refused with sync_in_progress`);
}
check(!refused(out['note-read']) && text(out['note-read']).includes('before'), 'frozen: reads still work');
check(count("SELECT COUNT(*) AS n FROM notes") === 1, 'frozen: no note created');
check(db.prepare("SELECT content FROM notes WHERE id = 'n1'").get().content === 'before', 'frozen: note unchanged');
check(count('SELECT COUNT(*) AS n FROM todos') === 0, 'frozen: no todo added');
check(count('SELECT COUNT(*) AS n FROM rules') === 0, 'frozen: no rule row');
check(!existsSync(ruleFile), 'frozen: no rule file written either');
check(db.prepare("SELECT title FROM slack_threads WHERE id = 'st1'").get().title === 'Thread', 'frozen: thread not renamed');

// ---- Not frozen: the same calls go through -----------------------------------------

db.prepare("DELETE FROM settings WHERE key = 'device_sync_frozen'").run();
out = await drive(calls);
for (const label of ['note-create', 'note-update', 'todo-add', 'rule-create', 'thread-rename']) {
  check(out[label].isError !== true, `not frozen: ${label} works (${text(out[label]).slice(0, 60)})`);
}
check(count('SELECT COUNT(*) AS n FROM notes') === 2, 'not frozen: note created');
check(db.prepare("SELECT content FROM notes WHERE id = 'n1'").get().content === 'after', 'not frozen: note updated');
check(count('SELECT COUNT(*) AS n FROM todos') === 1, 'not frozen: todo added');
check(count('SELECT COUNT(*) AS n FROM rules') === 1 && existsSync(ruleFile), 'not frozen: rule row and file');
check(db.prepare("SELECT title FROM slack_threads WHERE id = 'st1'").get().title === 'Renamed', 'not frozen: thread renamed');

// A rule update while frozen leaves its file alone (written inside the refused transaction).
db.prepare("INSERT OR REPLACE INTO settings (key, value) VALUES ('device_sync_frozen', '1')").run();
out = await drive([['rule-update', 'rules_update', { name: 'git', content: 'Changed while frozen.' }]]);
check(refused(out['rule-update']), 'frozen: rule update refused');
check(readFileSync(ruleFile, 'utf8') === 'Commit in English.', 'frozen: rule file content unchanged');

db.close();
rmSync(appData, { recursive: true, force: true });
if (failures.length) {
  process.stdout.write(`\n${failures.length} check(s) failed.\n`);
  process.exit(1);
}
process.stdout.write('\nAll checks passed.\n');
