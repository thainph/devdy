// sessions_search's streaming reader (lib/transcript.mjs searchRunTranscript):
// same hits as the old read-everything path, first match only, byte cap, and
// the same candidate fallback (a log without messages → transcript_path).
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { searchRunTranscript, readRunTranscript, findSnippet } from './lib/transcript.mjs';

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'devdy-transcript-'));
fs.mkdirSync(path.join(dir, '.devdy', 'runs'), { recursive: true });
const line = (role, text) => JSON.stringify({ type: role, message: { role, content: [{ type: 'text', text }] } });
const write = (name, lines) => {
  const file = path.join(dir, name);
  fs.writeFileSync(file, lines.join('\n') + '\n');
  return file;
};

let failed = 0;
async function check(name, fn) {
  try {
    await fn();
    console.log(`  ok   ${name}`);
  } catch (e) {
    failed += 1;
    console.log(`  FAIL ${name}\n       ${e.message}`);
  }
}

write('.devdy/runs/r1.log', [
  JSON.stringify({ type: 'system', subtype: 'init' }),
  line('user', 'Please fix the Login bug'),
  line('assistant', 'Đã sửa lỗi đăng nhập: the login flow now retries.'),
  'not json',
  line('assistant', 'second login mention'),
]);

await check('finds the first match, like findSnippet over the whole transcript', async () => {
  for (const q of ['login', 'LOGIN BUG', 'đăng nhập', 'retries.', 'flow now']) {
    const r = await searchRunTranscript({ id: 'r1' }, dir, q);
    const old = findSnippet(readRunTranscript({ id: 'r1' }, dir).messages, q);
    assert.deepEqual(r.hit, old, q);
  }
});

await check('no match → hit null but the transcript counts as scanned', async () => {
  const r = await searchRunTranscript({ id: 'r1' }, dir, 'nowhere-to-be-found');
  assert.equal(r.hit, null);
  assert.ok(r.source.endsWith('r1.log'));
});

await check('a log without messages falls back to transcript_path; none at all → null', async () => {
  write('.devdy/runs/r2.log', [JSON.stringify({ type: 'system', subtype: 'init' })]);
  const other = write('other.jsonl', [line('assistant', 'fallback hit here')]);
  const r = await searchRunTranscript({ id: 'r2', transcript_path: other }, dir, 'fallback');
  assert.equal(r.source, other);
  assert.match(r.hit.snippet, /fallback hit/);
  assert.equal(await searchRunTranscript({ id: 'missing' }, dir, 'x'), null);
});

await check('reads at most maxBytes of a file', async () => {
  const filler = line('assistant', 'x'.repeat(1000));
  write('.devdy/runs/r3.log', [...Array(200).fill(filler), line('assistant', 'needle at the end')]);
  const capped = await searchRunTranscript({ id: 'r3' }, dir, 'needle', 64 * 1024);
  assert.equal(capped.hit, null);
  assert.equal(capped.truncated, true);
  assert.equal((await searchRunTranscript({ id: 'r3' }, dir, 'xxxx', 64 * 1024)).truncated, false);
  assert.ok((await searchRunTranscript({ id: 'r3' }, dir, 'needle')).hit);
});

fs.rmSync(dir, { recursive: true, force: true });
if (failed) {
  console.log(`\n${failed} failed`);
  process.exit(1);
}
console.log('\nAll checks passed.');
