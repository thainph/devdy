#!/usr/bin/env node
// Bootstrap: enable Node compile cache before any module is loaded, then hand
// off to google-main.mjs.  Rust spawns this file by name; don't rename it.
// Only JSON-RPC frames go to stdout; never print here.
import { enableCompileCache } from 'node:module';
if (typeof enableCompileCache === 'function') enableCompileCache();
await import('./google-main.mjs');
