/**
 * Script player state. The backend owns playback, timers and connections
 * (src-tauri/src/script); this store only mirrors its `script-player-status`
 * event and its `scripts` settings section.
 */
import { writable, get } from 'svelte/store';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';

export const SCRIPT_AXES = ['L0', 'L1', 'L2', 'R0', 'R1', 'R2'] as const;
export type ScriptAxis = (typeof SCRIPT_AXES)[number];

export type ScriptPlayerKind = 'off' | 'vlc' | 'deovr';

export interface ScriptAxisMapEntry {
  /** Script suffix; '' is the bare `name.funscript`. */
  suffix: string;
  axis: string;
}

export type PatternKind = 'sine' | 'triangle' | 'saw' | 'square';
export const PATTERN_KINDS: PatternKind[] = ['sine', 'triangle', 'saw', 'square'];

export interface ScriptAxisSettings {
  offsetMs: number;
  offsetStepMs: number;
  pattern: PatternKind;
  /** MultiFunPlayer-style speed: a multiplier on a 4 s cycle (16 = 4 Hz). */
  patternSpeed: number;
  /** 0 = script only, 1 = pattern only. */
  patternBlend: number;
  blendStep: number;
  speedStep: number;
}

/** Mirrors `ScriptProfile` in src-tauri/src/settings.rs. */
export interface ScriptProfile {
  name: string;
  description: string;
  globalOffsetMs: number;
  axes: Record<string, ScriptAxisSettings>;
  seekEaseMs: number;
  patternsWhilePaused: boolean;
  patternsWithoutScript: boolean;
}

export interface ScriptProfileInfo {
  name: string;
  description: string;
  builtin: boolean;
}

export const DEFAULT_AXIS_SETTINGS: ScriptAxisSettings = {
  offsetMs: 0,
  offsetStepMs: 10,
  pattern: 'sine',
  patternSpeed: 1,
  patternBlend: 0,
  blendStep: 0.02,
  speedStep: 0.25
};

/** Mirrors `ScriptSettings` in src-tauri/src/settings.rs. */
export interface ScriptSettings {
  folders: string[];
  player: ScriptPlayerKind;
  vlcHost: string;
  vlcPort: number;
  vlcPassword: string;
  deovrHost: string;
  deovrPort: number;
  axisMap: ScriptAxisMapEntry[];
  globalOffsetMs: number;
  globalOffsetStepMs: number;
  axes: Record<string, ScriptAxisSettings>;
  seekEaseMs: number;
  maxExtrapolationMs: number;
  interpolation: 'pchip' | 'linear';
  patternsWhilePaused: boolean;
  /** Drive pattern-only axes even when no script matched the video. */
  patternsWithoutScript: boolean;
  profiles: ScriptProfile[];
  activeProfile: string;
  defaultBindingsVersion: number;
  /** Default gamepad bindings skipped because the combo was already taken. */
  bindingConflicts: string[];
  /** Height (px) of each axis's wave in the Now playing strip. */
  traceHeightPx: number;
  /** Quick-pick chips in the Now playing dropdowns (global, not per profile). */
  presets: ScriptPresets;
}

/** Mirrors `ScriptPresets` in src-tauri/src/settings.rs. */
export interface ScriptPresets {
  blend: number[];
  speed: number[];
  /** Shared by the axis offsets and the global offset. */
  offsetMs: number[];
}

export type PresetKind = 'blend' | 'speed' | 'offset';

export interface ScriptAxisStatus {
  axis: string;
  script: string | null;
  owned: boolean;
  value: number | null;
  offsetMs: number;
  offsetStepMs: number;
  pattern: PatternKind;
  patternSpeed: number;
  patternBlend: number;
}

export type ScriptLinkState = 'off' | 'connecting' | 'connected' | 'error';

/** Mirrors `ScriptStatus` in src-tauri/src/script/mod.rs. */
export interface ScriptStatus {
  player: ScriptPlayerKind;
  link: ScriptLinkState;
  linkDetail: string | null;
  media: string | null;
  playing: boolean;
  positionMs: number | null;
  durationMs: number | null;
  rate: number;
  stale: boolean;
  globalOffsetMs: number;
  globalOffsetStepMs: number;
  axes: ScriptAxisStatus[];
  loadErrors: string[];
  scriptsFound: number;
  activeProfile: string;
  profiles: ScriptProfileInfo[];
}

export interface FolderReport {
  path: string;
  count: number;
  error: string | null;
}

