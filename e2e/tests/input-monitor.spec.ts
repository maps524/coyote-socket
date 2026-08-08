// B12 — flagship end-to-end (the app's reason to exist): raw T-Code over a real
// WebSocket → backend processing → axis state → InputMonitor UI. Zero stim risk
// (output_paused held suite-wide). Before asserting, a foreign-client guard:
// the 0.0.0.0 bind means a stray LAN client (e.g. a Lovense game) could inject
// T-Code — assert L0 is idle at baseline before we drive it.
import { test, expect, sel, invoke, openTcodeClient } from '../fixtures';
import type { TcodeClient } from '../fixtures';

test.beforeEach(async ({ app }) => {
  await app.reload();
});

function axisL0(axes: unknown): number | undefined {
  if (Array.isArray(axes)) {
    const hit = axes.find((a: any) => a?.axis === 'L0');
    return hit?.value;
  }
  if (axes && typeof axes === 'object') return (axes as Record<string, number>).L0;
  return undefined;
}

test('B12 T-Code over WebSocket drives the axis state and Input Monitor', async ({ app }) => {
  const page = app.page;
  let client: TcodeClient | undefined;

  try {
    // Enable the Input Monitor + open the input server via the pill popover.
    await page.locator(sel.statusInput).click();
    const toggle = page.locator(sel.inputOpen);
    if (await toggle.textContent().then((t) => /Open Input/.test(t ?? ''))) {
      await toggle.click();
    }
    // Show Input Monitor if it isn't already mounted.
    if ((await page.locator(sel.inputMonitor).count()) === 0) {
      await page.getByText('Show Input Monitor', { exact: false }).click();
    }
    await page.keyboard.press('Escape'); // close the popover
    await expect(page.locator(sel.inputMonitor)).toBeVisible();

    await expect.poll(() => invoke<number>(page, 'get_websocket_port')).toBeGreaterThan(0);
    const port = await invoke<number>(page, 'get_websocket_port');

    // Foreign-client guard: L0 must be idle before we drive it (a stray LAN
    // client injecting T-Code would fail this).
    await expect
      .poll(async () => axisL0(await invoke(page, 'get_axis_values')) ?? 0)
      .toBeLessThan(0.05);

    // Connect our own client and drive L0 to 0.5.
    client = await openTcodeClient(port);
    client.send('L0500');

    await expect
      .poll(async () => axisL0(await invoke(page, 'get_axis_values')) ?? -1)
      .toBeGreaterThan(0.45);
    await expect
      .poll(async () => axisL0(await invoke(page, 'get_axis_values')) ?? -1)
      .toBeLessThan(0.55);

    // Monitor UI reflects the L0 axis.
    await expect(page.locator(sel.inputMonitor)).toContainText('L0');
  } finally {
    // Safe teardown: zero the axis, drop the socket, close the server.
    try {
      client?.send('L0000');
    } catch {
      /* ignore */
    }
    await client?.close().catch(() => {});
    await invoke(page, 'stop_websocket_server').catch(() => {});
  }
});
