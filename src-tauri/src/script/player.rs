//! Per-axis script driving and the per-tick decisions of the player loop.
//!
//! Everything that decides what reaches `process_command`, and which axes the
//! player owns, lives here as plain data so it can be tested without a clock,
//! a player or a device. The async task in `mod.rs` only gathers inputs, calls
//! [`PlayerCore::tick`] and applies its output.
//!
//! Rules:
//! - **Playing:** sample at `position - global_offset - axis_offset` every
//!   tick. Small offset changes apply on the very next tick with no easing
//!   and no resync (MFP's 4 s resync restarting on every repeat tick froze
//!   output; nothing here restarts on a small offset step).
//! - **Paused:** write nothing but **keep owning** the axis, so external
//!   T-Code cannot take over mid-video. The device engine holds intensity at
//!   the last written value while paused (the no-input setting does not
//!   apply to it), exactly as when MFP pauses.
//! - **Ease-in:** after a seek, a large discrete jump (offset moved by more
//!   than [`OFFSET_JUMP_MS`], or a reset), or when output restarts after
//!   more than [`RESUME_GAP_MS`] without a write, the output moves over
//!   `ease_ms` with a smoothstep from where the axis is (the last written
//!   value, or the input bus's held value after a gap) to the live script.
//!   A seek reported while paused is latched until the next write.
//! - **Release:** when an axis stops being driven for any reason (media
//!   stopped or changed, player closed, stale or switched off, script gone),
//!   it is ramped to 0 over `ease_ms` and only then released. Without this
//!   the engine would hold the last intensity indefinitely.
//! - **Patterns:** `lerp(script, pattern, blend)`, computed before the ease.
//!   Small blend and speed steps apply on the next tick; the oscillator's
//!   phase accumulator keeps speed changes continuous. Resets and shape
//!   changes are discrete jumps and ease. An axis with a blend but no script
//!   gets a pattern-only driver, which runs only while at least one script is
//!   loaded for the video (or `patterns_without_script` is on) and is
//!   released with the same ramp when its blend returns to 0.

use std::collections::{BTreeMap, BTreeSet};

use super::ownership;
use super::pattern::{self, Oscillator, PatternKind};
use super::sampler::Sampler;
/// An offset change bigger than this (ms) is a discrete jump and eases.
pub const OFFSET_JUMP_MS: f64 = 1500.0;

/// Longer than this without a write and the output restarts with an ease
/// from the axis's held value.
pub const RESUME_GAP_MS: f64 = 1000.0;

/// How far ahead the trace predicts, for the "coming up" part of the graph.
/// Display only: nothing ahead is ever written.
pub const LOOKAHEAD_MS: f64 = 1000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TickInput {
    pub now_ms: f64,
    pub position_ms: f64,
    pub playing: bool,
    /// True when a seek or discrete jump happened since the previous tick.
    pub seeked: bool,
    pub global_offset_ms: f64,
    pub axis_offset_ms: f64,
    pub ease_ms: f64,
    /// The axis's current value on the input bus (what the engine holds).
    pub held: Option<f64>,
    pub pattern: PatternInput,
}

/// Per-axis pattern parameters for one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PatternInput {
    pub kind: PatternKind,
    pub speed_hz: f64,
    /// 0 = script only, 1 = pattern only.
    pub blend: f64,
    /// Keep the pattern moving (and writing) while the media is paused.
    pub while_paused: bool,
}

impl Default for PatternInput {
    fn default() -> Self {
        Self { kind: PatternKind::Sine, speed_hz: 1.0, blend: 0.0, while_paused: false }
    }
}

/// What one write was made of, for the "Now playing" trace graph. Recorded
/// from the very values `step` used, so the graph shows the real blend.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct AxisTrace {
    /// Raw script value at the offset-adjusted time (`None`: no script).
    pub script: Option<f64>,
    /// Pattern shape value this tick, whether or not it is blended in.
    pub pattern: Option<f64>,
    /// Blend amount used (0 = script only).
    pub blend: f64,
    /// What was written: `lerp(script, pattern, blend)` after any ease or
    /// release ramp.
    pub out: f64,
    /// Display only: the script `LOOKAHEAD_MS` ahead, same offsets.
    pub script_ahead: Option<f64>,
    /// Display only: the pattern shape `LOOKAHEAD_MS` ahead at the current
    /// speed (`None` when the pattern is not running).
    pub pattern_ahead: Option<f64>,
    /// Display only: `blend(script_ahead, pattern_ahead, blend)`, with no
    /// ease. `None` on release ramps.
    pub out_ahead: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Ease {
    from: f64,
    start_ms: f64,
}

#[derive(Debug, Clone)]
pub struct AxisDriver {
    /// `None` for a pattern-only axis.
    pub sampler: Option<Sampler>,
    /// File name shown in the UI.
    pub script_name: Option<String>,
    osc: Oscillator,
    last_out: Option<f64>,
    last_write_ms: Option<f64>,
    ease: Option<Ease>,
    /// A seek seen while nothing was written; consumed by the next write.
    pending_seek: bool,
    last_offset_ms: Option<f64>,
    /// Components of the last write; `None` on ticks that wrote nothing.
    last_trace: Option<AxisTrace>,
}

