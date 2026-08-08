// preset-select-apply (spec B6): selecting a seeded preset applies its channel
// config end-to-end — the param sliders reflect the preset's values AND the
// backend state (get_full_state) round-trips to match.
//
// Why this is a distinct, thorough file (not the softened B6 in presets.spec):
// the softened version only asserts get_full_state has a sane shape. Here we
// seed KNOWN, distinct static values, then assert both the visible slider value
// and the backend's resolved channel state equal them. That is the real
// "select a preset → the app becomes that preset" behaviour.
//
// Seeded values are chosen on NON-output-driving parameters (Freq Balance on A,
// Int Balance on B). We deliberately never touch the Intensity range, so this
// test cannot drive stim — and the suite-wide output_paused=true interlock
// (safety fixture) holds regardless.
//
// Data safety: the preset lives under the __e2e_ namespace; a per-test snapshot
// captured on the clean (post-reload) state is restored in afterEach, and stray
// __e2e_* litter is swept. Selecting a preset persists channel settings via the
// debounced apply_channel_config(persist=true) path, so we let that write settle
// (waitDebounceQuiescent) BEFORE restoring, then restore through invoke — never
// by editing settings.json on disk.
import {
  test,
  expect,
  sel,
  invoke,
  seedPresets,
  snapshotState,
  restoreState,
  sweepE2ePresets,
  waitDebounceQuiescent,
  type Snapshot,
} from '../fixtures';
import type { Page, Locator } from '@playwright/test';

// Distinct sentinels: not the defaults (128), not the 200 frequency max, not the
// 100 default frequency — so a match is unambiguous proof the preset applied.
const A_FREQ_BAL = 199; // Channel A "Freq Balance" static value (0-255)
const B_INT_BAL = 66; // Channel B "Int Balance" static value (0-255)

interface ParamSource {
  type: string;
  staticValue: number;
  [k: string]: unknown;
}
interface ChannelSettingsLike {
  frequencyBalanceSource: ParamSource;
  intensityBalanceSource: ParamSource;
  [k: string]: unknown;
}
interface AppSettingsLike {
  channelA: ChannelSettingsLike;
  channelB: ChannelSettingsLike;
}
interface FullState {
  channel_a: { freq_balance: number; int_balance: number };
  channel_b: { freq_balance: number; int_balance: number };
}

/**
 * Locate a single RangeSliderWithIndicator block inside a channel card by its
 * visible parameter label. The component's root div is the innermost div that
 * contains BOTH the exact label text and a range input (its two children split
 * label-only / slider-only), so filtering on both and taking `.last()` (deepest
 * in DOM order) resolves the parameter's own block deterministically — no
 * Tailwind/scope-hash class selectors.
 */
function paramBlock(page: Page, card: Locator, label: string): Locator {
  return card
    .locator('div')
    .filter({ has: page.getByText(label, { exact: true }) })
    .filter({ has: page.locator('input[type="range"]') })
    .last();
}

let snap: Snapshot | null = null;

test.beforeEach(async ({ app }) => {
  // Tier-1 fresh frontend, then snapshot the CLEAN state we must return to.
  await app.reload();
  await sweepE2ePresets(app.page); // clear litter from any crashed prior run
  snap = await snapshotState(app.page);
});

test.afterEach(async ({ app }) => {
  // Let the preset-apply's debounced persist write flush before we overwrite it,
  // then restore in-band through invoke (memory + disk stay coherent).
  await waitDebounceQuiescent(app.page);
  if (snap) await restoreState(app.page, snap);
  snap = null;
});

test('selecting a seeded preset applies its values to sliders and backend', async ({ app }) => {
  const page = app.page;

  // Build a preset with KNOWN static values on non-output params. Derive the
  // rest of each channel from live settings (guaranteed-valid ChannelSettings)
  // and force the two target sources to a static sentinel so the outcome is
  // independent of the user's current linked/static mode.
  const settings = await invoke<AppSettingsLike>(page, 'get_app_settings');
  const channelA: ChannelSettingsLike = {
    ...settings.channelA,
    frequencyBalanceSource: { ...settings.channelA.frequencyBalanceSource, type: 'static', staticValue: A_FREQ_BAL },
  };
  const channelB: ChannelSettingsLike = {
    ...settings.channelB,
    intensityBalanceSource: { ...settings.channelB.intensityBalanceSource, type: 'static', staticValue: B_INT_BAL },
  };

  const [name] = await seedPresets(page, [{ name: 'select_apply', channelA, channelB }]);

  // Seed→reload boundary: invoke-seeded presets are invisible to the mounted
  // frontend (no presets-changed event) until a reload re-fetches get_presets.
  await app.reload();

  // Sanity: the seeded preset is offered in the native <select>.
  const select = page.locator(`${sel.presetBar} select`);
  await expect(select.locator('option', { hasText: name })).toHaveCount(1);

  // Real user action: pick the preset from the dropdown.
  await select.selectOption(name);

  // ── UI truth: the sliders now reflect the preset's values ──────────────────
  const freqBalA = paramBlock(page, page.locator(sel.channelCard('a')), 'Freq Balance');
  await expect(freqBalA.locator('input[type="range"]')).toHaveValue(String(A_FREQ_BAL));
  await expect(freqBalA).toContainText(String(A_FREQ_BAL)); // value-display label

  const intBalB = paramBlock(page, page.locator(sel.channelCard('b')), 'Int Balance');
  await expect(intBalB.locator('input[type="range"]')).toHaveValue(String(B_INT_BAL));
  await expect(intBalB).toContainText(String(B_INT_BAL));

  // ── Backend truth: get_full_state round-trips the applied config ───────────
  // The channel config reaches the device mirror via the debounced
  // apply_channel_config(persist=true) trailing edge, so POLL — never assert a
  // single read on a value that is still settling.
  await expect
    .poll(async () => (await invoke<FullState>(page, 'get_full_state')).channel_a.freq_balance, { timeout: 8000 })
    .toBe(A_FREQ_BAL);
  await expect
    .poll(async () => (await invoke<FullState>(page, 'get_full_state')).channel_b.int_balance, { timeout: 8000 })
    .toBe(B_INT_BAL);

  // ── Safe teardown ──────────────────────────────────────────────────────────
  // No hardware was connected and output stayed paused (safety fixture holds
  // output_paused=true; we never touched the Intensity range). afterEach flushes
  // the debounced write, restores settings/presets/pause from the clean
  // snapshot, and sweeps the __e2e_ preset. Nothing is left connected or
  // outputting, and no real preset/setting is destroyed.
  expect(await invoke<boolean>(page, 'get_output_paused')).toBe(true);
});
