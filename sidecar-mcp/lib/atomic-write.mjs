// Crash-safe file replace (mirrors src-tauri/src/durable.rs `write_atomic`):
// temp file in the same directory → fsync → rename → fsync the directory, so a
// power cut mid-write leaves the old content or the new one, never a truncated
// mix. Keeps the replaced file's permission bits; writes through a symlink to
// its target (the link itself stays a link).

import {
  closeSync,
  fchmodSync,
  fsyncSync,
  openSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  writeSync,
} from 'node:fs';
import { basename, dirname, join } from 'node:path';

let seq = 0;

export function writeFileAtomic(file, content) {
  let target = file;
  let mode;
  try {
    target = realpathSync(file);
    mode = statSync(target).mode & 0o7777;
  } catch {
    // New file: default permissions.
  }
  const dir = dirname(target);
  const tmp = join(dir, `.${basename(target)}.devdy-tmp.${process.pid}.${seq++}`);
  const data = Buffer.from(String(content));
  let fd = openSync(tmp, 'wx', mode ?? 0o666);
  try {
    if (mode != null) fchmodSync(fd, mode); // the open mode is masked by the umask
    let off = 0;
    while (off < data.length) off += writeSync(fd, data, off, data.length - off);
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