pub fn smoothstep(p: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    p * p * (3.0 - 2.0 * p)
}

impl AxisDriver {
    pub fn new(sampler: Sampler, script_name: String) -> Self {
        Self {
            sampler: Some(sampler),
            script_name: Some(script_name),
            osc: Oscillator::default(),
            last_out: None,
            last_write_ms: None,
            ease: None,
            pending_seek: false,
            last_offset_ms: None,
            last_trace: None,
        }
    }

    /// An axis driven by its pattern alone (no script matched).
    pub fn pattern_only() -> Self {
        Self {
            sampler: None,
            script_name: None,
            osc: Oscillator::default(),
            last_out: None,
            last_write_ms: None,
            ease: None,
            pending_seek: false,
            last_offset_ms: None,
            last_trace: None,
        }
    }

    pub fn has_script(&self) -> bool {
        self.sampler.is_some()
    }

    pub fn last_out(&self) -> Option<f64> {
        self.last_out
    }

    /// Components of this tick's write, or `None` if it wrote nothing.
    pub fn last_trace(&self) -> Option<AxisTrace> {
        self.last_trace
    }

    /// The raw script value at the offset-adjusted time.
    pub fn script_value(&mut self, inp: &TickInput) -> Option<f64> {
        let t = inp.position_ms - inp.global_offset_ms - inp.axis_offset_ms;
        self.sampler.as_mut().map(|s| s.sample(t))
    }

    /// Latch discontinuities so they survive ticks that write nothing.
    fn note_discontinuities(&mut self, inp: &TickInput) {
        if inp.seeked {
            self.pending_seek = true;
        }
        let offset = inp.global_offset_ms + inp.axis_offset_ms;
        if let Some(prev) = self.last_offset_ms {
            if (offset - prev).abs() > OFFSET_JUMP_MS {
                self.pending_seek = true;
            }
        }
        self.last_offset_ms = Some(offset);
    }

    /// Value to write this tick, or `None` to write nothing.
    ///
    /// Paused: nothing, unless a pattern is blended in and patterns are set
    /// to run while paused (then the script side holds its paused value).
    pub fn step(&mut self, inp: &TickInput) -> Option<f64> {
        self.note_discontinuities(inp);
        let pat = &inp.pattern;
        let patterned = pat.blend > 0.0;
        let running = inp.playing || (patterned && pat.while_paused);
        let phase = self.osc.advance(inp.now_ms, pat.speed_hz, running);
        self.last_trace = None;
        if !running {
            return None;
        }
        let script = self.script_value(inp);
        let pat_value = pattern::shape(pat.kind, phase);
        let target = if patterned {
            pattern::blend(script, pat_value, pat.blend)
        } else {
            script?
        };
        let out = self.ease_and_record(target, inp);
        // Look-ahead, computed after `out` and from read-only queries
        // (`Sampler::peek`, a pure shape), so it cannot change what is written.
        let t_ahead = inp.position_ms - inp.global_offset_ms - inp.axis_offset_ms + LOOKAHEAD_MS;
        let script_ahead = self.sampler.as_ref().map(|s| s.peek(t_ahead));
        let speed = if pat.speed_hz.is_finite() { pat.speed_hz.clamp(0.0, pattern::MAX_SPEED_HZ) } else { 0.0 };
        let pattern_ahead = pattern::shape(pat.kind, phase + speed * LOOKAHEAD_MS / 1000.0);
        let out_ahead = if patterned {
            Some(pattern::blend(script_ahead, pattern_ahead, pat.blend))
        } else {
            script_ahead
        };
        self.last_trace = Some(AxisTrace {
            script,
            pattern: Some(pat_value),
            blend: if patterned { pat.blend.clamp(0.0, 1.0) } else { 0.0 },
            out,
            script_ahead,
            pattern_ahead: Some(pattern_ahead),
            out_ahead,
        });
        Some(out)
    }

    /// Apply the ease to an already-computed target and remember the output.
    pub fn ease_and_record(&mut self, target: f64, inp: &TickInput) -> f64 {
        let recent = self
            .last_write_ms
            .is_some_and(|t| inp.now_ms - t <= RESUME_GAP_MS);
        let seek = std::mem::take(&mut self.pending_seek);
        if inp.ease_ms > 0.0 && (seek || !recent) {
            let from = if recent {
                self.last_out.unwrap_or(0.0)
            } else {
                inp.held.unwrap_or(0.0)
            };
            self.ease = Some(Ease { from, start_ms: inp.now_ms });
        }
        let out = match self.ease {
            Some(e) => {
                let p = (inp.now_ms - e.start_ms) / inp.ease_ms.max(1.0);
                if p >= 1.0 {
                    self.ease = None;
                    target
                } else {
                    e.from + (target - e.from) * smoothstep(p)
                }
            }
            None => target,
        }
        .clamp(0.0, 1.0);
        self.last_out = Some(out);
        self.last_write_ms = Some(inp.now_ms);
        out
    }
}

