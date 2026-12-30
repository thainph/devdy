// Minimal stand-in for `query()` of @anthropic-ai/claude-agent-sdk, driven by
// MOCK_SCENARIO. Like the real SDK, it keeps the turn running after the input
// stream ends, so a tool can still ask for permission once stdin is closed.
//
//   permission  — one turn whose tool asks permission; reports the decision.
//   abort       — the CLI withdraws the request (signal aborts) after 200ms.
//   after-close — waits for the input to end, THEN a tool asks permission.
//   throw       — the session loop fails (like a CLI crash).
//   tools       — calls each of MOCK_TOOLS ([{ tool_name, mcp_server?, agent_id? }])
//                 the way the CLI does: PreToolUse hooks, then the permission mode.
//   no-hooks    — refuses to start while mandatory hooks are passed.
//   validate    — succeeds only for a strict session without MCP servers.
//   silent      — no turn at all; only control requests are answered.
// MOCK_MCP_STATUS: successive answers of mcpServerStatus() (the last one repeats;
//   "hang" never answers, "error" fails);
// MOCK_MCP_STATUS_STRICT overrides it for a strict session.
// MOCK_ANNOUNCE_START: a `_devdy_stderr` "mock: query started" once query() runs.

export function query({ prompt, options }) {
  const scenario = process.env.MOCK_SCENARIO || 'permission'
  // MOCK_ANNOUNCE_START: say (on the session's stderr) that the session started.
  if (process.env.MOCK_ANNOUNCE_START) options.stderr?.('mock: query started')
  const input = prompt[Symbol.asyncIterator]()

  async function ask(toolName) {
    const ac = new AbortController()
    if (scenario === 'abort') setTimeout(() => ac.abort(), 200)
    const res = await options.canUseTool(toolName, { file_path: 'out.txt' }, { signal: ac.signal, toolUseID: 'toolu_mock' })
    return { type: 'result', subtype: 'success', mock_tool: toolName, mock_behavior: res.behavior, mock_message: res.message ?? null }
  }

  async function callTool(call) {
    for (const m of options.hooks?.PreToolUse ?? []) {
      for (const hook of m.hooks) {
        const out = (await hook({ hook_event_name: 'PreToolUse', ...call })).hookSpecificOutput
        if (out?.permissionDecision === 'deny') return { by: 'hook', behavior: 'deny', message: out.permissionDecisionReason }
      }
    }
    if (options.permissionMode === 'bypassPermissions') return { by: 'mode', behavior: 'allow' }
    const res = await options.canUseTool(call.tool_name, {}, {})
    return { by: 'callback', behavior: res.behavior, message: res.message }
  }

  async function* run() {
    if (scenario === 'silent') {
      if (!(await input.next()).done) throw new Error('mock: unexpected prompt')
      return
    }
    const first = await input.next() // the first user prompt
    if (scenario === 'no-hooks' && options.hooks) throw new Error('mock: hooks are not available')
    if (scenario === 'validate') {
      if (!options.strictMcpConfig || options.mcpServers) throw new Error('mock: expected no MCP servers')
      yield { type: 'result', subtype: 'success' }
      return
    }
    if (scenario === 'throw') throw new Error('mock CLI crashed')
    // Echo the (JSON-safe) options so tests can assert what reached the SDK.
    yield { type: 'system', subtype: 'init', session_id: 'mock-session', model: 'mock', mock_options: JSON.parse(JSON.stringify(options)), mock_has_can_use_tool: typeof options.canUseTool === 'function', mock_prompt: first.value?.message?.content, mock_env_simple: process.env.CLAUDE_CODE_SIMPLE ?? null }
    if (scenario === 'no-hooks') {
      yield { type: 'result', subtype: 'success' }
      return
    }
    if (scenario === 'tools') {
      for (const call of JSON.parse(process.env.MOCK_TOOLS)) yield { type: 'mock_call', tool: call.tool_name, ...(await callTool(call)) }
      yield { type: 'result', subtype: 'success' }
      await new Promise((r) => setTimeout(r, Number(process.env.MOCK_LINGER_MS) || 0))
      return
    }
    if (scenario === 'after-close') {
      while (!(await input.next()).done) { /* drain follow-ups until stdin closes */ }
      yield await ask('Edit')
      return
    }
    yield await ask('Write')
    // Keep serving turns until the input stream ends.
    while (!(await input.next()).done) {
      yield { type: 'result', subtype: 'success' }
    }
  }

  const answers = JSON.parse((options.strictMcpConfig && process.env.MOCK_MCP_STATUS_STRICT) || process.env.MOCK_MCP_STATUS || '[[]]')
  return Object.assign(run(), {
    mcpServerStatus: async () => {
      const answer = answers.length > 1 ? answers.shift() : answers[0]
      if (answer === 'hang') return new Promise(() => {})
      if (answer === 'error') throw new Error('mock: status failed')
      return answer
    },
  })
}
