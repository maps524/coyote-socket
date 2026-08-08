// B9 processing-engine selector; B10 output-pause toggle (interlock-exempt).
import { test, expect, sel, invoke } from '../fixtures';

test.beforeEach(async ({ app }) => {
  await app.reload();
});

async function persistedEngine(page: import('@playwright/test').Page): Promise<string> {
  const s = await invoke<{ output?: { processingEngine?: string } }>(page, 'get_app_settings');
  return s?.output?.processingEngine ?? '';
}

test('B9 processing-engine select drives peak-fill visibility and backend', async ({ app }) => {
  const page = app.page;
  const engine = page.locator(sel.engineSelect);
  await expect(engine).toBeVisible();

  // Read the real option set from the DOM (don't hardcode PROCESSING_ENGINES).
  const values = await engine.locator('option').evaluateAll((opts) =>
    opts.map((o) => (o as HTMLOptionElement).value).filter(Boolean),
  );
  expect(values.length).toBeGreaterThan(1);

  for (const v of values) {
    await engine.selectOption(v);
    await expect(engine).toHaveValue(v);

    // Peak-fill control is only meaningful (and only rendered) for v2-detailed.
    const peakFill = page.getByText('Peak Fill', { exact: false });
    if (v === 'v2-detailed') {
      await expect(peakFill).toBeVisible();
    } else {
      await expect(peakFill).toHaveCount(0);
    }

    // Backend truth after the 500ms save debounce.
    await expect.poll(() => persistedEngine(page)).toBe(v);
  }

  // Leave a deterministic engine for the next test.
  if (values.includes('v1')) {
    await engine.selectOption('v1');
    await expect.poll(() => persistedEngine(page)).toBe('v1');
  }
});

test('B10 output-pause toggles by click and by Space @pause-exempt', async ({ app }) => {
  const page = app.page;
  const pauseBtn = page.locator(sel.outputPause);
  await expect(pauseBtn).toBeVisible();

  const initial = await invoke<boolean>(page, 'get_output_paused');

  // Click flips backend state.
  await pauseBtn.click();
  await expect.poll(() => invoke<boolean>(page, 'get_output_paused')).toBe(!initial);

  // Blur to body so Space doesn't re-activate the still-focused button
  // (double-toggle). Focus plumbing, not a user-action click.
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  await page.keyboard.press(' ');
  await expect.poll(() => invoke<boolean>(page, 'get_output_paused')).toBe(initial);

  // Interlock exempt → this test owns the flag. Re-arm the safety interlock.
  await invoke(page, 'set_output_paused', { paused: true });
  await expect.poll(() => invoke<boolean>(page, 'get_output_paused')).toBe(true);
});
