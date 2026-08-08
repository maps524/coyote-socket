// Core test fixtures: attach to the running WebView2 over CDP, resolve the main
// window, expose an AppDriver, and enforce the zero-error + heartbeat regression
// net. Never downloads a browser; never closes the real window.
import { test as base, expect, chromium, type Browser, type Page, type Locator } from '@playwright/test';
import { invoke as rawInvoke } from '../helpers/invoke';
import { sel } from '../helpers/selectors';
import { isFatalConsole } from './console-allowlist';

const CDP_URL = process.env.COYOTE_CDP_URL || 'http://127.0.0.1:9224';
const VITE_URL = process.env.COYOTE_VITE_URL || 'http://localhost:1421';
const READY_TIMEOUT = Number(process.env.COYOTE_READY_TIMEOUT || 15000);

// Cross-test crash flag: a dead window means every remaining test would just
// time out. Once set, the app fixture aborts fast with a named error.
const crashSignal: { crashed: boolean; reason: string } = { crashed: false, reason: '' };

export interface ErrorBuffer {
  console: string[];
  pageerrors: string[];
}

// ── main-window resolution ───────────────────────────────────────────────────
// Two windows exist: `main` and `splashscreen` (…/splashscreen.html). Resolve by
// URL: on the Vite origin and NOT the splash page.
function isMainUrl(url: string): boolean {
  return url.startsWith(VITE_URL) && !url.includes('splash');
}

async function resolveMainPage(browser: Browser, timeoutMs = 20000): Promise<Page> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    for (const context of browser.contexts()) {
      for (const page of context.pages()) {
        if (isMainUrl(page.url())) return page;
      }
    }
    await new Promise((r) => setTimeout(r, 250));
  }
  const seen = browser
    .contexts()
    .flatMap((c) => c.pages().map((p) => p.url()))
    .join(', ');
  throw new Error(`Could not find the main WebView page on ${VITE_URL}. Pages seen: [${seen}]`);
}

// In-page hook capturing window.onerror / unhandledrejection into a global array
// we can drain. Must be re-installed after every reload (navigation wipes it).
const IN_PAGE_TAP = `(() => {
  if (window.__e2e_taps__) return;
  window.__e2e_errors__ = window.__e2e_errors__ || [];
  window.__e2e_taps__ = true;
  window.addEventListener('error', (e) => {
    const s = e.error && e.error.stack ? e.error.stack : e.message;
    window.__e2e_errors__.push('[window.onerror] ' + s);
  });
  window.addEventListener('unhandledrejection', (e) => {
    const r = e.reason;
    window.__e2e_errors__.push('[unhandledrejection] ' + (r && r.stack ? r.stack : String(r)));
  });
})();`;

// ── AppDriver ────────────────────────────────────────────────────────────────
export class AppDriver {
  constructor(
    public page: Page,
    private buffer: ErrorBuffer,
  ) {}

  invoke<T = unknown>(cmd: string, args: Record<string, unknown> = {}, opts?: { timeout?: number; allowHardware?: boolean }): Promise<T> {
    return rawInvoke<T>(this.page, cmd, args, opts);
  }

  /** Gate on [data-app-ready]; assert the invoke channel is present. */
  async waitReady(): Promise<void> {
    await this.page.waitForSelector(sel.appReady, { state: 'attached', timeout: READY_TIMEOUT });
    const hasInvoke = await this.page.evaluate(
      () => !!(globalThis as any).__TAURI_INTERNALS__ && typeof (globalThis as any).__TAURI_INTERNALS__.invoke === 'function',
    );
    if (!hasInvoke) throw new Error('App ready but __TAURI_INTERNALS__.invoke missing — wrong window?');
    await this.installTap();
  }

  /** Tier-1 fresh state: hard reload + re-arm error taps + wait ready. */
  async reload(): Promise<void> {
    await this.page.reload({ waitUntil: 'load' });
    await this.waitReady();
  }

  async installTap(): Promise<void> {
    await this.page.evaluate(IN_PAGE_TAP);
  }

  /** Open the settings dialog and return its content locator (asserts visible). */
  async openDialog(triggerTestid: string): Promise<Locator> {
    await this.page.locator(triggerTestid).click();
    const dialog = this.page.getByRole('dialog');
    await expect(dialog).toBeVisible();
    return dialog;
  }

  /**
   * Bounded dialog close: 3× Escape, then click any visible Close control, then
   * HARD FAIL naming the stuck dialog. The shipped regression class is "a dialog
   * that won't close" — an unbounded Escape loop would turn every later reset
   * into a mystery timeout.
   */
  async closeAllDialogs(): Promise<void> {
    const dialog = this.page.getByRole('dialog');
    for (let i = 0; i < 3; i++) {
      if ((await dialog.count()) === 0) return;
      await this.page.keyboard.press('Escape');
      await this.page.waitForTimeout(150); // eslint-disable-line -- bounded settle for transition
    }
    if ((await dialog.count()) === 0) return;
    // Fallback: click a Close/X control if present.
    const closeBtn = this.page.getByRole('button', { name: /close/i }).first();
    if (await closeBtn.count()) {
      await closeBtn.click().catch(() => {});
      await this.page.waitForTimeout(150); // eslint-disable-line -- bounded settle
    }
    if ((await dialog.count()) > 0) {
      const title = await this.page.getByRole('dialog').locator('h2').first().textContent().catch(() => '(unknown)');
      throw new Error(`Dialog "${title}" would not close after 3× Escape + fallback click`);
    }
  }