/** Mirrors `TraceBatch` in src-tauri/src/script/mod.rs. */
interface TraceBatch {
  samples: {
    t: number;
    axes: {
      axis: string;
      script: number | null;
      pattern: number | null;
      blend: number;
      out: number;
      scriptAhead: number | null;
      patternAhead: number | null;
      outAhead: number | null;
    }[];
  }[];
}

/** The trace predicts this far ahead (mirrors `player::LOOKAHEAD_MS`). */
export const TRACE_LOOKAHEAD_MS = 1_000;

/** One axis's history, as parallel arrays (oldest first). `t` is in the
 *  frontend's performance.now() clock. */
export interface AxisTrace {
  t: number[];
  script: (number | null)[];
  pattern: (number | null)[];
  blend: number[];
  out: number[];
  /** Display only: the values predicted TRACE_LOOKAHEAD_MS after `t`
   *  (null on release ramps). */
  scriptAhead: (number | null)[];
  patternAhead: (number | null)[];
  outAhead: (number | null)[];
}

/** History kept per axis (ms); the graphs show this much. */
export const TRACE_WINDOW_MS = 6_000;
export const TRACE_HEIGHT_MIN = 16;
export const TRACE_HEIGHT_MAX = 160;

/**
 * Per-axis trace history, filled from `script-player-trace`. Plain mutable
 * data (not a store): graphs read it from requestAnimationFrame, and a
 * reactive update at 100 samples a second would only cost renders.
 */
export const traceBuffer: Map<string, AxisTrace> = new Map();

/** performance.now() minus the backend's player clock, estimated from
 *  arrivals (smallest delay seen, drifting up slowly). */
let clockOffset: number | null = null;
let lastTraceArrival = 0;

function ingestTrace(batch: TraceBatch): void {
  const arrival = performance.now();
  const last = batch.samples[batch.samples.length - 1];
  if (!last) return;
  const est = arrival - last.t;
  if (clockOffset === null || est < clockOffset || arrival - lastTraceArrival > 1000) {
    clockOffset = est;
  } else {
    clockOffset += (est - clockOffset) * 0.02;
  }
  lastTraceArrival = arrival;
  for (const s of batch.samples) {
    const t = s.t + clockOffset;
    for (const a of s.axes) {
      let tr = traceBuffer.get(a.axis);
      if (!tr) {
        tr = { t: [], script: [], pattern: [], blend: [], out: [], scriptAhead: [], patternAhead: [], outAhead: [] };
        traceBuffer.set(a.axis, tr);
      }
      // A re-estimated offset can step backwards; keep time monotonic.
      if (tr.t.length > 0 && t <= tr.t[tr.t.length - 1]) continue;
      tr.t.push(t);
      tr.script.push(a.script);
      tr.pattern.push(a.pattern);
      tr.blend.push(a.blend);
      tr.out.push(a.out);
      tr.scriptAhead.push(a.scriptAhead ?? null);
      tr.patternAhead.push(a.patternAhead ?? null);
      tr.outAhead.push(a.outAhead ?? null);
    }
  }
  const cutoff = arrival - TRACE_WINDOW_MS - 1000;
  for (const tr of traceBuffer.values()) {
    let drop = 0;
    while (drop < tr.t.length && tr.t[drop] < cutoff) drop++;
    if (drop > 0) {
      tr.t.splice(0, drop);
      tr.script.splice(0, drop);
      tr.pattern.splice(0, drop);
      tr.blend.splice(0, drop);
      tr.out.splice(0, drop);
      tr.scriptAhead.splice(0, drop);
      tr.patternAhead.splice(0, drop);
      tr.outAhead.splice(0, drop);
    }
  }
}

export const scriptStatus = writable<ScriptStatus | null>(null);
export const scriptSettings = writable<ScriptSettings | null>(null);

let unlisten: UnlistenFn | null = null;
let unlistenTrace: UnlistenFn | null = null;
let starting = false;
let stopped = false;

export async function startScriptPlayerSync(): Promise<void> {
  if (unlisten || starting) return;
  starting = true;
  stopped = false;
  try {
    const u = await listen<ScriptStatus>('script-player-status', (event) => {
      scriptStatus.set(event.payload);
    });
    const ut = await listen<TraceBatch>('script-player-trace', (event) => ingestTrace(event.payload));
    // stop() may have run while `listen` was pending (HMR / fast unmount):
    // unlisten right away instead of leaking a listener.
    if (stopped) {
      u();
      ut();
      return;
    }
    unlisten = u;
    unlistenTrace = ut;
    const [status, settings] = await Promise.all([
      invoke<ScriptStatus>('script_get_status'),
      invoke<ScriptSettings>('script_get_settings')
    ]);
    scriptStatus.set(status);
    scriptSettings.set(settings);
  } catch (e) {
    console.error('[scriptPlayer] sync failed:', e);
  } finally {
    starting = false;
  }
}

