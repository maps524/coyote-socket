// Data-safety: snapshot / restore / seed / sweep — all IN-BAND through invoke.
//
// Rule: NEVER touch settings.json / presets.json on disk while the app runs. The
// in-memory RwLock + 500ms debounced writer clobbers any file edit. Restore must
// go through invoke so memory and disk stay coherent.
//
// The `__e2e_` prefix namespaces every preset a test creates; destructive tests
// operate ONLY on presets they seeded themselves.
import type { Page } from '@playwright/test';
import { invoke } from '../helpers/invoke';

export const E2E_PREFIX = '__e2e_';

export interface Snapshot {
  settings: unknown;
  presets: PresetLike[];
  outputPaused: boolean;
  capturedAt: string;
}

export interface PresetLike {
  name: string;
  ecosystem?: string;
  [k: string]: unknown;
}

export interface SeedPreset {
  name: string; // caller supplies WITHOUT prefix; we add it
  ecosystem?: string;
  channelA?: unknown;
  channelB?: unknown;
  [k: string]: unknown;
}

export async function snapshotState(page: Page): Promise<Snapshot> {
  const [settings, presets, outputPaused] = await Promise.all([
    invoke<unknown>(page, 'get_app_settings'),
    invoke<PresetLike[]>(page, 'get_presets'),
    invoke<boolean>(page, 'get_output_paused'),
  ]);
  return { settings, presets: presets ?? [], outputPaused: !!outputPaused, capturedAt: new Date().toISOString() };
}

/**
 * Restore via diff-and-repair (invoke only):
 *  - delete any __e2e_* presets (test litter)
 *  - re-save any original preset that went missing
 *  - reorder to the original order
 *  - restore settings + outputPaused
 * Callers should follow with a poll-verify (see run.mjs / restoreAndVerify).
 */
export async function restoreState(page: Page, snap: Snapshot): Promise<void> {
  await invoke(page, 'save_app_settings', { settings: snap.settings }).catch(async () => {
    // Some builds expect the settings object spread at top level rather than
    // under `settings`; fall back to that shape.
    await invoke(page, 'save_app_settings', snap.settings as Record<string, unknown>).catch(() => {});
  });

  const current = await invoke<PresetLike[]>(page, 'get_presets').catch(() => [] as PresetLike[]);
  const originalNames = new Set(snap.presets.map((p) => p.name));

  // Delete litter (anything __e2e_* or not in the original set).
  for (const p of current) {
    if (p.name.startsWith(E2E_PREFIX) || !originalNames.has(p.name)) {
      await invoke(page, 'delete_preset', { name: p.name }).catch(() => {});
    }
  }
  // Re-save any missing originals.
  const afterDelete = await invoke<PresetLike[]>(page, 'get_presets').catch(() => [] as PresetLike[]);
  const present = new Set(afterDelete.map((p) => p.name));
  for (const p of snap.presets) {
    if (!present.has(p.name)) {
      await invoke(page, 'save_preset', { preset: p }).catch(() => {});
    }
  }
  // Restore order.
  if (snap.presets.length) {
    await invoke(page, 'reorder_presets', { names: snap.presets.map((p) => p.name) }).catch(() => {});
  }
  await invoke(page, 'set_output_paused', { paused: snap.outputPaused }).catch(() => {});
}

/**
 * Seed __e2e_* presets. A valid ChannelPreset needs full ChannelSettings for
 * channelA/channelB; the guaranteed-valid template is get_app_settings().channelA
 * / channelB (same shape the backend deserializes). Callers may override channelA
 * /channelB to embed known values.
 *
 * CALLER MUST page.reload() afterward before UI-asserting — there is no
 * presets-changed event, so the mounted frontend can't see invoke-seeded state.
 */
export async function seedPresets(page: Page, presets: SeedPreset[]): Promise<string[]> {
  const settings = await invoke<{ channelA?: unknown; channelB?: unknown }>(page, 'get_app_settings');
  const tplA = settings?.channelA;
  const tplB = settings?.channelB;
  const names: string[] = [];
  for (const p of presets) {
    const name = p.name.startsWith(E2E_PREFIX) ? p.name : E2E_PREFIX + p.name;
    const preset: PresetLike = {
      name,
      ecosystem: p.ecosystem ?? 'tcode',
      channelA: p.channelA ?? tplA,
      channelB: p.channelB ?? tplB,
    };
    await invoke(page, 'save_preset', { preset });
    names.push(name);
  }
  return names;
}

/** Delete every __e2e_* preset (sweep litter from a crashed prior run). */
export async function sweepE2ePresets(page: Page): Promise<void> {
  const presets = await invoke<PresetLike[]>(page, 'get_presets').catch(() => [] as PresetLike[]);
  for (const p of presets) {
    if (p.name.startsWith(E2E_PREFIX)) {
      await invoke(page, 'delete_preset', { name: p.name }).catch(() => {});
    }
  }
}

/**
 * Debounce quiescence — the biggest serial-flake vector. A dragged slider's
 * 500ms debounced save can fire AFTER a reset and pollute the next test. Poll
 * get_app_settings until it's stable across two reads ≥600ms apart (3 reads max).
 */
export async function waitDebounceQuiescent(page: Page, maxReads = 3): Promise<boolean> {
  let prev = JSON.stringify(await invoke(page, 'get_app_settings').catch(() => null));
  for (let i = 0; i < maxReads; i++) {
    await sleep(600);
    const next = JSON.stringify(await invoke(page, 'get_app_settings').catch(() => null));
    if (next === prev) return true;
    prev = next;
  }
  return false; // caller should escalate to a Tier-1 reload
}

function sleep(ms: number): Promise<void> {
  return new Promise((r) => setTimeout(r, ms));
}
