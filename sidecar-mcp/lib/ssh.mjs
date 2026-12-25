// Non-interactive SSH exec against a Devdy-managed server, through the RUN's own
// SSH setup: the per-run ssh config Devdy writes (DEVDY_SSH_CONFIG) and the
// per-run ssh-agent that holds the project's server keys (Devdy loads them from
// the Keychain; no private key file exists). So only servers mapped to the
// run's project are reachable, exactly like `ssh <alias>` in the run's shell.
// Never prompts (the config sets BatchMode); never sees a key or passphrase.

import { execFile } from 'node:child_process';
import { existsSync } from 'node:fs';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);

/** The `Host` pattern Devdy's per-run config gives every mapped server. */
export function hostAlias(serverId) {
  const id = String(serverId || '');
  return /^[A-Za-z0-9_.-]{1,64}$/.test(id) ? `devdy-${id}` : null;
}

/**
 * Why `server` cannot be reached from this run (a message for the AI), or null.
 * `mapped`: the server is mapped to the run's project; `env`: the process env.
 */
export function unreachableReason(server, { mapped, env = process.env } = {}) {
  if (!mapped) {
    return (
      `Server "${server.label}" is not mapped to this project. vps_run only reaches the project's ` +
      'servers: map it in Devdy (Project → Servers), then start a new run.'
    );
  }
  const config = env.DEVDY_SSH_CONFIG || '';
  if (!config || !existsSync(config)) {
    return 'SSH access is not set up for this run (servers mapped after it started). Start a new run.';
  }
  if (!hostAlias(server.id)) return `Server "${server.label}" has an id ssh cannot address.`;
  return null;
}

/** ssh argv for one command through the run's config. Pure (tested). */
export function sshArgs(server, command, config) {
  return ['-F', config, '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=10', hostAlias(server.id), command];
}

// Async: a command may run for up to two minutes, and the MCP server must keep
// answering its other tools meanwhile.
export async function runOnServer(server, command, { timeoutMs = 30000, env = process.env } = {}) {
  const cmd = String(command || '').trim();
  if (!cmd) throw new Error('command is required');

  const childEnv = { ...env };
  // The config pins each Host's agent (IdentityAgent); the run's agent is also the default.
  if (env.DEVDY_SSH_AUTH_SOCK) childEnv.SSH_AUTH_SOCK = env.DEVDY_SSH_AUTH_SOCK;

  try {
    const child = execFileAsync('ssh', sshArgs(server, cmd, env.DEVDY_SSH_CONFIG), {
      encoding: 'utf8',
      timeout: timeoutMs,
      maxBuffer: 4 * 1024 * 1024,
      env: childEnv,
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
