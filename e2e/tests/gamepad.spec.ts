// Gamepad — bindings + engine round-trip through the backend, and the rebind
// UI enter/exit. NO synthetic JS Gamepad stub (physical input fidelity can't be
// faked reliably; actual button/axis capture is a manual @hardware test).
import { test, expect, invoke } from '../fixtures';

test.beforeEach(async ({ app }) => {
  await app.reload();
});

test('save/get gamepad bindings round-trips @gamepad', async ({ app }) => {
  const page = app.page;
  const original = await invoke<Record<string, unknown>>(page, 'get_gamepad_bindings').catch(() => ({}));
  try {
    const bindings = { ...original, toggleOutputPause: { kind: 'button', index: 7 } };
    await invoke(page, 'save_gamepad_bindings', { bindings });
    await expect
      .poll(async () => {
        const got = await invoke<Record<string, any>>(page, 'get_gamepad_bindings');
        return got?.toggleOutputPause?.index;
      })
      .toBe(7);
  } finally {
    await invoke(page, 'save_gamepad_bindings', { bindings: original }).catch(() => {});
  }
});

test('set_gamepad_engine round-trips @gamepad', async ({ app }) => {
  const page = app.page;
  const status0 = await invoke<{ engine?: string }>(page, 'get_gamepad_status').catch(() => ({}));
  const original = status0?.engine ?? 'xinput';
  try {
    await invoke(page, 'set_gamepad_engine', { engine: 'off' });
    await expect
      .poll(async () => (await invoke<{ engine?: string }>(page, 'get_gamepad_status').catch(() => ({})))?.engine)
      .toBe('off');
  } finally {
    await invoke(page, 'set_gamepad_engine', { engine: original }).catch(() => {});
  }
});
