//! Media clock: an estimate of the player's position between reports.
//!
//! Port of the clock in coyote-socket-web `scriptInput.svelte.ts`. Each
//! report from the player sets an *anchor* (position + the wall time it
//! arrived); between reports the estimate advances on the wall clock, scaled
//! by the playback rate. Properties, each pinned by a test:
//!
//! - **Re-anchor on every report.** A seek is just a report far from the
//!   estimate; nothing here assumes time moves forwards.
//! - **Extrapolation is capped** (in media ms, applied after the rate) so a
//!   player that stops reporting cannot run the script on for ever. Past the
//!   cap the estimate holds; past the stale window the player loop stops
//!   driving altogether (see `player.rs`).
//! - **Pause freezes** exactly where the estimate had reached, and resuming
//!   does not replay the paused interval.
//! - **Rate changes re-anchor first**, so time already banked at the old rate
//!   is not recomputed at the new one.
//!
//! All methods take `now_ms` explicitly (a monotonic millisecond clock), so
//! the tests drive time by hand.

pub const MIN_RATE: f64 = 0.0625;
pub const MAX_RATE: f64 = 16.0;

#[derive(Debug, Clone)]
pub struct MediaClock {
    anchor_pos_ms: f64,
    anchor_at_ms: f64,
    rate: f64,
    playing: bool,
    duration_ms: Option<f64>,
    max_extrapolation_ms: f64,
    last_report_at_ms: Option<f64>,
}

impl MediaClock {
    pub fn new(now_ms: f64, max_extrapolation_ms: f64) -> Self {
        Self {
            anchor_pos_ms: 0.0,
            anchor_at_ms: now_ms,
            rate: 1.0,
            playing: false,
            duration_ms: None,
            max_extrapolation_ms: max_extrapolation_ms.max(0.0),
            last_report_at_ms: None,
        }
    }

    /// Report the player's position in seconds and re-anchor. Non-finite
    /// values are ignored rather than allowed to poison the estimate.
    pub fn report_position(&mut self, seconds: f64, now_ms: f64) {
        if !seconds.is_finite() {
            return;
        }
        self.anchor_pos_ms = self.clamp_to_duration((seconds * 1000.0).max(0.0));
        self.anchor_at_ms = now_ms;
        self.last_report_at_ms = Some(now_ms);
    }

    /// Start or stop advancing. Re-anchors on the current estimate first.
    pub fn set_playing(&mut self, playing: bool, now_ms: f64) {
        if playing == self.playing {
            return;
        }
        self.anchor_pos_ms = self.position_ms(now_ms);
        self.anchor_at_ms = now_ms;
        self.playing = playing;
    }

    pub fn set_rate(&mut self, rate: f64, now_ms: f64) {
        if !rate.is_finite() {
            return;
        }
        let clamped = rate.clamp(MIN_RATE, MAX_RATE);
        if clamped == self.rate {
            return;
        }
        self.anchor_pos_ms = self.position_ms(now_ms);
        self.anchor_at_ms = now_ms;
        self.rate = clamped;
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
        // The cap is on *media* time: computed after the rate, not before.
        let advance = (elapsed * self.rate).min(self.max_extrapolation_ms);
        self.clamp_to_duration(self.anchor_pos_ms + advance)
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

    fn clock() -> MediaClock {
        MediaClock::new(0.0, 500.0)
    }

    #[test]
    fn extrapolates_from_the_last_report_while_playing() {
        let mut c = clock();
        c.set_playing(true, 0.0);
        c.report_position(10.0, 1000.0);
        assert_eq!(c.position_ms(1000.0), 10_000.0);
        assert_eq!(c.position_ms(1200.0), 10_200.0);
    }

    #[test]
    fn extrapolation_is_capped_after_the_last_report() {
        let mut c = clock();
        c.set_playing(true, 0.0);
        c.report_position(10.0, 1000.0);
        assert_eq!(c.position_ms(1500.0), 10_500.0);
        assert_eq!(c.position_ms(5000.0), 10_500.0, "holds at the cap, never runs on");
        assert_eq!(c.position_ms(1_000_000.0), 10_500.0);
    }

    #[test]
    fn the_cap_is_in_media_time_so_rate_cannot_multiply_through_it() {
        let mut c = clock();
        c.set_playing(true, 0.0);
        c.set_rate(4.0, 0.0);
        c.report_position(0.0, 0.0);
        assert_eq!(c.position_ms(100.0), 400.0);
        assert_eq!(c.position_ms(200.0), 500.0, "4x for 200 ms = 800 media ms, capped at 500");
    }

    #[test]
    fn pause_freezes_and_resume_does_not_replay_the_pause() {
        let mut c = clock();
        c.set_playing(true, 0.0);
        c.report_position(10.0, 0.0);
        c.set_playing(false, 200.0);
        assert_eq!(c.position_ms(200.0), 10_200.0);
        assert_eq!(c.position_ms(9_000.0), 10_200.0, "paused: frozen");
        c.set_playing(true, 9_000.0);
        assert_eq!(c.position_ms(9_100.0), 10_300.0, "resumes from where it froze");
    }

    #[test]
    fn rate_scales_and_rate_change_reanchors() {
        let mut c = MediaClock::new(0.0, 10_000.0);
        c.set_playing(true, 0.0);
        c.report_position(0.0, 0.0);
        c.set_rate(2.0, 0.0);
        assert_eq!(c.position_ms(100.0), 200.0);
        c.set_rate(0.5, 100.0);
        // 200 ms banked at 2x stays banked; the next 100 ms count at 0.5x.
        assert_eq!(c.position_ms(200.0), 250.0);
    }

    #[test]
    fn every_report_reanchors_including_backwards_seeks() {
        let mut c = clock();
        c.set_playing(true, 0.0);
        c.report_position(100.0, 0.0);
        assert_eq!(c.position_ms(100.0), 100_100.0);
        c.report_position(5.0, 100.0);
        assert_eq!(c.position_ms(100.0), 5_000.0);
        assert_eq!(c.position_ms(300.0), 5_200.0);
    }

    #[test]
    fn re_anchoring_resets_the_cap_window() {
        let mut c = clock();
        c.set_playing(true, 0.0);
        c.report_position(0.0, 0.0);
        assert_eq!(c.position_ms(2000.0), 500.0);
        c.report_position(2.0, 2000.0);
        assert_eq!(c.position_ms(2300.0), 2300.0);
    }

    #[test]
    fn non_finite_inputs_are_ignored() {
        let mut c = clock();
        c.set_playing(true, 0.0);
        c.report_position(3.0, 0.0);
        c.report_position(f64::NAN, 10.0);
        c.set_rate(f64::INFINITY, 10.0);
        assert_eq!(c.rate(), 1.0);
        assert_eq!(c.position_ms(100.0), 3100.0);
    }

    #[test]
    fn clamps_to_duration() {
        let mut c = clock();
        c.set_duration(Some(10.0));
        c.set_playing(true, 0.0);
        c.report_position(9.9, 0.0);
        assert_eq!(c.position_ms(400.0), 10_000.0);
    }

    #[test]
    fn a_wall_clock_going_backwards_holds() {
        let mut c = clock();
        c.set_playing(true, 0.0);
        c.report_position(1.0, 1000.0);
        assert_eq!(c.position_ms(900.0), 1000.0);
    }

    #[test]
    fn report_age_tracks_the_last_report() {
        let mut c = clock();
        assert_eq!(c.report_age_ms(50.0), None);
        c.report_position(1.0, 100.0);
        assert_eq!(c.report_age_ms(350.0), Some(250.0));
    }
}
