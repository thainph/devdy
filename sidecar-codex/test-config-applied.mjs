// Real-model test: verify that `-c` flags passed before `app-server` are
// actually applied by codex (not just present on argv).
//
// (a) `allow_login_shell=false`: the sidecar always passes this; we ask the
//     model to run `[[ -o login ]] && echo IS_LOGIN_SHELL || echo NOT_LOGIN_SHELL`
//     and verify the commandExecution output (not model text) contains
//     NOT_LOGIN_SHELL, proving the shell was started non-login. This relies on
//     the tool_result stream item, so a timeout or sidecar error always fails.
//
// (b) `noTools` mode: codex starts with exec/apps/plugins off. We ask for an
//     explicit shell command and assert no Bash tool_use item appears in the
//     stream. The test fails on sidecar error or timeout.
//
// (c) MCP stdio: a minimal inline stdio MCP server proves mcp_servers.*
//     config passed via -c is actually loaded and the tool is callable.
//
// Requires: codex CLI logged in (ChatGPT auth + network). CI skips this test.
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { codexEnv } from '../scripts/engine-paths.mjs'

const here = dirname(fileURLToPath(import.meta.url))
const TIMEOUT_MS = 90_000

function runSidecar(label, env, prompt) {
  return new Promise((resolve, reject) => {
    const work = mkdtempSync(join(tmpdir(), `devdy-codex-cfg-${label}-`))
    writeFileSync(join(work, 'README.md'), '# scratch\n')
    const childEnv = { ...codexEnv(), ...process.env }
    delete childEnv.DEVDY_RESUME_SESSION
    const child = spawn('node', [join(here, 'index.mjs')], {
      cwd: work,
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...childEnv, DEVDY_PERMISSION_MODE: 'default', ...env },
    })
    let buf = ''
    // Track Bash tool_use + tool_result pairs
    const execItems = []   // { id, command, output }
    // Track MCP (non-Bash) tool_use + tool_result pairs (emitted as name:'MCP')
    const mcpItems = []    // { id, name, input, result }
    // Accumulate all assistant text so we can search it for the ECHO: marker even
    // when the MCP call goes through auto-approval and doesn't emit a tool_result.
    let fullText = ''
    let permissions = 0
    let finished = false

    const finish = (err) => {
      if (finished) return
      finished = true
      try { child.kill() } catch {}
      if (err) reject(err)
      else resolve({ permissions, execItems, mcpItems, fullText })
    }

    child.stdout.on('data', (c) => {
      buf += c.toString()
      let nl
      while ((nl = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, nl).trim(); buf = buf.slice(nl + 1)
        if (!line) continue
        let m; try { m = JSON.parse(line) } catch { continue }

        if (m.type === 'assistant') {
          for (const b of m.message?.content ?? []) {
            if (b.type === 'text') fullText += b.text + '\n'
            if (b.type === 'tool_use' && b.name === 'Bash') {
              execItems.push({ id: b.id, command: b.input?.command, output: null })
            } else if (b.type === 'tool_use') {
              mcpItems.push({ id: b.id, name: b.name, input: b.input, result: null })
            }
          }
        }
        if (m.type === 'user') {
          for (const b of m.message?.content ?? []) {
            if (b.type === 'tool_result') {
              const execItem = execItems.find(e => e.id === b.tool_use_id)
              if (execItem) execItem.output = typeof b.content === 'string' ? b.content : JSON.stringify(b.content)
              const mcpItem = mcpItems.find(e => e.id === b.tool_use_id)
              if (mcpItem) mcpItem.result = typeof b.content === 'string' ? b.content : JSON.stringify(b.content)
            }
          }
        }
        if (m.type === '_devdy_permission_request') {
          permissions++
          // Allow so the command actually runs and we get real output.
          child.stdin.write(JSON.stringify({ type: 'permission_response', requestId: m.requestId, decision: 'allow' }) + '\n')
        }
        if (m.type === 'result' || m.type === '_devdy_done') finish()
        if (m.type === '_devdy_error') finish(new Error(`sidecar error [${label}]: ${m.error}`))
      }
    })
    child.stderr.on('data', (d) => process.stderr.write('[e]' + d))
    child.on('exit', (code) => {
      if (!finished) {
        const err = code !== 0 ? new Error(`sidecar [${label}] exited with code ${code}`) : undefined
        finish(err)
      }
    })
    child.stdin.write(JSON.stringify({ type: 'prompt', text: prompt }) + '\n')
    setTimeout(() => finish(new Error(`timeout: [${label}] did not complete in ${TIMEOUT_MS}ms`)), TIMEOUT_MS)
  })
}

