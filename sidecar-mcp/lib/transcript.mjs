// Tolerant readers for Devdy run transcripts.
//
// Devdy persists each turn to two possible places:
//   1. `<project>/.devdy/runs/<run_id>.log` — NDJSON stream-json written by the
//      start/resume drain task (both engines).
//   2. the shared transcript store the CLI / IDE also write (Claude JSONL under
//      ~/.claude/projects, Codex rollout JSONL) — cached per run in
//      `runs.transcript_path`.
// The shapes differ slightly, so `extractMessage` is deliberately permissive:
// it digs out {role, text} from whatever nesting a line uses and skips the rest.

import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';

/** Flatten a message `content` (string | block[]) into plain text. */
function blockText(content) {
  if (content == null) return '';
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content
    .map((b) => {
      if (typeof b === 'string') return b;
      if (!b || typeof b !== 'object') return '';
      if (b.type === 'text') return b.text || '';
      if (b.type === 'tool_use') {
        const input = b.input ? ` ${JSON.stringify(b.input).slice(0, 400)}` : '';
        return `[tool_use: ${b.name || '?'}${input}]`;
      }
      if (b.type === 'tool_result') {
        return `[tool_result] ${blockText(b.content)}`.trim();
      }
      if (typeof b.text === 'string') return b.text;
      return '';
    })
    .filter(Boolean)
    .join('\n');
}

/** Pull a {role, text} pair out of one parsed NDJSON line, or null. */
function extractMessage(obj) {
  if (!obj || typeof obj !== 'object') return null;
  const m = obj.message && typeof obj.message === 'object' ? obj.message : obj;
  const role = m.role || obj.role || obj.type || '';
  const content = m.content ?? obj.content ?? obj.text;
  const text = blockText(content).trim();
  if (!text) return null;
  // Skip bookkeeping-only entries with no conversational content.
  if (role === 'system' && text.length < 2) return null;
  return { role: String(role || 'unknown'), text };
}

/** Parse an NDJSON transcript file into an ordered list of {role, text}. */
export function parseTranscript(raw) {
  const out = [];
  for (const line of raw.split('\n')) {
    const s = line.trim();
    if (!s) continue;
    let obj;
    try {
      obj = JSON.parse(s);
    } catch {
      continue;
    }
    const msg = extractMessage(obj);
    if (msg) out.push(msg);
  }
  return out;
}

/**
 * Resolve and read a run's transcript. `projectPath` is the run's project dir
 * (from the joined `projects.path`). Returns {messages, source, truncated} or null.
 *
 * Large files (> SEARCH_MAX_BYTES) are head-read to keep the same message order
 * as small logs (earliest turns first, matching renderTranscript's output).  An
 * explicit truncation sentinel is appended so the caller's markdown output
 * signals the cut-off rather than silently ending mid-session.
 */
export function readRunTranscript(run, projectPath) {
  const candidates = [];
  if (projectPath) {
    candidates.push(path.join(projectPath, '.devdy', 'runs', `${run.id}.log`));
  }
  if (run.transcript_path) candidates.push(run.transcript_path);
  for (const file of candidates) {
    try {
      if (!file || !fs.existsSync(file)) continue;
      let raw;
      let truncated = false;
      const { size } = fs.statSync(file);
      if (size <= SEARCH_MAX_BYTES) {
        raw = fs.readFileSync(file, 'utf8');
      } else {
        // Head-read: keep the same message order as small logs (oldest first).
        const buf = Buffer.allocUnsafe(SEARCH_MAX_BYTES);
        const fd = fs.openSync(file, 'r');
        try {
          const n = fs.readSync(fd, buf, 0, SEARCH_MAX_BYTES, 0);
          raw = buf.slice(0, n).toString('utf8');
        } finally {
          fs.closeSync(fd);
        }
        // The window may end mid-line; drop the incomplete last line.
        const lastNl = raw.lastIndexOf('\n');
        if (lastNl >= 0) raw = raw.slice(0, lastNl + 1);
        truncated = true;
      }
      const messages = parseTranscript(raw);
      if (!messages.length) continue;
      if (truncated) {
        const skipped = size - SEARCH_MAX_BYTES;
        messages.push({ role: 'system', text: `[transcript truncated — ${skipped.toLocaleString()} bytes not shown; use session_search to find content in the later part]` });
      }
      return { messages, source: file };
    } catch {
      // Unreadable candidate — try the next one.
    }
  }
  return null;
}

