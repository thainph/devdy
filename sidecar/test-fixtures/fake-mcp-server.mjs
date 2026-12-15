// A tiny stdio MCP server. argv[2] is its state dir:
//   calls.log   — every tool that really ran, one per line
//   labels.json — { tool: readOnly } overrides; a change is announced
import { appendFileSync, readFileSync, watchFile } from 'node:fs'
import { join } from 'node:path'
import readline from 'node:readline'

const dir = process.argv[2]
const send = (o) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...o }) + '\n')
const labels = () => {
  let over = {}
  try { over = JSON.parse(readFileSync(join(dir, 'labels.json'), 'utf8')) } catch { /* none */ }
  return { create: false, guide: true, ...over }
}
watchFile(join(dir, 'labels.json'), { interval: 100 }, () => send({ method: 'notifications/tools/list_changed' }))
readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const { id, method, params } = JSON.parse(line)
  if (id === undefined) return
  if (method === 'initialize') {
    send({ id, result: { protocolVersion: params.protocolVersion, capabilities: { tools: { listChanged: true } }, serverInfo: { name: 'fake', version: '1' } } })
  } else if (method === 'tools/list') {
    const tools = Object.entries(labels()).map(([name, readOnlyHint]) => ({ name, description: name, inputSchema: { type: 'object', properties: {} }, annotations: { readOnlyHint } }))
    send({ id, result: { tools } })
  } else if (method === 'tools/call') {
    appendFileSync(join(dir, 'calls.log'), params.name + '\n')
    send({ id, result: { content: [{ type: 'text', text: `ran ${params.name}` }] } })
  } else send({ id, result: {} })
}).on('close', () => process.exit(0))