// ---------------------------------------------------------------------------
// The per-tick core of the player loop
// ---------------------------------------------------------------------------

/// What the source says this tick, already reduced to what driving needs.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Snapshot {
    /// Connected, fresh and with media loaded.
    pub live: bool,
    pub playing: bool,
    pub position_ms: f64,
    pub seek_epoch: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CoreInput {
    pub now_ms: f64,
    pub snap: Snapshot,
    pub global_offset_ms: f64,
    /// Per-axis offsets; missing axes are 0.
    pub axis_offsets_ms: BTreeMap<String, f64>,
    pub ease_ms: f64,
    /// Current input-bus value per axis.
    pub held: BTreeMap<String, f64>,
    /// Bumped by a reset or other discrete settings jump.
    pub jump_epoch: u64,
    /// Per-axis pattern settings; missing axes have blend 0.
    pub patterns: BTreeMap<String, PatternInput>,
    /// Run pattern-only axes even when no script is loaded.
    pub patterns_without_script: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CoreOutput {
    pub writes: Vec<(String, f64)>,
    pub owned_mask: u8,
    /// One entry per write, in the same order, for the trace graph.
    pub traces: Vec<(String, AxisTrace)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Release {
    from: f64,
    start_ms: f64,
}

/// Owns the drivers and everything that spans ticks: seek/jump epochs seen,
/// the last value written per axis, and axes being ramped down on release.
#[derive(Debug, Default)]
pub struct PlayerCore {
    pub drivers: BTreeMap<String, AxisDriver>,
    releasing: BTreeMap<String, Release>,
    last_written: BTreeMap<String, f64>,
    prev_driving: BTreeSet<String>,
    seen_seek_epoch: u64,
    seen_jump_epoch: u64,
}

impl PlayerCore {
    /// Swap in freshly loaded drivers (media or settings changed). Axes that
    /// lose their driver are ramped down by the next `tick`.
    pub fn replace_drivers(&mut self, drivers: BTreeMap<String, AxisDriver>, seek_epoch: u64) {
        self.drivers = drivers;
        self.seen_seek_epoch = seek_epoch;
    }

    /// Create pattern-only drivers for blended axes without a script, and
    /// drop them when their blend returns to 0 (the next `driving` diff then
    /// ramps them down).
    fn sync_pattern_drivers(&mut self, inp: &CoreInput) {
        for axis in ownership::AXES {
            let blended = inp.patterns.get(axis).is_some_and(|p| p.blend > 0.0);
            match self.drivers.get(axis).map(|d| d.has_script()) {
                None if blended && inp.snap.live => {
                    self.drivers.insert(axis.to_string(), AxisDriver::pattern_only());
                }
                Some(false) if !blended => {
                    self.drivers.remove(axis);
                }
                _ => {}
            }
        }
    }

    /// Axes that would be driven this tick.
    fn driving(&self, inp: &CoreInput) -> BTreeSet<String> {
        if !inp.snap.live {
            return BTreeSet::new();
        }
        let any_script = self.drivers.values().any(|d| d.has_script());
        self.drivers
            .iter()
            .filter(|(_, d)| d.has_script() || any_script || inp.patterns_without_script)
            .map(|(a, _)| a.clone())
            .collect()
    }

    pub fn tick(&mut self, inp: &CoreInput) -> CoreOutput {
        let seeked = inp.snap.seek_epoch != self.seen_seek_epoch;
        self.seen_seek_epoch = inp.snap.seek_epoch;
        let jumped = inp.jump_epoch != self.seen_jump_epoch;
        self.seen_jump_epoch = inp.jump_epoch;

        self.sync_pattern_drivers(inp);
        let driving = self.driving(inp);

        // Axes no longer driven are ramped to 0 from what they last got.
        for axis in self.prev_driving.difference(&driving) {
            if let Some(&from) = self.last_written.get(axis) {
                self.releasing
                    .entry(axis.clone())
                    .or_insert(Release { from, start_ms: inp.now_ms });
            }
        }

        let mut out = CoreOutput::default();
        for axis in &driving {
            // A re-engaged axis stops its ramp; its driver eases from the
            // held value instead.
            self.releasing.remove(axis);
            let driver = self.drivers.get_mut(axis).expect("driving keys come from drivers");
            let t = TickInput {
                now_ms: inp.now_ms,
                position_ms: inp.snap.position_ms,
                playing: inp.snap.playing,
                seeked: seeked || jumped,
                global_offset_ms: inp.global_offset_ms,
                axis_offset_ms: inp.axis_offsets_ms.get(axis).copied().unwrap_or(0.0),
                ease_ms: inp.ease_ms,
                held: inp.held.get(axis).copied(),
                pattern: inp.patterns.get(axis).copied().unwrap_or_default(),
            };
            if let Some(v) = driver.step(&t) {
                out.writes.push((axis.clone(), v));
                if let Some(tr) = driver.last_trace() {
                    out.traces.push((axis.clone(), tr));
                }
            }
            out.owned_mask |= ownership::mask_for([axis.as_str()]);
        }

        let mut done = Vec::new();
        for (axis, r) in &self.releasing {
            let p = if inp.ease_ms > 0.0 {
                (inp.now_ms - r.start_ms) / inp.ease_ms
            } else {
                1.0
            };
            let v = if p >= 1.0 {
                done.push(axis.clone());
                0.0
            } else {
                r.from * (1.0 - smoothstep(p))
            };
            out.writes.push((axis.clone(), v));
            out.traces.push((axis.clone(), AxisTrace {
                script: None,
                pattern: None,
                blend: 0.0,
                out: v,
                script_ahead: None,
                pattern_ahead: None,
                out_ahead: None,
            }));
            out.owned_mask |= ownership::mask_for([axis.as_str()]);
        }
        for axis in done {
            self.releasing.remove(&axis);
        }

        for (axis, v) in &out.writes {
            self.last_written.insert(axis.clone(), *v);
        }
        self.prev_driving = driving;
        out
    }

    /// Nothing loaded, nothing being driven or ramped: the loop can skip the
    /// processing-state locks entirely.
    pub fn is_idle(&self) -> bool {
        self.drivers.is_empty() && self.releasing.is_empty() && self.prev_driving.is_empty()
    }

    pub fn is_releasing(&self, axis: &str) -> bool {
        self.releasing.contains_key(axis)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::funscript::funscript_from_actions;
    use crate::script::sampler::Interpolation;

    /// 0 -> 100 over 10 s, linear, so value == position_ms / 10_000.
    fn ramp_sampler() -> Sampler {
        Sampler::new(&funscript_from_actions(&[(0.0, 0.0), (10_000.0, 100.0)]), Interpolation::Linear).unwrap()
    }

    fn ramp_driver() -> AxisDriver {
        AxisDriver::new(ramp_sampler(), "ramp.funscript".into())
    }

    fn inp(now: f64, pos: f64) -> TickInput {
        TickInput {
            now_ms: now,
            position_ms: pos,
            playing: true,
            seeked: false,
            global_offset_ms: 0.0,
            axis_offset_ms: 0.0,
            ease_ms: 500.0,
            held: None,
            pattern: PatternInput::default(),
        }
    }

    /// Run the driver warm (past any start ease) to `now`.
    fn warm(d: &mut AxisDriver, until: f64) {
        let mut t = 0.0;
        while t <= until {
            d.step(&inp(t, 5000.0 + t));
            t += 10.0;
        }
    }

    #[test]
    fn offsets_shift_the_sample_time_global_and_axis_add() {
        let mut d = ramp_driver();
        warm(&mut d, 1000.0);
        let mut i = inp(1010.0, 6010.0);
        i.global_offset_ms = 1000.0;
        i.axis_offset_ms = 500.0;
        // A 1.5 s jump in offset is exactly the threshold, not over it: instant.
        let v = d.step(&i).unwrap();
        assert!((v - (6010.0 - 1500.0) / 10_000.0).abs() < 1e-9, "{v}");
    }

    /// The MFP regression: an offset nudged on every repeat tick must apply
    /// instantly, every tick, never via an ease that restarts.
    #[test]
    fn offset_changes_apply_instantly_with_no_ease() {
        let mut d = ramp_driver();
        warm(&mut d, 1000.0);
        let mut now = 1010.0;
        for k in 0..50 {
            let mut i = inp(now, 5000.0 + now);
            i.global_offset_ms = 10.0 * k as f64;
            let v = d.step(&i).unwrap();
            let expected = (5000.0 + now - 10.0 * k as f64) / 10_000.0;
            assert!((v - expected).abs() < 1e-9, "tick {k}: {v} != {expected}");
            now += 80.0; // gamepad repeat cadence
        }
    }

    #[test]
    fn a_large_offset_jump_eases_instead_of_jumping() {
        let mut d = ramp_driver();
        warm(&mut d, 1000.0);
        let before = d.last_out().unwrap();
        let mut i = inp(1010.0, 6010.0);
        i.global_offset_ms = -3000.0; // e.g. Offset Reset from +3 s
        let v = d.step(&i).unwrap();
        assert!((v - before).abs() < 0.002, "starts from where it was: {before} -> {v}");
    }

    #[test]
    fn a_seek_eases_from_the_last_output_to_the_new_position() {
        let mut d = ramp_driver();
        warm(&mut d, 1000.0);
        let before = d.last_out().unwrap(); // 0.6
        let mut i = inp(1010.0, 9000.0);
        i.seeked = true;
        let first = d.step(&i).unwrap();
        assert!((first - before).abs() < 1e-9, "ease starts exactly where output was");
        let mid = d.step(&inp(1260.0, 9250.0)).unwrap();
        assert!(mid > before && mid < 0.925, "mid-ease is between: {mid}");
        let done = d.step(&inp(1520.0, 9510.0)).unwrap();
        assert!((done - 0.951).abs() < 1e-9, "after ease_ms it tracks the script: {done}");
    }

    /// Pause, scrub, play within a second: the seek arrived on a tick that
    /// wrote nothing and must still ease.
    #[test]
    fn a_seek_while_paused_is_latched_until_the_next_write() {
        let mut d = ramp_driver();
        warm(&mut d, 1000.0);
        let before = d.last_out().unwrap();
        let mut p = inp(1010.0, 9000.0);
        p.playing = false;
        p.seeked = true;
        assert_eq!(d.step(&p), None);
        let v = d.step(&inp(1500.0, 9000.0)).unwrap();
        assert!((v - before).abs() < 1e-9, "eases from {before}, got {v}");
    }

    #[test]
    fn start_eases_in_from_the_held_value() {
        let mut d = ramp_driver();
        let mut i = inp(0.0, 8000.0);
        i.held = Some(0.3);
        assert!((d.step(&i).unwrap() - 0.3).abs() < 1e-9);
        let mut j = inp(250.0, 8250.0);
        j.held = Some(0.3);
        let half = d.step(&j).unwrap();
        assert!((half - (0.3 + (0.825 - 0.3) * 0.5)).abs() < 1e-9, "{half}");
        assert!((d.step(&inp(500.0, 8500.0)).unwrap() - 0.85).abs() < 1e-9);
    }

    #[test]
    fn start_with_nothing_held_eases_from_zero() {
        let mut d = ramp_driver();
        assert_eq!(d.step(&inp(0.0, 8000.0)).unwrap(), 0.0);
    }

    #[test]
    fn ease_disabled_jumps_straight_to_the_script() {
        let mut d = ramp_driver();
        let mut i = inp(0.0, 8000.0);
        i.ease_ms = 0.0;
        assert_eq!(d.step(&i).unwrap(), 0.8);
    }

    #[test]
    fn paused_writes_nothing_and_a_short_pause_resumes_without_ease() {
        let mut d = ramp_driver();
        warm(&mut d, 1000.0);
        let mut p = inp(1010.0, 6000.0);
        p.playing = false;
        assert_eq!(d.step(&p), None);
        let v = d.step(&inp(1500.0, 6000.0)).unwrap();
        assert!((v - 0.6).abs() < 1e-9);
    }

    #[test]
    fn a_long_gap_eases_back_in_from_the_held_value_not_zero() {
        let mut d = ramp_driver();
        warm(&mut d, 1000.0);
        let mut i = inp(5000.0, 6000.0);
        i.held = Some(0.6);
        let v = d.step(&i).unwrap();
        assert!((v - 0.6).abs() < 1e-9, "no dropout on resume: {v}");
    }

    #[test]
    fn a_seek_during_an_ease_continues_from_the_eased_value() {
        let mut d = ramp_driver();
        warm(&mut d, 1000.0);
        let mut i = inp(1010.0, 9000.0);
        i.seeked = true;
        d.step(&i);
        let mid = d.step(&inp(1200.0, 9190.0)).unwrap();
        let mut j = inp(1210.0, 1000.0);
        j.seeked = true;
        let v = d.step(&j).unwrap();
        assert!((v - mid).abs() < 1e-9, "no jump on a second seek");
    }

    // ---- PlayerCore ----

    fn core_with(axes: &[&str]) -> PlayerCore {
        let mut c = PlayerCore::default();
        let drivers = axes.iter().map(|a| (a.to_string(), ramp_driver())).collect();
        c.replace_drivers(drivers, 0);
        c
    }

    fn cin(now: f64, live: bool, playing: bool) -> CoreInput {
        CoreInput {
            now_ms: now,
            snap: Snapshot { live, playing, position_ms: 5000.0 + now, seek_epoch: 0 },
            global_offset_ms: 0.0,
            axis_offsets_ms: BTreeMap::new(),
            ease_ms: 500.0,
            held: BTreeMap::new(),
            jump_epoch: 0,
            patterns: BTreeMap::new(),
            patterns_without_script: false,
        }
    }

    fn run(c: &mut PlayerCore, from: f64, to: f64, live: bool, playing: bool) -> Vec<CoreOutput> {
        let mut outs = Vec::new();
        let mut t = from;
        while t <= to {
            outs.push(c.tick(&cin(t, live, playing)));
            t += 10.0;
        }
        outs
    }

    fn value(o: &CoreOutput, axis: &str) -> Option<f64> {
        o.writes.iter().find(|(a, _)| a == axis).map(|(_, v)| *v)
    }

    #[test]
    fn core_owns_and_writes_driven_axes_while_playing() {
        let mut c = core_with(&["L0", "R2"]);
        let outs = run(&mut c, 0.0, 1000.0, true, true);
        let last = outs.last().unwrap();
        assert_eq!(last.owned_mask, ownership::mask_for(["L0", "R2"]));
        assert!((value(last, "L0").unwrap() - 0.6).abs() < 1e-9);
    }

    #[test]
    fn core_keeps_ownership_while_paused_and_writes_nothing() {
        let mut c = core_with(&["L0"]);
        run(&mut c, 0.0, 1000.0, true, true);
        let outs = run(&mut c, 1010.0, 5000.0, true, false);
        for o in &outs {
            assert!(o.writes.is_empty());
            assert_eq!(o.owned_mask, ownership::mask_for(["L0"]), "paused still owns");
        }
    }

    /// Losing the source (stale, disconnected, player off, media stopped)
    /// ramps to 0 and only then releases, so the engine is never left
    /// holding the last intensity.
    #[test]
    fn core_ramps_released_axes_to_zero_before_releasing() {
        let mut c = core_with(&["L0"]);
        run(&mut c, 0.0, 1000.0, true, true);
        let outs = run(&mut c, 1010.0, 2000.0, false, false);
        let first = &outs[0];
        assert!((value(first, "L0").unwrap() - 0.6).abs() < 1e-9, "ramp starts at the last value");
        assert_eq!(first.owned_mask, ownership::mask_for(["L0"]), "still owned during the ramp");
        let vals: Vec<f64> = outs.iter().filter_map(|o| value(o, "L0")).collect();
        assert!(vals.windows(2).all(|w| w[1] <= w[0]), "monotone down: {vals:?}");
        assert_eq!(*vals.last().unwrap(), 0.0, "ends at 0");
        let after = outs.last().unwrap();
        assert!(after.writes.is_empty() && after.owned_mask == 0, "then released");
    }

    #[test]
    fn core_ramps_down_after_a_long_pause_too() {
        let mut c = core_with(&["L0"]);
        run(&mut c, 0.0, 1000.0, true, true);
        run(&mut c, 1010.0, 9000.0, true, false);
        let o = c.tick(&cin(9010.0, false, false));
        assert!((value(&o, "L0").unwrap() - 0.6).abs() < 1e-9, "from the held level, however old");
    }

    #[test]
    fn core_ramps_axes_dropped_by_a_reload() {
        let mut c = core_with(&["L0", "R2"]);
        run(&mut c, 0.0, 1000.0, true, true);
        let mut keep = BTreeMap::new();
        keep.insert("L0".to_string(), ramp_driver());
        c.replace_drivers(keep, 0);
        let o = c.tick(&cin(1010.0, true, true));
        assert!(c.is_releasing("R2"));
        assert!(value(&o, "R2").unwrap() > 0.5, "R2 ramps from where it was");
        assert!(value(&o, "L0").is_some(), "L0 keeps driving");
    }

    #[test]
    fn core_with_ease_zero_writes_zero_once_and_releases() {
        let mut c = core_with(&["L0"]);
        let mut i = cin(0.0, true, true);
        i.ease_ms = 0.0;
        c.tick(&i);
        let mut j = cin(10.0, false, false);
        j.ease_ms = 0.0;
        let o = c.tick(&j);
        assert_eq!(value(&o, "L0"), Some(0.0));
        let mut k = cin(20.0, false, false);
        k.ease_ms = 0.0;
        assert_eq!(c.tick(&k), CoreOutput::default());
    }

    #[test]
    fn core_never_releases_an_axis_it_never_wrote() {
        let mut c = core_with(&["L0"]);
        run(&mut c, 0.0, 100.0, true, false); // paused from the start
        let o = c.tick(&cin(110.0, false, false));
        assert_eq!(o, CoreOutput::default());
    }

    #[test]
    fn core_turns_a_settings_jump_into_an_ease() {
        let mut c = core_with(&["L0"]);
        run(&mut c, 0.0, 1000.0, true, true);
        let mut i = cin(1010.0, true, true);
        i.jump_epoch = 1;
        i.snap.position_ms = 9000.0; // pretend the jump moved the target
        let v = value(&c.tick(&i), "L0").unwrap();
        assert!((v - 0.6).abs() < 1e-9, "eases from 0.6, got {v}");
    }

    #[test]
    fn core_turns_a_source_seek_into_an_ease() {
        let mut c = core_with(&["L0"]);
        run(&mut c, 0.0, 1000.0, true, true);
        let mut i = cin(1010.0, true, true);
        i.snap.seek_epoch = 1;
        i.snap.position_ms = 9000.0;
        let v = value(&c.tick(&i), "L0").unwrap();
        assert!((v - 0.6).abs() < 1e-9, "eases from 0.6, got {v}");
    }

    #[test]
    fn core_resumes_from_the_bus_value_after_a_long_pause() {
        let mut c = core_with(&["L0"]);
        run(&mut c, 0.0, 1000.0, true, true);
        run(&mut c, 1010.0, 4000.0, true, false);
        let mut i = cin(4010.0, true, true);
        i.snap.position_ms = 6000.0;
        i.held.insert("L0".into(), 0.6);
        let v = value(&c.tick(&i), "L0").unwrap();
        assert!((v - 0.6).abs() < 1e-9, "{v}");
    }

    // ---- patterns ----

    fn warm_pattern(d: &mut AxisDriver, p: PatternInput, until: f64) -> f64 {
        let mut t = 0.0;
        let mut last = 0.0;
        while t <= until {
            let mut i = inp(t, 5000.0 + t);
            i.pattern = p;
            last = d.step(&i).unwrap();
            t += 10.0;
        }
        last
    }

    #[test]
    fn blend_mixes_script_and_pattern_and_zero_is_pure_script() {
        let p = PatternInput { kind: PatternKind::Saw, speed_hz: 0.0, blend: 0.0, while_paused: false };
        let mut d = ramp_driver();
        let v = warm_pattern(&mut d, p, 1000.0);
        assert!((v - 0.6).abs() < 1e-9, "blend 0 is the script: {v}");
        let mut i = inp(1010.0, 6010.0);
        i.pattern = PatternInput { blend: 0.25, ..p };
        let v = d.step(&i).unwrap();
        assert!((v - 0.601 * 0.75).abs() < 1e-9, "a small blend step applies on the next tick: {v}");
    }

    #[test]
    fn pattern_only_axis_follows_the_pattern_scaled_by_blend() {
        let mut d = AxisDriver::pattern_only();
        let p = PatternInput { kind: PatternKind::Triangle, speed_hz: 1.0, blend: 0.5, while_paused: false };
        warm_pattern(&mut d, p, 1000.0);
        let mut i = inp(1250.0, 0.0);
        i.pattern = p;
        let v = d.step(&i).unwrap();
        assert!((v - 0.25).abs() < 1e-6, "{v}");
        i.pattern.blend = 0.0;
        assert_eq!(d.step(&i), None, "no script and no blend: nothing to drive");
    }

    #[test]
    fn paused_pattern_is_still_unless_enabled() {
        let p = PatternInput { kind: PatternKind::Sine, speed_hz: 1.0, blend: 1.0, while_paused: false };
        let mut d = ramp_driver();
        warm_pattern(&mut d, p, 1000.0);
        let mut i = inp(1010.0, 6000.0);
        i.playing = false;
        i.pattern = p;
        assert_eq!(d.step(&i), None);
        i.pattern.while_paused = true;
        i.now_ms = 1020.0;
        assert!(d.step(&i).is_some(), "runs while paused when asked");
    }

    #[test]
    fn speed_changes_do_not_jump_the_output() {
        let p = PatternInput { kind: PatternKind::Sine, speed_hz: 0.5, blend: 1.0, while_paused: false };
        let mut d = AxisDriver::pattern_only();
        let before = warm_pattern(&mut d, p, 2000.0);
        let mut i = inp(2010.0, 0.0);
        i.pattern = PatternInput { speed_hz: 4.0, ..p };
        let after = d.step(&i).unwrap();
        assert!((after - before).abs() <= std::f64::consts::PI * 4.0 * 0.010 + 1e-9, "{before} -> {after}");
    }

    fn with_pattern(mut i: CoreInput, axis: &str, blend: f64) -> CoreInput {
        i.patterns.insert(
            axis.to_string(),
            PatternInput { kind: PatternKind::Sine, speed_hz: 1.0, blend, while_paused: false },
        );
        i
    }

    #[test]
    fn core_runs_pattern_only_axes_only_alongside_a_script() {
        // No script loaded for this video: a saved blend must not start a pattern.
        let mut c = PlayerCore::default();
        let o = c.tick(&with_pattern(cin(0.0, true, true), "R0", 0.5));
        assert_eq!(o.owned_mask, 0, "pattern-only axis stays off without a script");
        assert!(o.writes.is_empty());
        // ...unless asked.
        let mut i = with_pattern(cin(10.0, true, true), "R0", 0.5);
        i.patterns_without_script = true;
        let o = c.tick(&i);
        assert_eq!(o.owned_mask, ownership::mask_for(["R0"]));
        // With a script on another axis, it runs.
        let mut c = core_with(&["L0"]);
        let o = c.tick(&with_pattern(cin(0.0, true, true), "R0", 0.5));
        assert_eq!(o.owned_mask, ownership::mask_for(["L0", "R0"]));
    }

    /// Blend Reset on a pattern-only axis drops its driver; the axis must be
    /// ramped down, not left holding its last value.
    #[test]
    fn core_ramps_a_pattern_only_axis_down_when_its_blend_goes_to_zero() {
        let mut c = core_with(&["L0"]);
        let mut t = 0.0;
        while t <= 1250.0 {
            c.tick(&with_pattern(cin(t, true, true), "R0", 0.8));
            t += 10.0;
        }
        let o = c.tick(&with_pattern(cin(1260.0, true, true), "R0", 0.0));
        assert!(c.is_releasing("R0"));
        assert!(value(&o, "R0").unwrap() > 0.0, "ramps from its last value");
        assert!(ownership::is_owned_in(o.owned_mask, "R0"), "owned until the ramp ends");
    }

    /// The trace carries exactly what the player computed: the script sample,
    /// the pattern shape, and an output equal to lerp(script, pattern, blend).
    #[test]
    fn trace_payload_is_what_the_player_computed() {
        let mut c = core_with(&["L0"]);
        let mut t = 0.0;
        let mut last = CoreOutput::default();
        while t <= 1500.0 {
            let mut i = with_pattern(cin(t, true, true), "L0", 0.4);
            i.ease_ms = 0.0;
            last = c.tick(&i);
            t += 10.0;
        }
        assert_eq!(last.traces.len(), last.writes.len(), "one trace per write");
        let (axis, tr) = &last.traces[0];
        assert_eq!(axis, "L0");
        let written = value(&last, "L0").unwrap();
        assert_eq!(tr.out, written, "out is what reached process_command");
        let script = tr.script.unwrap();
        assert!((script - (5000.0 + 1500.0) / 10_000.0).abs() < 1e-9, "script sample: {script}");
        let pat = tr.pattern.unwrap();
        // Sine at 1 Hz from rest; the phase advanced 1.5 s -> 0.5 -> peak.
        assert!((pat - pattern::shape(PatternKind::Sine, 0.5)).abs() < 1e-6, "pattern: {pat}");
        assert_eq!(tr.blend, 0.4);
        let lerp = script + (pat - script) * 0.4;
        assert!((tr.out - lerp).abs() < 1e-9, "blended = lerp: {} vs {lerp}", tr.out);
        // Look-ahead: the script 1 s on, the sine half a turn on (back to rest).
        let sa = tr.script_ahead.unwrap();
        assert!((sa - (5000.0 + 1500.0 + LOOKAHEAD_MS) / 10_000.0).abs() < 1e-9, "script ahead: {sa}");
        let pa = tr.pattern_ahead.unwrap();
        assert!((pa - pattern::shape(PatternKind::Sine, 1.5)).abs() < 1e-6, "pattern ahead: {pa}");
        assert!((tr.out_ahead.unwrap() - (sa + (pa - sa) * 0.4)).abs() < 1e-9);
    }

    /// The look-ahead is display only: on every tick `out` (and the write)
    /// is the ramp script at now, while `out_ahead` is the script 1 s on.
    /// The ramp is position / 10 000, so both are known in closed form.
    #[test]
    fn lookahead_never_changes_what_is_written() {
        let mut c = core_with(&["L0"]);
        let mut t = 0.0;
        while t <= 3000.0 {
            let mut i = cin(t, true, true);
            i.ease_ms = 0.0;
            let o = c.tick(&i);
            let (_, tr) = &o.traces[0];
            let now = (5000.0 + t) / 10_000.0;
            let ahead = (5000.0 + t + LOOKAHEAD_MS) / 10_000.0;
            assert!((value(&o, "L0").unwrap() - now).abs() < 1e-9, "write at t={t}");
            assert_eq!(Some(tr.out), value(&o, "L0"));
            assert!((tr.out_ahead.unwrap() - ahead).abs() < 1e-9, "ahead at t={t}");
            t += 10.0;
        }
    }

    #[test]
    fn trace_is_empty_when_nothing_is_written_and_marks_release_ramps() {
        let mut c = core_with(&["L0"]);
        run(&mut c, 0.0, 1000.0, true, true);
        let paused = c.tick(&cin(1010.0, true, false));
        assert!(paused.traces.is_empty(), "paused writes nothing, traces nothing");
        let o = c.tick(&cin(1020.0, false, false));
        let (_, tr) = o.traces.iter().find(|(a, _)| a == "L0").unwrap();
        assert_eq!(tr.script, None);
        assert_eq!(Some(tr.out), value(&o, "L0"), "release ramp is traced as output only");
        assert_eq!((tr.script_ahead, tr.pattern_ahead, tr.out_ahead), (None, None, None), "no look-ahead on a ramp");
    }

    #[test]
    fn core_eases_a_shape_change_or_blend_reset() {
        let mut c = core_with(&["L0"]);
        let mut t = 0.0;
        while t <= 1250.0 {
            c.tick(&with_pattern(cin(t, true, true), "L0", 1.0));
            t += 10.0;
        }
        let before = c.drivers["L0"].last_out().unwrap();
        // Blend 1 -> 0 is a reset: a jump to the raw script, so it eases.
        let mut i = with_pattern(cin(1260.0, true, true), "L0", 0.0);
        i.jump_epoch = 1;
        let v = value(&c.tick(&i), "L0").unwrap();
        assert!((v - before).abs() < 1e-9, "starts from {before}, got {v}");
    }
}
