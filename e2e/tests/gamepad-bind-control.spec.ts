// Gamepad binding + engine control — the GamepadBindControl UI and its backend
// contract (spec §13 "gamepad-binding UI"). Three behaviours:
//   1. a seeded binding renders as a *bound* (Rebind) control + round-trips
//      through get_gamepad_bindings,
//   2. the rebind capture enters and exits by real clicks (Bind → "Press
//      buttons…" → Cancel → Bind) with the backend left untouched,
//   3. the Input Engine <select> round-trips a real user change to the backend.
//
// NO synthetic JS Gamepad stub: actually capturing a physical button/axis press
// can't be faked with fidelity, so that path is a manual @hardware test. Enter/
// exit of the capture UI, on the other hand, is pure DOM state and IS drivable
// with trusted CDP input — which is exactly the props_invalid_value dialog-abort
// regression class this suite exists to catch.
//
// Data-safety: bindings + engine live in the persisted app settings. Every test
// snapshots the exact keys it touches and restores them through invoke() in a
// finally (Layer-B discipline), on top of run.mjs's suite-level snapshot/restore.
import { test, expect, sel, invoke } from '../fixtures';
import type { Page, Locator } from '@playwright/test';

type BindingMap = Record<string, { kind?: string; index?: number } | undefined>;

// Open the settings dialog and switch to the Gamepad tab; return the dialog
// locator. Asserts we actually landed on the tab (engine select present).
async function openGamepadTab(app: { page: Page; openDialog: (t: string) => Promise<Locator> }): Promise<Locator> {
  const dialog = await app.openDialog(sel.settingsGear);
  await dialog.getByRole('button', { name: 'Gamepad' }).click();
  await expect(dialog.locator('#gamepad-engine')).toBeVisible();
  return dialog;
}

// The action row that carries a given label: getByText(exact) matches the
// label <span>, whose parent is the flex row holding the GamepadBindControl.
// (Labels in the "Global" group are unique — Channel A/B labels are not.)
function bindRow(dialog: Locator, label: string): Locator {
  return dialog.getByText(label, { exact: true }).locator('xpath=..');
}

test.beforeEach(async ({ app }) => {
  await app.reload(); // Tier-1 fresh frontend state.
});

test('seeded gamepad binding renders as bound and round-trips through the backend @gamepad', async ({ app }) => {
  const page = app.page;
  const ACTION = 'cyclePresetForward'; // unique global label "Cycle Preset Forward"
  const original = await invoke<BindingMap>(page, 'get_gamepad_bindings').catch(() => ({} as BindingMap));

  try {
    // Seed a button binding via invoke (data channel), then assert the backend
    // truth. save_gamepad_bindings persists + arms the active map.
    await invoke(page, 'save_gamepad_bindings', {
      bindings: { ...original, [ACTION]: { kind: 'button', index: 5 } },
    });
    await expect
      .poll(async () => (await invoke<BindingMap>(page, 'get_gamepad_bindings'))[ACTION]?.index)
      .toBe(5);

    // Seed→reload boundary: invoke-seeded state is invisible to the mounted
    // frontend (no bindings-changed event) until a reload re-fetches on mount.
    await app.reload();

    // UI truth: a bound action renders the outline "Rebind" button (+ a clear
    // control), NOT "Bind". This is the assertion GamepadBindControl exists for.
    const row = bindRow(await openGamepadTab(app), 'Cycle Preset Forward');
    await expect(row.getByRole('button', { name: 'Rebind' })).toBeVisible();
    await expect(row.getByRole('button', { name: 'Bind', exact: true })).toHaveCount(0);
  } finally {
    await invoke(page, 'save_gamepad_bindings', { bindings: original }).catch(() => {});
  }
});

test('rebind capture enters on Bind and exits on Cancel without persisting @gamepad', async ({ app }) => {
  const page = app.page;
  const ACTION = 'cyclePresetBack'; // unique global label "Cycle Preset Back"
  const original = await invoke<BindingMap>(page, 'get_gamepad_bindings').catch(() => ({} as BindingMap));

  try {
    // Force a known UNBOUND starting state so the trigger reads "Bind" both
    // before capture and after Cancel (deterministic transition to assert).
    const seeded: BindingMap = { ...original };
    delete seeded[ACTION];
    await invoke(page, 'save_gamepad_bindings', { bindings: seeded });
    await app.reload();

    const row = bindRow(await openGamepadTab(app), 'Cycle Preset Back');
    const bindBtn = row.getByRole('button', { name: 'Bind', exact: true });
    await expect(bindBtn).toBeVisible();

    // ── ENTER capture: a trusted CDP click (Svelte-5 delegation-faithful) ──
    await bindBtn.click();
    // Capturing state: prompt text + Save/Cancel replace the Bind button.
    await expect(row.getByText(/Press buttons/)).toBeVisible();
    await expect(row.getByRole('button', { name: 'Save' })).toBeVisible();
    const cancelBtn = row.getByRole('button', { name: 'Cancel' });
    await expect(cancelBtn).toBeVisible();
    await expect(row.getByRole('button', { name: 'Bind', exact: true })).toHaveCount(0);

    // ── EXIT capture via Cancel: real click, returns to the unbound Bind UI ──
    await cancelBtn.click();
    await expect(row.getByText(/Press buttons/)).toHaveCount(0);
    await expect(row.getByRole('button', { name: 'Bind', exact: true })).toBeVisible();

    // Backend truth: Cancel is non-destructive — the action stays unbound.
    await expect
      .poll(async () => (await invoke<BindingMap>(page, 'get_gamepad_bindings'))[ACTION])
      .toBeFalsy();
  } finally {
    await invoke(page, 'save_gamepad_bindings', { bindings: original }).catch(() => {});
  }
});

test('input-engine select round-trips a real user change to the backend @gamepad', async ({ app }) => {
  const page = app.page;
  const status0 = await invoke<{ engine?: string }>(page, 'get_gamepad_status').catch(() => ({}));
  const original = status0?.engine ?? 'xinput';
  // Pick a target distinct from the current value (selecting the same value
  // fires no change event). 'off' and 'gilrs' both drive zero hardware output.
  const target = original === 'off' ? 'gilrs' : 'off';

  const engine = (await openGamepadTab(app)).locator('#gamepad-engine');

  try {
    // Trusted selectOption dispatches real input/change events over CDP.
    await engine.selectOption(target);
    await expect(engine).toHaveValue(target);
    await expect
      .poll(async () => (await invoke<{ engine?: string }>(page, 'get_gamepad_status')).engine)
      .toBe(target);

    // Change back through the UI too — the round-trip must work both ways.
    await engine.selectOption(original);
    await expect(engine).toHaveValue(original);
    await expect
      .poll(async () => (await invoke<{ engine?: string }>(page, 'get_gamepad_status')).engine)
      .toBe(original);
  } finally {
    // Belt: guarantee the engine is left exactly as we found it.
    await invoke(page, 'set_gamepad_engine', { engine: original }).catch(() => {});
  }
});
