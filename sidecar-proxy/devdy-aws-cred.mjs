// Devdy AWS `credential_process` helper for terraform with several accounts.
//
// The terraform shim writes an AWS config whose profiles run
//   '<node>' '<this file>' '<shim temp dir>' <account index>
// The helper reads `<dir>/session.json` ({sock, grant, project_id}, 0600, in a
// 0700 dir), asks the Devdy broker for the account's short-lived creds with the
// grant (`tool: "aws_cred"`) and prints them on stdout in the credential_process
// format (Version 1, with Expiration so the SDK calls it again when they
// expire). It does not cache; the SDK and the broker do.
//
// Hard rules: secrets go to stdout only (read by the SDK), never to stderr, a
// file, argv or a log. Any failure → message on stderr + exit 1 (the SDK then
// fails the terraform operation; nothing falls back to ~/.aws).

import net from 'node:net'
import fs from 'node:fs'
import path from 'node:path'

const TIMEOUT_MS = 50_000 // below the SDK's 1 minute credential_process timeout

function fail(msg) {
  // Strip control chars so a reason can never forge terminal output.
  process.stderr.write(`devdy: ${String(msg).replace(/[\u0000-\u001f\u007f]/g, ' ')}\n`)
  process.exit(1)
}

const [dir, idxArg] = process.argv.slice(2)
const index = Number(idxArg)
if (!dir || !path.isAbsolute(dir) || !Number.isInteger(index) || index < 0) {
  fail('AWS credential helper: bad arguments')
}

let session
try {
  session = JSON.parse(fs.readFileSync(path.join(dir, 'session.json'), 'utf8'))
} catch {
  fail('AWS credential session ended (terraform shim exited)')
}
if (!session || typeof session.sock !== 'string' || typeof session.grant !== 'string' || typeof session.project_id !== 'string') {
  fail('AWS credential session ended (terraform shim exited)')
}

const timer = setTimeout(() => fail('AWS credential request timed out'), TIMEOUT_MS)

const conn = net.createConnection(session.sock)
let buf = ''
conn.setEncoding('utf8')
conn.on('connect', () => {
  conn.write(
    JSON.stringify({
      project_id: session.project_id,
      tool: 'aws_cred',
      argv: [],
      aws_grant: session.grant,
      aws_account_index: index,
    }) + '\n',
  )
})
conn.on('data', (d) => {
  buf += d
  const nl = buf.indexOf('\n')
  if (nl < 0) return
  clearTimeout(timer)
  conn.destroy()
  let resp
  try {
    resp = JSON.parse(buf.slice(0, nl))
  } catch {
    fail('AWS credential helper: malformed broker response')
  }
  if (!resp || resp.decision !== 'allow') {
    fail((resp && resp.reason) || 'AWS credential denied')
  }
  if (typeof resp.aws_access_key_id !== 'string' || typeof resp.aws_secret_access_key !== 'string') {
    fail('AWS credential helper: incomplete credentials from the broker')
  }
  const out = {
    Version: 1,
    AccessKeyId: resp.aws_access_key_id,
    SecretAccessKey: resp.aws_secret_access_key,
  }
  if (resp.aws_session_token) out.SessionToken = resp.aws_session_token
  if (resp.aws_expiration) out.Expiration = resp.aws_expiration
  process.stdout.write(JSON.stringify(out))
  process.exitCode = 0
})
conn.on('error', (e) => {
  clearTimeout(timer)
  if (e && (e.code === 'EPERM' || e.code === 'EACCES')) {
    fail('aws_multi_unsupported_in_sandbox: the sandbox (or socket permissions) blocks the AWS credential helper')
  }
  fail('broker unreachable — AWS credential unavailable')
})
conn.on('close', () => {
  if (!buf.includes('\n')) {
    clearTimeout(timer)
    fail('broker closed the connection — AWS credential unavailable')
  }
})
