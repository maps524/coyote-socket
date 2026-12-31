//! Processing Engine Module
//!
//! Handles T-Code command processing and intensity management.
//! Extracted from websocket.rs to support multiple input sources (WebSocket, Serial).

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::RwLock;

// Import types from modulation module (single source of truth)
use crate::input_bus::InputBus;
use crate::modulation::{
    resolve_link, ChannelConfig, ChannelLinkRuntime, NoInputBehavior, ParameterSourceType,
    ResolvedSample,
};

lazy_static::lazy_static! {
    static ref TCODE_REGEX: Regex = Regex::new(r"(?:([LRVAD])(\d)([^\s]*))+").unwrap();
    static ref POSITION_REGEX: Regex = Regex::new(r"^(\d+)(?:I|$)").unwrap();
    static ref INTERVAL_REGEX: Regex = Regex::new(r"I(\d+)").unwrap();
}

// ============================================================================
// Processing Engine Type
// ============================================================================

/// Processing engine type - determines how input is processed.
///
/// The pre-refactor `V1` (queue-based ramping) variant is gone; saved
/// presets that referenced it deserialize to `V2Balanced` via the
/// `deserialize_with` wrapper below. See `docs/plans/pipeline-refactor.md`
/// Step 4.5 for the rationale (V1 was structurally misaligned with the
/// sample-driven pipeline and known-inaccurate).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ProcessingEngineType {
    /// State-based with smooth (averaging) downsampling
    V2Smooth,
    /// State-based with balanced (linear interpolation) downsampling.
    /// Default — V1's substitute for migrated presets.
    #[default]
    V2Balanced,
    /// State-based with detailed (peak-preserving) downsampling
    V2Detailed,
    /// State-based with dynamic (oscillation-preserving) downsampling
    V2Dynamic,
    /// Like V2Dynamic for waveform shape, but adds a rolling 200ms peak-hold
    /// on the master channel intensity. Sustains felt intensity through fast
    /// input zero-crossings instead of letting the master volume dip when a
    /// packet's max ages out. Best for rapid pole-flicking input where
    /// V2Dynamic's per-packet master gate makes oscillation feel weak.
    V2Sustained,
    /// Lookahead-based with 1s buffer for smooth ramps
    V3Predictive,
}

impl<'de> Deserialize<'de> for ProcessingEngineType {
    /// String-based deserialize that falls back to the default on any
    /// unknown variant. Catches the legacy `"v1"` and any future renames
    /// without crashing settings load.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(Self::from_str(&s))
    }
}

impl ProcessingEngineType {
    pub fn from_str(s: &str) -> Self {
        match s {
            "v2-smooth" => Self::V2Smooth,
            "v2-balanced" => Self::V2Balanced,
            "v2-detailed" => Self::V2Detailed,
            "v2-dynamic" => Self::V2Dynamic,
            "v2-sustained" => Self::V2Sustained,
            "v3-predictive" => Self::V3Predictive,
            // Includes legacy "v1" and any unknown future-removed variants.
            _ => Self::default(),
        }
    }

    /// Inverse of `from_str` — kebab-case wire string for this variant.
    /// Same set of strings the Tauri commands accept on the way in.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::V2Smooth => "v2-smooth",
            Self::V2Balanced => "v2-balanced",
            Self::V2Detailed => "v2-detailed",
            Self::V2Dynamic => "v2-dynamic",
            Self::V2Sustained => "v2-sustained",
            Self::V3Predictive => "v3-predictive",
        }
    }
}

/// Which algorithm fills empty buckets in peak-preserving downsampling.
/// Orthogonal to `ProcessingEngineType`; only affects the `V2Detailed` engine.
/// Exposed alongside the Engine dropdown so users can A/B the behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PeakFillStrategy {
    /// v1 (original): empty buckets inherit the previous bucket, then
    /// `last_value`. Preserves prior presets' feel.
    Legacy,
    /// v2 (new default): empty buckets inherit the next non-empty bucket
    /// (forward-fill). Better peak preservation under sparse input.
    #[default]
    Forward,
}

impl PeakFillStrategy {
    pub fn from_str(s: &str) -> Self {
        match s {
            "legacy" | "v1" => Self::Legacy,
            "forward" | "v2" => Self::Forward,
            _ => Self::default(),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Forward => "forward",
        }
    }
}

// ============================================================================
// T-Code Parsing
// ============================================================================

/// Parsed T-Code command
#[derive(Debug, Clone, Serialize)]
pub struct TCodeCommand {
    pub axis: String,
    pub value: f64,               // Normalized 0.0-1.0
    pub interval_ms: Option<u32>, // Ramp time in ms
    pub received_at: u64,         // Timestamp when received
}

/// Parse T-Code string into commands
pub fn parse_tcode(input: &str) -> Vec<TCodeCommand> {
    let mut commands = Vec::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;

    // Match patterns like L0500, R2750I1000, etc.
    for cap in TCODE_REGEX.captures_iter(input) {
        if let (Some(axis_type), Some(axis_num), Some(value_str)) =
            (cap.get(1), cap.get(2), cap.get(3))
        {
            let axis = format!("{}{}", axis_type.as_str(), axis_num.as_str());
            let value_part = value_str.as_str();

            // Extract position value
            if let Some(pos_cap) = POSITION_REGEX.captures(value_part) {
                if let Some(pos_match) = pos_cap.get(1) {
                    let pos_str = pos_match.as_str();
                    if let Ok(pos_val) = pos_str.parse::<u32>() {
                        // Normalize based on digit count (e.g., 500 out of 1000 = 0.5)
                        // Direct mapping: L00000 = 0% (off), L09999 = 100% (max)
                        let max_val = 10u32.pow(pos_str.len() as u32);
                        let normalized = pos_val as f64 / max_val as f64;

                        // Extract interval if present
                        let interval_ms = INTERVAL_REGEX
                            .captures(value_part)
                            .and_then(|c| c.get(1))
                            .and_then(|m| m.as_str().parse::<u32>().ok());

                        commands.push(TCodeCommand {
                            axis,
                            value: normalized.clamp(0.0, 1.0),
                            interval_ms,
                            received_at: now,
                        });
                    }
                }
            }
        }
    }

    commands
}

// ============================================================================
// V2 Channel State (Interpolation-based)
// ============================================================================

/// V2 Channel state using interpolation instead of queues
#[derive(Debug, Clone)]
pub struct V2ChannelState {
    /// Current intensity value (0-200)
    pub current_value: u8,
    /// Target intensity value (0-200)
    pub target_value: u8,
    /// Value when ramp started
    pub ramp_start_value: u8,
    /// Timestamp when ramp started (ms)
    pub ramp_start_time: u64,
    /// Timestamp when ramp should complete (ms)
    pub ramp_end_time: u64,
}

impl Default for V2ChannelState {
    fn default() -> Self {
        Self {
            current_value: 0,
            target_value: 0,
            ramp_start_value: 0,
            ramp_start_time: 0,
            ramp_end_time: 0,
        }
    }
}

impl V2ChannelState {
    /// Set a new target value with optional ramp duration
    pub fn set_target(&mut self, target: u8, duration_ms: u32, timestamp: u64) {
        let clamped_target = target.min(200);

        // Get current interpolated value as the new start point
        self.ramp_start_value = self.get_value_at(timestamp);
        self.target_value = clamped_target;
        self.ramp_start_time = timestamp;
        self.ramp_end_time = timestamp + duration_ms as u64;

        // Update current value for instant commands
        if duration_ms == 0 {
            self.current_value = clamped_target;
        }
    }

    /// Get the interpolated value at a specific timestamp
    pub fn get_value_at(&self, timestamp: u64) -> u8 {
        // If ramp is complete, return target
        if timestamp >= self.ramp_end_time {
            return self.target_value;
        }

        // If before ramp started
        if timestamp <= self.ramp_start_time {
            return self.ramp_start_value;
        }

        // Linear interpolation
        let total_duration = self.ramp_end_time - self.ramp_start_time;
        if total_duration == 0 {
            return self.target_value;
        }

        let elapsed = timestamp - self.ramp_start_time;
        let progress = (elapsed as f64) / (total_duration as f64);
        let progress = progress.min(1.0);

        let start = self.ramp_start_value as f64;
        let end = self.target_value as f64;
        let interpolated = start + progress * (end - start);

        interpolated.round().clamp(0.0, 200.0) as u8
    }

    /// True while a ramp with a non-zero duration still has interpolation
    /// left to do at `timestamp`.
    ///
    /// Instant commands — every T-Code command without an `I<ms>` suffix —
    /// go through `set_target(.., 0, ts)`, which leaves
    /// `ramp_end_time == ramp_start_time`. Those can never report as
    /// ramping, and neither can `Default` or a post-`reset` state. That is
    /// what lets `Channel::next_raw_values` consult this without changing
    /// the dispatch for any un-ramped input.
    pub fn is_ramping_at(&self, timestamp: u64) -> bool {
        self.ramp_end_time > self.ramp_start_time && timestamp < self.ramp_end_time
    }

    /// Generate 4 values for the next 100ms window
    pub fn get_next_four_values(&self, window_start: u64) -> [u8; 4] {
        [
            self.get_value_at(window_start),
            self.get_value_at(window_start + 25),
            self.get_value_at(window_start + 50),
            self.get_value_at(window_start + 75),
        ]
    }

    /// Reset to zero
    pub fn reset(&mut self) {
        let now = current_time_ms();
        self.current_value = 0;
        self.target_value = 0;
        self.ramp_start_value = 0;
        self.ramp_start_time = now;
        self.ramp_end_time = now;
    }
}

// ============================================================================
// V3 Channel State (Predictive/Lookahead-based)
// ============================================================================

/// A buffered command with timing info for V3 predictive processing
#[derive(Debug, Clone, Copy)]
pub struct BufferedCommand {
    /// When this command was received (real time)
    pub received_at: u64,
    /// When this command should take effect (playback time)
    pub effective_at: u64,
    /// Target position (0-200)
    pub position: u8,
}

/// A critical point (peak or valley) in the signal
#[derive(Debug, Clone, Copy)]
struct CriticalPoint {
    /// When this critical point occurs
    time: u64,
    /// Position at this point (0-200)
    position: u8,
    /// True if this is a peak (local maximum), false if valley (local minimum)
    #[allow(dead_code)]
    is_peak: bool,
}

/// V3 Predictive channel state - buffers commands for lookahead interpolation
///
/// The key insight is that MFP sends instant positions without ramp durations.
/// By buffering commands and treating them as "effective 1s from now", we can
/// look ahead and generate smooth ramps between positions instead of square waves.
#[derive(Debug, Clone)]
pub struct V3ChannelState {
    /// Buffered commands sorted by effective time
    command_buffer: VecDeque<BufferedCommand>,
    /// Current position (0-200) - tracks what we last output. `pub` so the
    /// UI display path can show V3's tick-resolved value rather than V2's
    /// raw target.
    pub current_position: u8,
    /// How far ahead commands arrive (ms) - default 1000ms
    lookahead_ms: u64,
    /// How long to keep commands in buffer (ms) - default 2000ms
    buffer_retention_ms: u64,
}

impl Default for V3ChannelState {
    fn default() -> Self {
        Self {
            command_buffer: VecDeque::with_capacity(100),
            current_position: 0,
            lookahead_ms: 1000,        // Commands take effect 1s after arrival
            buffer_retention_ms: 2000, // Keep 2s of command history
        }
    }
}

impl V3ChannelState {
    /// Buffer a new command
    ///
    /// Commands are buffered with an effective time = received_at + lookahead_ms.
    /// This allows us to know where we're going BEFORE we need to output.
    pub fn buffer_command(&mut self, position: u8, received_at: u64) {
        let effective_at = received_at + self.lookahead_ms;

        let cmd = BufferedCommand {
            received_at,
            effective_at,
            position: position.min(200),
        };

        // Insert in sorted order by effective time
        let insert_pos = self
            .command_buffer
            .iter()
            .position(|c| c.effective_at > effective_at)
            .unwrap_or(self.command_buffer.len());

        self.command_buffer.insert(insert_pos, cmd);

        // Prune old commands
        self.prune_buffer(received_at);
    }

