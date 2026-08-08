// B7 — "channel slider adjust": a real user drives Channel A's Frequency slider
// (static mode) with TRUSTED keyboard input, and the change lands in BOTH the UI
// value label AND backend state.
//
// Why keyboard (focus + Home/End/Arrow) and not a synthetic .click():
//   - Svelte 5 delegated handlers behave differently under synthetic events, so
//     every user action goes through real CDP input (focus() is programmatic, but
//     the value-changing keypresses that follow are trusted browser events on the
//     focused <input type=range>, which is what fires the component's oninput).
//
// Why a large deterministic jump (Home→min / End→max) instead of a few ArrowRights:
//   - The Frequency control snaps to period-based values (`snapFrequency`), so a
//     +1 raw step near the middle of the range often maps back to the SAME snapped
//     frequency (no-op). Jumping to the far end guarantees the snapped value moves.
//
// Assertions: UI label transitions to a new, valid "N.N Hz" reading, and
// get_full_state().channel_a.frequency changes (polled — the store→
// apply_channel_config sync is 500ms-debounced; never a fixed sleep / timing window).
//
// Safety / teardown: output stays paused (worker safety fixture holds the interlock
// and re-arms in afterEach); this test only mutates a *frequency* parameter, never
// intensity, and never connects hardware. The suite-level snapshot in run.mjs
// restores the user's real channel config on exit — this test does not persist
// anything under the __e2e_ namespace, so there is nothing of its own to clean up.
import { test, expect, sel, invoke } from '../fixtures';

interface ChannelStateSnapshot {
  frequency: number;
  freq_balance: number;
  int_balance: number;
  range_min: number;
  range_max: number;
  current_intensity: number;
}
interface FullState {
  channel_a: ChannelStateSnapshot;
  channel_b: ChannelStateSnapshot;
}

// Value label for a period-based Frequency parameter renders exactly as
// "<number> Hz" (e.g. "100.0 Hz"). Anchoring the regex to the whole text keeps us
// off the tooltip string ("Controls the pulse frequency (1-200 Hz) …"), which is
// only wired as hover content and never matches an anchored "^N Hz$".
const HZ_LABEL = /^\s*[\d.]+\s*Hz\s*$/;

test.beforeEach(async ({ app }) => {
  // Tier-1 fresh state: clears any open popover / dnd / stale store state and
  // re-arms the error taps before we assert the zero-error budget.
  await app.reload();
});

test('B7 adjusting Channel A frequency slider updates the value label and backend', async ({ app }) => {
  const { page } = app;

  // ── locate the Channel A card + its Frequency control ──────────────────────
  const card = page.locator(sel.channelCard('a'));
  await expect(card).toBeVisible();

  // The Frequency row must be in STATIC mode for this test — that renders a
  // single native <input type=range class="static-input">. (Linked mode renders
  // two range inputs and a "min | max" label instead.) Static is the app default;
  // if the running profile has Frequency linked, this fails with a clear message
  // rather than silently targeting the wrong control.
  const staticSlider = card.locator('input.static-input').first();
  await expect(
    staticSlider,
    'Channel A Frequency is not in static mode (no .static-input) — B7 requires a static frequency parameter',
  ).toBeVisible();

  // The Frequency value label is the only element in the card whose full text is
  // "<n> Hz" (intensity/balance params format as "%" or a bare number).
  const valueLabel = card.getByText(HZ_LABEL).first();
  await expect(valueLabel).toBeVisible();

  // ── capture "before" from UI and backend ───────────────────────────────────
  const labelBefore = ((await valueLabel.textContent()) ?? '').trim();
  const stateBefore = await invoke<FullState>(page, 'get_full_state');
  const freqBefore = stateBefore.channel_a.frequency;

  // ── act: a trusted, deterministic jump to the opposite end of the range ─────
  // Pick the far end from the current value so a change is guaranteed (Home = min
  // frequency, End = max frequency on a native range input). A couple of trailing
  // arrow presses back off the hard extreme so we land on an ordinary value and
  // still fire an oninput even in the edge case of already sitting at that end.
  await staticSlider.focus();
  const goLow = freqBefore >= 100;
  await page.keyboard.press(goLow ? 'Home' : 'End');
  for (let i = 0; i < 3; i++) {
    await page.keyboard.press(goLow ? 'ArrowRight' : 'ArrowLeft');
  }

  // ── assert UI: label changed and is still a valid Hz reading ───────────────
  await expect
    .poll(async () => ((await valueLabel.textContent()) ?? '').trim(), {
      message: 'Frequency value label did not update after driving the slider',
    })
    .not.toBe(labelBefore);
  await expect(valueLabel).toHaveText(HZ_LABEL);

  // ── assert backend: Channel A frequency changed (poll for the debounced sync) ─
  await expect
    .poll(
      async () => {
        const after = await invoke<FullState>(page, 'get_full_state');
        return after.channel_a.frequency;
      },
      {
        message: `backend channel_a.frequency never moved off ${freqBefore} after the slider drive`,
        timeout: 8000,
      },
    )
    .not.toBe(freqBefore);
});
