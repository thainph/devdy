// Unit tests for src/controller/mcpEnablePolicy.ts (mirrors the Host's
// `remote_url_allowed` / `web_may_enable` in src-tauri/src/remote/mcp_admin.rs).
// Run: node --test src/lib/__tests__/controllerMcpEnablePolicy.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { webMayEnableServer, webMayEnableUrl } from '../../controller/mcpEnablePolicy.ts'

test('local, private or plain-http targets are desktop-only (Host test list)', () => {
  for (const url of [
    'http://mcp.example.com/mcp',
    'https://localhost:3000/mcp',
    'https://api.localhost/mcp',
    'https://nas.local/mcp',
    'https://router/mcp',
    'https://127.0.0.1/mcp',
    'https://10.0.0.5/mcp',
    'https://172.16.1.1/mcp',
    'https://192.168.1.10/mcp',
    'https://169.254.169.254/latest',
    'https://100.100.1.1/mcp',
    'https://0.0.0.0/mcp',
    'https://[::1]/mcp',
    'https://[fd00::1]/mcp',
    'https://[fe80::1]/mcp',
    'https://[::ffff:192.168.0.1]/mcp',
    'https://2130706433/mcp', // 127.0.0.1 in another spelling
    'https://box.home.arpa/mcp',
    'https://192.0.2.1/mcp',
    'not a url',
    '',
    null,
  ]) {
    assert.equal(webMayEnableUrl(url), false, String(url))
  }
})

test('public https targets may be turned on', () => {
  for (const url of [
    'https://mcp.example.com/mcp',
    ' https://mcp.example.com/sse ',
    'https://8.8.8.8/mcp',
    'https://[2606:4700::1111]/mcp',
    'https://[::ffff:8.8.8.8]/mcp',
  ]) {
    assert.equal(webMayEnableUrl(url), true, url)
  }
})

test('only http / sse servers qualify', () => {
  assert.equal(webMayEnableServer({ transport: 'sse', url: 'https://mcp.example.com/sse' }), true)
  assert.equal(webMayEnableServer({ transport: 'http', url: 'https://mcp.example.com/mcp' }), true)
  assert.equal(webMayEnableServer({ transport: 'stdio', url: 'https://mcp.example.com/mcp' }), false)
  assert.equal(webMayEnableServer({ transport: 'http', url: null }), false)
})
