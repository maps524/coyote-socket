// JSON client for the dev-server daemon (.claude/skills/dev-server) on :9860.
// Used by run.mjs preflight and by crash diagnostics. Never spawns cargo/tauri
// directly — the daemon owns lifecycle.
import http from 'node:http';

const HOST = '127.0.0.1';
const PORT = parseInt(process.env.COYOTE_DEV_PORT || '9860', 10);
const VITE_URL = process.env.COYOTE_VITE_URL || 'http://localhost:1421';

export interface DaemonStatus {
  services: Record<string, { status: string; pid?: number; uptime?: number; startedAt?: string }>;
  build?: { locked: boolean; name: string | null; phase: string | null };
  orchestration?: { active: boolean; phase: string; error?: string };
  daemonStartedAt?: string;
}

function req<T = any>(method: string, path: string, timeoutMs = 10000): Promise<{ status: number; data: T }> {
  return new Promise((resolve, reject) => {
    const r = http.request({ hostname: HOST, port: PORT, path, method, timeout: timeoutMs }, (res) => {
      let body = '';
      res.on('data', (c) => (body += c));
      res.on('end', () => {
        try {
          resolve({ status: res.statusCode ?? 0, data: body ? JSON.parse(body) : ({} as T) });
        } catch {
          reject(new Error(`Bad JSON from daemon ${path}: ${body.slice(0, 200)}`));
        }
      });
    });
    r.on('error', reject);
    r.on('timeout', () => {
      r.destroy();
      reject(new Error(`daemon ${method} ${path} timed out`));
    });
    r.end();
  });
}

export async function isDaemonUp(): Promise<boolean> {
  try {
    const { data } = await req<{ ok?: boolean }>('GET', '/', 2000);
    return !!data.ok;
  } catch {
    return false;
  }
}

export async function status(): Promise<DaemonStatus> {
  const { data } = await req<DaemonStatus>('GET', '/status');
  return data;
}

export async function buildStatus(): Promise<{ locked: boolean; name: string | null; phase: string | null }> {
  const { data } = await req('GET', '/build/status');
  return data;
}

/** Restart the Vite service (Tier-0 stale-cache bust), then poll :1421 for a 200. */
export async function restartVite(timeoutMs = 30000): Promise<void> {
  await req('POST', '/services/vite/restart');
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await httpOk(`${VITE_URL}/`)) return;
    await sleep(500);
  }
  throw new Error(`Vite did not come back on ${VITE_URL} within ${timeoutMs}ms after restart`);
}

export async function restartCoyoteBin(): Promise<void> {
  await req('POST', '/services/coyote-bin/restart');
}

/** Kick the `dev` orchestration (build coyote-bin + start vite + start bin). */
export async function startDev(): Promise<void> {
  await req('POST', '/dev');
}

export async function tailLog(name: 'coyote-bin' | 'vite', n = 200): Promise<string> {
  try {
    const { data } = await req<{ logs: Array<{ message: string }> }>('GET', `/services/${name}/logs?limit=${n}`);
    return (data.logs || []).map((l) => l.message).join('\n');
  } catch (e) {
    return `<failed to tail ${name}: ${(e as Error).message}>`;
  }
}

/**
 * Best-effort build guard. The daemon has no generic reservation endpoint — the
 * build lock is created internally by build/clean orchestration. We therefore
 * (a) wait for any in-progress build to finish before the run starts, and
 * (b) hand back a release no-op. The authoritative cross-run mutex is the CDP
 * lockfile (helpers/lock via run.mjs). See run.mjs assumptions.
 */
export async function waitForBuildIdle(timeoutMs = 120000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const b = await buildStatus().catch(() => ({ locked: false } as any));
    if (!b.locked) return;
    await sleep(1000);
  }
  throw new Error('A dev-server build is still in progress after 120s — refusing to start tests against a rebuilding window');
}

export async function httpOk(url: string, timeoutMs = 2000): Promise<boolean> {
  return new Promise((resolve) => {
    const r = http.get(url, { timeout: timeoutMs }, (res) => {
      res.resume();
      resolve((res.statusCode ?? 500) < 400);
    });
    r.on('error', () => resolve(false));
    r.on('timeout', () => {
      r.destroy();
      resolve(false);
    });
  });
}

export function sleep(ms: number): Promise<void> {
  return new Promise((r) => setTimeout(r, ms));
}
