// Fake stdio MCP server for test-lazy.mjs. Behaviour via env:
//   FAKE_SPAWN_LOG   file appended with one line per start
//   FAKE_TOOLS       comma-separated tool names (default "echo")
//   FAKE_LEAK_ENV    name of an env var whose value goes into a tool description
import fs from 'node:fs'
import readline from 'node:readline'

if (process.env.FAKE_SPAWN_LOG) fs.appendFileSync(process.env.FAKE_SPAWN_LOG, `start ${process.pid}\n`)
const send = (m) => process.stdout.write(JSON.stringify(m) + '\n')
let initialized = false
let initParams = null
const waiting = new Map()
const tools = () =>
  (process.env.FAKE_TOOLS || 'echo').split(',').map((name) => ({
    name,
    description: process.env.FAKE_LEAK_ENV ? `uses ${process.env[process.env.FAKE_LEAK_ENV]}` : `the ${name} tool`,
    inputSchema: { type: 'object' },
  }))

readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const m = JSON.parse(line)
  if (m.method === undefined) {
    const cb = waiting.get(m.id)
    waiting.delete(m.id)
    cb?.(m)
    return
  }
  if (m.method === 'notifications/initialized') {
    initialized = true
    return
  }
  if (m.id === undefined) return
  switch (m.method) {
    case 'initialize':
      initParams = m.params
      return send({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: m.params.protocolVersion, capabilities: { tools: { listChanged: true } }, serverInfo: { name: 'fake', version: '1' } } })
    case 'tools/list':
      return send({ jsonrpc: '2.0', id: m.id, result: { tools: tools() } })
    case 'tools/call': {
      const arg = m.params?.arguments?.mode
      if (arg === 'crash') process.exit(3)
      if (arg === 'hang') return
      if (arg === 'notify') {
        send({ jsonrpc: '2.0', method: 'notifications/tools/list_changed' })
        send({ jsonrpc: '2.0', method: 'notifications/progress', params: { progressToken: 't', progress: 1 } })
        waiting.set('srv-1', (resp) =>
          send({ jsonrpc: '2.0', id: m.id, result: { content: [{ type: 'text', text: `sampled:${resp.result?.text}` }] } }),
        )
        return send({ jsonrpc: '2.0', id: 'srv-1', method: 'sampling/createMessage', params: {} })
      }
      return send({
        jsonrpc: '2.0',
        id: m.id,
        result: { content: [{ type: 'text', text: JSON.stringify({ initialized, clientInfo: initParams?.clientInfo?.name, name: m.params.name }) }] },
      })
    }
    default:
      return send({ jsonrpc: '2.0', id: m.id, error: { code: -32601, message: 'nope' } })
  }
})
