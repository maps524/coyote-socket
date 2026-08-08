// B4 — Delete-preset confirmation popover inside the Reorder Presets modal.
//
// Cancel keeps the row (backend still has the preset); Delete removes it
// (backend loses it). Sibling seeded presets are never touched.
//
// DOM note (verified in App.svelte + Popover.svelte): the confirm popover is
// PORTALED to document.body and carries its OWN role="dialog" (aria-modal). It is
// therefore NOT a descendant of the reorder <Dialog>, so its text/buttons must be
// located at the page level — never scoped to the reorder dialog locator. When the
// popover is open there are two role="dialog" nodes on the page, so we resolve each
// by unique content: the modal by its heading, the popover by "Delete preset".
//
// Data-safety: operates ONLY on __e2e_* presets this test seeds. Never asserts an
// exact total (the modal also lists the user's real presets) and never touches a
// non-__e2e_ preset. afterEach sweeps litter; the suite-level snapshot/restore in
// run.mjs is the primary guarantee. No hardware is driven (safety fixture holds
// output paused suite-wide).
import { test, expect, sel, invoke, seedPresets, sweepE2ePresets } from '../fixtures';
import type { PresetLike } from '../fixtures';

// Tier-1 fresh state: clears any open dialog / dnd runtime state from a prior file.
test.beforeEach(async ({ app }) => {
  await app.reload();
});

// Best-effort tidy: remove any __e2e_* left behind (e.g. if an assertion failed
// mid-flow) and close a lingering modal. run.mjs's finally is the real safety net.
test.afterEach(async ({ app }) => {
  await sweepE2ePresets(app.page).catch(() => {});
  await app.closeAllDialogs().catch(() => {});
});

test('B4 delete popover: Cancel keeps the preset, Delete removes it (siblings untouched)', async ({ app }) => {
  const page = app.page;

  // Seed 3 __e2e_ presets, then cross the seed→reload boundary: invoke-seeded
  // state is invisible to the mounted frontend (no presets-changed event) until a
  // reload re-runs the mount fetch.
  const [sibA, target, sibB] = await seedPresets(page, [
    { name: 'del_keep_1' },
    { name: 'del_target' },
    { name: 'del_keep_2' },
  ]);
  await app.reload();

  // Open the Reorder Presets modal and resolve it by its heading (unique — the
  // portaled popover has no heading).
  await page.locator(sel.presetReorderOpen).click();
  const modal = page.getByRole('dialog').filter({ hasText: /Reorder Presets/ });
  await expect(modal.getByRole('heading', { name: /Reorder Presets/ })).toBeVisible();

  const targetRow = page.locator(sel.reorderRowByName(target));
  const sibARow = page.locator(sel.reorderRowByName(sibA));
  const sibBRow = page.locator(sel.reorderRowByName(sibB));
  await expect(targetRow).toBeVisible();
  await expect(sibARow).toBeVisible();
  await expect(sibBRow).toBeVisible();

  // The confirm popover: portaled to body, role="dialog", uniquely identified by
  // its "Delete preset" body text (the trigger button only carries that string in
  // a title attribute, which getByText does not match).
  const confirm = page.getByRole('dialog').filter({ hasText: /Delete preset/i });

  // ── Open the popover, then CANCEL ──────────────────────────────────────────
  await targetRow.locator(sel.reorderDelete).click();
  await expect(confirm).toBeVisible(); // asserts the popover CONTENT opened, not just a click
  await expect(confirm).toContainText(target); // names the exact preset being deleted
  await confirm.getByRole('button', { name: /^Cancel$/ }).click();

  // Popover closed; row survives; backend still holds the preset.
  await expect(confirm).toHaveCount(0);
  await expect(targetRow).toBeVisible();
  expect(await invoke<PresetLike[]>(page, 'get_presets')).toEqual(
    expect.arrayContaining([expect.objectContaining({ name: target })]),
  );

  // ── Reopen the popover, then DELETE ────────────────────────────────────────
  await targetRow.locator(sel.reorderDelete).click();
  await expect(confirm).toBeVisible();
  await confirm.getByRole('button', { name: /^Delete$/ }).click();

  // Popover closed; target row gone from the DOM.
  await expect(confirm).toHaveCount(0);
  await expect(targetRow).toHaveCount(0);

  // Backend truth: target is gone (poll — delete_preset routes through the
  // in-memory RwLock + debounced writer), siblings remain.
  await expect
    .poll(async () => (await invoke<PresetLike[]>(page, 'get_presets')).some((p) => p.name === target))
    .toBe(false);
  const after = await invoke<PresetLike[]>(page, 'get_presets');
  expect(after).toEqual(
    expect.arrayContaining([
      expect.objectContaining({ name: sibA }),
      expect.objectContaining({ name: sibB }),
    ]),
  );

  // Siblings still rendered too.
  await expect(sibARow).toBeVisible();
  await expect(sibBRow).toBeVisible();
});