    /// Remove old commands from buffer
    fn prune_buffer(&mut self, now: u64) {
        let cutoff = now.saturating_sub(self.buffer_retention_ms);
        while let Some(front) = self.command_buffer.front() {
            if front.received_at < cutoff {
                self.command_buffer.pop_front();
            } else {
                break;
            }
        }
    }

    /// Generate 4 values for the next 100ms window using peak-aware lookahead
    ///
    /// This algorithm looks at a wider window to identify peaks and valleys,
    /// then intelligently assigns the 4 output slots to preserve these critical points.
    pub fn get_next_four_values(&mut self, window_start: u64) -> [u8; 4] {
        let window_end = window_start + 100;

        // Look at a wider analysis window to understand the signal shape
        // Include 100ms before (for context) and 150ms after (for lookahead)
        let analysis_start = window_start.saturating_sub(100);
        let analysis_end = window_start + 250;

        // Get all commands in the analysis window, sorted by effective time
        let commands: Vec<_> = self
            .command_buffer
            .iter()
            .filter(|c| c.effective_at >= analysis_start && c.effective_at <= analysis_end)
            .cloned()
            .collect();

        // If no commands, hold current position
        if commands.is_empty() {
            return [
                self.current_position,
                self.current_position,
                self.current_position,
                self.current_position,
            ];
        }

        // Find critical points (peaks and valleys where direction changes)
        let critical_points = self.find_critical_points(&commands, window_start);

        // Generate output for each 25ms slot
        let mut result = [0u8; 4];
        let slot_times = [
            window_start,
            window_start + 25,
            window_start + 50,
            window_start + 75,
        ];

        // For each slot, find the best value
        for (slot, &slot_time) in slot_times.iter().enumerate() {
            let slot_center = slot_time + 12; // Center of the 25ms slot

            // Check if any critical point should be captured by this slot
            // A critical point "belongs" to a slot if it's the closest slot to that point
            let captured_critical = critical_points.iter().find(|cp| {
                // Critical point is within our output window
                if cp.time < window_start || cp.time >= window_end {
                    return false;
                }
                // This slot is the best match for this critical point
                let slot_for_cp = ((cp.time - window_start) / 25).min(3) as usize;
                slot_for_cp == slot
            });

            if let Some(cp) = captured_critical {
                // This slot captures a critical point - use its value
                result[slot] = cp.position;
            } else {
                // Interpolate based on surrounding critical points
                result[slot] = self.interpolate_at_time(&critical_points, &commands, slot_center);
            }
        }

        // Update state
        self.current_position = result[3];

        result
    }

    /// Find critical points (peaks and valleys) in the command sequence
    fn find_critical_points(
        &self,
        commands: &[BufferedCommand],
        window_start: u64,
    ) -> Vec<CriticalPoint> {
        let mut critical_points = Vec::new();

        if commands.len() < 2 {
            // With 0 or 1 commands, just return the command as a critical point
            if let Some(cmd) = commands.first() {
                critical_points.push(CriticalPoint {
                    time: cmd.effective_at,
                    position: cmd.position,
                    is_peak: true, // Doesn't matter for single point
                });
            }
            return critical_points;
        }

        // Add the starting position as a reference point
        let start_pos = self.find_position_at(window_start);
        critical_points.push(CriticalPoint {
            time: window_start,
            position: start_pos,
            is_peak: false,
        });

        // Find direction changes
        let mut prev_direction: Option<i16> = None;

        for i in 0..commands.len() {
            let curr = &commands[i];

            // Determine direction from previous point
            let prev_pos = if i == 0 {
                start_pos
            } else {
                commands[i - 1].position
            };

            let direction = (curr.position as i16) - (prev_pos as i16);

            if let Some(prev_dir) = prev_direction {
                // Check for direction change (peak or valley)
                if (prev_dir > 0 && direction < 0) || (prev_dir < 0 && direction > 0) {
                    // The previous point was a critical point
                    if i > 0 {
                        let prev_cmd = &commands[i - 1];
                        critical_points.push(CriticalPoint {
                            time: prev_cmd.effective_at,
                            position: prev_cmd.position,
                            is_peak: prev_dir > 0,
                        });
                    }
                }
            }

            if direction != 0 {
                prev_direction = Some(direction);
            }
        }

        // Add the last command as a reference point
        if let Some(last) = commands.last() {
            critical_points.push(CriticalPoint {
                time: last.effective_at,
                position: last.position,
                is_peak: false,
            });
        }

        critical_points
    }

    /// Interpolate position at a specific time using critical points
    fn interpolate_at_time(
        &self,
        critical_points: &[CriticalPoint],
        commands: &[BufferedCommand],
        time: u64,
    ) -> u8 {
        // Find the critical points before and after this time
        let mut before: Option<&CriticalPoint> = None;
        let mut after: Option<&CriticalPoint> = None;

        for cp in critical_points {
            if cp.time <= time {
                before = Some(cp);
            } else if after.is_none() {
                after = Some(cp);
                break;
            }
        }

        match (before, after) {
            (Some(b), Some(a)) => {
                // Interpolate between the two points
                let duration = (a.time - b.time) as f64;
                if duration <= 0.0 {
                    return a.position;
                }
                let elapsed = (time - b.time) as f64;
                let progress = (elapsed / duration).clamp(0.0, 1.0);
                let interpolated =
                    b.position as f64 + progress * (a.position as f64 - b.position as f64);
                interpolated.round().clamp(0.0, 200.0) as u8
            }
            (Some(b), None) => b.position,
            (None, Some(a)) => a.position,
            (None, None) => {
                // Fallback to commands directly
                commands
                    .last()
                    .map(|c| c.position)
                    .unwrap_or(self.current_position)
            }
        }
    }

    /// Find the position that should be active at a given timestamp
    fn find_position_at(&self, timestamp: u64) -> u8 {
        // Find the last command with effective_at <= timestamp
        let mut position = self.current_position;

        for cmd in self.command_buffer.iter().rev() {
            if cmd.effective_at <= timestamp {
                position = cmd.position;
                break;
            }
        }

        position
    }

    /// Reset to zero
    pub fn reset(&mut self) {
        self.command_buffer.clear();
        self.current_position = 0;
    }

    #[cfg(test)]
    pub fn buffer_size(&self) -> usize {
        self.command_buffer.len()
    }
}

// ============================================================================
// V2 Downsampler
// ============================================================================

/// A timestamped sample
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub timestamp: u64,
    pub value: u8,
}

/// Downsampler for handling high-rate input
#[derive(Debug)]
pub struct Downsampler {
    samples: VecDeque<Sample>,
    last_value: u8,
    buffer_duration_ms: u64,
}

impl Default for Downsampler {
    fn default() -> Self {
        Self {
            samples: VecDeque::new(),
            last_value: 0,
            buffer_duration_ms: 200, // Keep 200ms of history
        }
    }
}

impl Downsampler {
    /// Add a sample to the buffer
    pub fn add_sample(&mut self, value: u8, timestamp: u64) {
        self.samples.push_back(Sample { timestamp, value });
        self.last_value = value;
        self.prune(timestamp);
    }

    /// Remove old samples from the buffer
    fn prune(&mut self, current_time: u64) {
        let cutoff = current_time.saturating_sub(self.buffer_duration_ms);
        while let Some(sample) = self.samples.front() {
            if sample.timestamp < cutoff {
                self.samples.pop_front();
            } else {
                break;
            }
        }
    }

    /// Check if we have samples in a given time window
    pub fn has_samples_in_window(&self, start_time: u64, end_time: u64) -> bool {
        self.samples
            .iter()
            .any(|s| s.timestamp >= start_time && s.timestamp < end_time)
    }

    /// Downsample to 4 values using smooth (averaging) algorithm
    pub fn downsample_smooth(&self, window_start: u64, window_end: u64) -> [u8; 4] {
        let window_samples: Vec<_> = self
            .samples
            .iter()
            .filter(|s| s.timestamp >= window_start && s.timestamp < window_end)
            .copied()
            .collect();

        if window_samples.is_empty() {
            return [self.last_value; 4];
        }

        if window_samples.len() == 1 {
            return [window_samples[0].value; 4];
        }

        let bucket_duration = (window_end - window_start) / 4;
        let mut result = [0u8; 4];

        for i in 0..4 {
            let bucket_start = window_start + i as u64 * bucket_duration;
            let bucket_end = bucket_start + bucket_duration;

            let bucket_samples: Vec<_> = window_samples
                .iter()
                .filter(|s| s.timestamp >= bucket_start && s.timestamp < bucket_end)
                .collect();

            if bucket_samples.is_empty() {
                // Use previous bucket's value or last known
                result[i] = if i > 0 {
                    result[i - 1]
                } else {
                    self.last_value
                };
            } else {
                // Average all samples in bucket
                let sum: u32 = bucket_samples.iter().map(|s| s.value as u32).sum();
                result[i] = (sum / bucket_samples.len() as u32) as u8;
            }
        }

        result
    }

    /// Downsample to 4 values using balanced (linear interpolation) algorithm
    pub fn downsample_balanced(&self, window_start: u64, window_end: u64) -> [u8; 4] {
        let mut window_samples: Vec<_> = self
            .samples
            .iter()
            .filter(|s| s.timestamp >= window_start && s.timestamp < window_end)
            .copied()
            .collect();

        if window_samples.is_empty() {
            return [self.last_value; 4];
        }

        if window_samples.len() == 1 {
            return [window_samples[0].value; 4];
        }

        // Sort by timestamp
        window_samples.sort_by_key(|s| s.timestamp);

        let bucket_duration = (window_end - window_start) / 4;
        let mut result = [0u8; 4];

        for i in 0..4 {
            let target_time = window_start + i as u64 * bucket_duration + bucket_duration / 2;
            result[i] = self.interpolate_at(&window_samples, target_time);
        }

        result
    }

    /// Peak-preserving downsample (v1 = legacy cascade back-fill).
    ///
    /// Original behavior: empty buckets inherit the previous bucket's value
    /// (or `self.last_value` for the first bucket). This weakens peak-preservation
    /// when sample density is sparse — leading buckets can drag window MAX down.
    /// Kept as a selectable variant so existing presets retain their feel.
    pub fn downsample_detailed_v1(&self, window_start: u64, window_end: u64) -> [u8; 4] {
        let window_samples: Vec<_> = self
            .samples
            .iter()
            .filter(|s| s.timestamp >= window_start && s.timestamp < window_end)
            .copied()
            .collect();

        if window_samples.is_empty() {
            return [self.last_value; 4];
        }

        if window_samples.len() == 1 {
            return [window_samples[0].value; 4];
        }

        let bucket_duration = (window_end - window_start) / 4;
        let mut result = [0u8; 4];

        for i in 0..4 {
            let bucket_start = window_start + i as u64 * bucket_duration;
            let bucket_end = bucket_start + bucket_duration;

            let bucket_samples: Vec<_> = window_samples
                .iter()
                .filter(|s| s.timestamp >= bucket_start && s.timestamp < bucket_end)
                .collect();

            if bucket_samples.is_empty() {
                result[i] = if i > 0 {
                    result[i - 1]
                } else {
                    self.last_value
                };
            } else {
                result[i] = bucket_samples.iter().map(|s| s.value).max().unwrap_or(0);
            }
        }

        result
    }