  /** Heartbeat: fails FAST and named if a hard effect loop has pegged the renderer. */
  async assertHeartbeat(timeoutMs = 2000): Promise<void> {
    const beat = this.page.evaluate(() => 1 + 1);
    const guard = new Promise((_, reject) => setTimeout(() => reject(new Error('RENDERER HANG: heartbeat (1+1) did not return — likely an effect loop pegging the main thread')), timeoutMs));
    const v = await Promise.race([beat, guard]);
    if (v !== 2) throw new Error(`Heartbeat returned ${v}, expected 2`);
  }

  /** Snapshot + clear the error buffer (in-DOM taps + captured console/pageerror). */
  async drainErrors(): Promise<string[]> {
    const inPage = await this.page
      .evaluate(() => {
        const e = ((globalThis as any).__e2e_errors__ as string[]) || [];
        (globalThis as any).__e2e_errors__ = [];
        return e;
      })
      .catch(() => [] as string[]);
    const all = [...this.buffer.console.splice(0), ...this.buffer.pageerrors.splice(0), ...inPage];
    return all;
  }

  errors(): ErrorBuffer {
    return this.buffer;
  }

  /** Safe teardown lever — real commands only, no imaginary "zero intensities". */
  async safeStop(): Promise<void> {
    await this.invoke('set_output_paused', { paused: true }).catch(() => {});
    await this.invoke('disconnect_bluetooth_device').catch(() => {});
    await this.invoke('stop_websocket_server').catch(() => {});
  }
}

// ── fixture wiring ───────────────────────────────────────────────────────────
interface WorkerFixtures {
  cdpBrowser: Browser;
  workerPage: Page;
}
interface TestFixtures {
  app: AppDriver;
}

export const test = base.extend<TestFixtures, WorkerFixtures>({
  // One CDP connection per worker (workers:1 → one per run). Never close the
  // browser (would disconnect the real WebView) — let the process exit.
  cdpBrowser: [
    async ({}, use) => {
      const browser = await chromium.connectOverCDP(CDP_URL);
      await use(browser);
      // Intentionally NOT calling browser.close(): connectOverCDP owns no
      // process; dropping the reference lets node close the socket on exit.
    },
    { scope: 'worker', auto: false },
  ],

  workerPage: [
    async ({ cdpBrowser }, use) => {
      const page = await resolveMainPage(cdpBrowser);

      // Crash/disconnect signal — don't throw inside the emitter (would
      // destabilize the runner). Record it; the next test interaction fails
      // naturally, and the app fixture surfaces it named as a crash.
      page.on('crash', () => {
        crashSignal.crashed = true;
        crashSignal.reason = 'CDP page crashed';
      });
      cdpBrowser.on('disconnected', () => {
        crashSignal.crashed = true;
        crashSignal.reason = 'CDP browser disconnected';
      });

      await page.evaluate(IN_PAGE_TAP).catch(() => {});
      await use(page);
      // Never page.close() — that closes the real window.
    },
    { scope: 'worker' },
  ],

  app: async ({ workerPage }, use, testInfo) => {
    if (crashSignal.crashed) {
      throw new Error(`Aborting: ${crashSignal.reason} in an earlier test — the window is dead.`);
    }
    const buffer: ErrorBuffer = { console: [], pageerrors: [] };

    const onConsole = (msg: import('@playwright/test').ConsoleMessage) => {
      const text = msg.text();
      if (isFatalConsole(msg.type(), text)) buffer.console.push(`[console.${msg.type()}] ${text}`);
    };
    const onPageError = (err: Error) => {
      buffer.pageerrors.push(`[pageerror] ${err.message}\n${err.stack ?? ''}`);
    };
    workerPage.on('console', onConsole);
    workerPage.on('pageerror', onPageError);

    const driver = new AppDriver(workerPage, buffer);
    await driver.installTap();

    await use(driver);

    // ── zero-error budget + heartbeat (the regression net) ──
    workerPage.off('console', onConsole);
    workerPage.off('pageerror', onPageError);

    // Heartbeat first: a pegged renderer must fail as a HANG, not a mystery
    // timeout, and console delivery may itself be stalled.
    let heartbeatErr: Error | null = null;
    try {
      await driver.assertHeartbeat();
    } catch (e) {
      heartbeatErr = e as Error;
    }

    const leaked = await driver.drainErrors();
    if (leaked.length) {
      testInfo.attach('console-errors', { body: leaked.join('\n\n'), contentType: 'text/plain' });
    }
    if (heartbeatErr) throw heartbeatErr;
    if (leaked.length) {
      throw new Error(`Test leaked ${leaked.length} console error(s):\n${leaked.join('\n')}`);
    }
  },
});

export { expect };
export type { Page, Locator, Browser };
