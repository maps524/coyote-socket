// B11 — button cursor + clickability (targeted, NOT a whole-screen cursor sweep).
//
// Pins two migration-era regression classes at once:
//   1. f8f6a23 "missing button cursor" — Tailwind v4 dropped the v3 default of
//      cursor:pointer on <button>. app.css restores it with
//      `button:not(:disabled){cursor:pointer}`. This file asserts BOTH halves of
//      that rule: enabled → pointer, disabled → not pointer.
//   2. Svelte-5 delegated-click fidelity — a synthetic element.click() behaves
//      differently from a real trusted event. Every click here is a trusted CDP
//      input (locator.click via Input.dispatchMouseEvent); page.evaluate clicks
//      are banned by the harness. The assertion is that the DELEGATED onclick
//      handler actually fired (dialog opened), not merely that a click dispatched.
//
// Hardware-safe: the only control we CLICK is the settings gear (frontend-only,
// opens a dialog). We deliberately do NOT click the output-pause button — that
// would disarm the suite-wide safety interlock — we only read its computed
// cursor. No presets/settings are persisted (the add-preset probe is cancelled,
// never saved), so no data-safety restore is required beyond the fixture default.

import { test, expect, sel, invoke } from '../../fixtures';
import type { Page } from '@playwright/test';

// Fresh frontend state per test (clears any open dialog / add-preset mode).
test.beforeEach(async ({ app }) => {
  await app.reload();
});

// Safety net: never leave the settings dialog or add-preset UI open for the
// next spec, even if an assertion above threw mid-flow.
test.afterEach(async ({ app }) => {
  await app.closeAllDialogs().catch(() => {});
  const cancel = app.page.locator(sel.presetBar).getByTitle('Cancel');
  if (await cancel.count()) await cancel.click().catch(() => {});
});

function computedCursor(page: Page, selector: string): Promise<string> {
  // Reading computed style is not a user action → allowed (unlike evaluate-clicks).
  return page.locator(selector).evaluate((el) => getComputedStyle(el).cursor);
}

test('B11 an enabled button shows the pointer cursor and a trusted click fires its delegated handler', async ({
  app,
}) => {
  const page = app.page;

  // Representative enabled control: the settings gear is a <Button> (variant
  // ghost) — the exact kind of button f8f6a23 was about.
  const gear = page.locator(sel.settingsGear);
  await expect(gear).toBeVisible();
  await expect(gear).toBeEnabled();

  // Regression f8f6a23: enabled buttons must present the finger cursor.
  expect(await computedCursor(page, sel.settingsGear)).toBe('pointer');

  // Clickability + Svelte-5 delegation fidelity: a TRUSTED CDP click must drive
  // the delegated onclick, opening the dialog. openDialog performs the real
  // click and asserts the dialog CONTENT is visible (not just that a click
  // dispatched) — precisely what the props_invalid_value regression broke.
  await app.openDialog(sel.settingsGear);

  // Close both ways-safe (bounded); leaves no dialog open for the next test.
  await app.closeAllDialogs();
  await expect(page.getByRole('dialog')).toHaveCount(0);
});

test('B11 a second representative enabled button also shows the pointer cursor (read-only, no click)', async ({
  app,
}) => {
  const page = app.page;

  // Broaden the cursor pin beyond the gear to a raw <button> (output-pause) so a
  // regression that only affected one component would still be caught. We READ
  // the cursor only — clicking output-pause would flip the safety interlock, so
  // it is intentionally never clicked here (that lives in B10, @pause-exempt).
  const pause = page.locator(sel.outputPause);
  await expect(pause).toBeVisible();
  await expect(pause).toBeEnabled();
  expect(await computedCursor(page, sel.outputPause)).toBe('pointer');
});

test('B11 a disabled button is NOT clickable and does NOT show the pointer cursor; enabling flips both', async ({
  app,
}) => {
  const page = app.page;

  // Enter add-preset mode via a trusted click on the "+" trigger inside the
  // preset bar. This renders the preset name input + a save button that is
  // `disabled={!newPresetName.trim()}` — a reliable, deterministic disabled
  // button with no hardware or persistence involved.
  await page.locator(sel.presetBar).getByTitle('Save current settings as new preset').click();

  const nameInput = page.locator(sel.presetNameInput);
  const save = page.locator(sel.presetSave);
  await expect(nameInput).toBeVisible();
  await expect(save).toBeVisible();

  // ── Disabled half of `button:not(:disabled)` ──
  await expect(save).toBeDisabled();
  // A disabled <button> must NOT present the finger cursor (UA falls back to
  // default/auto since the author rule excludes :disabled).
  expect(await computedCursor(page, sel.presetSave)).not.toBe('pointer');

  // Not clickable: a trusted click on the disabled button must NOT fire its
  // handler. force:true skips Playwright's enabled-check so we issue a REAL
  // mouse click at its box; a native disabled <button> swallows it. Observable
  // proof the handler didn't run: still in add-preset mode (input present) and
  // no preset was persisted.
  await save.click({ force: true });
  await expect(nameInput).toBeVisible(); // saveNewPreset would have exited add mode

  // ── Enabled half of the same rule ──
  // Type an __e2e_-namespaced name (data-safety convention) so that even if a
  // later refactor auto-saved, the sweep would reap it. We never click save, so
  // nothing is persisted.
  const probe = '__e2e_cursor_probe';
  await nameInput.fill(probe);
  await expect(save).toBeEnabled();
  expect(await computedCursor(page, sel.presetSave)).toBe('pointer');

  // Backend truth: cancelling must leave presets untouched — the probe never
  // reaches disk. Cancel (trusted click) restores the bar and asserts state.
  await page.locator(sel.presetBar).getByTitle('Cancel').click();
  await expect(nameInput).toHaveCount(0);

  const presets = await invoke<Array<{ name?: string }>>(page, 'get_presets').catch(() => []);
  const names = (Array.isArray(presets) ? presets : []).map((p) => p?.name);
  expect(names).not.toContain(probe);
});
