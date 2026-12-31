/**
 * Resolved State Store
 *
 * Subscribes to the backend `resolved-update` Tauri event (10Hz device tick,
 * each carrying the tick's four 25 ms slots where the device gets four)
 * and exposes per-channel post-resolver snapshots for UI position indicators.
 * Replaces `inputPosition.ts` — the previous store mirrored raw axis values
 * and applied curves frontend-side; this one reads what the resolver actually
 * computed (curve + transforms + delay applied), so position indicators show
 * where the device is actually being driven, not just where the controller is.
 *
 * Sub G.1: only `intensity` is used by the existing UI; the other three
 * parameter slots (frequency / frequency_balance / intensity_balance) are
 * captured here for the curve plot dot work in G.2.
 */
import { writable, derived, type Readable } from 'svelte/store';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

/**
 * One parameter slot's resolver output projected onto the wire format.
 *
 * Snake_case JSON keys preserved verbatim — matches `WaveformSample` and
 * `AxisUpdatePayload` conventions; the backend struct in `resolver.rs` has
 * no `#[serde(rename_all)]` attribute so the TS shape mirrors Rust field
 * names directly.
 *
 * `source_axis` is omitted from the wire format for Static parameters
 * (`#[serde(skip_serializing_if = "Option::is_none")]`); UI code infers
 * Static from `source_axis === undefined` rather than reading a separate
 * boolean. The G.0 backend currently also emits a redundant `is_static`
 * field; sub G.1 follow-up drops it.
 */
export interface ResolvedSampleSnapshot {
  raw_input: number;             // pre-curve, pre-transforms axis read at target_time
  normalized_pre_range: number;  // 0..1 post-curve+transforms; what UI plots
  device_value: number;          // device units (0-200 intensity, 1-200 Hz, ...)
  target_time_ms: number;        // now - delay_ms; lets UI align dots with delay
  source_axis?: string;          // absent => Static parameter
  /** Display only: the four 25 ms slot values the device was sent this
   *  tick (normalized like normalized_pre_range), oldest first. Absent when
   *  the device gets one value per tick. */
  slots?: [number, number, number, number];
  /** Display only: the value with no input delay (ghost marker). Absent
   *  when the parameter has no delay. */
  undelayed?: number;
}

export interface ChannelResolvedSnapshot {
  frequency: ResolvedSampleSnapshot;
  frequency_balance: ResolvedSampleSnapshot;
  intensity_balance: ResolvedSampleSnapshot;
  intensity: ResolvedSampleSnapshot;
}

export interface ResolvedUpdatePayload {
  timestamp_ms: number;
  channel_a: ChannelResolvedSnapshot;
  channel_b: ChannelResolvedSnapshot;
}

const ZERO_SAMPLE: ResolvedSampleSnapshot = {
  raw_input: 0,
  normalized_pre_range: 0,
  device_value: 0,
  target_time_ms: 0
};

const ZERO_CHANNEL: ChannelResolvedSnapshot = {
  frequency: { ...ZERO_SAMPLE },
  frequency_balance: { ...ZERO_SAMPLE },
  intensity_balance: { ...ZERO_SAMPLE },
  intensity: { ...ZERO_SAMPLE }
};

// Latest target snapshot from backend (raw 10Hz arrivals).
const targetA = writable<ChannelResolvedSnapshot>({ ...ZERO_CHANNEL });
const targetB = writable<ChannelResolvedSnapshot>({ ...ZERO_CHANNEL });

// Smoothed snapshots updated each RAF tick.
const smoothA = writable<ChannelResolvedSnapshot>({ ...ZERO_CHANNEL });
const smoothB = writable<ChannelResolvedSnapshot>({ ...ZERO_CHANNEL });

// Mutable target/current state. The writable stores above mirror these for
// reactive consumers, but the lerp loop reads/writes these locals to avoid
// per-RAF subscribe→update churn through Svelte's reactivity machinery.
let latestA: ChannelResolvedSnapshot = { ...ZERO_CHANNEL };
let latestB: ChannelResolvedSnapshot = { ...ZERO_CHANNEL };
let currentA: ChannelResolvedSnapshot = { ...ZERO_CHANNEL };
let currentB: ChannelResolvedSnapshot = { ...ZERO_CHANNEL };

let isTracking = false;
let unlistenFn: UnlistenFn | null = null;
let animationFrameId: number | null = null;

/** Time constant of the marker ease (ms). Time-based, so the marker moves
 *  the same at 60 and 144 Hz. Short next to the 25 ms slot spacing, so it
 *  rounds the slot steps without lagging what was sent. */
const EASE_TAU_MS = 20;
/** Each tick carries four 25 ms slots covering the 100 ms before it. */
const SLOT_MS = 25;

/** performance.now() when the latest payload arrived. */
let arrivedAt = 0;
let lastFrame: number | null = null;

/** The value the marker should show now: the slot being played back, or
 *  the tick's single value. Slots play from arrival, one per 25 ms, so the
 *  marker replays exactly what was sent, 100 ms behind. */
function targetOf(sample: ResolvedSampleSnapshot, slot: number): number {
  return sample.slots ? sample.slots[slot] : sample.normalized_pre_range;
}