    /// Peak-preserving downsample (v2 = forward-fill).
    ///
    /// Empty buckets inherit the NEXT non-empty bucket's MAX (preferred —
    /// reflects where the signal is heading). Trailing empty buckets fall back
    /// to the previous filled bucket, then `self.last_value` as last resort.
    /// Preserves peaks better than v1 under sparse input.
    pub fn downsample_detailed_v2(&self, window_start: u64, window_end: u64) -> [u8; 4] {
        let window_samples: Vec<_> = self
            .samples
            .iter()
            .filter(|s| s.timestamp >= window_start && s.timestamp < window_end)
            .copied()
            .collect();

        if window_samples.is_empty() {
            return [self.last_value; 4];
        }

        if window_samples.len() == 1 {
            return [window_samples[0].value; 4];
        }

        let bucket_duration = (window_end - window_start) / 4;

        let mut buckets: [Option<u8>; 4] = [None; 4];
        for i in 0..4 {
            let bucket_start = window_start + i as u64 * bucket_duration;
            let bucket_end = bucket_start + bucket_duration;
            buckets[i] = window_samples
                .iter()
                .filter(|s| s.timestamp >= bucket_start && s.timestamp < bucket_end)
                .map(|s| s.value)
                .max();
        }

        let mut result = [0u8; 4];
        for i in 0..4 {
            result[i] = match buckets[i] {
                Some(v) => v,
                None => {
                    let forward = buckets[i + 1..].iter().find_map(|b| *b);
                    forward
                        .or_else(|| if i > 0 { Some(result[i - 1]) } else { None })
                        .unwrap_or(self.last_value)
                }
            };
        }

        result
    }

    /// Peak-preserving downsample dispatch. Picks between v1 (legacy) and v2
    /// (forward-fill) based on the configured `PeakFillStrategy`.
    pub fn downsample_detailed(
        &self,
        window_start: u64,
        window_end: u64,
        strategy: PeakFillStrategy,
    ) -> [u8; 4] {
        match strategy {
            PeakFillStrategy::Legacy => self.downsample_detailed_v1(window_start, window_end),
            PeakFillStrategy::Forward => self.downsample_detailed_v2(window_start, window_end),
        }
    }

    /// Linear interpolation at a specific timestamp
    fn interpolate_at(&self, sorted_samples: &[Sample], target_time: u64) -> u8 {
        if sorted_samples.is_empty() {
            return self.last_value;
        }

        if sorted_samples.len() == 1 {
            return sorted_samples[0].value;
        }

        // Find surrounding samples
        let mut before = sorted_samples[0];
        let mut after = sorted_samples[sorted_samples.len() - 1];

        for i in 0..sorted_samples.len() - 1 {
            if sorted_samples[i].timestamp <= target_time
                && sorted_samples[i + 1].timestamp >= target_time
            {
                before = sorted_samples[i];
                after = sorted_samples[i + 1];
                break;
            }
        }

        // If target is before all samples
        if target_time <= before.timestamp {
            return before.value;
        }

        // If target is after all samples
        if target_time >= after.timestamp {
            return after.value;
        }

        // Linear interpolation
        let time_delta = after.timestamp - before.timestamp;
        if time_delta == 0 {
            return before.value;
        }

        let progress = (target_time - before.timestamp) as f64 / time_delta as f64;
        let interpolated =
            before.value as f64 + progress * (after.value as f64 - before.value as f64);

        interpolated.round().clamp(0.0, 200.0) as u8
    }

    /// Downsample to 4 values using dynamic (oscillation-preserving) algorithm
    /// When significant oscillation is detected, outputs alternating min/max to preserve movement
    pub fn downsample_dynamic(&self, window_start: u64, window_end: u64) -> [u8; 4] {
        let window_samples: Vec<_> = self
            .samples
            .iter()
            .filter(|s| s.timestamp >= window_start && s.timestamp < window_end)
            .copied()
            .collect();

        if window_samples.is_empty() {
            return [self.last_value; 4];
        }

        if window_samples.len() == 1 {
            return [window_samples[0].value; 4];
        }

        // Calculate window min/max
        let window_min = window_samples.iter().map(|s| s.value).min().unwrap_or(0);
        let window_max = window_samples.iter().map(|s| s.value).max().unwrap_or(0);
        let range = window_max.saturating_sub(window_min);

        // Threshold: if range is significant (>20% of full scale), preserve oscillation
        const OSCILLATION_THRESHOLD: u8 = 40; // 20% of 200

        if range < OSCILLATION_THRESHOLD {
            // Not enough variation - fall back to detailed (peak-preserving).
            // Dynamic's fallback uses forward-fill unconditionally; its own feel
            // is orthogonal to the V2Detailed v1/v2 variant selector.
            return self.downsample_detailed(window_start, window_end, PeakFillStrategy::Forward);
        }

        // Significant oscillation detected - analyze per-bucket behavior
        let bucket_duration = (window_end - window_start) / 4;
        let mut result = [0u8; 4];

        // Track direction to create alternating pattern
        let midpoint = (window_min as u16 + window_max as u16) / 2;
        let mut expecting_high = (self.last_value as u16) <= midpoint;

        for i in 0..4 {
            let bucket_start = window_start + i as u64 * bucket_duration;
            let bucket_end = bucket_start + bucket_duration;

            let bucket_samples: Vec<_> = window_samples
                .iter()
                .filter(|s| s.timestamp >= bucket_start && s.timestamp < bucket_end)
                .copied()
                .collect();

            if bucket_samples.is_empty() {
                // No samples in bucket - alternate based on expectation
                result[i] = if expecting_high {
                    window_max
                } else {
                    window_min
                };
                expecting_high = !expecting_high;
                continue;
            }

            let bucket_min = bucket_samples.iter().map(|s| s.value).min().unwrap_or(0);
            let bucket_max = bucket_samples.iter().map(|s| s.value).max().unwrap_or(0);
            let bucket_range = bucket_max.saturating_sub(bucket_min);

            if bucket_range > OSCILLATION_THRESHOLD / 2 {
                // This bucket has its own oscillation - check for direction changes
                let first_value = bucket_samples[0].value;
                let last_value = bucket_samples[bucket_samples.len() - 1].value;
                let has_direction_change = self.count_direction_changes(&bucket_samples) > 0;

                if has_direction_change {
                    // Multiple direction changes - output extreme matching expectation
                    result[i] = if expecting_high {
                        bucket_max
                    } else {
                        bucket_min
                    };
                    expecting_high = !expecting_high;
                } else {
                    // Single direction - output based on trend
                    if last_value > first_value {
                        result[i] = bucket_max;
                        expecting_high = false;
                    } else {
                        result[i] = bucket_min;
                        expecting_high = true;
                    }
                }
            } else {
                // Bucket is relatively stable - use value that maintains pattern
                if expecting_high {
                    result[i] = bucket_max;
                    expecting_high = false;
                } else {
                    result[i] = bucket_min;
                    expecting_high = true;
                }
            }
        }

        result
    }

    /// Count direction changes (peaks/valleys) in a sequence of samples
    fn count_direction_changes(&self, samples: &[Sample]) -> usize {
        if samples.len() < 3 {
            return 0;
        }

        let mut changes = 0;
        let mut last_direction: i8 = 0; // 0 = unknown, 1 = rising, -1 = falling

        for i in 1..samples.len() {
            let delta = samples[i].value as i16 - samples[i - 1].value as i16;
            let direction = if delta > 5 {
                1i8
            } else if delta < -5 {
                -1i8
            } else {
                last_direction
            };

            if last_direction != 0 && direction != 0 && direction != last_direction {
                changes += 1;
            }
            if direction != 0 {
                last_direction = direction;
            }
        }

        changes
    }

    /// Clear all samples
    pub fn clear(&mut self) {
        self.samples.clear();
        self.last_value = 0;
    }
}

// ============================================================================
// Output Options
// ============================================================================

/// Output options that affect how channels are linked/processed
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputOptions {
    pub processing_engine: ProcessingEngineType,
    /// Variant for V2Detailed peak-preserving empty-bucket behavior.
    /// Other engines ignore this.
    #[serde(default)]
    pub peak_fill: PeakFillStrategy,
}

impl Default for OutputOptions {
    fn default() -> Self {
        Self {
            processing_engine: ProcessingEngineType::default(),
            peak_fill: PeakFillStrategy::default(),
        }
    }
}

// ============================================================================
// Waveform Data
// ============================================================================

/// Waveform data for a channel (4 intensity values for the 100ms window)
#[derive(Debug, Clone)]
pub struct WaveformData {
    pub intensity: u8,               // Max intensity (0-200)
    pub waveform_intensity: [u8; 4], // Relative intensity (0-100) for each slot
    /// Per-slot engine output BEFORE normalization to relative 0-100. Same
    /// device-units (0-200) scale as `intensity`, before peak-hold + relative
    /// scaling. Kept around purely for diagnostic capture so analyzers can
    /// compute true input→output lag without unwinding the normalization.
    pub raw_values: [u8; 4],
}

impl WaveformData {
    /// Create waveform data from 4 raw intensity values
    pub fn from_values(values: [u8; 4]) -> Self {
        let max_intensity = *values.iter().max().unwrap_or(&0);

        let waveform_intensity = if max_intensity > 0 {
            [
                ((values[0] as f64 / max_intensity as f64) * 100.0).ceil() as u8,
                ((values[1] as f64 / max_intensity as f64) * 100.0).ceil() as u8,
                ((values[2] as f64 / max_intensity as f64) * 100.0).ceil() as u8,
                ((values[3] as f64 / max_intensity as f64) * 100.0).ceil() as u8,
            ]
        } else {
            [100, 100, 100, 100]
        };

        Self {
            intensity: max_intensity,
            waveform_intensity,
            raw_values: values,
        }
    }
}

// ============================================================================
// Channel (per-channel bundle of engine states + config + buttplug state)
// ============================================================================

/// Identifies one of the two output channels. `repr(usize)` lets the enum
/// index directly into `[Channel; 2]` without a match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum ChannelId {
    A = 0,
    B = 1,
}

impl ChannelId {
    pub const ALL: [ChannelId; 2] = [ChannelId::A, ChannelId::B];

    #[allow(dead_code)]
    pub fn from_char(c: char) -> Option<Self> {
        match c {
            'A' | 'a' => Some(ChannelId::A),
            'B' | 'b' => Some(ChannelId::B),
            _ => None,
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "A" | "a" => Some(ChannelId::A),
            "B" | "b" => Some(ChannelId::B),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn as_char(&self) -> char {
        match self {
            ChannelId::A => 'A',
            ChannelId::B => 'B',
        }
    }

    #[cfg(test)]
    pub fn default_axis(&self) -> &'static str {
        match self {
            ChannelId::A => "L0",
            ChannelId::B => "R2",
        }
    }
}

/// Rolling per-channel master-intensity peak tracker for V2Sustained.
///
/// Stores `(timestamp_ms, intensity)` observations and exposes the max
/// over a configurable lookback window. Used to keep the master channel
/// intensity from dipping during fast input swings — the waveform shape
/// keeps oscillating per-slot, but the volume sustains at the recent peak.
#[derive(Debug, Default, Clone)]
pub struct IntensityPeakHold {
    samples: VecDeque<(u64, u8)>,
}

impl IntensityPeakHold {
    pub fn observe(&mut self, now_ms: u64, value: u8) {
        self.samples.push_back((now_ms, value));
        // Generous prune cutoff (1s) — caller picks the actual hold window
        // when reading. Keeps the buffer bounded under sustained input.
        let cutoff = now_ms.saturating_sub(1000);
        while self
            .samples
            .front()
            .map(|(t, _)| *t < cutoff)
            .unwrap_or(false)
        {
            self.samples.pop_front();
        }
    }

