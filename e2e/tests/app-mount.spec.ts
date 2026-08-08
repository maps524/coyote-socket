// app-mount (B1) — the mount canary and recursion-loop net.
//
// Asserts the app boots to its core surface, resolves real backend state with a
// sane shape, and — critically — stays LIVE after mount. Both shipped migration
// bugs (the effect recursion loop and props_invalid_value aborting a dialog) show
// up as an unasserted console error and/or a pegged renderer; the zero-error +
// heartbeat net in the app fixture enforces the former on teardown, and the
// liveness probe below enforces the latter.
//
// Data-safety: this spec is read-only. It never seeds presets, never mutates
// settings, and never connects hardware. The worker safety fixture already holds
// output_paused=true suite-wide, so there is nothing to tear down beyond the
// automatic error/heartbeat check.
import { test, expect, sel, invoke } from '../fixtures';

// Shape mirrors src-tauri FullAppState (main.rs:98). We assert structure, not
// exact values (live intensities move at 10Hz — never equality on a moving field).
interface ChannelSnapshot {
  frequency: number;
  freq_balance: number;
  int_balance: number;
  range_min: number;
  range_max: number;
  current_intensity: number;
}
interface FullState {
  connection: Record<string, unknown>;
  channel_a: ChannelSnapshot;
  channel_b: ChannelSnapshot;
  output_options: { processing_engine: string; peak_fill: string };
  timestamp: number;
}

test.beforeEach(async ({ app }) => {
  // Tier-1 fresh mount: hard reload + re-armed error taps + [data-app-ready] gate.
  // This is the canonical "async mount data arrived" wait — no fixed sleep.
  await app.reload();
});

test('app mounts to its core surface with sane backend state @smoke', async ({ app }) => {
  const page = app.page;

  // ── UI: the whole primary surface is present ──────────────────────────────
  await expect(page.locator(sel.appRoot)).toBeVisible();
  await expect(page.locator(sel.channelCard('a'))).toBeVisible();
  await expect(page.locator(sel.channelCard('b'))).toBeVisible();
  await expect(page.locator(sel.presetBar)).toBeVisible();
  await expect(page.locator(sel.statusInput)).toBeVisible(); // input status pill
  await expect(page.locator(sel.inputMonitor)).toBeVisible();

  // Readiness flag is present (waitReady gated on it, but assert explicitly so a
  // regression in the mount-complete signal fails HERE, named).
  await expect(page.locator(sel.appReady)).toHaveCount(1);

  // Splash must be gone: we resolved the main page by URL, so confirm we are on
  // the app route and not the splashscreen document.
  expect(page.url()).not.toContain('splash');

  // ── Backend truth: get_full_state resolves with a sane shape ──────────────
  const state = await invoke<FullState>(page, 'get_full_state');
  expect(state, 'get_full_state should resolve').toBeTruthy();
  expect(typeof state).toBe('object');

  // Connection block exists (device disconnected in the default suite; we only
  // assert the shape, not any live flag).
  expect(state.connection, 'connection block present').toBeTruthy();
  expect(typeof state.connection).toBe('object');

  // Both channels report numeric parameters within their declared bounds.
  for (const ch of [state.channel_a, state.channel_b]) {
    expect(typeof ch.frequency).toBe('number');
    expect(typeof ch.current_intensity).toBe('number');
    expect(ch.range_min).toBeGreaterThanOrEqual(0);
    expect(ch.range_max).toBeGreaterThanOrEqual(ch.range_min);
    // Intensity must sit inside the channel's own range — a mount that blew past
    // its bounds is a safety-relevant regression.
    expect(ch.current_intensity).toBeGreaterThanOrEqual(0);
    expect(ch.current_intensity).toBeLessThanOrEqual(100);
  }

  // Output options carry a real engine id (drives which processing path runs).
  expect(typeof state.output_options.processing_engine).toBe('string');
  expect(state.output_options.processing_engine.length).toBeGreaterThan(0);

  expect(typeof state.timestamp).toBe('number');
  expect(state.timestamp).toBeGreaterThan(0);

  // Zero console errors + heartbeat are enforced by the app-fixture teardown —
  // that is the props_invalid_value / recursion regression net.
});

test('app stays live and responsive after mount (recursion-loop net) @smoke', async ({ app }) => {
  const page = app.page;

  // A hard effect loop (the exact migration regression) pegs the renderer. Because
  // invoke() runs INSIDE the renderer via page.evaluate, a pegged main thread makes
  // get_full_state stop resolving. get_full_state stamps SystemTime::now() at call
  // time, so a responsive renderer must keep returning strictly-advancing
  // timestamps. We prove sustained liveness across two independent windows — a real
  // advancing condition, not a blind sleep.
  const baseline = await invoke<FullState>(page, 'get_full_state');

  await expect
    .poll(async () => (await invoke<FullState>(page, 'get_full_state')).timestamp, {
      timeout: 5000,
      intervals: [150, 150, 150, 250, 250, 500],
    })
    .toBeGreaterThan(baseline.timestamp);

  const mid = await invoke<FullState>(page, 'get_full_state');
  await expect
    .poll(async () => (await invoke<FullState>(page, 'get_full_state')).timestamp, {
      timeout: 5000,
      intervals: [150, 150, 150, 250, 250, 500],
    })
    .toBeGreaterThan(mid.timestamp);

  // Direct renderer probe: fails FAST and named ("RENDERER HANG") if the main
  // thread is looping, rather than surfacing as a mystery timeout on teardown.
  await app.assertHeartbeat();

  // The core surface must still be mounted after the idle window (an effect loop
  // can tear the DOM down mid-run).
  await expect(page.locator(sel.appRoot)).toBeVisible();
  await expect(page.locator(sel.channelCard('a'))).toBeVisible();
});
