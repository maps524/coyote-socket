//! Per-axis script driving: offsets, seek ease-in, and when to write at all.
//!
//! This is the pure part of the player loop, so every rule that decides what
//! reaches `process_command` is testable without a clock, a player or a
//! device. The task that calls it lives in `mod.rs`.
//!
//! Rules:
//! - Not playing: write nothing. The axis holds its last value, and after 1 s
//!   the existing no-input behavior (Settings > General) applies, exactly as
//!   when MFP pauses.
//! - Playing: sample at `position - global_offset - axis_offset` every tick.
//!   Offsets enter only the sample time, so changing one applies on the very
//!   next tick with no easing and no resync (MFP's 4 s resync restarting on
//!   every repeat tick froze output; nothing here can restart on an offset).
//! - Ease-in: after a seek, or when output (re)starts after more than
//!   [`RESUME_GAP_MS`] without a write, the output moves from where it was
//!   (or from 0 if the axis has been idle) to the live script value over
//!   `ease_ms` with a smoothstep. The target keeps moving during the ease.

use super::sampler::Sampler;

/// Longer than this without a write and the resolver has already applied its
/// no-input behavior (1 s stale threshold), so the next write eases in from 0.
pub const RESUME_GAP_MS: f64 = 1000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TickInput {
    pub now_ms: f64,
    pub position_ms: f64,
    pub playing: bool,
    /// True when the source reported a seek since the previous tick.
    pub seeked: bool,
    pub global_offset_ms: f64,
    pub axis_offset_ms: f64,
    pub ease_ms: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Ease {
    from: f64,
    start_ms: f64,
}

#[derive(Debug, Clone)]
pub struct AxisDriver {
    pub sampler: Sampler,
    /// File name shown in the UI.
    pub script_name: String,
    last_out: Option<f64>,
    last_write_ms: Option<f64>,
    ease: Option<Ease>,
}

pub fn smoothstep(p: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    p * p * (3.0 - 2.0 * p)
}

impl AxisDriver {
    pub fn new(sampler: Sampler, script_name: String) -> Self {
        Self { sampler, script_name, last_out: None, last_write_ms: None, ease: None }
    }

    pub fn last_out(&self) -> Option<f64> {
        self.last_out
    }

    /// The raw script value at the offset-adjusted time.
    pub fn script_value(&mut self, inp: &TickInput) -> f64 {
        self.sampler
            .sample(inp.position_ms - inp.global_offset_ms - inp.axis_offset_ms)
    }

    /// Value to write this tick, or `None` to write nothing.
    pub fn step(&mut self, inp: &TickInput) -> Option<f64> {
        if !inp.playing {
            return None;
        }
        let raw = self.script_value(inp);
        Some(self.ease_and_record(raw, inp))
    }

    /// Apply the ease to an already-computed target and remember the output.
    /// Exposed so a later stage (patterns) can shape `target` first.
    pub fn ease_and_record(&mut self, target: f64, inp: &TickInput) -> f64 {
        let recent = self
            .last_write_ms
            .is_some_and(|t| inp.now_ms - t <= RESUME_GAP_MS);
        if inp.ease_ms > 0.0 && (inp.seeked || !recent) {
            let from = if recent { self.last_out.unwrap_or(0.0) } else { 0.0 };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::funscript::funscript_from_actions;
    use crate::script::sampler::Interpolation;

    /// 0 -> 100 over 10 s, linear, so value == position_ms / 10_000.
    fn ramp_driver() -> AxisDriver {
        let s = Sampler::new(&funscript_from_actions(&[(0.0, 0.0), (10_000.0, 100.0)]), Interpolation::Linear).unwrap();
        AxisDriver::new(s, "ramp.funscript".into())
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
    fn a_seek_eases_from_the_last_output_to_the_new_position() {
        let mut d = ramp_driver();
        warm(&mut d, 1000.0);
        let before = d.last_out().unwrap(); // ~0.6
        let mut i = inp(1010.0, 9000.0);
        i.seeked = true;
        let first = d.step(&i).unwrap();
        assert!((first - before).abs() < 1e-9, "ease starts exactly where output was");
        let mid = d.step(&inp(1260.0, 9250.0)).unwrap();
        assert!(mid > before && mid < 0.925, "mid-ease is between: {mid}");
        let done = d.step(&inp(1520.0, 9510.0)).unwrap();
        assert!((done - 0.951).abs() < 1e-9, "after ease_ms it tracks the script: {done}");
    }

    #[test]
    fn start_eases_in_from_zero() {
        let mut d = ramp_driver();
        let first = d.step(&inp(0.0, 8000.0)).unwrap();
        assert_eq!(first, 0.0);
        let half = d.step(&inp(250.0, 8250.0)).unwrap();
        assert!((half - 0.5 * 0.825).abs() < 1e-9, "smoothstep(0.5)=0.5 of target: {half}");
        assert!((d.step(&inp(500.0, 8500.0)).unwrap() - 0.85).abs() < 1e-9);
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
        // Resume 500 ms later at the same position: continuous, no ease.
        let v = d.step(&inp(1500.0, 6000.0)).unwrap();
        assert!((v - 0.6).abs() < 1e-9);
    }

    #[test]
    fn a_long_gap_eases_back_in_from_zero() {
        let mut d = ramp_driver();
        warm(&mut d, 1000.0);
        let v = d.step(&inp(5000.0, 6000.0)).unwrap();
        assert_eq!(v, 0.0, "after >1 s idle the output restarts from rest");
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
}
