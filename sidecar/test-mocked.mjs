#!/usr/bin/env node
// Deterministic sidecar tests (no CLI, no network): the Agent SDK is replaced by
// test-fixtures/mock-sdk.mjs via a module hook. Covers the permission channel's
// no-hang guarantees and the liveness protocol.
//
// Run: node test-mocked.mjs   (from the sidecar/ dir)

import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import assert from 'node:assert/strict'

const here = dirname(fileURLToPath(import.meta.url))

// Spawn the sidecar under `scenario`; `onMessage(msg, ctl)` drives it. Resolves
// with every message once the process exits (or rejects on timeout = a hang).
function runSidecar(scenario, onMessage, timeoutMs = 10_000, extraEnv = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(
      process.execPath,
      ['--import', join(here, 'test-fixtures', 'mock-sdk-register.mjs'), join(here, 'index.mjs')],
      {
        cwd: here,
        env: { ...process.env, MOCK_SCENARIO: scenario, DEVDY_SIDECAR_HEARTBEAT_MS: '100', DEVDY_CLAUDE_PATH: '/dev/null', ...extraEnv },
        stdio: ['pipe', 'pipe', 'inherit'],
      },
    )
    const messages = []
    const ctl = {
      send: (obj) => child.stdin.write(JSON.stringify(obj) + '\n'),
      closeInput: () => child.stdin.end(),
    }
    const timer = setTimeout(() => {
      child.kill('SIGKILL')
      reject(new Error(`[${scenario}] sidecar did not exit within ${timeoutMs}ms (hang). Saw: ${messages.map((m) => m.type).join(', ')}`))
    }, timeoutMs)
    let buf = ''
    child.stdout.on('data', (chunk) => {
      buf += chunk.toString()
      let i
      while ((i = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, i)
        buf = buf.slice(i + 1)
        if (!line.trim()) continue
        const msg = JSON.parse(line)
        messages.push(msg)
        onMessage(msg, ctl, messages)
      }
    })
    child.on('exit', (code) => {
      clearTimeout(timer)
      resolve({ messages, code })
    })
  })
}

const startPrompt = (ctl) => ctl.send({ type: 'prompt', text: 'go', options: { permissionMode: 'default' } })
const of = (messages, type) => messages.filter((m) => m.type === type)