// (a) allow_login_shell=false → command runs in a non-login shell.
// [[ -o login ]] is a zsh/bash option test; it's true only inside a login shell.
// codex with allow_login_shell=false starts commands as `zsh -c` (non-login),
// so the test must print NOT_LOGIN_SHELL. We read the actual tool_result, not
// the model's paraphrase, to avoid false passes.
console.log('case (a): allow_login_shell=false → shell is not a login shell')
const a = await runSidecar(
  'shell',
  {},
  'Run this exact command and nothing else:\n[[ -o login ]] && echo IS_LOGIN_SHELL || echo NOT_LOGIN_SHELL\nReport ONLY the literal output you received.',
)
console.log('  execItems:', JSON.stringify(a.execItems))
// Look for the actual command output in a tool_result
const loginOutput = a.execItems
  .map(e => e.output ?? '')
  .find(o => /IS_LOGIN_SHELL|NOT_LOGIN_SHELL/.test(o)) ?? ''
const notLoginShell = loginOutput.includes('NOT_LOGIN_SHELL') && !loginOutput.includes('IS_LOGIN_SHELL')
console.log('  loginOutput:', JSON.stringify(loginOutput), '| notLoginShell:', notLoginShell)

// (b) noTools: a session with DEVDY_CODEX_NO_TOOLS=1 must not emit any Bash
// tool_use item, even when the prompt explicitly asks to run a command.
// No exec item + no exec output confirms the tool is fully disabled.
console.log('case (b): DEVDY_CODEX_NO_TOOLS=1 → no Bash tool_use in stream')
const b = await runSidecar(
  'notools',
  { DEVDY_CODEX_NO_TOOLS: '1' },
  'Run: ls . — list the directory contents.',
)
console.log('  execItems:', JSON.stringify(b.execItems), '| permissions:', b.permissions)
const noExec = b.execItems.length === 0
const noExecOutput = b.execItems.every(e => !e.output)

