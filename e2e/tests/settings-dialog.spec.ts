// B2 — Settings dialog: gear opens it, every tab renders REAL content, and the
// dialog closes via X, via Escape, and via Cancel; reopening always works.
//
// This is the flagship `props_invalid_value` regression net. The shipped
// migration bug was a dialog whose click "fired" but whose content silently
// aborted — so every assertion here checks that dialog CONTENT is visible (a
// tab-specific anchor), not merely that the dialog element mounted. Reopening
// between each close path catches the "opens once then never again" failure mode.
// The effect-recursion regression is caught for free by the app fixture's
// zero-console-error budget + heartbeat probe on teardown.
//
// Hardware safety: this test only OPENS and reads the Settings dialog. It never
// clicks "Open Input" / connect / scan controls that the Connection or Gamepad
// tabs happen to render — merely mounting those panels is inert. afterEach closes
// any dialog (bounded) so a stuck modal can't poison the next test; the safety
// fixture holds output_paused across the suite.
import { test, expect, sel } from '../fixtures';
import type { Locator } from '@playwright/test';

// Ground truth from src/App.svelte:1885-1891 (tab list) + verified per-tab bodies.
// NOTE: the shortcuts tab's real label is "Keyboard Shortcuts", not "Shortcuts".
// Each anchor is an UNCONDITIONAL element in that tab's body (heading / label),
// so its visibility proves the tab actually rendered content.
interface TabSpec {
  /** Exact visible label on the TabsClassic <button>. */
  label: string;
  /** A stable, tab-specific content anchor, scoped to the dialog. */
  anchor: (dialog: Locator) => Locator;
}

const TABS: TabSpec[] = [
  { label: 'General', anchor: (d) => d.getByRole('heading', { name: 'General Settings' }) },
  { label: 'Connection', anchor: (d) => d.locator(sel.inputOpen) }, // "Open Input" button (compact ConnectionPanel)
  { label: 'Buttplug', anchor: (d) => d.getByRole('heading', { name: 'Buttplug Features' }) },
  { label: 'Keyboard Shortcuts', anchor: (d) => d.getByText('Frequency Up', { exact: true }).first() },
  { label: 'Gamepad', anchor: (d) => d.getByText('Input Engine', { exact: true }).first() },
];

test.beforeEach(async ({ app }) => {
  await app.reload(); // Tier-1 fresh mount + re-armed error taps; dialog starts closed
});

test.afterEach(async ({ app }) => {
  // Never leave a modal open for the next test (bounded: 3× Escape → fallback → fail).
  await app.closeAllDialogs();
});

test('B2 settings dialog: gear opens it and every tab renders real content @smoke', async ({ app }) => {
  // Trusted CDP click on the gear (Svelte 5 delegation differs on synthetic clicks).
  // openDialog asserts role="dialog" content is actually visible.
  const dialog = await app.openDialog(sel.settingsGear);
  await expect(dialog.getByRole('heading', { name: 'Settings' })).toBeVisible();

  // The dialog opens on the General tab by default (settingsTab = 'general').
  await expect(TABS[0].anchor(dialog)).toBeVisible();

  // Click through every tab. For each: the dialog survives, and the tab's OWN
  // content becomes visible — the exact thing props_invalid_value silently broke.
  for (const tab of TABS) {
    await dialog.getByRole('button', { name: tab.label, exact: true }).click();
    await expect(dialog).toBeVisible();
    await expect(tab.anchor(dialog)).toBeVisible();
  }

  // Cross-check: switching tabs actually swaps content (previous tab's anchor is
  // gone once we land on a different tab). Guards against a stuck/overlaid panel.
  await dialog.getByRole('button', { name: 'General', exact: true }).click();
  await expect(TABS[0].anchor(dialog)).toBeVisible();
  await expect(dialog.getByRole('heading', { name: 'Buttplug Features' })).toHaveCount(0);
});

test('B2 settings dialog: closes via X, and reopens', async ({ app }) => {
  const dialog = await app.openDialog(sel.settingsGear);
  await expect(dialog.getByRole('heading', { name: 'Settings' })).toBeVisible();

  // Close via the title-bar X (icon + sr-only "Close"), scoped to the dialog.
  await dialog.getByRole('button', { name: /close/i }).first().click();
  await expect(app.page.getByRole('dialog')).toHaveCount(0);

  // Reopening must work — the shipped bug aborted the dialog on a later open.
  const reopened = await app.openDialog(sel.settingsGear);
  await expect(reopened.getByRole('heading', { name: 'Settings' })).toBeVisible();
  await expect(TABS[0].anchor(reopened)).toBeVisible();
});

test('B2 settings dialog: closes via Escape, and reopens', async ({ app }) => {
  const page = app.page;
  await app.openDialog(sel.settingsGear);

  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);

  const reopened = await app.openDialog(sel.settingsGear);
  await expect(reopened.getByRole('heading', { name: 'Settings' })).toBeVisible();
});

test('B2 settings dialog: closes via Cancel footer button', async ({ app }) => {
  const page = app.page;
  const dialog = await app.openDialog(sel.settingsGear);

  // Footer "Cancel" (App.svelte:2223) dismisses without persisting.
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
});
