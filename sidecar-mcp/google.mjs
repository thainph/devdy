#!/usr/bin/env node
// Devdy built-in MCP server: Google (stdio, JSON-RPC 2.0).
//
// One server covering Drive, Sheets, Gmail and Calendar. All of them share the same gate
// (an OAuth client + at least one connected account), the same credentials and
// the same lifetime, so splitting them into separate processes bought nothing —
// see `with_builtin_google` in src-tauri/src/commands/mcp.rs.
//
// Injected under the key `google`, so tools are namespaced `mcp__google__*`.
// Each group keeps its own prefix because the groups genuinely collide: Drive
// and Gmail both define `search` and `delete`, and "read" means something very
// different to each. The prefix is what keeps `drive_delete` (permanent file
// removal) from being confused with `mail_delete` (permanent message removal).
//
// Zero runtime dependencies (Node 18+ global fetch).

import { enableCompileCache } from 'node:module';
if (typeof enableCompileCache === 'function') enableCompileCache();

import { runServer } from './lib/google.mjs';

/** Copy a tool group under `<prefix><name>`. `runServer` mutates each
 *  `inputSchema.properties` to add the shared `account` argument, so clone both
 *  levels and leave the group modules' own objects alone. */
function prefixed(prefix, group) {
  const out = {};
  for (const [name, tool] of Object.entries(group)) {
    const schema = tool.inputSchema || { type: 'object' };
    out[`${prefix}${name}`] = {
      ...tool,
      inputSchema: { ...schema, properties: { ...schema.properties } },
    };
  }
  return out;
}

// Tool modules are loaded lazily on the first tools/list or tools/call so the
// initialize handshake completes fast (no need to parse ~1600 lines of tool
// definitions before replying to the client).
async function loadTools() {
  const [cal, drive, mail, sheets] = await Promise.all([
    import('./lib/google/calendar.mjs'),
    import('./lib/google/drive.mjs'),
    import('./lib/google/mail.mjs'),
    import('./lib/google/sheets.mjs'),
  ]);
  return {
    ...prefixed('drive_', drive.tools),
    ...prefixed('sheets_', sheets.tools),
    ...prefixed('mail_', mail.tools),
    ...prefixed('cal_', cal.tools),
  };
}

runServer({ serverInfo: { name: 'google', version: '1.0.0' }, loadTools, multiAccount: true });