    pub fn peak_in_last_ms(&self, now_ms: u64, hold_ms: u64) -> u8 {
        let cutoff = now_ms.saturating_sub(hold_ms);
        self.samples
            .iter()
            .filter(|(t, _)| *t >= cutoff)
            .map(|(_, v)| *v)
            .max()
            .unwrap_or(0)
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }
}

/// Per-channel bundle: all engine states + config + buttplug state for one output.
///
/// Centralizes every `*_a`/`*_b` pair from the original `ProcessingState` so that
/// per-channel logic lives in one place. `ProcessingState` holds `[Channel; 2]`
/// and only owns truly shared state (axis values, options, interplay history).
pub struct Channel {
    #[allow(dead_code)]
    pub id: ChannelId,
    pub config: ChannelConfig,
    /// Per-parameter mutable transform / interpolation state. One slot per
    /// `ChannelConfig` field (`frequency`, `frequency_balance`,
    /// `intensity_balance`, `intensity`). Sub D fleshes out the
    /// `TransformState` variants; sub C carries the empty shape so the
    /// resolver rewrite in sub E can start mutating it without further
    /// type churn on `Channel`.
    #[allow(dead_code)] // Resolver rewrite in sub E reads this.
    pub link_runtime: ChannelLinkRuntime,
    pub v2: V2ChannelState,
    pub v3: V3ChannelState,
    pub downsampler: Downsampler,
    /// Master-intensity peak history. Only populated when V2Sustained is
    /// the active engine; idle otherwise. Lives on Channel so each channel
    /// holds its own peak independently.
    pub peak_hold: IntensityPeakHold,
    /// Watermark for delayed-intensity tick replay. Tracks the upper bound
    /// of axis-history timestamps already fed into engines, so each tick
    /// only replays new samples in `(watermark, now - delay_ms]`.
    pub last_intensity_replay_ts: u64,
    /// Watermark for the Buttplug-driven resolver pass. Updated to
    /// `now_ms` after each tick that ran `resolve_link` for an
    /// intensity link in the `bp:` namespace. Sub G's resolved-update
    /// emit will re-anchor the per-tick "new LinearCmd since last
    /// tick" detection on this watermark; for now it tracks tick
    /// boundaries but isn't read as a one-shot signal anywhere.
    pub last_buttplug_replay_ts: u64,
    /// Last `ResolvedSample` produced by the resolver for the
    /// intensity link, captured during `get_next_waveform_data` for
    /// `bp:`-routed channels. Sub G's `resolved-update` event reads
    /// this via `.take()` so the telemetry side doesn't have to
    /// re-resolve the link (re-resolving would double-advance phase
    /// / smoothing state on stateful transforms). `None` for static
    /// intensity and for T-Code-driven Linked intensity (engine path
    /// doesn't run the resolver); the resolved-snapshot helper
    /// synthesizes a fresh `ResolvedSample` for those branches by
    /// other means.
    ///
    /// `pub(crate)` so only the resolver layer (production +
    /// in-crate tests) can `.take()` the stash. Crate-external
    /// callers consuming this would silently force the next
    /// telemetry pass to synthesize from V2/V3 instead of using the
    /// resolver's output.
    pub(crate) last_intensity_sample: Option<crate::modulation::ResolvedSample>,

    /// Frequency resolver output stashed by `get_per_slot_frequencies`
    /// for the telemetry pass to consume, mirroring
    /// `last_intensity_sample`. Frequency is uniquely double-resolved
    /// per tick: the per-slot pass advances `link_runtime.frequency`
    /// four times (one per 25ms sub-slot, for V3's B0 sweep) and the
    /// telemetry pass would advance it a fifth time at `now` if it
    /// re-ran `resolve_link`. For a stateful frequency transform
    /// (Smooth / Hold / Vibrate / …) that fifth, out-of-order advance
    /// corrupts the phase/smoothing state and desyncs the snapshot from
    /// the value the device actually receives. The per-slot pass is
    /// authoritative — it stashes its last (latest-target) sample here
    /// and `build_channel_snapshot` reads it instead of re-resolving.
    pub(crate) last_frequency_sample: Option<crate::modulation::ResolvedSample>,
    /// Display only: the four per-slot frequency values (normalized 0..1,
    /// post-curve) the per-slot pass produced this tick, for the slider
    /// marker. Taken by `build_channel_snapshot`.
    pub(crate) last_frequency_slot_norms: Option<[f64; 4]>,
}

impl Channel {
    pub fn new(id: ChannelId) -> Self {
        let config = match id {
            ChannelId::A => ChannelConfig::channel_a_default(),
            ChannelId::B => ChannelConfig::channel_b_default(),
        };
        Self {
            id,
            config,
            link_runtime: ChannelLinkRuntime::default(),
            v2: V2ChannelState::default(),
            v3: V3ChannelState::default(),
            downsampler: Downsampler::default(),
            peak_hold: IntensityPeakHold::default(),
            last_intensity_replay_ts: 0,
            last_buttplug_replay_ts: 0,
            last_intensity_sample: None,
            last_frequency_sample: None,
            last_frequency_slot_norms: None,
        }
    }

    /// Apply a T-Code command to all engine states for this channel.
    /// Runs midpoint → curve transform, converts to device 0-200 u8, then
    /// feeds V2 ramp, downsampler, and V3 lookahead buffer.
    /// Range mapping is intentionally skipped here — it happens later in
    /// `device.rs::scale_intensity` using the intensity source's range.
    pub fn apply_tcode(&mut self, value: f64, interval_ms: Option<u32>, timestamp: u64) {
        use crate::modulation::{apply_curve, apply_midpoint};

        let midpoint_value = if self.config.intensity.midpoint.unwrap_or(false) {
            apply_midpoint(value)
        } else {
            value
        };

        let curve = &self.config.intensity.curve;
        let strength = self.config.intensity.curve_strength.unwrap_or(2.0);
        let curved = apply_curve(midpoint_value, curve, strength);

        let intensity_u8 = (curved * 200.0).round().clamp(0.0, 200.0) as u8;

        self.v2
            .set_target(intensity_u8, interval_ms.unwrap_or(0), timestamp);
        self.downsampler.add_sample(intensity_u8, timestamp);
        self.v3.buffer_command(intensity_u8, timestamp);
    }

    /// Compute this channel's raw waveform values for the current tick.
    /// Caller chooses engine + peak_fill strategy; returns the 4 per-slot
    /// device intensities (0-200) before range scaling / interplay.
    pub fn next_raw_values(
        &mut self,
        engine: ProcessingEngineType,
        window_start: u64,
        now_ms: u64,
        peak_fill: PeakFillStrategy,
    ) -> [u8; 4] {
        // While a ramp is in flight the ramp — not the downsampler — is the
        // authority for this window. `apply_tcode` feeds the downsampler the
        // commanded *target* at the command's own timestamp, so a window
        // containing a ramped command would otherwise emit the endpoint of a
        // ramp that has barely started: `L0999I600` reached full scale on the
        // very next tick and held it, ~500ms early, and the first three ticks
        // ran the ramp backwards. The error was always toward more output,
        // sooner.
        //
        // `is_ramping_at` is false for every command without an `I<ms>`
        // suffix, so un-ramped input keeps the exact dispatch it had before.
        let ramping = self.v2.is_ramping_at(window_start);

        match engine {
            ProcessingEngineType::V2Smooth => {
                if !ramping && self.downsampler.has_samples_in_window(window_start, now_ms) {
                    self.downsampler.downsample_smooth(window_start, now_ms)
                } else {
                    self.v2.get_next_four_values(window_start)
                }
            }
            ProcessingEngineType::V2Balanced => {
                if !ramping && self.downsampler.has_samples_in_window(window_start, now_ms) {
                    self.downsampler.downsample_balanced(window_start, now_ms)
                } else {
                    self.v2.get_next_four_values(window_start)
                }
            }
            ProcessingEngineType::V2Detailed => {
                if !ramping && self.downsampler.has_samples_in_window(window_start, now_ms) {
                    self.downsampler
                        .downsample_detailed(window_start, now_ms, peak_fill)
                } else {
                    self.v2.get_next_four_values(window_start)
                }
            }
            ProcessingEngineType::V2Dynamic | ProcessingEngineType::V2Sustained => {
                // V2Sustained shares V2Dynamic's per-slot oscillation logic.
                // The "sustained" part is applied later in get_next_waveform_data
                // by overriding the master intensity with a rolling peak-hold.
                if !ramping && self.downsampler.has_samples_in_window(window_start, now_ms) {
                    self.downsampler.downsample_dynamic(window_start, now_ms)
                } else {
                    self.v2.get_next_four_values(window_start)
                }
            }
            ProcessingEngineType::V3Predictive => self.v3.get_next_four_values(now_ms),
        }
    }

    /// Reset all engine states to zero; leaves config + link_runtime untouched.
    pub fn reset_engines(&mut self) {
        self.v2.reset();
        self.v3.reset();
        self.downsampler.clear();
        self.peak_hold.clear();
    }

    /// Current intensity in 0-1 range (for UI display).
    ///
    /// V2-family engines read V2's interpolated ramp value, which moves
    /// toward the most recent target as time elapses. V3 reads its own
    /// `current_position`, the lookahead-resolved value the device
    /// actually sees on each tick — V2's raw target would lie ~1s ahead
    /// of what's transmitted under V3's lookahead buffer.
    pub fn current_intensity_normalized(&self, engine: ProcessingEngineType, now: u64) -> f64 {
        match engine {
            ProcessingEngineType::V3Predictive => self.v3.current_position as f64 / 200.0,
            _ => self.v2.get_value_at(now) as f64 / 200.0,
        }
    }

    /// Run the intensity link's transform chain as a tail on the engine's
    /// ramped, post-curve master value `base` (normalized 0..1), for
    /// T-Code / gamepad intensity links that carry transforms.
    ///
    /// Ordering mirrors `resolve_link`'s transform stage exactly:
    /// transforms operate on the post-curve, normalized value and run
    /// **before** range mapping (range stays in `device.rs::scale_intensity`
    /// for the engine path, so it is applied once, not twice). Modifier
    /// axes are pre-fetched from the bus at the link's `now - delay_ms`
    /// target — a transform never reads the bus directly — and stateful
    /// transforms thread through `link_runtime.intensity`, advancing once
    /// per device tick.
    ///
    /// Side effect: stashes a post-transform `ResolvedSample` in
    /// `last_intensity_sample` so the telemetry snapshot — and therefore
    /// the frontend's post-transform position line — reflects the shaped
    /// value, the same hand-off the `bp:` path uses. Returns the shaped
    /// 0..1 value (pre-range).
    fn apply_intensity_transforms(&mut self, base: f64, bus: &InputBus, now_ms: u64) -> f64 {
        use crate::transforms::apply_transform;

        let delay = self.config.intensity.delay_ms.unwrap_or(0) as u64;
        let target = now_ms.saturating_sub(delay);

        // Keep the runtime transform-state vector in lockstep with config —
        // the same reconciliation `resolve_link_at_time` performs, so a
        // config swap that hasn't refreshed the runtime yet can't panic.
        if self.link_runtime.intensity.transform_state.len() != self.config.intensity.transforms.len()
        {
            self.link_runtime.intensity.transform_state = self
                .config
                .intensity
                .transforms
                .iter()
                .map(|t| t.initial_state())
                .collect();
        }

        let mut shaped = base.clamp(0.0, 1.0);
        for (i, tcfg) in self.config.intensity.transforms.iter().enumerate() {
            let modifiers: Vec<f64> =
                tcfg.resolve_modifiers(|axis| bus.value_at(axis, target).unwrap_or(0.0));
            shaped = apply_transform(
                tcfg,
                &mut self.link_runtime.intensity.transform_state[i],
                shaped,
                &modifiers,
                target,
            );
        }
        let shaped = shaped.clamp(0.0, 1.0);

        let axis_name = self.config.intensity.source_axis.clone();
        let raw_input = axis_name
            .as_deref()
            .and_then(|a| bus.value_at(a, target))
            .unwrap_or(base);
        self.last_intensity_sample = Some(ResolvedSample {
            raw_input,
            normalized_pre_range: shaped,
            device_value: shaped * 200.0,
            target_time_ms: target,
            source_axis: axis_name,
        });
        shaped
    }
}

// ============================================================================
// Processing State (Main struct that holds everything)
// ============================================================================

/// Main processing state. Per-channel data lives on `channels[0]` / `channels[1]`
/// indexed via `ChannelId`. Truly shared state (axes, options, interplay history)
/// stays on `ProcessingState` itself.
pub struct ProcessingState {
    /// Per-channel engine states + config + buttplug link/state.
    pub channels: [Channel; 2],

    // Output options
    pub options: OutputOptions,

    // ===== Parameter Modulation System =====
    /// All input axes go through here: T-Code (`L0`, `R2`, `V1`, …), gamepad
    /// (`GP_LX`, …), and (after the bundled phase folds them in) Buttplug
    /// features (`bp:Vibrate_0`, `bp:Position_0`, …). Per-axis history with
    /// `value_at` lookup lives on `AxisState` inside the bus.
    pub input_bus: InputBus,

