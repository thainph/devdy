#!/usr/bin/env node
// Deterministic JSON-RPC fixture for test-deny.mjs.
import { writeFileSync, appendFileSync } from 'node:fs'

// `codex mcp list --json` (asked by a tool-less sidecar): one configured server,
// or — DEVDY_FIXTURE_MCP_LIST=fail|garbage|object — a failing / unparsable answer.
if (process.argv.includes('mcp')) {
  const mode = process.env.DEVDY_FIXTURE_MCP_LIST
  if (mode === 'fail') {
    process.stderr.write('boom')
    process.exit(2)
  }
  if (mode === 'garbage') process.stdout.write('not json')
  else if (mode === 'object') process.stdout.write('{"servers":[]}')
  else process.stdout.write(JSON.stringify([{ name: 'user_server', enabled: true }]))
  process.exit(0)
}
// When set, record argv, CODEX_HOME, and every client request as JSON lines.
const fixtureLog = process.env.DEVDY_FIXTURE_LOG
if (fixtureLog) appendFileSync(fixtureLog, JSON.stringify({ argv: process.argv.slice(2), codexHome: process.env.CODEX_HOME }) + '\n')

const notLoggedIn = process.env.DEVDY_FIXTURE_NOT_LOGGED_IN === '1'
const accountReadHang = process.env.DEVDY_FIXTURE_ACCOUNT_READ_HANG === '1'
const accountReadMethodNotFound = process.env.DEVDY_FIXTURE_ACCOUNT_READ_METHOD_NOT_FOUND === '1'
const marker = process.env.DEVDY_DENY_TEST_MARKER
const mcpMode = process.env.DEVDY_MCP_PERMISSION_KEY_TEST === '1'
// Codex's real app-server v2 elicitation has no `toolName` field; this mode
// reproduces that so the per-server permission key stays covered.
const mcpOmitToolName = process.env.DEVDY_MCP_OMIT_TOOLNAME === '1'
// When set, record the approval decision the sidecar sent so a test can assert
// it (e.g. `acceptForSession` for an "always" allow).
const decisionOut = process.env.DEVDY_DECISION_OUT
// test-exit-flush.mjs: answer turn/start with a ~2 MB reply, then complete.
const bigTurn = process.env.DEVDY_FIXTURE_BIG_TURN === '1'
const bigTurnText = () => 'é'.repeat(4) + 'x'.repeat(2 * 1024 * 1024) + ' Tiếng Việt ✓ 日本語'
// test-multi-turn.mjs: every turn/start answers with a short reply; only the
// first turn reports token usage.
const simpleTurns = process.env.DEVDY_FIXTURE_SIMPLE_TURNS === '1'
let turnCount = 0
let buffer = ''

function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n')
}