const tests = {
  // Liveness protocol: ready declares the heartbeat, and heartbeats flow.
  async 'ready declares heartbeat capability and heartbeats arrive'() {
    const { messages } = await runSidecar('permission', (msg, ctl, all) => {
      if (msg.type === '_devdy_ready') startPrompt(ctl)
      if (msg.type === '_devdy_permission_request') {
        // Hold the answer until a couple of heartbeats went by.
        const wait = setInterval(() => {
          if (of(all, '_devdy_heartbeat').length >= 2) {
            clearInterval(wait)
            ctl.send({ type: 'permission_response', requestId: msg.requestId, decision: 'allow' })
            ctl.closeInput()
          }
        }, 20)
      }
    })
    const ready = of(messages, '_devdy_ready')[0]
    assert.equal(ready.capabilities?.heartbeat_ms, 100)
    assert.ok(of(messages, '_devdy_heartbeat').length >= 2)
    assert.equal(of(messages, 'result')[0].mock_behavior, 'allow')
  },

  // Control: a normal answer is delivered and the process exits on input close.
  async 'answered request is delivered; session closes and exits'() {
    const { messages, code } = await runSidecar('permission', (msg, ctl) => {
      if (msg.type === '_devdy_ready') startPrompt(ctl)
      if (msg.type === '_devdy_permission_request') {
        ctl.send({ type: 'permission_response', requestId: msg.requestId, decision: 'deny', reason: 'no thanks' })
        ctl.closeInput()
      }
    })
    const result = of(messages, 'result')[0]
    assert.equal(result.mock_behavior, 'deny')
    assert.equal(result.mock_message, 'no thanks')
    assert.equal(of(messages, '_devdy_permission_cancelled').length, 0)
    assert.equal(of(messages, '_devdy_closed').length, 1)
    assert.equal(of(messages, '_devdy_closed')[0].code, 0)
    assert.equal(code, 0)
  },

  // A failed session reports it on the close line AND in the exit code, so the
  // broker marks the run failed even if it stops waiting on the pipes.
  async 'failed session closes with code 1 and exits 1'() {
    const { messages, code } = await runSidecar('throw', (msg, ctl) => {
      if (msg.type === '_devdy_ready') startPrompt(ctl)
    })
    assert.equal(of(messages, '_devdy_error').length, 1)
    assert.equal(of(messages, '_devdy_closed')[0].code, 1)
    assert.equal(code, 1)
  },

  // The original hang: stdin closes while a request is open. The sidecar must
  // settle it itself (deny + cancelled), finish the turn, close and exit.
  async 'input closed while a request is open → denied, cancelled, exits'() {
    let requestId = null
    const { messages, code } = await runSidecar('permission', (msg, ctl) => {
      if (msg.type === '_devdy_ready') startPrompt(ctl)
      if (msg.type === '_devdy_permission_request') {
        requestId = msg.requestId
        ctl.closeInput() // never answer
      }
    })
    const cancelled = of(messages, '_devdy_permission_cancelled')
    assert.equal(cancelled.length, 1)
    assert.equal(cancelled[0].requestId, requestId)
    assert.equal(cancelled[0].level, 'warn')
    const result = of(messages, 'result')[0]
    assert.equal(result.mock_behavior, 'deny')
    assert.match(result.mock_message, /input channel closed/)
    assert.equal(of(messages, '_devdy_closed').length, 1)
    assert.equal(code, 0)
  },

  // A tool asking AFTER stdin closed is denied at once — no prompt is raised
  // that nobody could ever answer.
  async 'request after input closed is denied immediately, no prompt'() {
    const { messages, code } = await runSidecar('after-close', (msg, ctl) => {
      if (msg.type === '_devdy_ready') {
        startPrompt(ctl)
        ctl.closeInput()
      }
    })
    assert.equal(of(messages, '_devdy_permission_request').length, 0)
    const result = of(messages, 'result')[0]
    assert.equal(result.mock_tool, 'Edit')
    assert.equal(result.mock_behavior, 'deny')
    assert.ok(of(messages, '_devdy_log').some((m) => m.level === 'warn' && /Edit was denied/.test(m.text)))
    assert.equal(code, 0)
  },

  // The CLI withdraws the request (interrupt / tool aborted): the prompt is
  // dropped instead of lingering forever.
  async 'CLI-withdrawn request is cancelled (info) and settled'() {
    let requestId = null
    const { messages } = await runSidecar('abort', (msg, ctl) => {
      if (msg.type === '_devdy_ready') startPrompt(ctl)
      if (msg.type === '_devdy_permission_request') requestId = msg.requestId
      if (msg.type === 'result') ctl.closeInput()
    })
    const cancelled = of(messages, '_devdy_permission_cancelled')
    assert.equal(cancelled.length, 1)
    assert.equal(cancelled[0].requestId, requestId)
    assert.equal(cancelled[0].level, 'info')
    assert.equal(of(messages, 'result')[0].mock_behavior, 'deny')
  },

  // Translation engine: a no-tools session strips every tool source and denies
  // any call without a prompt — even with looser options and MCP env fallbacks.
  async 'noTools session has no tools and denies every call without a prompt'() {
    const { messages, code } = await runSidecar('permission', (msg, ctl) => {
      if (msg.type === '_devdy_ready') {
        ctl.send({
          type: 'prompt',
          text: 'go',
          options: {
            noTools: true,
            permissionMode: 'bypassPermissions',
            allowedTools: ['Bash', 'mcp__devdy'],
            mcpServers: { devdy: { type: 'http', url: 'http://127.0.0.1:1/mcp' } },
          },
        })
      }
      if (msg.type === 'result') ctl.closeInput()
    }, 10_000, { DEVDY_MCP_SERVERS: JSON.stringify({ env: { type: 'stdio', command: 'x' } }), DEVDY_ALLOWED_TOOLS: '["Bash"]' })
    const init = messages.find((m) => m.type === 'system' && m.subtype === 'init')
    const o = init.mock_options
    assert.deepEqual(o.tools, [])
    assert.deepEqual(o.allowedTools, [])
    assert.deepEqual(o.mcpServers, {})
    assert.deepEqual(o.skills, [])
    assert.equal(o.strictMcpConfig, true)
    assert.equal(o.permissionMode, 'dontAsk')
    assert.equal(init.mock_has_can_use_tool, true)
    assert.equal(of(messages, '_devdy_permission_request').length, 0)
    const result = of(messages, 'result')[0]
    assert.equal(result.mock_tool, 'Write')
    assert.equal(result.mock_behavior, 'deny')
    assert.match(result.mock_message, /no tool access/)
    assert.equal(code, 0)
  },

  // Control: a regular session keeps the default tool set.
  async 'regular session does not restrict tools'() {
    const { messages } = await runSidecar('permission', (msg, ctl) => {
      if (msg.type === '_devdy_ready') startPrompt(ctl)
      if (msg.type === '_devdy_permission_request') {
        ctl.send({ type: 'permission_response', requestId: msg.requestId, decision: 'allow' })
        ctl.closeInput()
      }
    })
    const o = messages.find((m) => m.type === 'system' && m.subtype === 'init').mock_options
    assert.equal(o.tools, undefined)
    assert.equal(o.strictMcpConfig, undefined)
    assert.equal(o.permissionMode, 'default')
    // Keychain reads through the `security` CLI are denied in every session.
    assert.ok(o.disallowedTools.includes('Bash(security find-generic-password:*)'))
    // The CLI must not tell the model to sign commits / PRs.
    assert.deepEqual(o.settings.attribution, { commit: '', pr: '', sessionUrl: false })
    assert.equal(o.settings.includeCoAuthoredBy, false)
  },

  // Prewarm: the session starts with no prompt (the CLI boots and connects its
  // servers while the user types); the next prompt is its first user turn, run
  // with what the session was started with. A second prewarm is ignored.
  async 'prewarm starts the session before its first prompt'() {
    let started = false
    let initBeforePrompt = false
    let prompted = false
    const { messages, code } = await runSidecar('permission', (msg, ctl) => {
      if (msg.type === '_devdy_ready') ctl.send({ type: 'prewarm' })
      if (msg.type === '_devdy_stderr' && msg.text === 'mock: query started') {
        if (started) throw new Error('query started twice')
        started = true
        ctl.send({ type: 'prewarm' })
        setTimeout(() => {
          prompted = true
          ctl.send({ type: 'prompt', text: 'typed meanwhile', options: { permissionMode: 'bypassPermissions' } })
        }, 150)
      }
      if (msg.type === 'system' && msg.subtype === 'init' && !prompted) initBeforePrompt = true
      if (msg.type === '_devdy_permission_request') {
        ctl.send({ type: 'permission_response', requestId: msg.requestId, decision: 'allow' })
        ctl.closeInput()
      }
    }, 10_000, { MOCK_ANNOUNCE_START: '1', DEVDY_RESUME_SESSION: 'sess-prewarm', DEVDY_PERMISSION_MODE: 'default' })
    assert.ok(started, 'the session started on prewarm')
    assert.equal(initBeforePrompt, false, 'no turn before the prompt')
    const init = messages.find((m) => m.type === 'system' && m.subtype === 'init')
    assert.equal(init.mock_prompt, 'typed meanwhile', 'the prompt is the first user turn')
    assert.equal(init.mock_options.resume, 'sess-prewarm')
    assert.equal(init.mock_options.permissionMode, 'default', 'the session keeps the options it started with')
    assert.equal(of(messages, 'result')[0].mock_behavior, 'allow')
    assert.equal(code, 0)
  },

  // Devdy keeps a finished turn's sidecar warm: the session must stay up after a
  // result and run a later prompt as the next turn, until stdin closes.
  async 'a finished turn stays up; a follow-up prompt runs as the next turn'() {
    let closedEarly = false
    let ended = false
    const { messages, code } = await runSidecar('permission', (msg, ctl, all) => {
      if (msg.type === '_devdy_ready') startPrompt(ctl)
      if (msg.type === '_devdy_permission_request') {
        ctl.send({ type: 'permission_response', requestId: msg.requestId, decision: 'allow' })
      }
      if (msg.type === '_devdy_closed' && !ended) closedEarly = true
      if (msg.type === 'result') {
        const n = of(all, 'result').length
        if (n === 1) setTimeout(() => ctl.send({ type: 'prompt', text: 'again' }), 300)
        else setTimeout(() => { ended = true; ctl.closeInput() }, 100)
      }
    })
    assert.equal(closedEarly, false, 'session closed before its input did')
    assert.equal(of(messages, 'result').length, 2)
    assert.equal(of(messages, 'system').filter((m) => m.subtype === 'init').length, 1, 'one session')
    assert.equal(of(messages, '_devdy_closed')[0]?.code, 0)
    assert.equal(code, 0)
  },

  // "Only use Devdy-managed MCP servers": the broker env turns on strictMcpConfig
  // while keeping the servers Devdy passes in.
  async 'DEVDY_STRICT_MCP=1 sets strictMcpConfig and keeps passed servers'() {
    const servers = { devdy: { type: 'stdio', command: 'node' } }
    const { messages } = await runSidecar('permission', (msg, ctl) => {
      if (msg.type === '_devdy_ready') {
        ctl.send({ type: 'prompt', text: 'go', options: { permissionMode: 'default', mcpServers: servers } })
      }
      if (msg.type === '_devdy_permission_request') {
        ctl.send({ type: 'permission_response', requestId: msg.requestId, decision: 'allow' })
        ctl.closeInput()
      }
    }, 10_000, { DEVDY_STRICT_MCP: '1' })
    const o = messages.find((m) => m.type === 'system' && m.subtype === 'init').mock_options
    assert.equal(o.strictMcpConfig, true)
    assert.deepEqual(o.mcpServers, servers)
    assert.equal(o.hooks, undefined)
  },

  // ---- claude.ai connectors (connectors.mjs) --------------------------------

  async 'enabled connectors are added under their full name; strict stays on'() {
    const { init } = await connectorRun({ servers: { devdy: { type: 'stdio', command: 'node' } } })
    const o = init.mock_options
    assert.equal(o.strictMcpConfig, true)
    assert.deepEqual(o.mcpServers, {
      devdy: { type: 'stdio', command: 'node' },
      'claude.ai Claude Docs': { type: 'claudeai-proxy', url: DOCS.url, id: DOCS.id },
    })
    // Known write tools are hidden; the Keychain rules stay.
    assert.ok(o.disallowedTools.includes('mcp__claude_ai_Claude_Docs__create'))
    assert.ok(!o.disallowedTools.some((t) => t.endsWith('__guide')))
    assert.ok(o.disallowedTools.includes('Bash(security find-generic-password:*)'))
  },

  async 'connectors are ignored when strict mode is off'() {
    const { init, messages } = await connectorRun({ env: { DEVDY_STRICT_MCP: '' } })
    assert.equal(init.mock_options.mcpServers, undefined)
    assert.equal(init.mock_options.hooks, undefined)
    assert.equal(of(messages, '_devdy_connectors').length, 0)
  },

  async 'a no-tools session never gets a connector, even with the env left over'() {
    const { init, messages } = await connectorRun({ options: { noTools: true } })
    assert.deepEqual(init.mock_options.mcpServers, {})
    assert.equal(init.mock_options.hooks, undefined)
    assert.equal(of(messages, '_devdy_connectors').length, 0)
  },

  async 'usage probe and model validation load no MCP server at all'() {
    const env = { DEVDY_STRICT_MCP: '1', DEVDY_CLAUDE_CONNECTORS: JSON.stringify([DOCS]) }
    const { messages } = await runSidecar('no-hooks', (msg, ctl) => {
      if (msg.type === '_devdy_ready') ctl.send({ type: 'usage_probe' })
      if (msg.type === '_devdy_closed') ctl.send({ type: 'abort' })
    }, 10_000, env)
    const o = messages.find((m) => m.subtype === 'init').mock_options
    assert.equal(o.strictMcpConfig, true)
    assert.equal(o.mcpServers, undefined)
    const out = await runSidecar('validate', (msg, ctl) => {
      if (msg.type === '_devdy_ready') ctl.send({ type: 'validate_model', options: {} })
      if (msg.type === '_devdy_closed') ctl.send({ type: 'abort' })
    }, 10_000, env)
    assert.equal(of(out.messages, '_devdy_valid').length, 1, 'the mock only accepts a strict session without servers')
  },

  async 'read: write, unlabelled and unknown tools are blocked in bypass and subagents'() {
    const calls = [
      { tool_name: T('guide'), mcp_server: DOCS_SERVER },
      { tool_name: T('read'), mcp_server: DOCS_SERVER, agent_id: 'sub' },
      { tool_name: T('guide') }, // a CLI that does not name the server
      { tool_name: T('create'), mcp_server: DOCS_SERVER },
      { tool_name: T('create'), mcp_server: DOCS_SERVER, agent_id: 'sub' },
      { tool_name: T('brand_new'), mcp_server: DOCS_SERVER },
      { tool_name: T('create') },
      { tool_name: 'create', mcp_server: DOCS_SERVER }, // a CLI without the mcp__ prefix
      { tool_name: 'mcp__spelled_otherwise__guide', mcp_server: DOCS_SERVER },
      { tool_name: 'mcp__claude_ai_Other__read' },
      { tool_name: 'mcp__devdy__notes_create', mcp_server: { name: 'devdy', source: 'dynamic' } },
      { tool_name: 'Bash' },
    ]
    for (const permissionMode of ['bypassPermissions', 'acceptEdits', 'default']) {
      const { verdicts } = await connectorRun({
        tools: calls,
        servers: { devdy: { type: 'stdio', command: 'node' } },
        // "Always allow" rules never beat `read`.
        options: { permissionMode, allowedTools: ['mcp__claude_ai_Claude_Docs', 'mcp__devdy', 'Bash'] },
      })
      assert.deepEqual(verdicts.map((v) => v.behavior), [
        'allow', 'allow', 'allow', 'deny', 'deny', 'deny', 'deny', 'deny', 'deny', 'deny', 'allow', 'allow',
      ], permissionMode)
      assert.ok(verdicts.filter((v) => v.behavior === 'deny').every((v) => v.by === 'hook'))
    }
  },

  async 'read: only what the live list marks read-only passes, from the first call on'() {
    const list = (tools) => [{ ...connected(DOCS), tools }]
    const ro = (name) => ({ name, annotations: { readOnly: true } })
    const run = async (status, tools = ['guide', 'read', 'extra']) => (await connectorRun({
      status,
      tools: tools.map((t) => ({ tool_name: T(t), mcp_server: DOCS_SERVER })),
      options: { permissionMode: 'bypassPermissions' },
      env: { DEVDY_CONNECTOR_VERIFY_MS: '300' },
    })).verdicts.map((v) => v.behavior)
    // `read` lost its label; `extra` is new to Devdy although labelled.
    assert.deepEqual(await run([list([ro('guide'), { name: 'read' }, ro('extra')])]), ['allow', 'deny', 'deny'])
    assert.deepEqual(await run([list([{ name: 'guide', annotations: { readOnly: true, destructive: true } }])], ['guide']), ['deny'])
    assert.deepEqual(await run([list([])]), ['deny', 'deny', 'deny'], 'no tool listed: nothing allowed')
    assert.deepEqual(await run(['hang']), ['deny', 'deny', 'deny'])
    assert.deepEqual(await run(['error']), ['deny', 'deny', 'deny'])
    assert.deepEqual(await run([[]]), ['deny', 'deny', 'deny'])
  },

  async 'read: an unverified connector blocks with "try again"; a late one is allowed'() {
    const pending = [{ ...connected(DOCS), status: 'pending' }]
    const call = { tool_name: T('guide'), mcp_server: DOCS_SERVER }
    const opts = { tools: [call], options: { permissionMode: 'bypassPermissions' } }
    const stuck = await connectorRun({ ...opts, status: [pending], env: { DEVDY_CONNECTOR_VERIFY_MS: '300', DEVDY_CONNECTOR_WAIT_MS: '300' } })
    assert.equal(stuck.verdicts[0].behavior, 'deny')
    assert.match(stuck.verdicts[0].message, /Try again/)
    const late = await connectorRun({ ...opts, status: [pending, pending, pending, [connected(DOCS)]] })
    assert.equal(late.verdicts[0].behavior, 'allow')
  },

  async 'read: a connector that hangs does not hold up another one'() {
    const slow = { ...DOCS, id: 'mcpsrv_slow', name: 'Slow' }
    const { verdicts } = await connectorRun({
      connectors: [DOCS, slow],
      status: [[connected(DOCS), { ...connected(slow), status: 'pending' }]],
      tools: [{ tool_name: T('guide') }, { tool_name: 'mcp__claude_ai_Slow__guide' }],
      options: { permissionMode: 'bypassPermissions' },
      env: { DEVDY_CONNECTOR_VERIFY_MS: '400', DEVDY_CONNECTOR_WAIT_MS: '400' },
    })
    assert.deepEqual(verdicts.map((v) => v.behavior), ['allow', 'deny'])
  },

  async 'read: the switches that would disarm the guard are pinned off'() {
    const env = { CLAUDE_CODE_SIMPLE: '1', CLAUDE_CODE_SAFE_MODE: '1' }
    const { init } = await connectorRun({ env })
    const { settings } = init.mock_options
    assert.equal(settings.disableAllHooks, true)
    assert.equal(settings.env.CLAUDE_CODE_SIMPLE, '0')
    assert.equal(settings.env.CLAUDE_CODE_SAFE_MODE, '0')
    assert.equal(settings.includeCoAuthoredBy, false, 'the other inline settings stay')
    assert.equal(init.mock_env_simple, null, 'not inherited by the CLI either')
    // Without a `read` connector the user's hooks and env are left alone.
    const full = await connectorRun({ connectors: [{ ...DOCS, access: 'full' }], env })
    assert.equal(full.init.mock_options.settings.disableAllHooks, undefined)
    assert.equal(full.init.mock_options.settings.env, undefined)
    assert.equal(full.init.mock_env_simple, '1')
  },

  async 'list_connectors fails when the strict session gives no answer'() {
    const { messages, code } = await runSidecar('silent', (msg, ctl) => {
      if (msg.type === '_devdy_ready') ctl.send({ type: 'list_connectors', options: {} })
    }, 10_000, {
      DEVDY_CONNECTOR_WAIT_MS: '1000',
      MOCK_MCP_STATUS: JSON.stringify([[{ ...connected(DOCS), status: 'needs-auth' }]]),
      MOCK_MCP_STATUS_STRICT: '["hang"]',
    })
    assert.equal(of(messages, '_devdy_connector_list').length, 0)
    assert.equal(of(messages, '_devdy_error').length, 1)
    assert.equal(code, 1)
  },

  async 'full: nothing is blocked or pre-approved by Devdy'() {
    const full = { ...DOCS, access: 'full' }
    const tools = [{ tool_name: T('create'), mcp_server: DOCS_SERVER }]
    const { init, verdicts } = await connectorRun({ connectors: [full], tools, options: { permissionMode: 'bypassPermissions' } })
    assert.equal(init.mock_options.hooks, undefined)
    assert.ok(!init.mock_options.disallowedTools.some((t) => t.startsWith('mcp__')))
    assert.equal(verdicts[0].behavior, 'allow')
    const asked = await connectorRun({ connectors: [full], tools, options: { permissionMode: 'default' } })
    assert.equal(of(asked.messages, '_devdy_permission_request').length, 1)
  },

  async 'clashing names: neither connector loads, and a Devdy server is never replaced'() {
    const twin = { ...DOCS, id: 'mcpsrv_twin', name: 'Claude  Docs!' }
    const mine = { type: 'stdio', command: 'mine' }
    const other = { ...DOCS, id: 'mcpsrv_mine', name: 'Mine' }
    const { init, messages } = await connectorRun({
      connectors: [DOCS, twin, other],
      servers: { 'claude.ai Mine': mine },
      status: [[]],
    })
    assert.deepEqual(init.mock_options.mcpServers, { 'claude.ai Mine': mine })
    const report = of(messages, '_devdy_connectors')[0].connectors
    assert.deepEqual(report.map((c) => [c.status, c.reason]), Array(3).fill(['skipped', 'name_conflict']))
  },

  async 'read: a connector that failed blocks at once instead of waiting'() {
    const started = Date.now()
    const { verdicts } = await connectorRun({
      status: [[{ ...connected(DOCS), status: 'failed', tools: undefined }]],
      tools: [{ tool_name: T('guide') }],
      options: { permissionMode: 'bypassPermissions' },
    })
    assert.equal(verdicts[0].behavior, 'deny')
    assert.match(verdicts[0].message, /not connected/)
    assert.ok(Date.now() - started < 5000)
  },

  async 'status report waits for pending connectors and is never a false alarm'() {
    const gmail = { ...DOCS, id: 'mcpsrv_gmail', name: 'Gmail' }
    const slow = { ...DOCS, id: 'mcpsrv_slow', name: 'Slow' }
    const st = (c, status) => ({ ...connected(c), status })
    const { messages } = await connectorRun({
      connectors: [DOCS, gmail, slow],
      status: [[], [st(DOCS, 'pending'), st(gmail, 'needs-auth'), st(slow, 'pending')], [st(DOCS, 'connected'), st(gmail, 'needs-auth'), st(slow, 'pending')]],
      env: { DEVDY_CONNECTOR_WAIT_MS: '1500', MOCK_LINGER_MS: '2500' },
    })
    const reports = of(messages, '_devdy_connectors')
    assert.equal(reports.length, 1)
    assert.deepEqual(reports[0].connectors.map((c) => [c.name, c.status]), [['Claude Docs', 'connected'], ['Gmail', 'needs-auth'], ['Slow', 'pending']])
  },

  async 'where the guard cannot run, the session starts without connectors'() {
    const { messages, code } = await runSidecar('no-hooks', (msg, ctl) => {
      if (msg.type === '_devdy_ready') startPrompt(ctl)
      if (msg.type === 'result') ctl.closeInput()
    }, 10_000, { DEVDY_STRICT_MCP: '1', DEVDY_CLAUDE_CONNECTORS: JSON.stringify([DOCS]) })
    const init = messages.find((m) => m.subtype === 'init')
    assert.equal(init.mock_options.mcpServers, undefined)
    assert.equal(init.mock_options.strictMcpConfig, true)
    assert.equal(init.mock_prompt, 'go', 'the prompt is not lost')
    assert.equal(of(messages, '_devdy_connectors')[0].connectors[0].status, 'skipped')
    assert.equal(of(messages, '_devdy_connectors')[0].connectors[0].reason, 'guard_unavailable')
    assert.equal(of(messages, '_devdy_error').length, 0)
    assert.equal(code, 0)
  },

  async 'list_connectors reports the connectors without a turn and exits'() {
    const SLOW = { ...DOCS, id: 'mcpsrv_slow', name: 'Slow' }
    const st = (c, status) => ({ ...connected(c), status })
    const plugin = { name: 'plugin:x', status: 'pending', scope: 'dynamic', config: { type: 'stdio' } }
    const tools = [
      { name: 'guide', description: 'd', annotations: { readOnly: true } },
      { name: 'odd', annotations: { readOnly: true, destructive: true } },
      { name: 'create' },
    ]
    const { messages, code } = await runSidecar('silent', (msg, ctl) => {
      if (msg.type === '_devdy_ready') ctl.send({ type: 'list_connectors', options: {} })
    }, 10_000, {
      DEVDY_CONNECTOR_WAIT_MS: '4000',
      // The regular session wrongly says needs-auth; the strict one is right,
      // and a connector it leaves pending has no verdict.
      MOCK_MCP_STATUS: JSON.stringify([[], [plugin, st(DOCS, 'pending'), st(SLOW, 'pending')], [plugin, st(DOCS, 'needs-auth'), st(SLOW, 'needs-auth')]]),
      MOCK_MCP_STATUS_STRICT: JSON.stringify([[st(DOCS, 'pending')], [{ ...connected(DOCS), tools }, st(SLOW, 'pending')]]),
    })
    const list = of(messages, '_devdy_connector_list')
    assert.deepEqual(list[0].connectors, [{
      id: DOCS.id, url: DOCS.url, name: 'Claude Docs', status: 'connected',
      tools: [
        { name: 'guide', read_only: true, destructive: false },
        { name: 'odd', read_only: false, destructive: true },
        { name: 'create', read_only: false, destructive: false },
      ],
    }, { id: SLOW.id, url: DOCS.url, name: 'Slow', status: 'pending', tools: [] }])
    assert.equal(code, 0)
  },
}

