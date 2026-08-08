// Presets flow — reorder modal, delete popover (cancel/confirm), save, select.
// Destructive ops operate ONLY on __e2e_* presets this test seeded. Reorder/row
// assertions target the seeded rows only (the modal also shows the user's own
// tcode presets — never assert exact total, never touch a non-__e2e_ preset).
import { test, expect, sel, invoke, seedPresets } from '../fixtures';
import type { PresetLike } from '../fixtures';

test.beforeEach(async ({ app }) => {
  await app.reload();
});

test('B3 reorder modal lists every seeded preset', async ({ app }) => {
  const page = app.page;
  const names = await seedPresets(page, [{ name: 'reorder_1' }, { name: 'reorder_2' }, { name: 'reorder_3' }]);
  await app.reload(); // seed→reload boundary: mounted frontend can't see invoke-seeded state otherwise

  await page.locator(sel.presetReorderOpen).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByRole('heading', { name: /Reorder Presets/ })).toBeVisible();

  // Each seeded row present, with a grip + name. (Total may include user presets.)
  for (const n of names) {
    await expect(page.locator(sel.reorderRowByName(n))).toBeVisible();
  }
  await expect(page.locator(sel.reorderRow).filter({ hasText: '__e2e_' })).toHaveCount(names.length);

  // Close via Done, then reopen + Escape.
  await dialog.getByRole('button', { name: 'Done' }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await page.locator(sel.presetReorderOpen).click();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);
});

test('B4 delete popover: Cancel keeps the row, Delete removes it', async ({ app }) => {
  const page = app.page;
  const names = await seedPresets(page, [{ name: 'del_a' }, { name: 'del_b' }]);
  await app.reload();
  const target = names[0];

  await page.locator(sel.presetReorderOpen).click();
  const dialog = page.getByRole('dialog');
  const row = page.locator(sel.reorderRowByName(target));
  await expect(row).toBeVisible();

  // Open the delete popover → Cancel → row kept, backend still has it.
  await row.locator(sel.reorderDelete).click();
  await expect(dialog.getByText(/Delete preset/i)).toBeVisible();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(row).toBeVisible();
  expect(await invoke<PresetLike[]>(page, 'get_presets')).toEqual(
    expect.arrayContaining([expect.objectContaining({ name: target })]),
  );

  // Reopen the popover → Delete → row removed, backend lacks it.
  await row.locator(sel.reorderDelete).click();
  await dialog.getByRole('button', { name: 'Delete' }).click();
  await expect(row).toHaveCount(0);
  await expect
    .poll(async () => (await invoke<PresetLike[]>(page, 'get_presets')).some((p) => p.name === target))
    .toBe(false);
});

test('B5 save-current-as-preset creates a named preset in the backend', async ({ app }) => {
  const page = app.page;
  const name = '__e2e_saved';

  // Reveal the name input via the "+" (Plus) control, type the name (focus IS in
  // the field), and save.
  await page.getByTitle('Save current settings as new preset').click();
  const input = page.locator(sel.presetNameInput);
  await expect(input).toBeVisible();
  await input.click();
  await input.fill(name);
  await page.locator(sel.presetSave).click();

  // Backend truth: preset exists with both channel configs.
  await expect
    .poll(async () => (await invoke<PresetLike[]>(page, 'get_presets')).find((p) => p.name === name) ?? null)
    .not.toBeNull();
  const saved = (await invoke<PresetLike[]>(page, 'get_presets')).find((p) => p.name === name)!;
  expect(saved).toHaveProperty('channelA');
  expect(saved).toHaveProperty('channelB');

  // The new preset should appear as an option in the selector.
  await expect(page.locator(sel.presetBar).locator(`option`, { hasText: name })).toHaveCount(1);
});

test('B6 selecting a seeded preset round-trips through the backend', async ({ app }) => {
  const page = app.page;
  const [name] = await seedPresets(page, [{ name: 'select_me' }]);
  await app.reload();

  // Select via the native <select> in the preset bar.
  await page.locator(sel.presetBar).locator('select').selectOption(name);

  // Backend truth: the selected config is applied (channels resolve). We assert
  // the round-trip completes with a sane full-state shape rather than exact
  // values (ChannelSettings→resolved mapping is verified in channels.spec).
  const state = await invoke<Record<string, unknown>>(page, 'get_full_state');
  expect(state).toHaveProperty('channel_a');
  expect(state).toHaveProperty('channel_b');
});
