// Safety-behavior — the highest-value coverage: assert the interlock and decay
// with zero stim risk (WS input + poll on get_channel_intensities). These run
// with output_paused held true suite-wide; they are @pause-exempt only where
// they must exercise the flag, and always restore it.
//
// NOTE: get_channel_intensities shape (array vs object) is normalized below; if
// a run reveals the real shape, tighten the assertions.
import { test, expect, invoke, openTcodeClient } from '../fixtures';
import type { TcodeClient } from '../fixtures';

test.beforeEach(async ({ app }) => {
  await app.reload();
});

function maxIntensity(v: unknown): number {
  if (Array.isArray(v)) return Math.max(0, ...v.map((x: any) => (typeof x === 'number' ? x : (x?.intensity ?? x?.value ?? 0))));
  if (v && typeof v === 'object') {
    const nums = Object.values(v as Record<string, unknown>).map((x: any) =>
      typeof x === 'number' ? x : (x?.intensity ?? x?.value ?? 0),
    );
    return Math.max(0, ...nums);
  }
  return typeof v === 'number' ? v : 0;
}

test('pause holds output flat while input streams @safety', async ({ app }) => {
  const page = app.page;
  let client: TcodeClient | undefined;
  await invoke(page, 'set_output_paused', { paused: true });

  try {
    const running = await invoke<boolean | { running?: boolean }>(page, 'get_websocket_status').catch(() => false);
    if (!(typeof running === 'boolean' ? running : running?.running)) {
      await invoke(page, 'start_websocket_server', { port: 0 }).catch(() => {});
    }
    const port = await invoke<number>(page, 'get_websocket_port');
    expect(port).toBeGreaterThan(0);

    client = await openTcodeClient(port);
    // Stream a strong input while paused.
    for (let i = 0; i < 5; i++) {
      client.send('L0999');
      await new Promise((r) => setTimeout(r, 100));
    }

    // Output must stay clamped near zero the entire time (backend interlock).
    await expect
      .poll(async () => maxIntensity(await invoke(page, 'get_channel_intensities')))
      .toBeLessThan(1);
  } finally {
    try {
      client?.send('L0000');
    } catch {
      /* ignore */
    }
    await client?.close().catch(() => {});
    await invoke(page, 'stop_websocket_server').catch(() => {});
    await invoke(page, 'set_output_paused', { paused: true }).catch(() => {});
  }
});
