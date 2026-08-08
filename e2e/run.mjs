#!/usr/bin/env node
// E2E wrapper — the ONLY supported entry point (`npm run test:e2e`).
//
// Sequence: preflight (daemon/app/CDP up) → Tier-0 Vite restart → CDP lock →
// wait build idle → connect + reload + waitReady → snapshot (belt) → sweep
// litter → `playwright test` → finally (SIGINT-safe): restore + safe-stop +
// release lock.
//
// This is plain ESM so `node e2e/run.mjs` runs with zero build step. The TS
// helpers/fixtures are the test-side (suspenders) layer; this file is the
// belt layer and is intentionally self-contained.
import { chromium } from '@playwright/test';
import { spawn } from 'node:child_process';
import http from 'node:http';
import {
  openSync, writeSync, closeSync, readFileSync, writeFileSync, unlinkSync,
  mkdirSync, cpSync, existsSync,
} from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

// ── paths & config ───────────────────────────────────────────────────────────
const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(__dirname, '..');
const STATE_DIR = path.join(__dirname, '.state');
const LOCK = path.join(STATE_DIR, 'cdp.lock');
const CONFIG = path.join(__dirname, 'playwright.config.ts');
const RELEASE_FAST = path.join(REPO, 'src-tauri', 'target', 'release-fast');

const CDP_URL = process.env.COYOTE_CDP_URL || 'http://127.0.0.1:9224';
const VITE_URL = process.env.COYOTE_VITE_URL || 'http://localhost:1421';
const DAEMON_PORT = parseInt(process.env.COYOTE_DEV_PORT || '9860', 10);
const RUN_ID = new Date().toISOString().replace(/[:.]/g, '-');
const IS_CI = !!process.env.CI;

// ── args ─────────────────────────────────────────────────────────────────────
const rawArgs = process.argv.slice(2);
const noViteRestart = rawArgs.includes('--no-vite-restart');
const allowDevice = rawArgs.includes('--allow-device');
const deviceMode = rawArgs.includes('--device');
// Everything except our own flags is forwarded to `playwright test`.
const pwArgs = rawArgs.filter((a) => !['--no-vite-restart', '--allow-device', '--device'].includes(a));

if (allowDevice) process.env.COYOTE_ALLOW_DEVICE = '1';
if (deviceMode) process.env.COYOTE_TEST_DEVICE = '1';

// ── tiny helpers ─────────────────────────────────────────────────────────────
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
function log(msg) {
  process.stdout.write(`[run] ${msg}\n`);
}

function daemonReq(method, p, timeout = 10000) {
  return new Promise((resolve, reject) => {
    const req = http.request({ hostname: '127.0.0.1', port: DAEMON_PORT, path: p, method, timeout }, (res) => {
      let b = '';
      res.on('data', (c) => (b += c));
      res.on('end', () => {
        try {
          resolve({ status: res.statusCode, data: b ? JSON.parse(b) : {} });
        } catch {
          resolve({ status: res.statusCode, data: {} });
        }
      });
    });
    req.on('error', reject);
    req.on('timeout', () => {
      req.destroy();
      reject(new Error('daemon timeout'));
    });
    req.end();
  });
}

function httpOk(url, timeout = 2500) {
  return new Promise((resolve) => {
    const req = http.get(url, { timeout }, (res) => {
      res.resume();
      resolve((res.statusCode ?? 500) < 400);
    });
    req.on('error', () => resolve(false));
    req.on('timeout', () => {
      req.destroy();
      resolve(false);
    });
  });
}

function httpText(url, timeout = 3000) {
  return new Promise((resolve) => {
    const req = http.get(url, { timeout }, (res) => {
      let b = '';
      res.on('data', (c) => (b += c));
      res.on('end', () => resolve(b));
    });
    req.on('error', () => resolve(null));
    req.on('timeout', () => {
      req.destroy();
      resolve(null);
    });
  });
}

// ── lock (O_EXCL, break-if-dead) ─────────────────────────────────────────────
function pidAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return e.code === 'EPERM';
  }
}
function acquireLock() {
  mkdirSync(STATE_DIR, { recursive: true });
  for (let i = 0; i < 2; i++) {
    try {
      const fd = openSync(LOCK, 'wx');
      writeSync(fd, JSON.stringify({ pid: process.pid, started: new Date().toISOString() }));
      closeSync(fd);
      return;
    } catch (e) {
      if (e.code !== 'EEXIST') throw e;
      let owner = {};
      try {
        owner = JSON.parse(readFileSync(LOCK, 'utf-8'));
      } catch {}
      if (owner.pid && pidAlive(owner.pid)) {
        throw new Error(`CDP lock held by live pid ${owner.pid}. Another E2E run or the panels CLI is driving the window.`);
      }
      try {
        unlinkSync(LOCK);
      } catch {}
    }
  }
  throw new Error('Could not acquire CDP lock');
}
function releaseLock() {
  try {
    unlinkSync(LOCK);
  } catch {}
}

