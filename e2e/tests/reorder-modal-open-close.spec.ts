// B3 — Reorder-presets modal: open + close (every close path).
//
// This is the focused "reorder-modal-open-close" spec. It exists to pin two
// migration-era regression classes at once:
//   1. props_invalid_value silently aborting a dialog → we assert the modal's
//      CONTENT is actually visible on open (title + seeded rows), not merely that
//      the trigger click fired.
//   2. "a dialog that won't close" (the exact svelte-dnd-action missing-`id`
//      rejection that left the modal stuck after Escape/X while Done still
//      worked) → we close via Done, Escape, AND the X control, reopening between
//      each, and assert the dialog is gone every time.
//
// Data-safety: seeds only __e2e_* presets (invoke), never touches user presets;
// the safety auto-fixture sweeps them afterEach and the suite snapshot/restore is
// the belt. No hardware, no output — pure UI + backend-shape assertions.
import { test, expect, sel, invoke, seedPresets } from '../fixtures';
import type { PresetLike } from '../fixtures';

// One reload per test = Tier-1 fresh frontend state (clears any open dialog / dnd
// state leaked from a prior test).
test.beforeEach(async ({ app }) => {
  await app.reload();
});

// Small helper: open the modal from the preset bar and return its content
// locator, asserting the title (= content visible) so every reopen is verified.
async function openReorderModal(page: import('@playwright/test').Page) {
  await page.locator(sel.presetReorderOpen).click();
  const dialog = page.getByRole('dialog');
  // Title is "Reorder Presets ({ecosystem})" — match the stable prefix.
  await expect(dialog.getByRole('heading', { name: /Reorder Presets/ })).toBeVisible();
  return dialog;
}

test('B3 reorder modal opens with the seeded presets, then closes via Done / Escape / X', async ({ app }) => {
  const page = app.page;

  // ── seed → reload boundary ──────────────────────────────────────────────
  // Invoke-seeded state is invisible to the mounted frontend (no presets-changed
  // event), so we MUST reload before UI-asserting on it.
  const names = await seedPresets(page, [{ name: 'reorder_open_1' }, { name: 'reorder_open_2' }, { name: 'reorder_open_3' }]);
  await app.reload();

  // Sanity: the backend really holds the three seeded presets (UI assertions
  // below then confirm the frontend reflects them).
  const backendPresets = await invoke<PresetLike[]>(page, 'get_presets');
  for (const n of names) {
    expect(backendPresets.some((p) => p.name === n)).toBe(true);
  }

  // ── OPEN: content is actually visible (props_invalid_value net) ──────────
  const dialog = await openReorderModal(page);

  // Every seeded row is present, each showing a grip handle + its name. The modal
  // also lists the user's own presets for this ecosystem, so assert the seeded
  // rows individually and count ONLY the __e2e_ rows — never an exact total.
  for (const n of names) {
    const row = page.locator(sel.reorderRowByName(n));
    await expect(row).toBeVisible();
    // Grip handle (GripVertical svg) is the first icon in the row.
    await expect(row.locator('svg').first()).toBeVisible();
    // Name is rendered as text in the row.
    await expect(row).toContainText(n.replace(/^__e2e_/, ''));
  }
  await expect(page.locator(sel.reorderRow).filter({ hasText: '__e2e_' })).toHaveCount(names.length);

  // ── CLOSE #1: Done button ────────────────────────────────────────────────
  await dialog.getByRole('button', { name: 'Done' }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);

  // ── CLOSE #2: Escape key (reopen first) ──────────────────────────────────
  await openReorderModal(page);
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);

  // ── CLOSE #3: X control (reopen first) ───────────────────────────────────
  // The X button carries an sr-only "Close" label → address it by accessible
  // name, scoped to the dialog. This is the close path the shipped bug broke.
  const dialog3 = await openReorderModal(page);
  await dialog3.getByRole('button', { name: /^Close$/ }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);

  // Backend is untouched by open/close — the seeded presets still exist (they are
  // swept by the safety afterEach, not by closing the modal).
  const after = await invoke<PresetLike[]>(page, 'get_presets');
  for (const n of names) {
    expect(after.some((p) => p.name === n)).toBe(true);
  }
});
