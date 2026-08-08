// Belt teardown (secondary to run.mjs's finally block, which is the primary
// restore). Restores the newest snapshot written by run.mjs and applies the safe
// stop, in case the suite was run in a way that skipped the wrapper's finally.
import { chromium, type Page } from '@playwright/test';
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const CDP_URL = process.env.COYOTE_CDP_URL || 'http://127.0.0.1:9224';
const VITE_URL = process.env.COYOTE_VITE_URL || 'http://localhost:1421';
const STATE_DIR = path.join(path.dirname(fileURLToPath(import.meta.url)), '.state');

async function invoke<T = unknown>(page: Page, cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  return page.evaluate(
    ({ cmd, args }) => (globalThis as any).__TAURI_INTERNALS__.invoke(cmd, args),
    { cmd, args },
  ) as Promise<T>;
}

function newestSnapshot(): any | null {
  try {
    const files = readdirSync(STATE_DIR)
      .filter((f) => f.startsWith('snapshot-') && f.endsWith('.json'))
      .sort();
    if (!files.length) return null;
    return JSON.parse(readFileSync(path.join(STATE_DIR, files[files.length - 1]), 'utf-8'));
  } catch {
    return null;
  }
}

export default async function globalTeardown(): Promise<void> {
  let browser;
  try {
    browser = await chromium.connectOverCDP(CDP_URL);
  } catch {
    return; // app gone — nothing to do
  }
  let page: Page | undefined;
  for (const ctx of browser.contexts()) {
    for (const p of ctx.pages()) {
      if (p.url().startsWith(VITE_URL) && !p.url().includes('splash')) page = p;
    }
  }
  if (!page) return;

  // Safe stop first — always.
  await invoke(page, 'set_output_paused', { paused: true }).catch(() => {});
  await invoke(page, 'stop_websocket_server').catch(() => {});
  await invoke(page, 'disconnect_bluetooth_device').catch(() => {});

  const snap = newestSnapshot();
  if (snap) {
    await invoke(page, 'save_app_settings', { settings: snap.settings }).catch(() =>
      invoke(page!, 'save_app_settings', snap.settings).catch(() => {}),
    );
    // Delete __e2e_* litter.
    const presets = (await invoke<any[]>(page, 'get_presets').catch(() => [])) || [];
    for (const p of presets) {
      if (String(p.name).startsWith('__e2e_')) await invoke(page, 'delete_preset', { name: p.name }).catch(() => {});
    }
    await invoke(page, 'set_output_paused', { paused: !!snap.outputPaused }).catch(() => {});
  }
  // Do not close the browser (connectOverCDP) — drop the reference.
}
