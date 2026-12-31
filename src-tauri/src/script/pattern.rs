//! Per-axis patterns blended over the script.
//!
//! `output = lerp(script, pattern, blend)`. With no script on the axis the
//! script side is 0, so blend works as the pattern's amount. Blend 0 (the
//! default) leaves the script untouched.
//!
//! Speed is set as in MultiFunPlayer's PatternMotionProvider, which advances
//! `_time += Speed * deltaTime` and reads one cycle per 4 units of `_time`:
//! speed is a multiplier on a 4 s base period, so 1 = 0.25 Hz and 16 = 4 Hz.
//! [`speed_to_hz`] converts; the oscillator works in Hz. It keeps a phase
//! accumulator and advances it by `hz * dt` each tick, so changing speed
//! changes only how fast the phase moves from now on: the value never jumps
//! on a speed change.

use serde::{Deserialize, Serialize};

pub const MAX_SPEED_HZ: f64 = 10.0;
/// MultiFunPlayer's base period: one cycle per 4 s at speed 1.
pub const BASE_PERIOD_S: f64 = 4.0;
/// Highest speed setting (10 Hz).
pub const MAX_SPEED: f64 = MAX_SPEED_HZ * BASE_PERIOD_S;

/// Cycles per second for an MFP-style speed setting.
pub fn speed_to_hz(speed: f64) -> f64 {
    if speed.is_finite() {
        (speed / BASE_PERIOD_S).clamp(0.0, MAX_SPEED_HZ)
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PatternKind {
    #[default]
    Sine,
    Triangle,
    Saw,
    Square,
}

/// Pattern value at `phase` in 0..1. Every shape starts at 0 (rest) so a
/// pattern faded in from blend 0 begins at the bottom.
pub fn shape(kind: PatternKind, phase: f64) -> f64 {
    let p = phase.rem_euclid(1.0);
    match kind {
        PatternKind::Sine => 0.5 - 0.5 * (2.0 * std::f64::consts::PI * p).cos(),
        PatternKind::Triangle => {
            if p < 0.5 {
                2.0 * p
            } else {
                2.0 - 2.0 * p
            }
        }
        PatternKind::Saw => p,
        PatternKind::Square => {
            if p < 0.5 {
                0.0
            } else {
                1.0
            }
        }
    }
}

pub fn blend(script: Option<f64>, pattern: f64, amount: f64) -> f64 {
    let a = if amount.is_finite() { amount.clamp(0.0, 1.0) } else { 0.0 };
    let s = script.unwrap_or(0.0);
    (s + (pattern - s) * a).clamp(0.0, 1.0)
}

#[derive(Debug, Clone, Default)]
pub struct Oscillator {
    phase: f64,
    last_ms: Option<f64>,
}

impl Oscillator {
    /// Advance to `now_ms` at `speed_hz` (only while `running`) and return
    /// the phase. A stopped oscillator keeps its phase.
    pub fn advance(&mut self, now_ms: f64, speed_hz: f64, running: bool) -> f64 {
        if let (Some(last), true) = (self.last_ms, running) {
            let dt = ((now_ms - last) / 1000.0).clamp(0.0, 1.0);
            let speed = if speed_hz.is_finite() { speed_hz.clamp(0.0, MAX_SPEED_HZ) } else { 0.0 };
            self.phase = (self.phase + speed * dt).rem_euclid(1.0);
        }
        self.last_ms = Some(now_ms);
        self.phase
    }

    pub fn phase(&self) -> f64 {
        self.phase
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_start_at_rest_and_stay_in_range() {
        for k in [PatternKind::Sine, PatternKind::Triangle, PatternKind::Saw, PatternKind::Square] {
            assert_eq!(shape(k, 0.0), 0.0, "{k:?}");
            for i in 0..=100 {
                let v = shape(k, i as f64 / 100.0);
                assert!((0.0..=1.0).contains(&v), "{k:?} {v}");
            }
        }
        assert!((shape(PatternKind::Sine, 0.5) - 1.0).abs() < 1e-12);
        assert_eq!(shape(PatternKind::Triangle, 0.25), 0.5);
        assert_eq!(shape(PatternKind::Square, 0.75), 1.0);
    }

    #[test]
    fn blend_is_a_lerp_and_zero_is_the_script() {
        assert_eq!(blend(Some(0.8), 0.2, 0.0), 0.8);
        assert!((blend(Some(0.8), 0.2, 1.0) - 0.2).abs() < 1e-12);
        assert!((blend(Some(0.8), 0.2, 0.5) - 0.5).abs() < 1e-12);
        assert!((blend(None, 1.0, 0.3) - 0.3).abs() < 1e-12, "no script: blend is the amount");
        assert_eq!(blend(Some(0.4), 1.0, f64::NAN), 0.4);
    }

    #[test]
    fn phase_advances_with_speed() {
        let mut o = Oscillator::default();
        o.advance(0.0, 1.0, true);
        assert!((o.advance(250.0, 1.0, true) - 0.25).abs() < 1e-12);
        assert!((o.advance(500.0, 2.0, true) - 0.75).abs() < 1e-12);
    }

    /// The property: a speed change never moves the output. Across the tick
    /// where speed changes, the value can only move by what 10 ms at the new
    /// speed allows. (A phase computed as `t * speed` would jump here: at
    /// t = 410 ms it reads 0.92 instead of 0.42.)
    #[test]
    fn speed_change_keeps_phase_continuous() {
        for kind in [PatternKind::Sine, PatternKind::Triangle, PatternKind::Saw] {
            let mut o = Oscillator::default();
            let mut t = 0.0;
            o.advance(t, 1.0, true);
            for _ in 0..40 {
                t += 10.0;
                o.advance(t, 1.0, true);
            }
            let before = shape(kind, o.phase());
            t += 10.0;
            let after = shape(kind, o.advance(t, 2.25, true));
            // Max slope of these shapes is 2*pi/2 (sine) per cycle; 2.25 Hz for
            // 10 ms is 0.0225 cycles.
            assert!((after - before).abs() <= std::f64::consts::PI * 0.0225 + 1e-9, "{kind:?}: {before} -> {after}");
            assert!((o.phase() - 0.4225).abs() < 1e-9);
        }
    }

    #[test]
    fn stopped_oscillator_holds_its_phase_and_does_not_catch_up() {
        let mut o = Oscillator::default();
        o.advance(0.0, 1.0, true);
        o.advance(200.0, 1.0, true);
        o.advance(5000.0, 1.0, false);
        assert!((o.phase() - 0.2).abs() < 1e-12);
        assert!((o.advance(5100.0, 1.0, true) - 0.3).abs() < 1e-12, "resumes without the paused interval");
    }

    /// Same numbers mean the same thing as in MFP: speed 16 on a 4-unit
    /// cycle is 4 cycles a second.
    #[test]
    fn speed_matches_mfp_semantics() {
        assert_eq!(speed_to_hz(1.0), 0.25);
        assert_eq!(speed_to_hz(16.0), 4.0);
        assert_eq!(speed_to_hz(1000.0), MAX_SPEED_HZ);
        assert_eq!(speed_to_hz(f64::NAN), 0.0);
        let mut o = Oscillator::default();
        o.advance(0.0, speed_to_hz(6.0), true);
        // MFP: _time after 1 s at speed 6 is 6; 6 % 4 / 4 = 0.5 of a cycle.
        assert!((o.advance(1000.0, speed_to_hz(6.0), true) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn speed_is_bounded() {
        let mut o = Oscillator::default();
        o.advance(0.0, 1000.0, true);
        let p = o.advance(10.0, 1000.0, true);
        assert!((p - MAX_SPEED_HZ * 0.01).abs() < 1e-12);
    }
}
