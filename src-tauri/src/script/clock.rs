//! Media clock: an inferred, free-running estimate of the player's position.
//!
//! The estimate is `anchor + wall_elapsed * rate * slew`. A player report is
//! not a new anchor; it is a *constraint* on where the true position can be:
//!
//! - **Quantized** players (VLC) floor their position to a media quantum
//!   (250 ms measured on VLC 3, learned as the smallest forward step seen), and
//!   publish changes irregularly (180-550 ms apart, often 500 ms at once). A
//!   report `r` that just changed says the true position is in `[r, r + q)`; a
//!   report that repeats the previous value only says it is at least `r`.
//! - **Precise** players (DeoVR) report an exact position about once a
//!   second: the true position is `r` give or take a small tolerance.
//!
//! When the estimate is inside the window it is left alone. When it is
//! outside by less than [`SEEK_THRESHOLD_MS`], the clock corrects gradually by
//! running slightly fast or slow (a phase-locked loop: it slews, never steps;
//! the slew is at most [`MAX_SLEW`]). Only a real seek (outside by more than
//! the threshold), a play/pause or rate change, or a new file moves the
//! estimate at once. Snapping to every report, as the first version did, made
//! a sawtooth: the estimate ran ahead, then a quantized report pulled it back.
//!
//! Safety properties, each pinned by a test:
//! - **Monotonic while playing** between hard re-anchors.
//! - **Extrapolation is capped** in media time beyond the last report, so a
//!   player that stops reporting cannot run the script on for ever. Past the
//!   cap the estimate holds; past the stale window the player loop stops
//!   driving and ramps down (see `player.rs`).
//! - **Pause freezes** where the estimate had reached; resuming does not
//!   replay the paused interval.
//!
//! All methods take `now_ms` explicitly (a monotonic millisecond clock), so
//! the tests drive time by hand.

pub const MIN_RATE: f64 = 0.0625;
pub const MAX_RATE: f64 = 16.0;