process.stdin.on('data', (chunk) => {
  buffer += chunk.toString()
  let newline
  while ((newline = buffer.indexOf('\n')) >= 0) {
    const line = buffer.slice(0, newline).trim()
    buffer = buffer.slice(newline + 1)
    if (!line) continue
    let message
    try { message = JSON.parse(line) } catch { continue }
    if (fixtureLog && message.method) appendFileSync(fixtureLog, JSON.stringify({ method: message.method, params: message.params }) + '\n')

    if (message.method === 'initialize') {
      send({ jsonrpc: '2.0', id: message.id, result: {} })
    } else if (message.method === 'account/read') {
      // accountReadHang: never reply — used to test the 10s timeout.
      if (accountReadHang) continue
      // accountReadMethodNotFound: simulate codex version that doesn't support account/read.
      if (accountReadMethodNotFound) {
        send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'Method not found' } })
        continue
      }
      // requiresOpenaiAuth is true for all ChatGPT-backed accounts; account is
      // null when not logged in and an object when logged in (real codex shape).
      send({ jsonrpc: '2.0', id: message.id, result: notLoggedIn
        ? { account: null, userId: null, requiresOpenaiAuth: true, workspaceRouting: null }
        : { account: { type: 'chatgpt', planType: 'team' }, userId: 'fixture-user', requiresOpenaiAuth: true } })
    } else if (message.method === 'thread/start') {
      send({
        jsonrpc: '2.0',
        id: message.id,
        result: { thread: { id: 'fixture-thread' }, model: 'fixture' },
      })
    } else if (message.method === 'thread/resume') {
      send({
        jsonrpc: '2.0',
        id: message.id,
        result: { thread: { id: message.params?.threadId || 'fixture-thread' }, model: 'fixture' },
      })
    } else if (message.method === 'account/rateLimits/read') {
      send({ jsonrpc: '2.0', id: message.id, result: {} })
    } else if (message.method === 'turn/start') {
      send({ jsonrpc: '2.0', id: message.id, result: { turn: { id: 'fixture-turn' } } })
      if (simpleTurns) {
        turnCount += 1
        if (turnCount === 1) {
          send({
            jsonrpc: '2.0',
            method: 'thread/tokenUsage/updated',
            params: { tokenUsage: { last: { inputTokens: 10, cachedInputTokens: 0, outputTokens: 5 } } },
          })
        }
        send({
          jsonrpc: '2.0',
          method: 'item/completed',
          params: { item: { id: `fixture-reply-${turnCount}`, type: 'agentMessage', text: `reply ${turnCount}` } },
        })
        send({ jsonrpc: '2.0', method: 'turn/completed', params: { turn: { id: `fixture-turn-${turnCount}`, status: 'completed' } } })
        continue
      }
      if (bigTurn) {
        // A large reply written in two pieces split inside a multi-byte UTF-8
        // character, then the turn ends at once.
        const line = Buffer.from(JSON.stringify({
          jsonrpc: '2.0',
          method: 'item/completed',
          params: { item: { id: 'fixture-big', type: 'agentMessage', text: bigTurnText() } },
        }) + '\n')
        const cut = line.indexOf(Buffer.from('é')) + 1 // between the two bytes of é
        process.stdout.write(line.subarray(0, cut))
        setTimeout(() => {
          process.stdout.write(line.subarray(cut))
          send({ jsonrpc: '2.0', method: 'turn/completed', params: { turn: { id: 'fixture-turn', status: 'completed' } } })
        }, 50)
        continue
      }
      if (mcpMode) {
        send({
          jsonrpc: '2.0',
          id: 92,
          method: 'mcpServer/elicitation/request',
          params: {
            serverName: 'Google Drive',
            ...(mcpOmitToolName ? {} : { toolName: 'list_files' }),
            mode: 'permission',
            message: 'Allow listing Drive files?',
          },
        })
        continue
      }
      send({
        jsonrpc: '2.0',
        id: 91,
        method: 'item/commandExecution/requestApproval',
        params: { command: `touch ${marker}`, reason: 'fixture approval' },
      })
    } else if (message.id === 91 && message.result) {
      const decision = message.result.decision
      if (decisionOut) writeFileSync(decisionOut, String(decision))
      const denied = decision === 'cancel' || decision === 'decline'
      if (!denied && marker) writeFileSync(marker, 'executed')
      send({
        jsonrpc: '2.0',
        method: 'item/completed',
        params: {
          item: {
            id: 'fixture-command',
            type: 'commandExecution',
            command: `touch ${marker}`,
            status: denied ? 'declined' : 'completed',
            exitCode: denied ? null : 0,
            aggregatedOutput: '',
          },
        },
      })
      send({
        jsonrpc: '2.0',
        method: 'turn/completed',
        params: { turn: { id: 'fixture-turn', status: 'completed' } },
      })
    } else if (message.id === 92 && message.result) {
      send({
        jsonrpc: '2.0',
        method: 'turn/completed',
        params: { turn: { id: 'fixture-turn', status: 'completed' } },
      })
    }
  }
})