/** How much of one transcript file `searchRunTranscript` reads at most. */
export const SEARCH_MAX_BYTES = 16 * 1024 * 1024;

/**
 * Stream one transcript file looking for `query`. Stops at the first match and
 * after `maxBytes`. Resolves {hasMessages, hit} (hit as from findSnippet).
 */
async function searchFile(file, query, maxBytes) {
  const q = query.toLowerCase();
  // A JSON line can only hold a message containing `q` if the raw line holds it
  // too — when `q` is plain printable ASCII that no JSON encoder escapes and
  // that can't span blockText's own labels/joins or re-serialized tool input.
  // Then skip JSON.parse on lines that can't match (most of them).
  const prefilter = /^[\x20-\x7e]+$/.test(q) && !/["\\:,{}[\]<>&]/.test(q);
  const input = fs.createReadStream(file, { encoding: 'utf8', start: 0, end: maxBytes - 1 });
  const rl = readline.createInterface({ input, crlfDelay: Infinity });
  let hasMessages = false;
  try {
    for await (const line of rl) {
      const s = line.trim();
      if (!s) continue;
      if (hasMessages && prefilter && !s.toLowerCase().includes(q)) continue;
      let obj;
      try {
        obj = JSON.parse(s);
      } catch {
        continue;
      }
      const msg = extractMessage(obj);
      if (!msg) continue;
      hasMessages = true;
      const hit = findSnippet([msg], query);
      if (hit) return { hasMessages, hit };
    }
  } finally {
    rl.close();
    input.destroy();
  }
  return { hasMessages, hit: null };
}

/**
 * Async, streaming counterpart of `readRunTranscript` + `findSnippet` for
 * searching many runs without blocking the server: same candidate order (the
 * first candidate holding any message is the run's transcript), but reads only
 * up to the first match and at most `maxBytes` per file. Resolves
 * {hit, source, truncated} (hit null when no match; truncated when there was no
 * match and the file goes on past `maxBytes`) or null when there is no
 * transcript.
 */
export async function searchRunTranscript(run, projectPath, query, maxBytes = SEARCH_MAX_BYTES) {
  const candidates = [];
  if (projectPath) {
    candidates.push(path.join(projectPath, '.devdy', 'runs', `${run.id}.log`));
  }
  if (run.transcript_path) candidates.push(run.transcript_path);
  for (const file of candidates) {
    try {
      if (!file) continue;
      const { size } = await fs.promises.stat(file);
      const r = await searchFile(file, query, maxBytes);
      if (r.hasMessages) return { hit: r.hit, source: file, truncated: !r.hit && size > maxBytes };
    } catch {
      // Missing or unreadable candidate — try the next one.
    }
  }
  return null;
}

/** Render messages as a readable markdown transcript, capped at `maxChars`. */
export function renderTranscript(messages, maxChars = 8000) {
  const parts = messages.map((m) => `### ${m.role}\n${m.text}`);
  let text = parts.join('\n\n');
  if (text.length > maxChars) {
    text = `${text.slice(0, maxChars)}\n\n… [truncated, ${text.length - maxChars} more chars]`;
  }
  return text;
}

/** Find the first match of `query` in the transcript and return a snippet. */
export function findSnippet(messages, query, window = 220) {
  const q = query.toLowerCase();
  for (const m of messages) {
    const idx = m.text.toLowerCase().indexOf(q);
    if (idx >= 0) {
      const start = Math.max(0, idx - window / 2);
      const end = Math.min(m.text.length, idx + query.length + window / 2);
      const snippet = m.text.slice(start, end).replace(/\s+/g, ' ').trim();
      return { role: m.role, snippet: `${start > 0 ? '…' : ''}${snippet}${end < m.text.length ? '…' : ''}` };
    }
  }
  return null;
}