    // General settings for parameter modulation
    pub no_input_behavior: NoInputBehavior,
    pub no_input_decay_ms: u32,
}

impl Default for ProcessingState {
    fn default() -> Self {
        Self {
            channels: [Channel::new(ChannelId::A), Channel::new(ChannelId::B)],
            options: OutputOptions::default(),
            input_bus: InputBus::new(),
            no_input_behavior: NoInputBehavior::Hold,
            no_input_decay_ms: 1000,
        }
    }
}

impl ProcessingState {
    /// Immutable access to one channel.
    pub fn channel(&self, id: ChannelId) -> &Channel {
        &self.channels[id as usize]
    }

    /// Mutable access to one channel.
    pub fn channel_mut(&mut self, id: ChannelId) -> &mut Channel {
        &mut self.channels[id as usize]
    }

    /// Split-borrow helper: returns `(&InputBus, &mut [Channel; 2])` from
    /// one `&mut self`. The resolver layer needs to hold a shared
    /// reference to the bus while threading mutable state through one or
    /// both channels' `link_runtime`. Without this helper the call sites
    /// repeat the deref + disjoint-field borrow boilerplate; with it the
    /// resolver entry points (`get_resolved_channel_params`,
    /// `get_per_slot_frequencies`, `get_next_waveform_data`) all spell
    /// the same idea the same way.
    pub fn split_bus_and_channels(&mut self) -> (&InputBus, &mut [Channel; 2]) {
        (&self.input_bus, &mut self.channels)
    }

    #[cfg(test)]
    pub fn get_axis_value(&self, axis: &str) -> Option<f64> {
        self.input_bus.value(axis)
    }
}

impl ProcessingState {
    /// Process a T-Code command. Stores the sample in the axis history so
    /// `resolve_parameter*` and the device-tick replay can read it. Engine
    /// ingestion happens later in `replay_pending_intensity_samples` at tick
    /// time so a per-parameter `delay_ms` can offset *when* the engines see
    /// each sample without duplicating sample state.
    pub fn process_command(&mut self, cmd: &TCodeCommand) {
        self.bus_write(&cmd.axis, cmd.value, cmd.received_at, cmd.interval_ms);
    }

    /// Single per-write hook: stores the sample in the bus and emits a
    /// `bus-update` Tauri event so the frontend's `inputBus` store sees
    /// every axis write at full per-input-event cadence (sub G.3 — replaces
    /// the batched `axis-update` and `buttplug-features` events). Every
    /// bus mutator on `ProcessingState` (`process_command`,
    /// `set_buttplug_feature`, `set_buttplug_linear_cmd`,
    /// `set_buttplug_rotate_direction`) routes through this helper so a
    /// future input source automatically gets observability without
    /// touching the emit layer.
    fn bus_write(&mut self, axis: &str, value: f64, timestamp: u64, interval_ms: Option<u32>) {
        self.input_bus.update(axis, value, timestamp, interval_ms);
        crate::emit_bus_update(axis, value, timestamp, interval_ms);
    }

    /// Drain pending TCode samples from axis history into engine state for
    /// each linked-intensity channel, honoring `delay_ms`. Samples in
    /// `(last_intensity_replay_ts, now - delay_ms]` are fed through
    /// `apply_tcode` in chronological order. The watermark is bumped to
    /// `now - delay_ms` so future ticks pick up where this one left off.
    ///
    /// Bounded by `INTENSITY_REPLAY_FLOOR_MS` so a stale watermark (e.g.
    /// after a long static→linked switch) doesn't replay ancient history.
    pub fn replay_pending_intensity_samples(&mut self, now_ms: u64) {
        use crate::modulation::ParameterSourceType;
        const INTENSITY_REPLAY_FLOOR_MS: u64 = 200;

        for id in ChannelId::ALL {
            let (axis_name, delay) = {
                let cfg = &self.channel(id).config.intensity;
                if cfg.source_type != ParameterSourceType::Linked {
                    continue;
                }
                let axis = match cfg.source_axis.as_deref() {
                    Some(a) => a.to_string(),
                    None => continue,
                };
                (axis, cfg.delay_ms.unwrap_or(0) as u64)
            };

            let upper = now_ms.saturating_sub(delay);
            // Cap how far back a stale watermark can pull us.
            let floor = upper.saturating_sub(INTENSITY_REPLAY_FLOOR_MS);
            let after = self.channel(id).last_intensity_replay_ts.max(floor);

            if upper <= after {
                // Nothing new to replay (delay just increased, or no time
                // has passed). Don't bump watermark backwards.
                continue;
            }

            // Snapshot to release the immutable borrow before mutating.
            let pending: Vec<(f64, Option<u32>, u64)> = self
                .input_bus
                .get(&axis_name)
                .map(|state| {
                    state
                        .samples_in_range(after, upper)
                        .map(|s| (s.value, s.interval_ms, s.timestamp))
                        .collect()
                })
                .unwrap_or_default();

            let ch = self.channel_mut(id);
            for (value, interval, ts) in pending {
                ch.apply_tcode(value, interval, ts);
            }
            ch.last_intensity_replay_ts = upper;
        }
    }

    /// Get the next waveform data for both channels (called at 10Hz).
    ///
    /// Per-channel intensity routing:
    /// - **Static**: `static_value` byte goes straight through (no engines).
    /// - **Linked, `bp:`-namespaced source axis**: runs through the
    ///   unified `resolve_link` path (midpoint → curve → transforms →
    ///   range), bypassing the V2/V3 engines because Buttplug feature
    ///   streams arrive at irregular cadence and don't need the
    ///   ramp/lookahead engines were built for. Replaces the pre-sub-E
    ///   `process_buttplug_pipeline` short-circuit.
    /// - **Linked, T-Code / gamepad axis, no transforms**: keeps the
    ///   V2/V3 engine path, fed by `replay_pending_intensity_samples`.
    ///   Pure engine output, range applied in `device.rs`.
    /// - **Linked, T-Code / gamepad axis, with transforms**: the engine
    ///   still produces the ramped base value (ramping / lookahead are
    ///   preserved), then `apply_intensity_transforms` runs the transform
    ///   chain as a TAIL on the engine's post-curve master. Transforms
    ///   therefore apply to *every* input type, not just Buttplug. The
    ///   four per-slot values collapse to the shaped master (one value per
    ///   tick — same shape the `bp:` path emits — so a stateful transform
    ///   advances exactly once per tick); sub-slot ramp detail is
    ///   intentionally dropped once a transform is attached.
    pub fn get_next_waveform_data(&mut self) -> (WaveformData, WaveformData) {
        self.get_next_waveform_data_at(current_time_ms())
    }

    /// `get_next_waveform_data` with the tick instant supplied by the caller.
    ///
    /// The wall-clock read is the only non-deterministic input to this
    /// function; hoisting it into a parameter lets the golden-trace fixture
    /// generator (`golden.rs`) replay a fixed timeline through the exact
    /// production body. Production still calls the no-argument wrapper above.
    pub fn get_next_waveform_data_at(&mut self, now_ms: u64) -> (WaveformData, WaveformData) {
        // Drain pending TCode samples (with optional delay) into engine state
        // before computing the output for this tick.
        self.replay_pending_intensity_samples(now_ms);
        let window_start = now_ms.saturating_sub(100);

        let engine = self.options.processing_engine;
        let peak_fill = self.options.peak_fill;
        let no_input_behavior = self.no_input_behavior.clone();
        let decay_ms = self.no_input_decay_ms;

        let intensity_to_values = |i: u8| -> [u8; 4] { [i, i, i, i] };

        let (bus, channels) = self.split_bus_and_channels();
        let raw: [[u8; 4]; 2] = std::array::from_fn(|i| {
            let ch = &mut channels[i];

            if ch.config.intensity.source_type == ParameterSourceType::Static {
                // Clear any stash from a prior bp:-routed tick — without
                // this, a bp:→Static transition mid-session would leave
                // the previous tick's `ResolvedSample` intact, and the
                // next telemetry pass would surface a stale Linked
                // sample with `is_static: true`.
                ch.last_intensity_sample = None;
                let static_val = ch.config.intensity.static_value.unwrap_or(0.0);
                return intensity_to_values(static_val.round().clamp(0.0, 200.0) as u8);
            }

            // `bp:`-namespaced links run the unified resolver wholesale:
            // Buttplug feature streams arrive at irregular cadence, so the
            // ramp/lookahead engines add nothing. T-Code / gamepad links
            // instead keep the engine for the BASE value and run any
            // transforms as a tail below (see `apply_intensity_transforms`)
            // — that's how transforms reach every input type without
            // disabling V2 ramping / V3 lookahead.
            let routes_through_resolver = ch
                .config
                .intensity
                .source_axis
                .as_deref()
                .map(|a| a.starts_with("bp:"))
                .unwrap_or(false);

            if routes_through_resolver {
                let resolved = resolve_link(
                    &ch.config.intensity,
                    &mut ch.link_runtime.intensity,
                    bus,
                    &no_input_behavior,
                    now_ms,
                    decay_ms,
                );
                // Return the post-curve / post-transform value at FULL SCALE
                // (0..200), pre-range — `device.rs::scale_intensity` maps it
                // into [range_min, range_max] exactly once downstream, the
                // same convention as the engine-tail path below. Returning
                // `resolved.device_value` (already range-mapped by
                // `resolve_link`) would double-apply the range, so a ranged
                // Buttplug link output the wrong intensity.
                let device =
                    (resolved.normalized_pre_range * 200.0).round().clamp(0.0, 200.0) as u8;
                ch.last_buttplug_replay_ts = now_ms;
                // Hand off the resolved sample to sub G's telemetry path.
                // For non-bp Linked / Static, the field stays at its
                // prior value; the snapshot helper synthesizes from
                // config / engine state for those branches.
                ch.last_intensity_sample = Some(resolved);
                return intensity_to_values(device);
            }

            // Engine path (T-Code / gamepad). Advance the engines (V3
            // buffer consumption / downsampler) and read the ramped
            // per-slot values regardless of whether transforms are
            // attached, so engine state stays correct.
            let slots = ch.next_raw_values(engine, window_start, now_ms, peak_fill);

            if ch.config.intensity.transforms.is_empty() {
                // No transforms — pure engine output. Clear any stale
                // bp-path sample so the telemetry helper synthesizes from
                // engine state instead of showing a sample from before the
                // user switched the link source axis.
                ch.last_intensity_sample = None;
                return slots;
            }

            // Transforms attached to a T-Code / gamepad intensity link:
            // run the chain as a tail on the engine's ramped master and
            // emit it flat across the four slots (matching the bp: path).
            // `apply_intensity_transforms` also stashes the post-transform
            // `ResolvedSample` for the telemetry / frontend position line.
            let base = ch.current_intensity_normalized(engine, now_ms);
            let shaped = ch.apply_intensity_transforms(base, bus, now_ms);
            let device = (shaped * 200.0).round().clamp(0.0, 200.0) as u8;
            intensity_to_values(device)
        });

        let mut wf_a = WaveformData::from_values(raw[0]);
        let mut wf_b = WaveformData::from_values(raw[1]);

        // V2Sustained: feed each channel's per-packet max into a 200ms
        // rolling peak tracker, then override the master intensity with the
        // recent peak. Sub-slot waveform shape (waveform_intensity) is
        // untouched, so pulses still oscillate per-slot — only the channel
        // master volume is held up between fast input swings.
        if engine == ProcessingEngineType::V2Sustained {
            const PEAK_HOLD_MS: u64 = 200;
            self.channels[0].peak_hold.observe(now_ms, wf_a.intensity);
            self.channels[1].peak_hold.observe(now_ms, wf_b.intensity);
            wf_a.intensity = self.channels[0]
                .peak_hold
                .peak_in_last_ms(now_ms, PEAK_HOLD_MS);
            wf_b.intensity = self.channels[1]
                .peak_hold
                .peak_in_last_ms(now_ms, PEAK_HOLD_MS);
        }

        (wf_a, wf_b)
    }