// ── preflight ────────────────────────────────────────────────────────────────
async function ensureDaemon() {
  const up = await daemonReq('GET', '/', 2000).then((r) => !!r.data.ok).catch(() => false);
  if (up) return;
  log('dev-server daemon not reachable — starting via `npm run dev`…');
  // cli.mjs auto-starts the daemon and runs `dev` orchestration.
  await new Promise((resolve, reject) => {
    const child = spawn('node', ['.claude/skills/dev-server/cli.mjs', 'dev'], {
      cwd: REPO,
      stdio: 'inherit',
      shell: false,
    });
    child.on('exit', (code) => (code === 0 ? resolve() : reject(new Error(`npm run dev exited ${code}`))));
    child.on('error', reject);
  });
}

async function ensureServicesUp() {
  const { data: status } = await daemonReq('GET', '/status');
  const svc = status.services || {};
  const viteUp = svc.vite?.status === 'running';
  const binUp = svc['coyote-bin']?.status === 'running';
  const tauriDevUp = svc['tauri-dev']?.status === 'running';

  if (tauriDevUp && !binUp) {
    throw new Error(
      'Legacy `tauri-dev` is running but `coyote-bin` is not. Only `coyote-bin` (npm run dev) sets ' +
        'COYOTE_REMOTE_DEBUG_PORT → CDP. Stop tauri-dev and run `npm run dev`.',
    );
  }
  if (!viteUp || !binUp) {
    log('vite/coyote-bin not both running — kicking `dev` orchestration…');
    await daemonReq('POST', '/dev').catch(() => {});
    // Poll orchestration to ready.
    const deadline = Date.now() + (IS_CI ? 300000 : 120000);
    while (Date.now() < deadline) {
      const { data } = await daemonReq('GET', '/status');
      const o = data.orchestration || {};
      if (o.phase === 'ready' || (!o.active && data.services?.['coyote-bin']?.status === 'running')) break;
      if (o.phase === 'error') throw new Error(`dev orchestration error: ${o.error}`);
      await sleep(1500);
    }
  }
}

async function waitBuildIdle() {
  const deadline = Date.now() + (IS_CI ? 300000 : 120000);
  while (Date.now() < deadline) {
    const { data } = await daemonReq('GET', '/build/status').catch(() => ({ data: { locked: false } }));
    if (!data.locked) return;
    log('a dev-server build is in progress — waiting for it to finish…');
    await sleep(2000);
  }
  throw new Error('Build still in progress after timeout — refusing to test against a rebuilding window');
}

async function tier0ViteRestart() {
  if (noViteRestart) {
    log('skipping Tier-0 Vite restart (--no-vite-restart)');
    return;
  }
  log('Tier-0: restarting Vite to bust stale dev-cache…');
  await daemonReq('POST', '/services/vite/restart').catch(() => {});
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    if (await httpOk(`${VITE_URL}/`)) return;
    await sleep(500);
  }
  throw new Error('Vite did not return after restart');
}

async function waitCdp() {
  const deadline = Date.now() + (IS_CI ? 120000 : 30000);
  while (Date.now() < deadline) {
    const v = await httpText(`${CDP_URL}/json/version`);
    if (v && v.includes('Browser')) return;
    await sleep(1000);
  }
  // One recovery attempt: bounce coyote-bin.
  log('CDP absent — restarting coyote-bin once…');
  await daemonReq('POST', '/services/coyote-bin/restart').catch(() => {});
  const d2 = Date.now() + 30000;
  while (Date.now() < d2) {
    const v = await httpText(`${CDP_URL}/json/version`);
    if (v && v.includes('Browser')) return;
    await sleep(1000);
  }
  throw new Error(`CDP endpoint never came up on ${CDP_URL}. Check coyote-bin logs (npm run dev:logs coyote-bin).`);
}

// ── CDP page ops ─────────────────────────────────────────────────────────────
async function resolveMain(browser) {
  const deadline = Date.now() + 20000;
  while (Date.now() < deadline) {
    for (const ctx of browser.contexts()) {
      for (const page of ctx.pages()) {
        const u = page.url();
        if (u.startsWith(VITE_URL) && !u.includes('splash')) return page;
      }
    }
    await sleep(250);
  }
  throw new Error('Could not resolve the main WebView page');
}

async function invoke(page, cmd, args = {}) {
  return page.evaluate(
    ({ cmd, args }) => globalThis.__TAURI_INTERNALS__.invoke(cmd, args),
    { cmd, args },
  );
}

