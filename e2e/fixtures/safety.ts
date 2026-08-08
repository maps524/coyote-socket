// Hardware-safety auto-fixtures — applied to EVERY test. This app drives e-stim
// hardware; the interlock is `output_paused=true` held suite-wide (there is no
// "zero intensities" command — set_output_paused is the real lever).
//
// Composes on top of fixtures/app.ts. Import { test, expect } from here (or from
// the index barrel) in every spec.
import { test as appTest, expect, AppDriver } from './app';
import { invoke } from '../helpers/invoke';
import { waitDebounceQuiescent, sweepE2ePresets } from './state';

const ALLOW_DEVICE = process.env.COYOTE_ALLOW_DEVICE === '1';

interface SafetyWorker {
  _safetyWorker: void;
}
interface SafetyTest {
  _safety: void;
}

export const test = appTest.extend<SafetyTest, SafetyWorker>({
  // Worker-scoped arm: run once per worker (workers:1 → once per run).
  _safetyWorker: [
    async ({ workerPage }, use) => {
      const conn = await invoke<{ bluetooth_connected?: boolean }>(workerPage, 'get_connection_status').catch(() => ({}));
      if (conn.bluetooth_connected && !ALLOW_DEVICE) {
        throw new Error(
          'SAFETY ABORT: a Bluetooth device is connected. The default suite refuses to run against live hardware. ' +
            'Disconnect it, or pass --allow-device (which forces output_paused=true first).',
        );
      }
      // Hold the interlock for the whole run. Emits output-pause-changed so the
      // UI syncs.
      await invoke(workerPage, 'set_output_paused', { paused: true }).catch(() => {});

      await use();

      // afterAll: restore defensively.
      await invoke(workerPage, 'set_output_paused', { paused: true }).catch(() => {});
      await invoke(workerPage, 'stop_websocket_server').catch(() => {});
      await invoke(workerPage, 'disconnect_bluetooth_device').catch(() => {});
    },
    { scope: 'worker', auto: true },
  ],

  // Test-scoped reset: after each test, re-arm the interlock (unless the test is
  // @pause-exempt), sweep __e2e_ litter, and wait for debounce quiescence.
  _safety: [
    async ({ app }: { app: AppDriver }, use, testInfo) => {
      await use();

      const pauseExempt = testInfo.tags.includes('@pause-exempt');
      if (!pauseExempt) {
        await app.invoke('set_output_paused', { paused: true }).catch(() => {});
      }
      await sweepE2ePresets(app.page).catch(() => {});
      const settled = await waitDebounceQuiescent(app.page).catch(() => true);
      if (!settled) {
        // Escalate: a save is still in flight — force a clean mount for the next test.
        await app.reload().catch(() => {});
      }
    },
    { auto: true },
  ],
});

export { expect, AppDriver };