    /// Get current intensity values (for UI display)
    pub fn get_current_intensities(&self) -> (f64, f64) {
        let engine = self.options.processing_engine;
        let now = current_time_ms();
        let a = self
            .channel(ChannelId::A)
            .current_intensity_normalized(engine, now);
        let b = self
            .channel(ChannelId::B)
            .current_intensity_normalized(engine, now);
        (a, b)
    }

    /// Stop all channels
    pub fn stop(&mut self) {
        for id in ChannelId::ALL {
            self.channel_mut(id).reset_engines();
        }
    }

    /// Update output options
    pub fn set_options(&mut self, options: OutputOptions) {
        self.options = options;
    }

    // ===== Parameter Modulation Methods =====

    // ===== Buttplug Feature Methods =====
    //
    // Buttplug feature samples now live in the shared `input_bus` under the
    // `bp:` namespace. The set/get/clear shims preserve the call sites in
    // `buttplug::handler` and `lovense::handler` while routing through the
    // bus, so subs C+D+E can rebuild the resolver on top of bus reads
    // without further handler churn.

    /// Update a Buttplug feature value at a caller-supplied arrival
    /// timestamp. `key` is the legacy `{FeatureType}_{index}` form; the
    /// bus axis is `bp:{key}`.
    ///
    /// Caller (e.g. `handle_scalar_cmd` in `buttplug::handler`) passes
    /// the same `arrival_ts_ms` for every feature in a single logical
    /// command (one `ScalarCmd`, one `LinearCmd`, one `RotateCmd`). All
    /// features in the batch then share one bus timestamp — the
    /// per-channel `last_buttplug_replay_ts` watermark either picks up
    /// the entire batch on this tick or leaves the entire batch for the
    /// next, never splits a logical command across two ticks. Removes
    /// the per-write `current_time_ms()` race the sub B note flagged.
    pub fn set_buttplug_feature(&mut self, key: String, value: f64, arrival_ts_ms: u64) {
        let axis = format!("bp:{}", key);
        self.bus_write(&axis, value.clamp(0.0, 1.0), arrival_ts_ms, None);
    }

    /// Clear every Buttplug-namespaced axis. T-Code / gamepad axes survive.
    pub fn clear_all_buttplug_features(&mut self) {
        self.input_bus.clear_prefix("bp:");
    }

    /// Set a LinearCmd (PositionWithDuration) sample at a caller-supplied
    /// arrival timestamp. The bus axis stores
    /// `(position, duration_ms, arrival_ms)` per sample; the per-channel
    /// `last_buttplug_replay_ts` watermark turns it into a one-shot "new
    /// command" signal at tick time. Caller passes the same arrival
    /// timestamp to every feature in one `LinearCmd` so the watermark
    /// either picks up all vectors at once or none.
    pub fn set_buttplug_linear_cmd(
        &mut self,
        index: usize,
        position: f64,
        duration_ms: u32,
        arrival_ts_ms: u64,
    ) {
        let axis = format!("bp:LinearCmd_{}", index);
        self.bus_write(
            &axis,
            position.clamp(0.0, 1.0),
            arrival_ts_ms,
            Some(duration_ms),
        );
    }

    /// Set a Rotate direction. Encoded as `1.0` for clockwise, `0.0` for
    /// counter-clockwise on a dedicated `bp:RotateDir_<i>` axis. Same
    /// `arrival_ts_ms` contract as `set_buttplug_feature`: caller passes
    /// the batch-coherent timestamp so direction + speed updates from
    /// one `RotateCmd` share a bus timestamp.
    pub fn set_buttplug_rotate_direction(
        &mut self,
        index: usize,
        clockwise: bool,
        arrival_ts_ms: u64,
    ) {
        let axis = format!("bp:RotateDir_{}", index);
        let v = if clockwise { 1.0 } else { 0.0 };
        self.bus_write(&axis, v, arrival_ts_ms, None);
    }

}

// ============================================================================
// Global Processing State
// ============================================================================

pub static PROCESSING_STATE: tokio::sync::OnceCell<Arc<RwLock<ProcessingState>>> =
    tokio::sync::OnceCell::const_new();

pub async fn get_processing_state() -> &'static Arc<RwLock<ProcessingState>> {
    PROCESSING_STATE
        .get_or_init(|| async { Arc::new(RwLock::new(ProcessingState::default())) })
        .await
}

// ============================================================================
// Helper Functions
// ============================================================================

