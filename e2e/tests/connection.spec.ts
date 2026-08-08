// B8 — the WebSocket input server open/close flow via the input status pill's
// popover. Hardware-free (no Bluetooth). Asserts UI pill/button AND backend
// get_websocket_status. Tolerant of the mount-time autoOpen: normalizes to a
// known state first, then exercises both directions.
import { test, expect, sel, invoke } from '../fixtures';

test.beforeEach(async ({ app }) => {
  await app.reload();
});

async function wsRunning(app: { page: import('@playwright/test').Page }): Promise<boolean> {
  const s = await invoke<{ running?: boolean } | boolean>(app.page, 'get_websocket_status').catch(() => false);
  return typeof s === 'boolean' ? s : !!s?.running;
}

test('B8 open/close input server toggles UI and backend state', async ({ app }) => {
  const page = app.page;

  // Normalize: if autoOpen already started the server, close it via the UI first.
  await page.locator(sel.statusInput).click(); // open the input popover
  const toggle = page.locator(sel.inputOpen);
  await expect(toggle).toBeVisible();

  if (await wsRunning(app)) {
    await expect(toggle).toHaveText(/Close Input/);
    await toggle.click();
    await expect.poll(() => wsRunning(app)).toBe(false);
  }

  // Open.
  await expect(toggle).toHaveText(/Open Input/);
  await toggle.click();
  await expect.poll(() => wsRunning(app)).toBe(true);
  await expect(toggle).toHaveText(/Close Input/);

  // The bound port is a real number while running.
  const port = await invoke<number>(page, 'get_websocket_port');
  expect(typeof port).toBe('number');
  expect(port).toBeGreaterThan(0);

  // Close (leave the server as we found it for the next test).
  await toggle.click();
  await expect.poll(() => wsRunning(app)).toBe(false);
  await expect(toggle).toHaveText(/Open Input/);
});
