// Non-interactive SSH exec against a Devdy-managed server. Mirrors Devdy's own
// connection probe (BatchMode + accept-new + identity file for key auth), so it
// works for ssh-agent or passphrase-less keys and never prompts. Passphrase-
// protected keys must be loaded into ssh-agent (Devdy keeps passphrases in the
// Keychain, out of reach of this separate process — by design).

import { execFile } from 'node:child_process';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);

// Async: a command may run for up to two minutes, and the MCP server must keep
// answering its other tools meanwhile.
export async function runOnServer(server, command, { timeoutMs = 30000 } = {}) {
  const cmd = String(command || '').trim();
  if (!cmd) throw new Error('command is required');

  const args = [
    '-o', 'BatchMode=yes',
    '-o', 'ConnectTimeout=10',
    '-o', 'StrictHostKeyChecking=accept-new',
    '-p', String(server.port || 22),
  ];
  if (server.auth_method === 'key' && server.private_key_path) {
    args.push('-i', server.private_key_path);
  }
  args.push(`${server.username}@${server.host}`, cmd);

  try {
    const child = execFileAsync('ssh', args, {
      encoding: 'utf8',
      timeout: timeoutMs,
      maxBuffer: 4 * 1024 * 1024,
    });
    child.child.stdin?.end(); // no input: like stdio 'ignore', ssh never waits on it
    const { stdout } = await child;
    return { ok: true, output: stdout.trim() || '(no output)' };
  } catch (e) {
    // execFile kills the command on timeout (`killed`). ssh traps SIGTERM and
    // exits 255, so `signal` is not set then.
    if (e && e.killed && e.code !== 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER') {
      return { ok: false, output: `Timed out after ${timeoutMs / 1000}s` };
    }
    // execFile attaches stdout/stderr of the failed command.
    const stdout = e && e.stdout ? String(e.stdout) : '';
    const stderr = e && e.stderr ? String(e.stderr) : '';
    const tail = `${stdout}${stderr}`.trim() || (e && e.message) || 'ssh failed';
    return { ok: false, output: tail };
  }
}
