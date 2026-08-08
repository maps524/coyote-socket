// B11 — targeted per-control check (NOT a whole-screen cursor sweep). Pins
// regression f8f6a23 (missing button cursor) and the Svelte-5 delegated-click
// path: a representative enabled button has cursor:pointer and a trusted click
// actually fires its handler.
import { test, expect, sel } from '../fixtures';

test.beforeEach(async ({ app }) => {
  await app.reload();
});

test('B11 enabled button has pointer cursor and fires on a trusted click', async ({ app }) => {
  const page = app.page;
  const gear = page.locator(sel.settingsGear);
  await expect(gear).toBeVisible();
  await expect(gear).toBeEnabled();

  // Computed cursor (reading style is not a user action → allowed).
  const cursor = await gear.evaluate((el) => getComputedStyle(el).cursor);
  expect(cursor).toBe('pointer');

  // Trusted CDP click must fire the delegated handler (opens the dialog).
  await gear.click();
  await expect(page.getByRole('dialog')).toBeVisible();
});
