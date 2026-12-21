//! What a media-player connection (VLC, DeoVR) publishes to the player loop.
//!
//! Each transport owns a task that turns the player's reports into calls on
//! [`SourceState`]; the 100 Hz player loop reads it. Keeping the clock here,
//! behind one mutex, means a report and the seek detection that compares it
//! with the running estimate happen atomically.

use serde::Serialize;
use std::sync::OnceLock;
use std::time::Instant;

use super::clock::MediaClock;

/// A report this far (media ms) from the running estimate is a seek, not
/// drift. Above DeoVR's ~1 s report cadence so ordinary jitter on that
/// transport never reads as a seek.
pub const SEEK_THRESHOLD_MS: f64 = 1500.0;

/// Monotonic milliseconds since process start.
pub fn now_ms() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkState {
    Off,
    Connecting,
    Connected,
    Error,
}

/// One position report, already decoded from the transport's format.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// Media path or name as the player gave it.
    pub media: String,
    pub playing: bool,
    pub position_s: f64,
    pub duration_s: Option<f64>,
    pub rate: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct SourceState {
    pub link: LinkState,
    pub detail: Option<String>,
    pub media: Option<String>,
    pub clock: MediaClock,
    /// Bumped when the media changes (including to/from nothing).
    pub media_epoch: u64,
    /// Bumped on a detected seek within the same media.
    pub seek_epoch: u64,
}

impl SourceState {
    pub fn new(now: f64, max_extrapolation_ms: f64) -> Self {
        Self {
            link: LinkState::Off,
            detail: None,
            media: None,
            clock: MediaClock::new(now, max_extrapolation_ms),
            media_epoch: 0,
            seek_epoch: 0,
        }
    }

    pub fn set_link(&mut self, link: LinkState, detail: Option<String>) {
        self.link = link;
        self.detail = detail;
    }

    /// The player says nothing is loaded.
    pub fn reset_media(&mut self, now: f64) {
        if self.media.is_some() {
            self.media = None;
            self.media_epoch += 1;
        }
        self.clock.set_playing(false, now);
    }

    pub fn apply(&mut self, r: &Report, now: f64) {
        let same_media = self.media.as_deref() == Some(r.media.as_str());
        if !same_media {
            self.media = Some(r.media.clone());
            self.media_epoch += 1;
            let cap = self.clock_cap();
            self.clock = MediaClock::new(now, cap);
        } else if self.clock.report_age_ms(now).is_some() {
            let estimate = self.clock.position_ms(now);
            if (r.position_s * 1000.0 - estimate).abs() > SEEK_THRESHOLD_MS {
                self.seek_epoch += 1;
            }
        }
        if let Some(rate) = r.rate {
            if rate > 0.0 {
                self.clock.set_rate(rate, now);
            }
        }
        if r.duration_s.is_some() {
            self.clock.set_duration(r.duration_s);
        }
        // Order matters: set_playing re-anchors on the estimate, so it runs
        // before the report or the report would be overwritten.
        self.clock.set_playing(r.playing, now);
        self.clock.report_position(r.position_s, now);
    }

    fn clock_cap(&self) -> f64 {
        self.clock.max_extrapolation_ms()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(media: &str, pos: f64, playing: bool) -> Report {
        Report { media: media.into(), playing, position_s: pos, duration_s: Some(600.0), rate: Some(1.0) }
    }

    #[test]
    fn media_change_bumps_media_epoch_and_resets_clock() {
        let mut s = SourceState::new(0.0, 500.0);
        s.apply(&report("a.mp4", 100.0, true), 0.0);
        assert_eq!(s.media_epoch, 1);
        s.apply(&report("b.mp4", 3.0, true), 100.0);
        assert_eq!(s.media_epoch, 2);
        assert_eq!(s.seek_epoch, 0, "a media change is not a seek");
        assert_eq!(s.clock.position_ms(100.0), 3000.0);
        assert_eq!(s.clock_cap(), 500.0, "new clock keeps the configured cap");
    }

    #[test]
    fn a_jump_is_a_seek_but_steady_reports_are_not() {
        let mut s = SourceState::new(0.0, 500.0);
        s.apply(&report("a.mp4", 10.0, true), 0.0);
        for k in 1..20 {
            let t = k as f64 * 200.0;
            s.apply(&report("a.mp4", 10.0 + t / 1000.0 + 0.03, true), t);
        }
        assert_eq!(s.seek_epoch, 0);
        s.apply(&report("a.mp4", 120.0, true), 4000.0);
        assert_eq!(s.seek_epoch, 1);
        s.apply(&report("a.mp4", 5.0, true), 4200.0);
        assert_eq!(s.seek_epoch, 2, "backwards counts too");
    }

    #[test]
    fn reset_media_stops_the_clock() {
        let mut s = SourceState::new(0.0, 500.0);
        s.apply(&report("a.mp4", 10.0, true), 0.0);
        s.reset_media(100.0);
        assert!(s.media.is_none());
        assert!(!s.clock.playing());
        assert_eq!(s.media_epoch, 2);
    }
}