/// A report this far (media ms) outside its window is a seek, not drift.
pub const SEEK_THRESHOLD_MS: f64 = 1000.0;
/// Most the clock may run fast or slow while correcting (fraction of rate).
pub const MAX_SLEW: f64 = 0.08;
/// Error (media ms) is corrected at `error / CORRECTION_MS` of rate, capped
/// by [`MAX_SLEW`]: small errors close gently, larger ones at the cap.
pub const CORRECTION_MS: f64 = 1000.0;
/// VLC's measured quantum, used until a smaller step is seen.
pub const DEFAULT_QUANTUM_MS: f64 = 250.0;
/// Steps smaller than this are refinement noise, not the quantum.
const MIN_QUANTUM_MS: f64 = 20.0;
/// Steps larger than this are skipped publications, not the quantum.
const MAX_QUANTUM_MS: f64 = 1000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReportModel {
    /// Reports are floored to a media quantum: true position in `[r, r + q)`.
    Quantized,
    /// Reports are exact at arrival, within `tolerance_ms`.
    Precise { tolerance_ms: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observed {
    /// First report: the clock starts here.
    Anchored,
    /// Consistent with the estimate (possibly correcting gradually).
    Tracked,
    /// Too far from the estimate: re-anchored at once.
    Seek,
}

#[derive(Debug, Clone)]
pub struct MediaClock {
    anchor_pos_ms: f64,
    anchor_at_ms: f64,
    rate: f64,
    /// Correction factor on the rate, `1 +- MAX_SLEW`.
    slew: f64,
    playing: bool,
    duration_ms: Option<f64>,
    max_extrapolation_ms: f64,
    last_report_at_ms: Option<f64>,
    last_value_ms: Option<f64>,
    model: ReportModel,
    learned_quantum_ms: Option<f64>,
}

impl MediaClock {
    pub fn new(now_ms: f64, max_extrapolation_ms: f64, model: ReportModel) -> Self {
        Self {
            anchor_pos_ms: 0.0,
            anchor_at_ms: now_ms,
            rate: 1.0,
            slew: 1.0,
            playing: false,
            duration_ms: None,
            max_extrapolation_ms: max_extrapolation_ms.max(0.0),
            last_report_at_ms: None,
            last_value_ms: None,
            model,
            learned_quantum_ms: None,
        }
    }

    pub fn model(&self) -> ReportModel {
        self.model
    }

    /// The quantum in use: the smallest forward step seen, else the default.
    pub fn quantum_ms(&self) -> f64 {
        self.learned_quantum_ms.unwrap_or(DEFAULT_QUANTUM_MS)
    }

    pub fn slew(&self) -> f64 {
        self.slew
    }

    /// The window a report of `r` ms places the true position in.
    fn window(&self, r: f64) -> (f64, f64) {
        match self.model {
            ReportModel::Quantized => (r, r + self.quantum_ms()),
            ReportModel::Precise { tolerance_ms } => (r - tolerance_ms, r + tolerance_ms),
        }
    }

    /// Where a correction aims inside the window.
    fn target(&self, r: f64) -> f64 {
        match self.model {
            ReportModel::Quantized => r + self.quantum_ms() / 2.0,
            ReportModel::Precise { .. } => r,
        }
    }

    fn hard_anchor(&mut self, pos_ms: f64, now_ms: f64) {
        self.anchor_pos_ms = self.clamp_to_duration(pos_ms.max(0.0));
        self.anchor_at_ms = now_ms;
        self.slew = 1.0;
    }

    /// Re-anchor on the current estimate, keeping the output continuous.
    fn rebase(&mut self, now_ms: f64) -> f64 {
        let est = self.position_ms(now_ms);
        self.anchor_pos_ms = est;
        self.anchor_at_ms = now_ms;
        est
    }

    /// Feed one position report (seconds). `snap` says the player's state
    /// (play/pause or rate) changed with this report, so the estimate may be
    /// moved into the report's window at once instead of slewing there.
    /// Non-finite values are ignored rather than allowed to poison the clock.
    pub fn observe(&mut self, seconds: f64, now_ms: f64, snap: bool) -> Observed {
        if !seconds.is_finite() {
            return Observed::Tracked;
        }
        let r = self.clamp_to_duration((seconds * 1000.0).max(0.0));
        let prev = self.last_value_ms;
        self.last_report_at_ms = Some(now_ms);
        self.last_value_ms = Some(r);
        let Some(prev) = prev else {
            self.hard_anchor(r, now_ms);
            return Observed::Anchored;
        };

        let changed = (r - prev).abs() > 0.5;
        // A repeated quantized value bounds the position from below only: the
        // player has not published since, so the true position may be ahead
        // (by over a second at 2x when VLC goes 550 ms between publications).
        let upper_known = match self.model {
            ReportModel::Quantized => changed,
            ReportModel::Precise { .. } => true,
        };
        let est = self.position_ms(now_ms);
        let (lo, hi) = self.window(r);
        if est < lo - SEEK_THRESHOLD_MS || (upper_known && est > hi + SEEK_THRESHOLD_MS) {
            self.hard_anchor(r, now_ms);
            return Observed::Seek;
        }

        if self.model == ReportModel::Quantized && changed {
            let step = r - prev;
            if (MIN_QUANTUM_MS..=MAX_QUANTUM_MS).contains(&step) {
                self.learned_quantum_ms = Some(self.learned_quantum_ms.map_or(step, |q| q.min(step)));
            }
        }
        let (lo, hi) = self.window(r);

        if snap || !self.playing {
            // A state change (or a paused player): move into the window by the
            // least amount. Nothing is written while paused, and on a resume
            // the player loop eases if the gap was long.
            self.hard_anchor(est.clamp(lo, hi), now_ms);
            return Observed::Tracked;
        }

        let est = self.rebase(now_ms);
        if est < lo || (upper_known && est > hi) {
            let err = self.target(r) - est;
            self.slew = 1.0 + (err / CORRECTION_MS).clamp(-MAX_SLEW, MAX_SLEW);
        } else if upper_known {
            self.slew = 1.0;
        }
        Observed::Tracked
    }

    /// Start or stop advancing. Re-anchors on the current estimate first.
    /// Returns whether anything changed.
    pub fn set_playing(&mut self, playing: bool, now_ms: f64) -> bool {
        if playing == self.playing {
            return false;
        }
        self.rebase(now_ms);
        self.slew = 1.0;
        self.playing = playing;
        true
    }

    /// Returns whether the rate changed.
    pub fn set_rate(&mut self, rate: f64, now_ms: f64) -> bool {
        if !rate.is_finite() {
            return false;
        }
        let clamped = rate.clamp(MIN_RATE, MAX_RATE);
        if clamped == self.rate {
            return false;
        }
        self.rebase(now_ms);
        self.slew = 1.0;
        self.rate = clamped;
        true
    }

    pub fn set_duration(&mut self, seconds: Option<f64>) {
        match seconds {
            None => self.duration_ms = None,
            Some(s) if s.is_finite() && s > 0.0 => {
                self.duration_ms = Some(s * 1000.0);
                self.anchor_pos_ms = self.clamp_to_duration(self.anchor_pos_ms);
            }
            _ => {}
        }
    }

    pub fn set_max_extrapolation_ms(&mut self, ms: f64) {
        if ms.is_finite() && ms >= 0.0 {
            self.max_extrapolation_ms = ms;
        }
    }

    pub fn max_extrapolation_ms(&self) -> f64 {
        self.max_extrapolation_ms
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    pub fn duration_ms(&self) -> Option<f64> {
        self.duration_ms
    }

    /// Wall ms since the last position report, `None` before the first.
    pub fn report_age_ms(&self, now_ms: f64) -> Option<f64> {
        self.last_report_at_ms.map(|t| (now_ms - t).max(0.0))
    }

    /// Highest position the estimate may reach: the top of the last report's
    /// window plus the extrapolation cap (media ms).
    fn ceiling_ms(&self) -> f64 {
        match self.last_value_ms {
            Some(v) => self.window(v).1 + self.max_extrapolation_ms,
            None => self.anchor_pos_ms + self.max_extrapolation_ms,
        }
    }

    /// Estimated media position in ms. Finite, non-negative, within duration.
    pub fn position_ms(&self, now_ms: f64) -> f64 {
        if !self.playing {
            return self.anchor_pos_ms;
        }
        let mut elapsed = now_ms - self.anchor_at_ms;
        // A clock that went backwards cannot be trusted to have gone
        // forwards either: hold rather than rewind.
        if !(elapsed > 0.0) {
            elapsed = 0.0;
        }
        let raw = self.anchor_pos_ms + elapsed * self.rate * self.slew;
        // Never below the anchor, so the cap can hold but not rewind.
        let capped = raw.min(self.ceiling_ms().max(self.anchor_pos_ms));
        self.clamp_to_duration(capped)
    }

    fn clamp_to_duration(&self, ms: f64) -> f64 {
        match self.duration_ms {
            Some(d) if ms > d => d,
            _ => ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const Q: ReportModel = ReportModel::Quantized;
    const P: ReportModel = ReportModel::Precise { tolerance_ms: 60.0 };

    fn playing(model: ReportModel, cap: f64, first_s: f64) -> MediaClock {
        let mut c = MediaClock::new(0.0, cap, model);
        c.set_playing(true, 0.0);
        c.observe(first_s, 0.0, true);
        c
    }

    /// Deterministic stand-in for the measured VLC 3 pattern: publications
    /// 180-550 ms apart (wall), each floored to 250 ms of media, polled every
    /// 25 ms with the value seen at poll time. Returns (wall, reported_s).
    fn vlc_reports(start_media_ms: f64, until_wall_ms: f64) -> Vec<(f64, f64)> {
        let gaps = [180.0, 550.0, 260.0, 410.0, 320.0, 500.0, 210.0, 450.0, 300.0, 540.0, 190.0, 380.0];
        let mut publish_at = 0.0;
        let mut gi = 0;
        let mut published = (start_media_ms / 250.0).floor() * 250.0;
        let mut out = Vec::new();
        let mut t = 0.0;
        while t <= until_wall_ms {
            while publish_at <= t {
                published = ((start_media_ms + publish_at) / 250.0).floor() * 250.0;
                publish_at += gaps[gi % gaps.len()];
                gi += 1;
            }
            out.push((t, published / 1000.0));
            t += 25.0;
        }
        out
    }

    /// Drive a clock through reports at 10 ms ticks; returns (wall, estimate).
    fn run_ticks(c: &mut MediaClock, reports: &[(f64, f64)], until: f64) -> Vec<(f64, f64)> {
        let mut ri = 0;
        let mut out = Vec::new();
        let mut t = 0.0;
        while t <= until {
            while ri < reports.len() && reports[ri].0 <= t {
                c.observe(reports[ri].1, reports[ri].0, false);
                ri += 1;
            }
            out.push((t, c.position_ms(t)));
            t += 10.0;
        }
        out
    }

    /// The property Justin asked for: inferred, not snapped. Under the
    /// measured VLC report pattern the estimate is monotonic and every 10 ms
    /// tick advances by wall x rate within the slew bound. Snapping to each
    /// report fails this: the estimate runs ahead, then a quantized report
    /// pulls it backwards.
    #[test]
    fn quantized_irregular_reports_give_a_monotonic_steady_clock() {
        let start = 60_000.0;
        let reports = vlc_reports(start, 12_000.0);
        let mut c = playing(Q, 2000.0, reports[0].1);
        let ticks = run_ticks(&mut c, &reports[1..], 12_000.0);
        for w in ticks.windows(2) {
            let d = w[1].1 - w[0].1;
            assert!(d >= 0.0, "went backwards at {}: {} -> {}", w[1].0, w[0].1, w[1].1);
            assert!(
                (d - 10.0).abs() <= 10.0 * MAX_SLEW + 1e-6,
                "tick at {} advanced {d} ms for 10 ms of wall",
                w[1].0
            );
        }
        // And it stays on the true position (start + wall) once locked.
        for (t, est) in ticks.iter().filter(|(t, _)| *t >= 3000.0) {
            let truth = start + t;
            assert!((est - truth).abs() < 300.0, "at {t}: estimate {est} vs truth {truth}");
        }
        assert_eq!(c.quantum_ms(), 250.0, "learned the quantum");
    }

    #[test]
    fn the_same_holds_at_double_rate() {
        // 2x: media moves 2 ms per wall ms, so quanta come twice as often.
        let start: f64 = 10_000.0;
        let mut reports = Vec::new();
        let gaps = [180.0, 550.0, 260.0, 410.0, 320.0];
        let (mut t, mut gi, mut publish_at, mut published) = (0.0, 0, 0.0, start);
        while t <= 8000.0 {
            while publish_at <= t {
                published = ((start + 2.0 * publish_at) / 250.0).floor() * 250.0;
                publish_at += gaps[gi % gaps.len()];
                gi += 1;
            }
            reports.push((t, published / 1000.0));
            t += 25.0;
        }
        let mut c = MediaClock::new(0.0, 2000.0, Q);
        c.set_playing(true, 0.0);
        c.set_rate(2.0, 0.0);
        c.observe(reports[0].1, 0.0, true);
        let ticks = run_ticks(&mut c, &reports[1..], 8000.0);
        for w in ticks.windows(2) {
            let d = w[1].1 - w[0].1;
            assert!(d >= 0.0 && (d - 20.0).abs() <= 20.0 * MAX_SLEW + 1e-6, "{d} at {}", w[1].0);
        }
    }

    #[test]
    fn inside_the_window_the_estimate_is_left_alone() {
        let mut c = playing(Q, 2000.0, 10.0);
        // At 100 ms the estimate is 10.1 s; a report of 10.0 s (window
        // 10.0-10.25) is consistent with it.
        assert_eq!(c.observe(10.0, 100.0, false), Observed::Tracked);
        assert_eq!(c.position_ms(100.0), 10_100.0);
        assert_eq!(c.position_ms(200.0), 10_200.0, "no correction applied");
        assert_eq!(c.slew(), 1.0);
    }

    #[test]
    fn outside_the_window_it_slews_and_never_steps() {
        let mut c = playing(Q, 2000.0, 10.0);
        // Report 10.5 s at 100 ms: estimate 10.1 s is 400 ms behind the window.
        let before = c.position_ms(100.0);
        c.observe(10.5, 100.0, false);
        assert_eq!(c.position_ms(100.0), before, "no step");
        assert!(c.slew() > 1.0 && c.slew() <= 1.0 + MAX_SLEW);
        // Ahead: a fresh clock at 10 s, report 9.5 s at 300 ms (estimate 10.3).
        let mut c = playing(Q, 2000.0, 10.0);
        c.observe(9.5, 300.0, false);
        assert!(c.slew() < 1.0 && c.slew() >= 1.0 - MAX_SLEW);
        assert_eq!(c.position_ms(300.0), 10_300.0, "no step backwards");
    }

    #[test]
    fn a_seek_reanchors_hard_both_ways() {
        let mut c = playing(Q, 2000.0, 100.0);
        assert_eq!(c.observe(5.0, 100.0, false), Observed::Seek);
        assert_eq!(c.position_ms(100.0), 5000.0);
        assert_eq!(c.observe(120.0, 200.0, false), Observed::Seek);
        assert_eq!(c.position_ms(200.0), 120_000.0);
        // Just under the threshold is drift, not a seek.
        let mut c = playing(Q, 2000.0, 10.0);
        assert_eq!(c.observe(10.9, 0.0, false), Observed::Tracked);
    }

    #[test]
    fn the_measured_pattern_never_reads_as_a_seek_but_a_jump_does() {
        let reports = vlc_reports(30_000.0, 6000.0);
        let mut c = playing(Q, 2000.0, reports[0].1);
        for (t, r) in &reports[1..] {
            assert_ne!(c.observe(*r, *t, false), Observed::Seek, "at {t}");
        }
        assert_eq!(c.observe(200.0, 6010.0, false), Observed::Seek);
    }

    #[test]
    fn extrapolation_is_capped_beyond_the_last_report() {
        let c = playing(Q, 2000.0, 10.0);
        // No further reports: the estimate stops at window top + cap.
        assert_eq!(c.position_ms(1000.0), 11_000.0);
        assert_eq!(c.position_ms(5000.0), 12_250.0, "holds at 10 s + quantum + cap");
        assert_eq!(c.position_ms(1_000_000.0), 12_250.0);
    }

    #[test]
    fn a_stuck_player_repeating_one_value_also_hits_the_cap() {
        let mut c = playing(Q, 2000.0, 10.0);
        let mut t = 0.0;
        while t < 6000.0 {
            t += 25.0;
            c.observe(10.0, t, false);
        }
        assert!(c.position_ms(t) <= 12_250.0, "{}", c.position_ms(t));
    }

    #[test]
    fn the_cap_is_in_media_time_so_rate_cannot_multiply_through_it() {
        let mut c = MediaClock::new(0.0, 500.0, Q);
        c.set_playing(true, 0.0);
        c.set_rate(4.0, 0.0);
        c.observe(0.0, 0.0, true);
        assert_eq!(c.position_ms(100.0), 400.0);
        assert_eq!(c.position_ms(1000.0), 750.0, "250 quantum + 500 cap");
    }

    #[test]
    fn pause_freezes_and_resume_does_not_replay_the_pause() {
        let mut c = playing(Q, 2000.0, 10.0);
        assert!(c.set_playing(false, 200.0));
        assert_eq!(c.position_ms(200.0), 10_200.0);
        assert_eq!(c.position_ms(9_000.0), 10_200.0, "paused: frozen");
        // A paused report inside the window changes nothing.
        c.observe(10.0, 5000.0, false);
        assert_eq!(c.position_ms(9_000.0), 10_200.0);
        c.set_playing(true, 9_000.0);
        assert_eq!(c.position_ms(9_100.0), 10_300.0, "resumes from where it froze");
    }

    #[test]
    fn a_state_change_moves_into_the_window_at_once() {
        let mut c = playing(Q, 2000.0, 10.0);
        // Paused at 10.2 s by the estimate, but VLC says 10.5 s (window
        // 10.5-10.75): pause is a hard re-anchor, to the nearest edge.
        c.set_playing(false, 200.0);
        c.observe(10.5, 200.0, true);
        assert_eq!(c.position_ms(300.0), 10_500.0);
    }

    #[test]
    fn rate_scales_and_rate_change_keeps_banked_time() {
        let mut c = MediaClock::new(0.0, 10_000.0, Q);
        c.set_playing(true, 0.0);
        c.observe(0.0, 0.0, true);
        c.set_rate(2.0, 0.0);
        assert_eq!(c.position_ms(100.0), 200.0);
        c.set_rate(0.5, 100.0);
        assert_eq!(c.position_ms(200.0), 250.0);
    }

    #[test]
    fn learns_a_smaller_quantum_and_ignores_noise_and_skips() {
        let mut c = playing(Q, 2000.0, 10.0);
        c.observe(10.005, 5.0, false); // refinement noise
        assert_eq!(c.quantum_ms(), DEFAULT_QUANTUM_MS);
        c.observe(10.105, 100.0, false);
        assert!((c.quantum_ms() - 100.0).abs() < 1e-6);
        c.observe(11.105, 1100.0, false); // 1 s step: v4 whole seconds, not smaller
        assert!((c.quantum_ms() - 100.0).abs() < 1e-6);
    }

    #[test]
    fn whole_second_reports_learn_a_one_second_quantum() {
        let mut c = playing(Q, 2000.0, 10.0);
        c.observe(11.0, 1000.0, false);
        c.observe(12.0, 2000.0, false);
        // The default only stands in until a step is seen.
        assert_eq!(c.quantum_ms(), 1000.0);
    }

    /// DeoVR: precise reports about once a second, with network jitter. The
    /// estimate runs free between them instead of stepping at each one.
    #[test]
    fn precise_once_a_second_reports_run_free_and_monotonic() {
        let jitter = [12.0, -30.0, 25.0, -8.0, 40.0, -20.0, 5.0, 33.0];
        let mut reports = Vec::new();
        let mut t = 0.0;
        let mut k = 0;
        while t <= 10_000.0 {
            reports.push((t, (50_000.0 + t + jitter[k % jitter.len()]) / 1000.0));
            t += 1000.0 + jitter[(k + 3) % jitter.len()];
            k += 1;
        }
        let mut c = playing(P, 2000.0, reports[0].1);
        let ticks = run_ticks(&mut c, &reports[1..], 10_000.0);
        for w in ticks.windows(2) {
            let d = w[1].1 - w[0].1;
            assert!(d >= 0.0 && (d - 10.0).abs() <= 10.0 * MAX_SLEW + 1e-6, "{d} at {}", w[1].0);
        }
        for (t, est) in &ticks {
            assert!((est - (50_000.0 + t)).abs() < 120.0, "at {t}: {est}");
        }
    }

    #[test]
    fn non_finite_inputs_are_ignored() {
        let mut c = playing(Q, 2000.0, 3.0);
        c.observe(f64::NAN, 10.0, false);
        assert!(!c.set_rate(f64::INFINITY, 10.0));
        assert_eq!(c.rate(), 1.0);
        assert_eq!(c.position_ms(100.0), 3100.0);
    }

    #[test]
    fn clamps_to_duration() {
        let mut c = MediaClock::new(0.0, 2000.0, Q);
        c.set_duration(Some(10.0));
        c.set_playing(true, 0.0);
        c.observe(9.9, 0.0, true);
        assert_eq!(c.position_ms(400.0), 10_000.0);
    }

    #[test]
    fn a_wall_clock_going_backwards_holds() {
        let mut c = MediaClock::new(0.0, 2000.0, Q);
        c.set_playing(true, 0.0);
        c.observe(1.0, 1000.0, true);
        assert_eq!(c.position_ms(900.0), 1000.0);
    }

    #[test]
    fn report_age_tracks_the_last_report() {
        let mut c = MediaClock::new(0.0, 2000.0, Q);
        assert_eq!(c.report_age_ms(50.0), None);
        c.observe(1.0, 100.0, false);
        assert_eq!(c.report_age_ms(350.0), Some(250.0));
    }
}
