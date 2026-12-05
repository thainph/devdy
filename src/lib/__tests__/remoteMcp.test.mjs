// Unit tests for the MCP servers wire (lib/remoteDesktop/mcp.ts) and the web
// sidebar row it unlocks (lib/sidebarLayout.ts).
// Run: node --test src/lib/__tests__/remoteMcp.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { parseStreamPayload } from '../../controller/protocol.ts'
import { formFromServer, formPayload } from '../mcpRows.ts'
import {
  keyHasValue,
  mcpServerCreateCmd,
  mcpServerTestCmd,
  mcpServerUpdateCmd,
  serverFromWire,
  webCanAddTransport,
  webCanDuplicate,
} from '../remoteDesktop/mcp.ts'
import { remoteHiddenRoutes } from '../sidebarLayout.ts'

const stdioWire = {
  id: 's1',
  name: 'notion',
  description: 'Notion',
  transport: 'stdio',
  command: 'npx',
  args: ['-y', 'srv', '--api-key', '***'],
  masked: true,
  env: [{ key: 'NOTION_TOKEN', has_value: true }, { key: 'EMPTY', has_value: false }],
  headers: [],
  enabled: true,
  created_at: '2026-01-01T00:00:00Z',
}

test('mcp_servers narrows servers, keys and the Google status', () => {
  const p = parseStreamPayload({
    kind: 'mcp_servers',
    servers: [stdioWire, { id: 'x', name: 'bad', transport: 'ftp' }, { name: 'no-id', transport: 'http' }],
    builtins: [{ name: 'devdy', enabled: true }, { name: 'google', enabled: false }],
    google_has_client: true,
    google_accounts: 2,
    default_engine: 'codex',
  })
  assert.equal(p.kind, 'mcp_servers')
  assert.deepEqual(p.servers.map((s) => s.id), ['s1'])
  assert.deepEqual(p.servers[0].env, stdioWire.env)
  assert.equal(p.servers[0].masked, true)
  assert.deepEqual(p.builtins, [{ name: 'devdy', enabled: true }, { name: 'google', enabled: false }])
  assert.equal(p.google_accounts, 2)
  assert.equal(p.default_engine, 'codex')
  assert.equal(parseStreamPayload({ kind: 'mcp_servers' }), null)
})

test('mcp_test_result: a missing message stays null', () => {
  assert.deepEqual(parseStreamPayload({ kind: 'mcp_test_result', item_id: 's1', ok: true }), {
    kind: 'mcp_test_result',
    item_id: 's1',
    ok: true,
    message: null,
  })
  assert.equal(parseStreamPayload({ kind: 'mcp_test_result', item_id: 's1' }), null)
})

test('the detail pane edits a listed server; the stored badge follows has_value', () => {
  const s = serverFromWire(stdioWire)
  assert.deepEqual(s.env_keys, ['NOTION_TOKEN', 'EMPTY'])
  assert.equal(keyHasValue(stdioWire, 'NOTION_TOKEN'), true)
  assert.equal(keyHasValue(stdioWire, 'EMPTY'), false)
})

test('an update sends name, description and its own key rows — never the target', () => {
  const server = serverFromWire(stdioWire)
  const form = formFromServer(server)
  form.name = 'notion2'
  form.command = 'sh' // read-only on the web; even if changed it is not sent
  form.argsText = '-c\nevil'
  form.envRows[0].value = 'new-secret'
  form.envRows.push({ key: 'WORKSPACE', value: 'w', existing: false })
  const cmd = mcpServerUpdateCmd(server, formPayload(form))
  assert.equal(cmd.action, 'mcp_server_update')
  assert.equal(cmd.item_id, 's1')
  assert.deepEqual(cmd.mcp, {
    name: 'notion2',
    description: 'Notion',
    env: [{ key: 'NOTION_TOKEN', value: 'new-secret' }, { key: 'EMPTY' }, { key: 'WORKSPACE', value: 'w' }],
  })
  for (const k of ['transport', 'command', 'args', 'url', 'headers']) assert.equal(k in cmd.mcp, false, k)
})

test('a create carries its client_msg_id and an http target', () => {
  const cmd = mcpServerCreateCmd(
    { name: 'ctx', description: '', transport: 'http', command: null, args: [], url: 'https://a.test/mcp', env: [], headers: [{ key: 'Authorization', value: 'v' }], enabled: true },
    'c-1',
  )
  assert.equal(cmd.client_msg_id, 'c-1')
  assert.deepEqual(cmd.mcp, { name: 'ctx', description: '', transport: 'http', url: 'https://a.test/mcp', headers: [{ key: 'Authorization', value: 'v' }], enabled: true })
})

test('a test sends only values typed for stored keys', () => {
  const server = serverFromWire(stdioWire)
  const cmd = mcpServerTestCmd(server, {
    id: 's1',
    transport: 'stdio',
    command: 'sh',
    args: [],
    url: null,
    env: [{ key: 'NOTION_TOKEN', value: 'typed' }, { key: 'EMPTY' }, { key: 'NEW', value: 'x' }],
    headers: [],
  })
  assert.deepEqual(cmd, { kind: 'cmd', action: 'mcp_server_test', item_id: 's1', mcp: { env: [{ key: 'NOTION_TOKEN', value: 'typed' }] } })
})

test('what the web may add or copy', () => {
  assert.equal(webCanAddTransport('stdio'), false)
  assert.equal(webCanAddTransport('http'), true)
  assert.equal(webCanDuplicate(stdioWire), false)
  assert.equal(webCanDuplicate({ ...stdioWire, transport: 'http', masked: false }), true)
  assert.equal(webCanDuplicate({ ...stdioWire, transport: 'http', masked: true }), false)
})

test('the MCP row shows only for a Host that serves it', () => {
  assert.ok(remoteHiddenRoutes([]).has('/mcp'))
  assert.ok(remoteHiddenRoutes(null).has('/mcp'))
  const served = remoteHiddenRoutes(['data', 'mcp_admin'])
  assert.equal(served.has('/mcp'), false)
  assert.ok(served.has('/skills') && served.has('/secret-notes'), 'the rest stay hidden')
})