function easeSample(
  curr: ResolvedSampleSnapshot,
  target: ResolvedSampleSnapshot,
  slot: number,
  k: number
): ResolvedSampleSnapshot {
  const goal = targetOf(target, slot);
  const ease = (c: number, t: number) => c + (t - c) * k;
  return {
    // Discrete fields pass through to the latest arrival; easing a string
    // axis name or a target_time_ms across frames would only blur them.
    target_time_ms: target.target_time_ms,
    source_axis: target.source_axis,
    slots: target.slots,
    raw_input: ease(curr.raw_input, target.raw_input),
    normalized_pre_range: ease(curr.normalized_pre_range, goal),
    device_value: ease(curr.device_value, target.device_value),
    // A ghost that just appeared starts where it is, not at 0.
    undelayed:
      target.undelayed === undefined
        ? undefined
        : curr.undelayed === undefined
          ? target.undelayed
          : ease(curr.undelayed, target.undelayed)
  };
}

function easeChannel(
  curr: ChannelResolvedSnapshot,
  target: ChannelResolvedSnapshot,
  slot: number,
  k: number
): ChannelResolvedSnapshot {
  return {
    frequency: easeSample(curr.frequency, target.frequency, slot, k),
    frequency_balance: easeSample(curr.frequency_balance, target.frequency_balance, slot, k),
    intensity_balance: easeSample(curr.intensity_balance, target.intensity_balance, slot, k),
    intensity: easeSample(curr.intensity, target.intensity, slot, k)
  };
}

function animate(now: number) {
  const dt = lastFrame === null ? 16 : Math.min(100, Math.max(0, now - lastFrame));
  lastFrame = now;
  const k = 1 - Math.exp(-dt / EASE_TAU_MS);
  // Hold the last slot if the next tick is late.
  const slot = Math.min(3, Math.max(0, Math.floor((now - arrivedAt) / SLOT_MS)));
  currentA = easeChannel(currentA, latestA, slot, k);
  currentB = easeChannel(currentB, latestB, slot, k);
  smoothA.set(currentA);
  smoothB.set(currentB);

  if (isTracking) {
    animationFrameId = requestAnimationFrame(animate);
  }
}

function handleResolvedUpdate(payload: ResolvedUpdatePayload) {
  // Race guard: a `resolved-update` event can arrive in the microtask
  // queue between `unlistenFn()` and the listener's actual teardown.
  // If we mutated `latestA`/`latestB` after `stopResolvedTracking`, the
  // next start would lerp from stale targets. Bail out cleanly instead.
  if (!isTracking) return;
  latestA = payload.channel_a;
  latestB = payload.channel_b;
  arrivedAt = performance.now();
  targetA.set(latestA);
  targetB.set(latestB);
}

/**
 * Begin listening for `resolved-update` events and start RAF smoothing.
 * Idempotent.
 */
export async function startResolvedTracking(): Promise<void> {
  if (isTracking) return;
  isTracking = true;

  try {
    unlistenFn = await listen<ResolvedUpdatePayload>('resolved-update', (event) => {
      handleResolvedUpdate(event.payload);
    });
  } catch (e) {
    console.error('Failed to listen for resolved updates:', e);
  }

  animationFrameId = requestAnimationFrame(animate);
}

/**
 * Stop the listener and the RAF loop. Safe to call when not running.
 */
export function stopResolvedTracking(): void {
  isTracking = false;
  lastFrame = null;

  if (unlistenFn !== null) {
    unlistenFn();
    unlistenFn = null;
  }

  if (animationFrameId !== null) {
    cancelAnimationFrame(animationFrameId);
    animationFrameId = null;
  }
}

export function isResolvedTrackingActive(): boolean {
  return isTracking;
}

/** Smoothed per-channel snapshot: the sent slots played back on the clock,
 *  eased per frame with a time constant (frame-rate independent). */
export const resolvedChannelA: Readable<ChannelResolvedSnapshot> = { subscribe: smoothA.subscribe };
export const resolvedChannelB: Readable<ChannelResolvedSnapshot> = { subscribe: smoothB.subscribe };

/** Raw (unlerped) per-channel snapshot — direct event payload. Useful for
 *  consumers that need exact backend values without RAF smoothing. */
export const rawResolvedChannelA: Readable<ChannelResolvedSnapshot> = { subscribe: targetA.subscribe };
export const rawResolvedChannelB: Readable<ChannelResolvedSnapshot> = { subscribe: targetB.subscribe };

/**
 * Convenience: returns true when this parameter slot is driven by an input
 * axis (Linked). Static parameters omit `source_axis` from the wire format.
 */
export function isLinkedSample(sample: ResolvedSampleSnapshot): boolean {
  return sample.source_axis !== undefined;
}

/**
 * Indicator value (0..1) for the position dot on a parameter card. Linked
 * samples return their `normalized_pre_range`; Static returns 0 so the
 * indicator hides — Static parameters carry their raw static byte in
 * `normalized_pre_range` (e.g. 100 for a 100 Hz frequency) which would
 * land the dot wildly off-track on a 0..1 percent slider. Centralizing
 * the gate here keeps the wire-contract knowledge ("Static iff source_axis
 * absent") in one place.
 */
export function indicatorOf(sample: ResolvedSampleSnapshot): number {
  return isLinkedSample(sample) ? sample.normalized_pre_range : 0;
}

/**
 * Ghost marker value (0..1): where a delayed parameter's input is now,
 * before the delay. `null` for Static parameters or no delay.
 */
export function ghostOf(sample: ResolvedSampleSnapshot): number | null {
  return isLinkedSample(sample) && sample.undelayed !== undefined ? sample.undelayed : null;
}

/**
 * Pick the right channel snapshot for a `'A' | 'B'` channel id.
 */
export function resolvedChannel(channel: 'A' | 'B'): Readable<ChannelResolvedSnapshot> {
  return channel === 'A' ? resolvedChannelA : resolvedChannelB;
}