export function stopScriptPlayerSync(): void {
  stopped = true;
  unlisten?.();
  unlisten = null;
  unlistenTrace?.();
  unlistenTrace = null;
}

/** Set the Now playing wave height (view only; the backend saves it). */
export async function setTraceHeight(px: number): Promise<void> {
  try {
    const saved = await invoke<ScriptSettings>('script_set_trace_height', { px: Math.round(px) });
    scriptSettings.set(saved);
  } catch (e) {
    console.warn('[scriptPlayer] trace height failed:', e);
  }
}

export async function saveScriptSettings(next: ScriptSettings): Promise<void> {
  const saved = await invoke<ScriptSettings>('script_save_settings', { settings: next });
  scriptSettings.set(saved);
}

/**
 * Step a script setting. `target` is 'global' or an axis; `field` is
 * 'offset', 'blend', 'speed' or 'pattern' (cycles the shape); `op` is
 * up/down/reset.
 * Applied live by the backend and persisted after a short debounce.
 */
export async function nudgeScript(
  target: string,
  field: string,
  op: 'up' | 'down' | 'reset',
  scale = 1
): Promise<void> {
  try {
    const saved = await invoke<ScriptSettings>('script_nudge', { target, field, op, scale });
    scriptSettings.set(saved);
  } catch (e) {
    console.warn('[scriptPlayer] nudge failed:', e);
  }
}

export type AxisField = 'pattern' | 'blend' | 'speed' | 'offset';

/**
 * Set a script value outright: `target` is 'global' (field 'offset') or an
 * axis. `value` is a number, or a shape name for 'pattern'. The backend
 * clamps, applies at once (easing big blend jumps and shape changes) and
 * persists after a short debounce.
 */
export async function setScriptAxis(target: string, field: AxisField, value: number | PatternKind): Promise<void> {
  try {
    const saved = await invoke<ScriptSettings>('script_set_axis', { target, field, value });
    scriptSettings.set(saved);
  } catch (e) {
    console.warn('[scriptPlayer] set failed:', e);
  }
}

/** Add or remove a preset chip (kept sorted and deduped by the backend). */
export async function editScriptPreset(kind: PresetKind, op: 'add' | 'remove', value: number): Promise<void> {
  try {
    const saved = await invoke<ScriptSettings>('script_preset', { kind, op, value });
    scriptSettings.set(saved);
  } catch (e) {
    console.warn('[scriptPlayer] preset failed:', e);
  }
}

/** Offset in ms, signed: `+50 ms`, `−120 ms`, `±0 ms`. */
export function formatOffsetMs(ms: number): string {
  const r = Math.round(ms);
  return `${r > 0 ? '+' : r < 0 ? '−' : '±'}${Math.abs(r)} ms`;
}

export type ProfileOp = 'select' | 'number' | 'next' | 'prev' | 'create' | 'delete' | 'restore';

/** Switch, create, delete or restore a behavior profile (backend applies and saves). */
export async function profileAction(op: ProfileOp, name?: string, number?: number): Promise<string | null> {
  try {
    const saved = await invoke<ScriptSettings>('script_profile', { op, name: name ?? null, number: number ?? null });
    scriptSettings.set(saved);
    return null;
  } catch (e) {
    console.warn('[scriptPlayer] profile action failed:', e);
    return String(e);
  }
}

/** Pattern speed as MFP shows it: `16x`. */
export function formatSpeed(speed: number): string {
  return `${Number.isInteger(speed) ? speed : speed.toFixed(2)}x`;
}

export function formatOffset(ms: number): string {
  const s = ms / 1000;
  const sign = s > 0 ? '+' : s < 0 ? '-' : '';
  return `${sign}${Math.abs(s).toFixed(2)}s`;
}

export function formatClock(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms)) return '--:--';
  const total = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const mm = h > 0 ? String(m).padStart(2, '0') : String(m);
  return `${h > 0 ? `${h}:` : ''}${mm}:${String(s).padStart(2, '0')}`;
}

export function currentScriptSettings(): ScriptSettings | null {
  return get(scriptSettings);
}
