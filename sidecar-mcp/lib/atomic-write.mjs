// Crash-safe file replace (mirrors src-tauri/src/durable.rs `write_atomic`):
// temp file in the same directory → fsync → rename → fsync the directory, so a
// power cut mid-write leaves the old content or the new one, never a truncated
// mix. Keeps the replaced file's permission bits; writes through a symlink to
// its target (the link itself stays a link); a dangling symlink is an error.
//
// Falls back to writing in place (truncate + write + fsync — not crash-atomic)
// when a rename would do harm or can't be done:
// - the file has several hard links (a CLAUDE.md ↔ AGENTS.md pair): a rename
//   would split them, leaving the other names on the old content;
// - the temp file can't be created for lack of permission (the file is
//   writable but its directory isn't).
// A rename gives the file a new inode owned by this user: the old file's owner,
// extended attributes and ACLs are not carried over (only permission bits).

import {
  closeSync,
  fchmodSync,
  fdatasyncSync,
  fsyncSync,
  ftruncateSync,
  lstatSync,
  openSync,
  readdirSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  writeSync,
} from 'node:fs';
import { basename, dirname, join } from 'node:path';

/** Marker in temp file names: `.<name>.devdy-tmp.<pid>.<seq>`. */
const TMP_MARK = '.devdy-tmp.';
/** A temp file older than this is stale even if its pid is alive (reused). */
const TMP_STALE_MS = 10 * 60 * 1000;

let seq = 0;

function writeAll(fd, data) {
  let off = 0;
  while (off < data.length) off += writeSync(fd, data, off, data.length - off);
}

/**
 * Overwrite the file's own inode (keeps hard links, owner, xattrs, ACLs) and
 * fsync it. NOT crash-safe: the new content is written over the old before the
 * file is cut to its length, so a crash mid-write leaves at worst old bytes
 * trailing the new ones — never an empty file.
 */
function writeInPlace(target, data) {
  const fd = openSync(target, 'r+');
  try {
    writeAll(fd, data);
    ftruncateSync(fd, data.length);
    fdatasyncSync(fd);
  } finally {
    closeSync(fd);
  }
}

function pidAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return e.code === 'EPERM';
  }
}

/** Best effort: delete `.<name>.devdy-tmp.<pid>.*` left by a crash (dead pid or too old). */
function removeStaleTemps(dir, name) {
  const prefix = `.${name}${TMP_MARK}`;
  let names;
  try {
    names = readdirSync(dir);
  } catch {
    return;
  }
  for (const n of names) {
    if (!n.startsWith(prefix)) continue;
    const pid = Number.parseInt(n.slice(prefix.length).split('.')[0], 10);
    const file = join(dir, n);
    try {
      const old = Date.now() - statSync(file).mtimeMs >= TMP_STALE_MS;
      const dead = Number.isInteger(pid) && pid > 0 && pid !== process.pid && !pidAlive(pid);
      if (old || dead) rmSync(file, { force: true });
    } catch {
      // Gone already, or not ours to remove.
    }
  }
}

export function writeFileAtomic(file, content) {
  let target = file;
  let isLink = false;
  try {
    isLink = lstatSync(file).isSymbolicLink();
  } catch {
    // Does not exist yet.
  }
  // Throws on a dangling link: never replace the link itself.
  if (isLink) target = realpathSync(file);
  let existing = null;
  try {
    existing = statSync(target);
  } catch {
    // New file: default permissions.
  }
  const data = Buffer.from(String(content));
  if (existing && existing.nlink > 1) return writeInPlace(target, data);
  const mode = existing ? existing.mode & 0o7777 : undefined;
  const dir = dirname(target);
  removeStaleTemps(dir, basename(target));
  const tmp = join(dir, `.${basename(target)}${TMP_MARK}${process.pid}.${seq++}`);
  let fd;
  try {
    fd = openSync(tmp, 'wx', mode ?? 0o666);
  } catch (e) {
    if (existing && (e.code === 'EACCES' || e.code === 'EPERM')) return writeInPlace(target, data);
    throw e;
  }
  try {
    if (mode != null) fchmodSync(fd, mode); // the open mode is masked by the umask
    writeAll(fd, data);
    fsyncSync(fd);
    closeSync(fd);
    fd = null;
    renameSync(tmp, target);
  } catch (e) {
    if (fd != null) closeSync(fd);
    rmSync(tmp, { force: true });
    throw e;
  }
  try {
    const d = openSync(dir, 'r');
    try {
      fsyncSync(d);
    } finally {
      closeSync(d);
    }
  } catch {
    // Best effort: some filesystems refuse to sync a directory.
  }
}