async function waitReady(page) {
  await page.waitForSelector('[data-app-ready]', { state: 'attached', timeout: 20000 });
}

// ── snapshot / restore (belt) ────────────────────────────────────────────────
async function snapshot(page) {
  const [settings, presets, outputPaused] = await Promise.all([
    invoke(page, 'get_app_settings'),
    invoke(page, 'get_presets'),
    invoke(page, 'get_output_paused'),
  ]);
  const snap = { settings, presets: presets || [], outputPaused: !!outputPaused, capturedAt: new Date().toISOString() };
  // Timestamped + gitignored + never overwritten (an aborted run's snapshot is
  // never lost). NOT under Playwright outputDir (which is wiped on start).
  writeFileSync(path.join(STATE_DIR, `snapshot-${RUN_ID}.json`), JSON.stringify(snap, null, 2));

  // Disaster-recovery disk copy (restored manually, app stopped).
  try {
    const backupDir = path.join(STATE_DIR, `disk-backup-${RUN_ID}`);
    mkdirSync(backupDir, { recursive: true });
    for (const f of ['settings.json', 'presets.json']) {
      const src = path.join(RELEASE_FAST, f);
      if (existsSync(src)) cpSync(src, path.join(backupDir, f));
    }
  } catch (e) {
    log(`disk backup skipped: ${e.message}`);
  }
  return snap;
}

async function sweepE2e(page) {
  const presets = (await invoke(page, 'get_presets').catch(() => [])) || [];
  for (const p of presets) {
    if (String(p.name).startsWith('__e2e_')) await invoke(page, 'delete_preset', { name: p.name }).catch(() => {});
  }
}

async function restore(page, snap) {
  await invoke(page, 'save_app_settings', { settings: snap.settings }).catch(() =>
    invoke(page, 'save_app_settings', snap.settings).catch(() => {}),
  );
  const current = (await invoke(page, 'get_presets').catch(() => [])) || [];
  const originals = new Set(snap.presets.map((p) => p.name));
  for (const p of current) {
    if (String(p.name).startsWith('__e2e_') || !originals.has(p.name)) {
      await invoke(page, 'delete_preset', { name: p.name }).catch(() => {});
    }
  }
  const afterDel = (await invoke(page, 'get_presets').catch(() => [])) || [];
  const present = new Set(afterDel.map((p) => p.name));
  for (const p of snap.presets) {
    if (!present.has(p.name)) await invoke(page, 'save_preset', { preset: p }).catch(() => {});
  }
  if (snap.presets.length) {
    await invoke(page, 'reorder_presets', { names: snap.presets.map((p) => p.name) }).catch(() => {});
  }
  await invoke(page, 'set_output_paused', { paused: snap.outputPaused }).catch(() => {});
  // Safe stop.
  await invoke(page, 'stop_websocket_server').catch(() => {});
  await invoke(page, 'disconnect_bluetooth_device').catch(() => {});
}

// ── main ─────────────────────────────────────────────────────────────────────
let restored = false;
async function finalize(browser, page, snap) {
  if (restored) return;
  restored = true;
  try {
    if (page && snap) {
      log('restoring snapshot + safe-stop…');
      await restore(page, snap);
    }
  } catch (e) {
    log(`restore error: ${e.message}`);
  }
  releaseLock();
}

async function main() {
  await ensureDaemon();
  await ensureServicesUp();
  await waitBuildIdle();
  await tier0ViteRestart();
  await waitCdp();

  acquireLock();

  const browser = await chromium.connectOverCDP(CDP_URL);
  const page = await resolveMain(browser);
  await page.reload({ waitUntil: 'load' });
  await waitReady(page);

  const snap = await snapshot(page);
  await sweepE2e(page);
  log(`snapshot captured: ${snap.presets.length} preset(s); outputPaused=${snap.outputPaused}`);

  // SIGINT-safe restore.
  const onSignal = () => {
    finalize(browser, page, snap).finally(() => process.exit(130));
  };
  process.on('SIGINT', onSignal);
  process.on('SIGTERM', onSignal);

  // Run Playwright. shell:true so npx resolves the .cmd shim on Windows.
  const args = ['playwright', 'test', '--config', CONFIG, ...pwArgs];
  log(`playwright ${args.slice(1).join(' ')}`);
  const code = await new Promise((resolve) => {
    const child = spawn('npx', args, { cwd: REPO, stdio: 'inherit', shell: true, env: process.env });
    child.on('exit', (c) => resolve(c ?? 1));
    child.on('error', (e) => {
      log(`failed to spawn playwright: ${e.message}`);
      resolve(1);
    });
  });

  await finalize(browser, page, snap);
  process.exit(code);
}

main().catch(async (e) => {
  log(`FATAL: ${e.message}`);
  releaseLock();
  process.exit(1);
});
