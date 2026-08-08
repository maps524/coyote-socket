// Cross-process CDP lock. There is exactly ONE app window + ONE CDP endpoint
// (:9224); two suite runs (or a run + the `panels` debug CLI) driving it
// concurrently corrupts both. This O_EXCL lockfile guarantees a single owner
// and flags to other agents that "tests are driving the window".
import { openSync, writeSync, closeSync, readFileSync, unlinkSync, mkdirSync } from 'node:fs';
import { dirname } from 'node:path';

export interface LockHandle {
  path: string;
  release: () => void;
}

function pidAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (e: any) {
    // EPERM means it exists but we can't signal it → alive.
    return e?.code === 'EPERM';
  }
}

/** Acquire the lock, breaking a stale one whose owner PID is dead. */
export function acquireLock(lockPath: string): LockHandle {
  mkdirSync(dirname(lockPath), { recursive: true });
  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      const fd = openSync(lockPath, 'wx'); // wx = O_CREAT|O_EXCL
      writeSync(fd, JSON.stringify({ pid: process.pid, started: new Date().toISOString() }));
      closeSync(fd);
      return { path: lockPath, release: () => releaseLock(lockPath) };
    } catch (e: any) {
      if (e?.code !== 'EEXIST') throw e;
      // Lock exists — is the owner alive?
      let owner: { pid?: number } = {};
      try {
        owner = JSON.parse(readFileSync(lockPath, 'utf-8'));
      } catch {
        /* unreadable → treat as stale */
      }
      if (owner.pid && pidAlive(owner.pid)) {
        throw new Error(
          `CDP lock held by live pid ${owner.pid} (${lockPath}). ` +
            `Another E2E run or the panels debug CLI is driving the window. Refusing to start.`,
        );
      }
      // Stale — break it and retry once.
      try {
        unlinkSync(lockPath);
      } catch {
        /* ignore */
      }
    }
  }
  throw new Error(`Could not acquire CDP lock at ${lockPath}`);
}

export function releaseLock(lockPath: string): void {
  try {
    unlinkSync(lockPath);
  } catch {
    /* already gone */
  }
}
