// Preloaded by test-guard-cli.mjs: the real Agent SDK, except that claude.ai
// connectors are replaced by a local stdio server of the same name.
import { register } from 'node:module'

register('./stdio-connector-hooks.mjs', import.meta.url)