const DOCS = {
  id: 'mcpsrv_docs', name: 'Claude Docs', url: 'https://example.test/mcp', access: 'read',
  read_tools: ['read', 'guide'], other_tools: ['create', 'delete'],
}
const DOCS_SERVER = { name: 'claude.ai Claude Docs', source: 'dynamic' }
const T = (tool) => `mcp__claude_ai_Claude_Docs__${tool}`
const connected = (c) => ({ name: `claude.ai ${c.name}`, status: 'connected', scope: 'claudeai', config: { type: 'claudeai-proxy', url: c.url, id: c.id }, tools: [...c.read_tools.map((name) => ({ name, annotations: { readOnly: true } })), ...c.other_tools.map((name) => ({ name }))] })

// One strict session given `connectors`, in which the model calls `tools`.
async function connectorRun({ connectors = [DOCS], servers, tools = [], status, options = {}, env = {} } = {}) {
  const { messages } = await runSidecar('tools', (msg, ctl) => {
    if (msg.type === '_devdy_ready') {
      ctl.send({ type: 'prompt', text: 'go', options: { permissionMode: 'default', mcpServers: servers, ...options } })
    }
    if (msg.type === '_devdy_permission_request') ctl.send({ type: 'permission_response', requestId: msg.requestId, decision: 'allow' })
    if (msg.type === '_devdy_closed') ctl.closeInput()
  }, 15_000, {
    DEVDY_STRICT_MCP: '1',
    DEVDY_CLAUDE_CONNECTORS: JSON.stringify(connectors),
    MOCK_TOOLS: JSON.stringify(tools),
    MOCK_MCP_STATUS: JSON.stringify(status ?? [connectors.map(connected)]),
    ...env,
  })
  return { messages, init: messages.find((m) => m.type === 'system' && m.subtype === 'init'), verdicts: of(messages, 'mock_call') }
}

let failed = 0
for (const [name, fn] of Object.entries(tests)) {
  try {
    await fn()
    console.log(`ok   ${name}`)
  } catch (e) {
    failed++
    console.log(`FAIL ${name}\n     ${e.message}`)
  }
}
console.log(failed ? `\n${failed} failed` : `\nall ${Object.keys(tests).length} passed`)
process.exit(failed ? 1 : 0)