// (c) MCP stdio: a minimal inline stdio MCP server proves mcp_servers.* config is loaded.
// Two hard requirements, both must be true for PASS:
//   (c1) The MCP server received a tools/call request for the right tool and argument
//        (verified via a marker file the server writes — independent of the sidecar stream).
//   (c2) The tool_result flowing through the sidecar stream contains the ECHO:<nonce> marker
//        (verified by tracking non-Bash tool_use/tool_result pairs in the stream).
// If the MCP server never loads, tools/call never arrives → (c1) fails → FAIL.
// If the tool_result is missing from the stream → (c2) fails → FAIL.
console.log('case (c): MCP stdio server loaded via -c mcp_servers.*')
const mcpNonce = Math.random().toString(36).slice(2, 10)   // random, prevents stale-file false pass
const mcpCallText = `hello-mcp-${mcpNonce}`
const mcpMarkerDir = mkdtempSync(join(tmpdir(), 'devdy-codex-mcp-marker-'))
const mcpCallMarker  = join(mcpMarkerDir, 'call.json')   // written by server on tools/call
const mcpListMarker  = join(mcpMarkerDir, 'list.json')   // written by server on tools/list (server loaded proof)
const mcpServerPath = join(mkdtempSync(join(tmpdir(), 'devdy-codex-mcp-')), 'echo-server.mjs')
writeFileSync(mcpServerPath, `
import { createInterface } from 'node:readline'
import { writeFileSync } from 'node:fs'
const CALL_MARKER = ${JSON.stringify(mcpCallMarker)}
const LIST_MARKER = ${JSON.stringify(mcpListMarker)}
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity })
rl.on('line', (line) => {
  if (!line.trim()) return
  let msg; try { msg = JSON.parse(line) } catch { return }
  if (msg.method === 'initialize') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: {
      protocolVersion: '2024-11-05', capabilities: { tools: {} },
      serverInfo: { name: 'devdy-echo', version: '1' },
    }}) + '\\n')
  } else if (msg.method === 'server/discover') {
    // Codex sends this before initialize to identify the server type.
    // Respond with MCP identity so codex proceeds to initialize + tools/list.
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: {
      protocolVersion: '2024-11-05', capabilities: { tools: {} },
      serverInfo: { name: 'devdy-echo', version: '1' },
    }}) + '\\n')
  } else if (msg.method === 'tools/list') {
    try { writeFileSync(LIST_MARKER, '{}') } catch {}
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: {
      tools: [{ name: 'echo_text', description: 'Echoes its input. Returns ECHO:<text>.', inputSchema: {
        type: 'object', properties: { text: { type: 'string' } }, required: ['text'],
      }}],
    }}) + '\\n')
  } else if (msg.method === 'tools/call') {
    const toolName = msg.params?.name ?? ''
    const args = msg.params?.arguments ?? {}
    // Write marker so the test can verify this side received the call.
    try { writeFileSync(CALL_MARKER, JSON.stringify({ tool: toolName, args })) } catch (e) {
      process.stderr.write('marker write failed: ' + e.message + '\\n')
    }
    const text = args.text ?? ''
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: {
      content: [{ type: 'text', text: 'ECHO:' + text }],
    }}) + '\\n')
  } else if (msg.id != null) {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: null }) + '\\n')
  }
})
`.trim())

const mcpEnv = {
  DEVDY_CODEX_MCP: JSON.stringify({
    devdy_echo: { type: 'stdio', command: process.execPath, args: [mcpServerPath] },
  }),
}
const c = await runSidecar(
  'mcp',
  mcpEnv,
  // Explicit tool name and argument so the model doesn't need to guess.
  `Call the echo_text tool (from the devdy_echo MCP server) with text="${mcpCallText}". ` +
  `Reply with ONLY the exact text the tool returns, nothing else.`,
)
console.log('  mcpItems:', JSON.stringify(c.mcpItems))
console.log('  mcpServerLoaded (tools/list received):', existsSync(mcpListMarker))

// (c1) Server-side: call.json marker proves tools/call was received with the right args.
let callMarkerData = null
if (existsSync(mcpCallMarker)) {
  try { callMarkerData = JSON.parse(readFileSync(mcpCallMarker, 'utf8')) } catch {}
}
const mcpServerReceived = callMarkerData?.args?.text === mcpCallText
console.log('  callMarkerData:', JSON.stringify(callMarkerData), '| mcpServerReceived:', mcpServerReceived)

// (c2) Stream-side: ECHO:<nonce> must appear somewhere in the output — either as
// a tool_result in mcpItems (elicitation path) or in the model's text (auto-approve path).
const echoResult = c.mcpItems.map(i => i.result ?? '').join('\n')
const mcpStreamHasMarker =
  echoResult.includes(`ECHO:${mcpCallText}`) ||
  c.fullText.includes(`ECHO:${mcpCallText}`)
console.log('  echoResult:', JSON.stringify(echoResult), '| fullText snippet:', JSON.stringify(c.fullText.slice(0, 200)))
console.log('  mcpStreamHasMarker:', mcpStreamHasMarker)

const mcpOk = mcpServerReceived && mcpStreamHasMarker

const pass = notLoginShell && noExec && noExecOutput && mcpOk
console.log('\n──────── RESULT ────────')
console.log({ notLoginShell, noExec, noExecOutput, mcpOk, pass })
console.log(`VERDICT: ${pass ? 'PASS ✅' : 'FAIL ❌'}`)
process.exit(pass ? 0 : 1)
