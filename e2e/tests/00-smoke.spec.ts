// Smoke canary — runs first. Cheap, broad, asserts "appeared, closed, zero
// console errors, heartbeat alive". B1+B2's error budget alone would have caught
// both shipped migration regressions (the effect recursion loop and
// props_invalid_value silently aborting a dialog).
import { test, expect, sel, invoke, role } from '../fixtures';

test.beforeEach(async ({ app }) => {
  await app.reload(); // Tier-1 fresh mount + re-armed error taps
});

test('B1 app mounts with core surface and sane backend state @smoke', async ({ app }) => {
  const page = app.page;

  await expect(page.locator(sel.appRoot)).toBeVisible();
  await expect(page.locator(sel.channelCard('a'))).toBeVisible();
  await expect(page.locator(sel.channelCard('b'))).toBeVisible();
  await expect(page.locator(sel.presetBar)).toBeVisible();

  // Splash window must be gone from the main WebView's perspective (we resolved
  // the main page by URL; assert we are NOT on the splash route).
  expect(page.url()).not.toContain('splash');

  // Backend truth: get_full_state resolves with a sane shape.
  const state = await invoke<Record<string, unknown>>(app.page, 'get_full_state');
  expect(state).toBeTruthy();
  expect(typeof state).toBe('object');

  // Zero console errors + heartbeat are enforced by the app-fixture teardown.
});

test('B2 settings dialog: every tab renders, closes via X and via Escape @smoke', async ({ app }) => {
  const page = app.page;

  // Open via the gear; assert the dialog CONTENT is visible (not just that the
  // click fired) — exactly what props_invalid_value broke.
  const dialog = await app.openDialog(sel.settingsGear);
  await expect(dialog.getByRole('heading', { name: 'Settings' })).toBeVisible();

  for (const tab of role.settingsTabs) {
    // Tabs carry visible text; click by name and assert the dialog stays alive.
    await dialog.getByText(tab, { exact: true }).first().click();
    await expect(dialog).toBeVisible();
  }

  // Close via the X (sr-only "Close").
  await page.getByRole('button', { name: /close/i }).first().click();
  await expect(page.getByRole('dialog')).toHaveCount(0);

  // Reopen, close via Escape.
  await app.openDialog(sel.settingsGear);
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);
});