/// Get current time in milliseconds
pub fn current_time_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modulation::{CurveType, ParameterLinkConfig};

    #[test]
    fn test_parse_tcode_simple() {
        let commands = parse_tcode("L0500");
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].axis, "L0");
        assert!((commands[0].value - 0.5).abs() < 0.01);
        assert!(commands[0].interval_ms.is_none());
    }

    #[test]
    fn test_parse_tcode_with_interval() {
        let commands = parse_tcode("R2750I1000");
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].axis, "R2");
        // `750` normalises by digit count: 750/1000 = 0.75.
        assert!((commands[0].value - 0.75).abs() < 0.01);
        assert_eq!(commands[0].interval_ms, Some(1000));
    }

    #[test]
    fn test_parse_tcode_multiple_axes() {
        let commands = parse_tcode("L0500 R0750 V1300");
        assert_eq!(commands.len(), 3);
        assert_eq!(commands[0].axis, "L0");
        assert_eq!(commands[1].axis, "R0");
        assert_eq!(commands[2].axis, "V1");
    }

    #[test]
    fn test_v2_channel_state_interpolation() {
        let mut state = V2ChannelState::default();
        let start = 1000u64;

        // Set target with 100ms ramp
        state.set_target(100, 100, start);

        // At start, should be at start value (0)
        assert_eq!(state.get_value_at(start), 0);

        // At midpoint, should be halfway
        assert_eq!(state.get_value_at(start + 50), 50);

        // At end, should be at target
        assert_eq!(state.get_value_at(start + 100), 100);
    }

    #[test]
    fn test_processing_engine_from_str() {
        assert_eq!(
            ProcessingEngineType::from_str("v2-smooth"),
            ProcessingEngineType::V2Smooth
        );
        assert_eq!(
            ProcessingEngineType::from_str("v2-balanced"),
            ProcessingEngineType::V2Balanced
        );
        assert_eq!(
            ProcessingEngineType::from_str("v2-detailed"),
            ProcessingEngineType::V2Detailed
        );
        assert_eq!(
            ProcessingEngineType::from_str("v2-dynamic"),
            ProcessingEngineType::V2Dynamic
        );
        assert_eq!(
            ProcessingEngineType::from_str("v3-predictive"),
            ProcessingEngineType::V3Predictive
        );
    }

    #[test]
    fn test_processing_engine_legacy_v1_falls_back_to_default() {
        // Saved presets that referenced the retired V1 variant should
        // deserialize cleanly to the default (V2-Balanced) instead of
        // failing or being silently kept as V1.
        assert_eq!(
            ProcessingEngineType::from_str("v1"),
            ProcessingEngineType::default()
        );
        assert_eq!(ProcessingEngineType::default(), ProcessingEngineType::V2Balanced);
    }

    #[test]
    fn test_processing_engine_unknown_falls_back_to_default() {
        // Forward-compat: any unknown engine string (including ones we
        // remove in future refactors) lands on the default.
        assert_eq!(
            ProcessingEngineType::from_str("totally-bogus"),
            ProcessingEngineType::default()
        );
        assert_eq!(
            ProcessingEngineType::from_str(""),
            ProcessingEngineType::default()
        );
    }

    #[test]
    fn test_processing_engine_deserializes_legacy_v1() {
        // The custom Deserialize impl routes through from_str, so a saved
        // settings file containing `"v1"` deserializes to V2-Balanced
        // without erroring out the entire load.
        let v1: ProcessingEngineType = serde_json::from_str("\"v1\"").unwrap();
        assert_eq!(v1, ProcessingEngineType::V2Balanced);

        let bogus: ProcessingEngineType = serde_json::from_str("\"future-engine-x\"").unwrap();
        assert_eq!(bogus, ProcessingEngineType::V2Balanced);

        // Sanity: a known variant still parses correctly.
        let smooth: ProcessingEngineType = serde_json::from_str("\"v2-smooth\"").unwrap();
        assert_eq!(smooth, ProcessingEngineType::V2Smooth);
    }

    // Note: Curve transformation tests are in modulation.rs

    #[test]
    fn test_axis_tracking() {
        let mut state = ProcessingState::default();
        let cmd = TCodeCommand {
            axis: "V1".to_string(),
            value: 0.75,
            interval_ms: None,
            received_at: 1000,
        };

        state.process_command(&cmd);

        let axis_value = state.get_axis_value("V1");
        assert!(axis_value.is_some());
        assert!((axis_value.unwrap() - 0.75).abs() < 0.01);
    }

    // ========================================================================
    // ChannelId + PeakFillStrategy
    // ========================================================================

    #[test]
    fn test_channel_id_index_and_roundtrip() {
        assert_eq!(ChannelId::A as usize, 0);
        assert_eq!(ChannelId::B as usize, 1);
        assert_eq!(ChannelId::ALL, [ChannelId::A, ChannelId::B]);

        assert_eq!(ChannelId::from_char('A'), Some(ChannelId::A));
        assert_eq!(ChannelId::from_char('a'), Some(ChannelId::A));
        assert_eq!(ChannelId::from_char('B'), Some(ChannelId::B));
        assert_eq!(ChannelId::from_char('b'), Some(ChannelId::B));
        assert_eq!(ChannelId::from_char('X'), None);

        assert_eq!(ChannelId::from_str("A"), Some(ChannelId::A));
        assert_eq!(ChannelId::from_str("b"), Some(ChannelId::B));
        assert_eq!(ChannelId::from_str("nope"), None);

        assert_eq!(ChannelId::A.as_char(), 'A');
        assert_eq!(ChannelId::B.as_char(), 'B');

        assert_eq!(ChannelId::A.default_axis(), "L0");
        assert_eq!(ChannelId::B.default_axis(), "R2");
    }

    #[test]
    fn test_peak_fill_strategy_roundtrip() {
        assert_eq!(PeakFillStrategy::default(), PeakFillStrategy::Forward);
        assert_eq!(PeakFillStrategy::from_str("legacy"), PeakFillStrategy::Legacy);
        assert_eq!(PeakFillStrategy::from_str("v1"), PeakFillStrategy::Legacy);
        assert_eq!(PeakFillStrategy::from_str("forward"), PeakFillStrategy::Forward);
        assert_eq!(PeakFillStrategy::from_str("v2"), PeakFillStrategy::Forward);
        assert_eq!(PeakFillStrategy::from_str("garbage"), PeakFillStrategy::default());

        assert_eq!(PeakFillStrategy::Legacy.as_str(), "legacy");
        assert_eq!(PeakFillStrategy::Forward.as_str(), "forward");
    }

    // ========================================================================
    // Channel behavior
    // ========================================================================

    #[test]
    fn test_channel_defaults_per_id() {
        let a = Channel::new(ChannelId::A);
        let b = Channel::new(ChannelId::B);

        // A defaults to L0, B to R2 (preserved asymmetry)
        assert_eq!(a.config.intensity.source_axis.as_deref(), Some("L0"));
        assert_eq!(b.config.intensity.source_axis.as_deref(), Some("R2"));
    }

    #[test]
    fn test_channel_apply_tcode_feeds_all_engines() {
        let mut ch = Channel::new(ChannelId::A);
        ch.apply_tcode(0.5, None, 1000);

        // V2 target should reflect curved value × 200
        assert_eq!(ch.v2.target_value, 100);

        // Downsampler should contain the sample
        assert!(ch.downsampler.has_samples_in_window(1000, 1001));

        // V3 command buffer should have one entry
        assert_eq!(ch.v3.buffer_size(), 1);
    }

    #[test]
    fn test_apply_intensity_transforms_scales_and_stashes() {
        // Transforms on a T-Code intensity link run as a tail on the
        // engine's post-curve master, BEFORE range mapping. Scale 0.5 on
        // base 0.8 → 0.4.
        let mut ch = Channel::new(ChannelId::A);
        ch.config.intensity.transforms =
            vec![crate::transforms::TransformConfig::Scale { factor: 0.5 }];
        let bus = crate::input_bus::InputBus::new();

        let shaped = ch.apply_intensity_transforms(0.8, &bus, 1000);
        assert!((shaped - 0.4).abs() < 1e-9, "expected 0.4, got {}", shaped);

        // The post-transform sample is stashed for telemetry / the frontend
        // position line: normalized_pre_range is the shaped (pre-range)
        // value, device_value is shaped × 200.
        let sample = ch
            .last_intensity_sample
            .as_ref()
            .expect("post-transform sample stashed");
        assert!((sample.normalized_pre_range - 0.4).abs() < 1e-9);
        assert!((sample.device_value - 80.0).abs() < 1e-9);
    }

    /// A ramped command must not reach its target before the ramp does.
    ///
    /// `apply_tcode` stores the commanded *target* in the downsampler
    /// while the V2 ramp stores interpolated positions. The dispatch used
    /// to prefer the downsampler whenever the window held a sample, so the
    /// first tick after `L0 -> 1.0 over 600ms` emitted full scale — 500ms
    /// early — and the following ticks read back *down* off the ramp.
    #[test]
    fn ramped_command_does_not_overshoot_to_its_target() {
        let mut ch = Channel::new(ChannelId::A);
        let t0 = 1_000_000u64;
        ch.apply_tcode(1.0, Some(600), t0);

        // Tick at t0+100 samples the ramp over [t0, t0+75] — 0/25/50/75ms
        // into a 600ms ease, i.e. at most 25/600 of the way to 200.
        let first = ch.next_raw_values(
            ProcessingEngineType::V2Sustained,
            t0,
            t0 + 100,
            PeakFillStrategy::Forward,
        );
        assert!(
            first.iter().all(|&v| v <= 25),
            "first tick of a 600ms ramp should still be near the start, got {:?}",
            first
        );

        // The ramp must rise monotonically across the whole 600ms rather
        // than jumping to the target and falling back.
        let mut previous = 0u8;
        for tick in 1..=6u64 {
            let window_start = t0 + (tick - 1) * 100;
            let values = ch.next_raw_values(
                ProcessingEngineType::V2Sustained,
                window_start,
                window_start + 100,
                PeakFillStrategy::Forward,
            );
            for &v in &values {
                assert!(
                    v >= previous,
                    "ramp went backwards at window_start {}: {:?} after {}",
                    window_start,
                    values,
                    previous
                );
                previous = v;
            }
            if tick < 6 {
                assert!(
                    values.iter().all(|&v| v < 200),
                    "reached full scale at window_start {} ({}ms into a 600ms ramp): {:?}",
                    window_start,
                    window_start - t0,
                    values
                );
            }
        }

        // Once the ramp is done the target stands.
        let settled = ch.next_raw_values(
            ProcessingEngineType::V2Sustained,
            t0 + 700,
            t0 + 800,
            PeakFillStrategy::Forward,
        );
        assert_eq!(settled, [200; 4], "ramp should have completed by t0+700");
    }

    /// The dispatch change must be invisible to commands without an
    /// `I<ms>` suffix. Those set `ramp_end_time == ramp_start_time`, so
    /// `is_ramping_at` is always false and the downsampler still wins —
    /// proved here by comparing against the downsampler directly.
    #[test]
    fn unramped_commands_keep_the_downsampler_dispatch() {
        let t0 = 1_000_000u64;
        let feed = |ch: &mut Channel| {
            ch.apply_tcode(0.10, None, t0 + 10);
            ch.apply_tcode(0.90, Some(0), t0 + 35);
            ch.apply_tcode(0.30, None, t0 + 60);
            ch.apply_tcode(0.75, None, t0 + 85);
        };

        for engine in [
            ProcessingEngineType::V2Smooth,
            ProcessingEngineType::V2Balanced,
            ProcessingEngineType::V2Detailed,
            ProcessingEngineType::V2Dynamic,
            ProcessingEngineType::V2Sustained,
        ] {
            let mut ch = Channel::new(ChannelId::A);
            feed(&mut ch);
            assert!(
                !ch.v2.is_ramping_at(t0),
                "{:?}: un-ramped input must never report as ramping",
                engine
            );
            let dispatched = ch.next_raw_values(engine, t0, t0 + 100, PeakFillStrategy::Forward);

            let mut reference = Channel::new(ChannelId::A);
            feed(&mut reference);
            let expected = match engine {
                ProcessingEngineType::V2Smooth => {
                    reference.downsampler.downsample_smooth(t0, t0 + 100)
                }
                ProcessingEngineType::V2Balanced => {
                    reference.downsampler.downsample_balanced(t0, t0 + 100)
                }
                ProcessingEngineType::V2Detailed => reference.downsampler.downsample_detailed(
                    t0,
                    t0 + 100,
                    PeakFillStrategy::Forward,
                ),
                _ => reference.downsampler.downsample_dynamic(t0, t0 + 100),
            };
            assert_eq!(
                dispatched, expected,
                "{:?}: un-ramped dispatch diverged from the downsampler",
                engine
            );
        }
    }

    #[test]
    fn is_ramping_at_is_false_for_instant_and_fresh_state() {
        let t0 = 1_000_000u64;

        let fresh = V2ChannelState::default();
        assert!(!fresh.is_ramping_at(0));
        assert!(!fresh.is_ramping_at(t0));

        let mut instant = V2ChannelState::default();
        instant.set_target(200, 0, t0);
        assert!(!instant.is_ramping_at(t0));
        assert!(!instant.is_ramping_at(t0 + 1));

        let mut ramped = V2ChannelState::default();
        ramped.set_target(200, 600, t0);
        assert!(ramped.is_ramping_at(t0));
        assert!(ramped.is_ramping_at(t0 + 599));
        assert!(
            !ramped.is_ramping_at(t0 + 600),
            "a completed ramp is not in flight"
        );

        // A subsequent instant command ends the ramp's authority.
        ramped.set_target(50, 0, t0 + 100);
        assert!(!ramped.is_ramping_at(t0 + 100));
    }

    #[test]
    fn test_apply_intensity_transforms_clamp() {
        let mut ch = Channel::new(ChannelId::A);
        ch.config.intensity.transforms =
            vec![crate::transforms::TransformConfig::Clamp { min: 0.2, max: 0.6 }];
        let bus = crate::input_bus::InputBus::new();

        assert!((ch.apply_intensity_transforms(0.9, &bus, 1000) - 0.6).abs() < 1e-9);
        assert!((ch.apply_intensity_transforms(0.1, &bus, 1100) - 0.2).abs() < 1e-9);
    }

    #[test]
    fn test_engine_intensity_link_with_transform_shapes_output() {
        // End-to-end through get_next_waveform_data: a T-Code intensity
        // link with a Scale 0.5 transform keeps the V2 ramp engine for the
        // base value (0.8 → 160) and applies the transform as a tail
        // (→ 80), proving transforms reach non-bp inputs WITHOUT bypassing
        // the engine.
        let mut state = ProcessingState::default();
        {
            let ch = state.channel_mut(ChannelId::A);
            ch.config.intensity.source_type = ParameterSourceType::Linked;
            ch.config.intensity.source_axis = Some("L0".to_string());
            ch.config.intensity.range_min = 0.0;
            ch.config.intensity.range_max = 200.0;
            ch.config.intensity.curve = crate::modulation::CurveType::Linear;
            ch.config.intensity.transforms =
                vec![crate::transforms::TransformConfig::Scale { factor: 0.5 }];
            // Settle the V2 ramp at 0.8 (×200 = 160) via an instant target
            // in the past so get_value_at(now) returns it deterministically.
            ch.apply_tcode(0.8, Some(0), 1);
            assert_eq!(ch.v2.target_value, 160);
        }

        let (wf_a, _wf_b) = state.get_next_waveform_data();
        // Without the transform the master would be 160; Scale 0.5 → 80.
        assert_eq!(wf_a.intensity, 80, "engine base 160 × Scale 0.5 → 80");

        // Telemetry stash carries the post-transform value so the frontend
        // renders the position line after the transform.
        let sample = state
            .channel(ChannelId::A)
            .last_intensity_sample
            .as_ref()
            .expect("post-transform sample stashed");
        assert!((sample.normalized_pre_range - 0.4).abs() < 1e-9);
    }

    #[test]
    fn test_bp_intensity_applies_range_once_not_twice() {
        // Regression: the bp: branch returns the post-curve PRE-range value
        // at full scale (normalized × 200), NOT resolve_link's already-ranged
        // `device_value`. `device.rs::scale_intensity` applies the
        // [range_min, range_max] mapping exactly once downstream. With range
        // 0..100 and a full Position input (normalized 1.0):
        //   correct  : branch → 200, scale_intensity(200, 0, 100) = 100
        //   old (bug): branch → 100, scale_intensity(100, 0, 100) =  50  (twice)
        let mut state = ProcessingState::default(); // no_input_behavior defaults to Hold
        {
            let ch = state.channel_mut(ChannelId::A);
            ch.config.intensity.source_type = ParameterSourceType::Linked;
            ch.config.intensity.source_axis = Some("bp:Position_0".to_string());
            ch.config.intensity.range_min = 0.0;
            ch.config.intensity.range_max = 100.0;
            ch.config.intensity.curve = crate::modulation::CurveType::Linear;
            ch.link_runtime.intensity =
                crate::modulation::ParameterLinkRuntime::for_config(&ch.config.intensity);
        }
        let now = current_time_ms();
        state.set_buttplug_feature("Position_0".to_string(), 1.0, now);

        let (wf_a, _wf_b) = state.get_next_waveform_data();
        assert_eq!(
            wf_a.intensity, 200,
            "bp: branch returns full-scale pre-range (normalized 1.0 × 200); \
             range is applied once later in device.rs, not here"
        );

        // Telemetry stash stays normalized (pre-range), unaffected by the fix.
        let sample = state
            .channel(ChannelId::A)
            .last_intensity_sample
            .as_ref()
            .expect("bp: sample stashed");
        assert!((sample.normalized_pre_range - 1.0).abs() < 1e-9);
    }

    #[test]
    fn test_current_intensity_normalized_dispatch_per_engine() {
        // Pre-fix this method ignored the engine arg and read V2's ramp
        // unconditionally. Under V3 that showed the raw target ~1s ahead
        // of what the device was actually transmitting (V3's lookahead).
        // Pin the dispatch by driving v2 and v3 to different values and
        // asserting each engine reads from its own state.
        let mut ch = Channel::new(ChannelId::A);
        // V2 ramp lands at 0.5 instantly via apply_tcode (set_target with
        // duration=0). V3 buffers the same command but its current_position
        // only advances on a tick — leave it at 0.
        ch.apply_tcode(0.5, None, 1000);
        assert_eq!(ch.v2.target_value, 100);
        assert_eq!(ch.v3.current_position, 0);

        let v2_display =
            ch.current_intensity_normalized(ProcessingEngineType::V2Balanced, 1000);
        assert!(
            (v2_display - 0.5).abs() < 0.01,
            "V2-family engine should read V2 ramp = 0.5, got {}",
            v2_display
        );

        let v3_display =
            ch.current_intensity_normalized(ProcessingEngineType::V3Predictive, 1000);
        assert_eq!(
            v3_display, 0.0,
            "V3 engine should read V3.current_position = 0 (pre-tick), got {}",
            v3_display
        );

        // Now drive V3's current_position directly to a non-zero value
        // and confirm the V3 path picks it up while V2 stays unchanged.
        ch.v3.current_position = 150;
        let v3_after =
            ch.current_intensity_normalized(ProcessingEngineType::V3Predictive, 1000);
        assert!(
            (v3_after - 0.75).abs() < 1e-9,
            "V3 engine should read 150/200 = 0.75, got {}",
            v3_after
        );
        // V2 path is unaffected by V3 state mutation.
        let v2_unchanged =
            ch.current_intensity_normalized(ProcessingEngineType::V2Balanced, 1000);
        assert!((v2_unchanged - 0.5).abs() < 0.01);
    }

    #[test]
    fn test_processing_engine_as_str_round_trips_through_from_str() {
        // as_str / from_str are the wire-format pair used by the Tauri
        // command and the Deserialize impl. Each variant must round-trip
        // back to itself.
        for v in [
            ProcessingEngineType::V2Smooth,
            ProcessingEngineType::V2Balanced,
            ProcessingEngineType::V2Detailed,
            ProcessingEngineType::V2Dynamic,
            ProcessingEngineType::V2Sustained,
            ProcessingEngineType::V3Predictive,
        ] {
            assert_eq!(ProcessingEngineType::from_str(v.as_str()), v);
        }
    }

    #[test]
    fn test_channel_reset_engines_clears_state() {
        let mut ch = Channel::new(ChannelId::A);
        ch.apply_tcode(1.0, None, 1000);
        assert_eq!(ch.v2.target_value, 200);

        ch.reset_engines();
        assert_eq!(ch.v2.target_value, 0);
        assert_eq!(ch.v3.buffer_size(), 0);
        // Config untouched by reset
        assert_eq!(ch.config.intensity.source_axis.as_deref(), Some("L0"));
    }

    // ========================================================================
    // process_command dispatch (core state-sync invariant)
    // ========================================================================

    #[test]
    fn test_process_command_routes_to_linked_channel_only() {
        let mut state = ProcessingState::default();
        // Defaults: A ← L0, B ← R2.
        let cmd = TCodeCommand {
            axis: "L0".to_string(),
            value: 0.8,
            interval_ms: None,
            received_at: 1000,
        };
        state.process_command(&cmd);
        // Engine ingestion happens at tick time, not on command arrival.
        state.replay_pending_intensity_samples(1000);

        // A was linked to L0 → v2 target set to curved 0.8 × 200 = 160.
        assert_eq!(state.channel(ChannelId::A).v2.target_value, 160);
        // B was linked to R2, not L0 → untouched.
        assert_eq!(state.channel(ChannelId::B).v2.target_value, 0);
    }

    #[test]
    fn test_process_command_same_axis_hits_both_when_linked() {
        let mut state = ProcessingState::default();
        // Re-link B's intensity to L0 so both channels share the axis.
        state.channel_mut(ChannelId::B).config.intensity =
            ParameterLinkConfig::linked_source("L0", 0.0, 200.0, CurveType::Linear);

        let cmd = TCodeCommand {
            axis: "L0".to_string(),
            value: 0.5,
            interval_ms: None,
            received_at: 1000,
        };
        state.process_command(&cmd);
        state.replay_pending_intensity_samples(1000);

        assert_eq!(state.channel(ChannelId::A).v2.target_value, 100);
        assert_eq!(state.channel(ChannelId::B).v2.target_value, 100);
    }

    #[test]
    fn test_process_command_ignored_when_no_channel_linked() {
        let mut state = ProcessingState::default();
        let cmd = TCodeCommand {
            axis: "V2".to_string(),
            value: 1.0,
            interval_ms: None,
            received_at: 1000,
        };
        state.process_command(&cmd);
        state.replay_pending_intensity_samples(1000);

        // Neither channel linked to V2 — no engine side-effects.
        assert_eq!(state.channel(ChannelId::A).v2.target_value, 0);
        assert_eq!(state.channel(ChannelId::B).v2.target_value, 0);
        // But axis value IS cached (for later resolve_parameter lookups).
        assert_eq!(state.get_axis_value("V2"), Some(1.0));
    }

    #[test]
    fn test_replay_honors_delay_ms() {
        // With a 50ms delay, a sample at t=1000 shouldn't reach engines until
        // a tick at t >= 1050. A tick at t=1020 should leave engines untouched.
        let mut state = ProcessingState::default();
        state.channel_mut(ChannelId::A).config.intensity.delay_ms = Some(50);

        let cmd = TCodeCommand {
            axis: "L0".to_string(),
            value: 0.8,
            interval_ms: None,
            received_at: 1000,
        };
        state.process_command(&cmd);

        state.replay_pending_intensity_samples(1020);
        assert_eq!(state.channel(ChannelId::A).v2.target_value, 0);

        state.replay_pending_intensity_samples(1080);
        assert_eq!(state.channel(ChannelId::A).v2.target_value, 160);
    }

    // ========================================================================
    // downsample_detailed: v1 (cascade) vs v2 (forward-fill) divergence
    // ========================================================================

    #[test]
    fn test_downsample_detailed_v1_vs_v2_empty_bucket_handling() {
        // Two samples in a 100ms window: a low value in bucket 0 and a peak
        // in bucket 3. Buckets 1 and 2 are empty. This is the fixture that
        // exposes the v1/v2 divergence — a single-sample window gets
        // short-circuited earlier in the function, so 2+ samples are required.
        let ws: u64 = 0;
        let we: u64 = 100;

        let mut ds = Downsampler::default();
        ds.last_value = 0;
        ds.samples.push_back(Sample { timestamp: ws + 5,  value: 20 });
        ds.samples.push_back(Sample { timestamp: ws + 80, value: 200 });

        // v1 (cascade back-fill): empty buckets 1 & 2 inherit bucket 0 = 20.
        // Peak at bucket 3 survives, but the window MAX-driven device
        // intensity is pulled down because only slot 3 shows the peak.
        let v1 = ds.downsample_detailed_v1(ws, we);
        assert_eq!(v1, [20, 20, 20, 200]);

        // v2 (forward-fill): empty buckets 1 & 2 inherit bucket 3 = 200.
        // Peak gets spread across more slots → stronger perceived intensity.
        let v2 = ds.downsample_detailed_v2(ws, we);
        assert_eq!(v2, [20, 200, 200, 200]);

        assert_ne!(v1, v2);
    }

    #[test]
    fn test_downsample_detailed_dispatch_matches_variant() {
        let ws: u64 = 0;
        let we: u64 = 100;
        let mut ds = Downsampler::default();
        ds.samples.push_back(Sample { timestamp: ws + 5,  value: 20 });
        ds.samples.push_back(Sample { timestamp: ws + 80, value: 200 });

        let legacy = ds.downsample_detailed(ws, we, PeakFillStrategy::Legacy);
        let forward = ds.downsample_detailed(ws, we, PeakFillStrategy::Forward);
        assert_eq!(legacy, ds.downsample_detailed_v1(ws, we));
        assert_eq!(forward, ds.downsample_detailed_v2(ws, we));
        assert_ne!(legacy, forward, "v1 and v2 must differ on this fixture");
    }

    #[test]
    fn test_downsample_detailed_preserves_peak_in_middle_bucket() {
        // Peak in bucket 2, stable low values elsewhere. Both variants should
        // preserve it since the peak bucket itself is non-empty.
        let ws: u64 = 0;
        let we: u64 = 100;
        let mut ds = Downsampler::default();
        ds.samples.push_back(Sample { timestamp: ws + 5, value: 50 });
        ds.samples.push_back(Sample { timestamp: ws + 30, value: 50 });
        ds.samples.push_back(Sample { timestamp: ws + 60, value: 180 });
        ds.samples.push_back(Sample { timestamp: ws + 90, value: 50 });
        ds.last_value = 50;

        let v1 = ds.downsample_detailed_v1(ws, we);
        let v2 = ds.downsample_detailed_v2(ws, we);

        // Bucket 2 MAX = 180 in both variants.
        assert_eq!(v1[2], 180);
        assert_eq!(v2[2], 180);
    }

    // ========================================================================
    // Bundled phase sub B: Buttplug feature methods are bus-backed
    // ========================================================================

    #[test]
    fn test_set_buttplug_feature_writes_through_bus_under_bp_namespace() {
        // The pre-refactor `buttplug_features` HashMap is gone — feature
        // values now flow through `input_bus` under the `bp:` prefix.
        // Sub G.3 retired the `get_buttplug_features` shim along with
        // the `buttplug-features` Tauri event; the bus is the only
        // source of truth.
        let mut state = ProcessingState::default();
        state.set_buttplug_feature("Vibrate_0".to_string(), 0.7, 1_000);

        // Direct bus read confirms the namespaced axis exists.
        assert_eq!(state.input_bus.value("bp:Vibrate_0"), Some(0.7));
        // Sibling axis untouched.
        assert_eq!(state.input_bus.value("bp:Vibrate_1"), None);
        // Sentinel: a T-Code axis lives under a non-`bp:` key and the
        // bus prefix filter is the boundary.
        assert_eq!(state.input_bus.value("L0"), None);
    }

    #[test]
    fn test_set_buttplug_feature_uses_caller_supplied_arrival_timestamp() {
        // Sub E carry-over: a single ScalarCmd batch shares one
        // `arrival_ts_ms` so the per-channel watermark either picks up
        // every feature in the batch on this tick or leaves the whole
        // batch for the next. Pass two distinct timestamps and confirm
        // the bus records each call's argument verbatim — no internal
        // `current_time_ms()` substitution.
        let mut state = ProcessingState::default();
        state.set_buttplug_feature("Vibrate_0".to_string(), 0.4, 1_500);
        state.set_buttplug_feature("Vibrate_1".to_string(), 0.6, 1_500);
        state.set_buttplug_feature("Vibrate_2".to_string(), 0.8, 1_700);

        assert_eq!(state.input_bus.latest_timestamp("bp:Vibrate_0"), Some(1_500));
        assert_eq!(state.input_bus.latest_timestamp("bp:Vibrate_1"), Some(1_500));
        assert_eq!(state.input_bus.latest_timestamp("bp:Vibrate_2"), Some(1_700));
    }

    #[test]
    fn test_clear_all_buttplug_features_drops_only_bp_axes() {
        // `clear_all_buttplug_features` now delegates to `bus.clear_prefix("bp:")`.
        // T-Code / gamepad axes live under non-prefixed keys (`L0`, `GP_LX`)
        // and must survive a Buttplug stop command. Fixture covers every
        // `bp:` variant the handlers can write (feature value, control
        // axes, and the persisted PositionWithDuration value the frontend
        // renders) so a future `clear_prefix` regression that only drops
        // a subset is caught.
        let mut state = ProcessingState::default();
        state.set_buttplug_feature("Vibrate_0".to_string(), 0.5, 1_000);
        state.set_buttplug_feature("PositionWithDuration_1".to_string(), 0.7, 1_000);
        state.set_buttplug_linear_cmd(0, 0.3, 200, 1_000);
        state.set_buttplug_rotate_direction(0, true, 1_000);
        state.process_command(&TCodeCommand {
            axis: "L0".to_string(),
            value: 0.9,
            interval_ms: None,
            received_at: 1000,
        });

        // Pre-clear: bus carries `bp:` traffic.
        assert!(state.input_bus.has_any_with_prefix("bp:"));
        state.clear_all_buttplug_features();

        // Buttplug axes gone — every variant.
        assert!(!state.input_bus.has_any_with_prefix("bp:"));
        assert!(state.input_bus.value("bp:Vibrate_0").is_none());
        assert!(state.input_bus.value("bp:PositionWithDuration_1").is_none());
        assert!(state.input_bus.value("bp:LinearCmd_0").is_none());
        assert!(state.input_bus.value("bp:RotateDir_0").is_none());
        // T-Code axis untouched.
        assert_eq!(state.get_axis_value("L0"), Some(0.9));
    }

    // The pre-sub-F watermark + feature-projection tests
    // (`test_buttplug_linear_cmd_watermark_reports_new_arrival_once_per_channel`,
    // `test_buttplug_feature_values_round_trip_position_and_rotate_direction`)
    // were dropped along with `get_buttplug_feature_values`. The same
    // watermark / direction-axis behavior is now covered at the resolver
    // layer by `transforms::buttplug::tests::rotate_*` and the bus-level
    // tests in `input_bus::tests`. The frontend feature-display path is
    // covered by `test_set_buttplug_feature_writes_through_bus_under_bp_namespace`.
}
