// Runs in the Playwright main process (separate from workers — the Page does NOT
// carry over). Its job: fail FAST with an actionable message if the suite was
// launched without run.mjs (i.e. CDP/app not verified), instead of hanging.
import { chromium } from '@playwright/test';
import http from 'node:http';

const CDP_URL = process.env.COYOTE_CDP_URL || 'http://127.0.0.1:9224';
const VITE_URL = process.env.COYOTE_VITE_URL || 'http://localhost:1421';

function httpText(url: string, timeoutMs = 3000): Promise<string | null> {
  return new Promise((resolve) => {
    const r = http.get(url, { timeout: timeoutMs }, (res) => {
      let b = '';
      res.on('data', (c) => (b += c));
      res.on('end', () => resolve(b));
    });
    r.on('error', () => resolve(null));
    r.on('timeout', () => {
      r.destroy();
      resolve(null);
    });
  });
}

export default async function globalSetup(): Promise<void> {
  const version = await httpText(`${CDP_URL}/json/version`);
  if (!version || !version.includes('Browser')) {
    throw new Error(
      `CDP endpoint not live on ${CDP_URL}.\n` +
        `The app must be running via the dev-server daemon (npm run dev), which sets\n` +
        `COYOTE_REMOTE_DEBUG_PORT. Run the suite through the wrapper:  npm run test:e2e\n` +
        `(A bare 'playwright test' skips preflight, lock, and snapshot/restore.)`,
    );
  }

  const browser = await chromium.connectOverCDP(CDP_URL);
  try {
    const deadline = Date.now() + 20_000;
    let ready = false;
    while (Date.now() < deadline && !ready) {
      for (const ctx of browser.contexts()) {
        for (const page of ctx.pages()) {
          const url = page.url();
          if (url.startsWith(VITE_URL) && !url.includes('splash')) {
            const has = await page
              .evaluate(() => document.documentElement.hasAttribute('data-app-ready'))
              .catch(() => false);
            if (has) {
              ready = true;
              break;
            }
          }
        }
        if (ready) break;
      }
      if (!ready) await new Promise((r) => setTimeout(r, 300));
    }
    if (!ready) {
      throw new Error(
        `Main WebView never reached [data-app-ready] on ${VITE_URL}. ` +
          `Commit #0 (App.svelte app-ready flag) must be present and the app must have finished mounting.`,
      );
    }
  } finally {
    // Do NOT browser.close() — connectOverCDP owns no process, and closing can
    // disconnect the real WebView. Drop the reference; the socket closes on exit.
  }
}
