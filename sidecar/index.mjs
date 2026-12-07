#!/usr/bin/env node
// Bootstrap: enable Node compile cache before any module is loaded, then hand
// off to main.mjs.  Rust spawns this file by name; don't rename it.
import { enableCompileCache } from 'node:module'
if (typeof enableCompileCache === 'function') enableCompileCache()
await import('./main.mjs')
