#!/usr/bin/env node
// Durability helpers of the built-in `devdy` MCP server: the crash-safe file
// replace used for SKILL.md / rule files / AGENTS.md, and the per-connection
// SQLite pragmas (synchronous = FULL, checkpoint_fullfsync) matching the app's
// pool in src-tauri/src/db.rs. No network.
//
// Usage: (cd sidecar-mcp && node test-atomic-write.mjs)

import assert from 'node:assert/strict';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, symlinkSync, lstatSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { writeFileAtomic } from './lib/atomic-write.mjs';

const dir = mkdtempSync(join(tmpdir(), 'devdy-atomic-'));
try {
  // New file, then a replace: content swapped, no temp file left behind.
  const f = join(dir, 'SKILL.md');
  writeFileAtomic(f, 'one\n');
  assert.equal(readFileSync(f, 'utf8'), 'one\n');
  writeFileAtomic(f, 'two — ü\n');
  assert.equal(readFileSync(f, 'utf8'), 'two — ü\n');
  assert.deepEqual(readdirSync(dir), ['SKILL.md']);

  // Permission bits of the replaced file are kept.
  chmodSync(f, 0o750);
  writeFileAtomic(f, 'three\n');
  assert.equal(statSync(f).mode & 0o7777, 0o750);

  // Through a symlink: the target changes, the link stays a link.
  const real = join(dir, 'real');
  mkdirSync(real);
  const target = join(real, 'rule.md');
  writeFileAtomic(target, 'old');
  const link = join(dir, 'link.md');
  symlinkSync(target, link);
  writeFileAtomic(link, 'new');
  assert.ok(lstatSync(link).isSymbolicLink());
  assert.equal(readFileSync(target, 'utf8'), 'new');

  // A failed replace (target is a non-empty directory) leaves no temp file.
  const busy = join(dir, 'busy');
  mkdirSync(join(busy, 'x'), { recursive: true });
  assert.throws(() => writeFileAtomic(busy, 'x'));
  assert.deepEqual(readdirSync(dir).sort(), ['SKILL.md', 'busy', 'link.md', 'real']);

  // The store's connection runs with FULL sync and full-fsync checkpoints.
  process.env.DEVDY_DB_PATH = join(dir, 'data.db');
  const { db } = await import('./lib/store.mjs');
  assert.equal(db().prepare('PRAGMA synchronous').get().synchronous, 2);
  assert.equal(db().prepare('PRAGMA checkpoint_fullfsync').get().checkpoint_fullfsync, 1);
  db().close();

  console.log('atomic-write: ok');
} finally {
  rmSync(dir, { recursive: true, force: true });
}
