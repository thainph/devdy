#!/usr/bin/env node
// Output backpressure in the built-in `devdy` MCP server: with a client that
// doesn't read for a while, every answer still arrives, whole and in request
// order, and the server exits only after its queued frames are written (stdin
// closed right after the requests). No DB / network needed (tools/list only).
//
// Usage: (cd sidecar-mcp && node test-backpressure.mjs)

import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const SERVER = join(dirname(fileURLToPath(import.meta.url)), 'index.mjs');
const N = 300; // each tools/list answer is tens of KB → far past a pipe's buffer

test('a slow client gets every frame, in order, before the server exits', { timeout: 20000 }, async () => {
  const child = spawn(process.execPath, [SERVER], { stdio: ['pipe', 'pipe', 'pipe'] });
  child.stdout.pause(); // don't read yet: the server's writes back up
  let input = '';
  for (let id = 1; id <= N; id++) input += `${JSON.stringify({ jsonrpc: '2.0', id, method: 'tools/list' })}\n`;
  child.stdin.end(input);

  await new Promise((r) => setTimeout(r, 400));
  let out = '';
  child.stdout.setEncoding('utf8');
  child.stdout.on('data', (d) => (out += d));
  child.stdout.resume();
  const code = await new Promise((r) => child.on('close', (c) => r(c)));

  assert.equal(code, 0);
  const frames = out.split('\n').filter((l) => l.trim()).map((l) => JSON.parse(l));
  assert.equal(frames.length, N);
  frames.forEach((f, i) => {
    assert.equal(f.id, i + 1, 'frames in request order');
    assert.ok(f.result.tools.length > 10);
  });
});
