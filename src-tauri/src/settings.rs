//! Settings Module
//!
//! Manages application settings with persistence to a JSON file alongside the executable.
//! This enables portable settings that travel with the application.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::processing::ProcessingEngineType;

// ============================================================================
// Settings Structs
// ============================================================================

/// Bluetooth device info for persistence
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SavedBluetoothDevice {
    pub address: String,
    pub name: Option<String>,
}

/// Connection settings
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionSettings {
    /// WebSocket server port (displayed as ws://127.0.0.1:{port})
    pub websocket_port: u16,
    pub auto_open: bool,
    pub show_tcode_monitor: bool,
}

impl Default for ConnectionSettings {
    fn default() -> Self {
        Self {
            websocket_port: 12346,
            auto_open: true,
            show_tcode_monitor: false,
        }
    }
}

/// Bluetooth settings
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BluetoothSettings {
    pub selected_interface: usize,
    pub auto_scan: bool,
    pub auto_connect: bool,
    pub saved_devices: Vec<SavedBluetoothDevice>,
    pub last_device: Option<String>,
}

impl Default for BluetoothSettings {
    fn default() -> Self {
        Self {
            selected_interface: 0,
            auto_scan: true,
            auto_connect: true,
            saved_devices: Vec::new(),
            last_device: None,
        }
    }
}

/// Output/processing settings
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputSettings {
    pub processing_engine: ProcessingEngineType,
    #[serde(default)]
    pub peak_fill: crate::processing::PeakFillStrategy,
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self {
            processing_engine: ProcessingEngineType::V2Smooth,
            peak_fill: crate::processing::PeakFillStrategy::default(),
        }
    }
}

/// Parameter source type
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ParameterSourceType {
    Static,
    Linked,
}

impl Default for ParameterSourceType {
    fn default() -> Self {
        Self::Static
    }
}

/// Parameter source settings - stores both static value and linked range
/// so switching between modes preserves both values
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParameterSourceSettings {
    #[serde(rename = "type")]
    pub source_type: ParameterSourceType,
    pub static_value: f64,
    pub source_axis: String,
    pub range_min: f64,
    pub range_max: f64,
    pub curve: String,
    pub curve_strength: f64,
    #[serde(default)]
    pub midpoint: bool,
    /// Whether input delay is active. Stored separately from `delay_ms` so a
    /// zero value with the toggle on stays distinguishable from "disabled" once
    /// the data round-trips through this flat schema.
    #[serde(default)]
    pub delay_enabled: bool,
    /// Input delay in ms (0-200). Only honored when `delay_ms` is true.
    #[serde(default)]
    pub delay_ms: u32,
    /// Ordered shaping transforms attached to the link by the editor
    /// (sub G.2). Round-trips as `Vec<TransformConfig>` directly into the
    /// runtime `ParameterLinkConfig.transforms`. Per the plan-doc
    /// migration table, saved presets that previously carried the
    /// removed `buttplug_links` key load with an empty `transforms` —
    /// users re-attach their Buttplug-side transforms via the editor.
    /// Sub G.3 retired the legacy field-by-field translation in
    /// `settings_convert.rs`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transforms: Vec<crate::transforms::TransformConfig>,
}

impl ParameterSourceSettings {
    pub fn new_static(value: f64, default_axis: &str, min: f64, max: f64) -> Self {
        Self {
            source_type: ParameterSourceType::Static,
            static_value: value,
            source_axis: default_axis.to_string(),
            range_min: min,
            range_max: max,
            curve: "linear".to_string(),
            curve_strength: 2.0,
            midpoint: false,
            delay_enabled: false,
            delay_ms: 0,
            transforms: Vec::new(),
        }
    }

    pub fn new_linked(axis: &str, min: f64, max: f64, static_fallback: f64) -> Self {
        Self {
            source_type: ParameterSourceType::Linked,
            static_value: static_fallback,
            source_axis: axis.to_string(),
            range_min: min,
            range_max: max,
            curve: "linear".to_string(),
            curve_strength: 2.0,
            midpoint: false,
            delay_enabled: false,
            delay_ms: 0,
            transforms: Vec::new(),
        }
    }
}

/// Input ecosystem type for preset
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum PresetEcosystem {
    Tcode,
    Buttplug,
}

impl Default for PresetEcosystem {
    fn default() -> Self {
        Self::Tcode
    }
}

/// A preset stores channel configuration for both channels
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelPreset {
    pub name: String,
    #[serde(default)]
    pub ecosystem: PresetEcosystem,
    pub channel_a: ChannelSettings,
    pub channel_b: ChannelSettings,
}

/// Channel parameters with full parameter source support
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelSettings {
    pub frequency_source: ParameterSourceSettings,
    pub frequency_balance_source: ParameterSourceSettings,
    pub intensity_balance_source: ParameterSourceSettings,
    pub intensity_source: ParameterSourceSettings,
}

impl ChannelSettings {
    pub fn default_for_channel(channel: char) -> Self {
        let default_axis = if channel == 'A' { "L0" } else { "R2" };
        Self {
            frequency_source: ParameterSourceSettings::new_static(100.0, default_axis, 1.0, 200.0),
            frequency_balance_source: ParameterSourceSettings::new_static(
                128.0,
                default_axis,
                0.0,
                255.0,
            ),
            intensity_balance_source: ParameterSourceSettings::new_static(
                128.0,
                default_axis,
                0.0,
                255.0,
            ),
            intensity_source: ParameterSourceSettings::new_linked(default_axis, 0.0, 20.0, 100.0),
        }
    }
}

impl Default for ChannelSettings {
    fn default() -> Self {
        Self::default_for_channel('A')
    }
}

/// Legacy channel settings for migration from old format
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyChannelSettings {
    pub frequency: f64,
    pub freq_balance: u8,
    pub int_balance: u8,
    pub range_min: u8,
    pub range_max: u8,
}

impl LegacyChannelSettings {
    /// Migrate to new ChannelSettings format
    pub fn migrate(self, channel: char) -> ChannelSettings {
        let default_axis = if channel == 'A' { "L0" } else { "R2" };
        ChannelSettings {
            frequency_source: ParameterSourceSettings::new_static(
                self.frequency,
                default_axis,
                1.0,
                200.0,
            ),
            frequency_balance_source: ParameterSourceSettings::new_static(
                self.freq_balance as f64,
                default_axis,
                0.0,
                255.0,
            ),
            intensity_balance_source: ParameterSourceSettings::new_static(
                self.int_balance as f64,
                default_axis,
                0.0,
                255.0,
            ),
            intensity_source: ParameterSourceSettings::new_linked(
                default_axis,
                self.range_min as f64,
                self.range_max as f64,
                100.0,
            ),
        }
    }
}

/// Gamepad axis direction (positive past +threshold, negative past -threshold)
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum AxisDir {
    Pos,
    Neg,
}

/// One part of a chord (combo). All parts must be simultaneously active for
/// the combo to trigger — a button is "active" while held; an axis is "active"
/// while past its threshold in the given direction.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChordPart {
    #[serde(rename_all = "camelCase")]
    Button { index: u8 },
    #[serde(rename_all = "camelCase")]
    Axis {
        index: u8,
        dir: AxisDir,
        threshold: f64,
    },
}

/// A gamepad binding — single button, single axis, or a multi-part chord.
/// Combos fire on the *transition* of the last part to active, while all
/// other parts are already active. Pressing additional buttons after the
/// combo fires does not retrigger.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum GamepadBinding {
    #[serde(rename_all = "camelCase")]
    Button { index: u8 },
    #[serde(rename_all = "camelCase")]
    Axis {
        index: u8,
        dir: AxisDir,
        threshold: f64,
    },
    #[serde(rename_all = "camelCase")]
    Combo { parts: Vec<ChordPart> },
}

/// Map of action-name → gamepad binding. Action names are camelCase strings
/// matching the frontend dispatch table (e.g. "channelAIntUp"). Free-form
/// HashMap so new actions can be added without schema migrations.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GamepadBindings(pub std::collections::HashMap<String, GamepadBinding>);

impl GamepadBindings {
    pub fn iter_bound(&self) -> impl Iterator<Item = (&str, &GamepadBinding)> + '_ {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }
}

impl Default for GamepadBindings {
    /// Stock Xbox layout. Channel A modulated with LT held, channel B with RT.
    /// Left-stick Y = intensity / freq main. D-pad up/down = balance.
    /// A/B/X/Y = range min/max edges. View = help, Start = toggle pause.
    fn default() -> Self {
        use std::collections::HashMap;
        let mut map: HashMap<String, GamepadBinding> = HashMap::new();
        map.insert("channelAFreqBalDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 4 }, ChordPart::Button { index: 13 }] });
        map.insert("channelAFreqBalUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 4 }, ChordPart::Button { index: 12 }] });
        map.insert("channelAFreqDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 4 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelAFreqRangeMaxDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 4 }, ChordPart::Button { index: 2 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelAFreqRangeMaxUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 4 }, ChordPart::Button { index: 2 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("channelAFreqRangeMinDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 4 }, ChordPart::Button { index: 0 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelAFreqRangeMinUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 4 }, ChordPart::Button { index: 0 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("channelAFreqUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 4 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("channelAIntBalDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 4, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 13 }] });
        map.insert("channelAIntBalUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 4, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 12 }] });
        map.insert("channelAIntDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 4, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelAIntRangeMaxDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 4, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 2 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelAIntRangeMaxUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 4, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 2 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("channelAIntRangeMinDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 4, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 0 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelAIntRangeMinUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 4, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 0 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("channelAIntUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 4, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("channelBFreqBalDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 5 }, ChordPart::Button { index: 13 }] });
        map.insert("channelBFreqBalUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 5 }, ChordPart::Button { index: 12 }] });
        map.insert("channelBFreqDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 5 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelBFreqRangeMaxDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 5 }, ChordPart::Button { index: 2 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelBFreqRangeMaxUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 5 }, ChordPart::Button { index: 2 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("channelBFreqRangeMinDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 5 }, ChordPart::Button { index: 0 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelBFreqRangeMinUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 5 }, ChordPart::Button { index: 0 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("channelBFreqUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Button { index: 5 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("channelBIntBalDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 5, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 13 }] });
        map.insert("channelBIntBalUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 5, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 12 }] });
        map.insert("channelBIntDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 5, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelBIntRangeMaxDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 5, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 2 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelBIntRangeMaxUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 5, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 2 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("channelBIntRangeMinDown".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 5, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 0 }, ChordPart::Axis { index: 1, dir: AxisDir::Pos, threshold: 0.5 }] });
        map.insert("channelBIntRangeMinUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 5, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Button { index: 0 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("channelBIntUp".to_string(), GamepadBinding::Combo { parts: vec![ChordPart::Axis { index: 5, dir: AxisDir::Pos, threshold: 0.5 }, ChordPart::Axis { index: 1, dir: AxisDir::Neg, threshold: 0.5 }] });
        map.insert("help".to_string(), GamepadBinding::Button { index: 8 });
        map.insert("toggleOutputPause".to_string(), GamepadBinding::Button { index: 9 });
        Self(map)
    }
}

/// Keyboard shortcuts
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyboardShortcuts {
    pub channel_a_freq_up: String,
    pub channel_a_freq_down: String,
    pub channel_a_int_up: String,
    pub channel_a_int_down: String,
    pub channel_a_freq_bal_up: String,
    pub channel_a_freq_bal_down: String,
    pub channel_a_int_bal_up: String,
    pub channel_a_int_bal_down: String,
    pub channel_b_freq_up: String,
    pub channel_b_freq_down: String,
    pub channel_b_int_up: String,
    pub channel_b_int_down: String,
    pub channel_b_freq_bal_up: String,
    pub channel_b_freq_bal_down: String,
    pub channel_b_int_bal_up: String,
    pub channel_b_int_bal_down: String,
    pub help: String,
    pub settings: String,
    #[serde(default = "default_toggle_output_pause")]
    pub toggle_output_pause: String,
    #[serde(default)]
    pub cycle_preset: String,
    #[serde(default)]
    pub cycle_preset_forward: String,
    #[serde(default)]
    pub cycle_preset_back: String,
    /// Keys for parameterized actions (`scriptOffsetUp:R2`, `profileNext`,
    /// ...), keyed by action name like the fields above. Empty = unbound.
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, String>,
}

fn default_toggle_output_pause() -> String {
    " ".to_string() // Space bar
}

/// General application settings
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneralSettings {
    pub no_input_behavior: String,
    pub no_input_decay_ms: u32,
    pub update_rate_ms: u32,
    pub save_rate_ms: u32,
    pub show_tcode_monitor: bool,
    pub processing_engine: ProcessingEngineType,
    #[serde(default)]
    pub output_paused: bool,
    /// "off" | "gilrs" | "xinput". Default = xinput on Windows, gilrs elsewhere.
    #[serde(default = "default_gamepad_engine")]
    pub gamepad_engine: String,
    /// Multiplier for continuous stick-driven action adjustments. 1.0 = neutral.
    /// Higher = stick deflection moves values faster; lower = slower.
    #[serde(default = "default_stick_sensitivity")]
    pub gamepad_stick_sensitivity: f64,
    /// How long to hold a button-only gamepad binding before it starts
    /// repeating, in ms. Lower = sooner repeat; higher = more dwell before
    /// auto-fire kicks in.
    #[serde(default = "default_button_repeat_delay_ms")]
    pub gamepad_button_repeat_delay_ms: u32,
    /// Spacing between repeat fires once auto-repeat has begun, in ms.
    #[serde(default = "default_button_repeat_interval_ms")]
    pub gamepad_button_repeat_interval_ms: u32,
    /// Per-channel device intensity cap (0-200). Sent as the V3 BF soft upper
    /// limit and also enforced in software before the B0 write so the cap
    /// holds during the ~100ms window before BF lands on first connect.
    /// Default 200 = no cap. Used as a "soft mode" safety knob.
    #[serde(default = "default_channel_max_intensity")]
    pub channel_a_max_intensity: u8,
    #[serde(default = "default_channel_max_intensity")]
    pub channel_b_max_intensity: u8,
    /// Persistent controller selection (engine-prefixed id, e.g. "xinput:0"
    /// or "gilrs:..."). Empty string = no explicit pick, fall back to the
    /// first connected controller per engine.
    #[serde(default)]
    pub selected_gamepad: String,
}

fn default_stick_sensitivity() -> f64 {
    0.3
}
fn default_button_repeat_delay_ms() -> u32 {
    400
}
fn default_button_repeat_interval_ms() -> u32 {
    100
}
fn default_channel_max_intensity() -> u8 {
    200
}

fn default_gamepad_engine() -> String {
    if cfg!(target_os = "windows") {
        "xinput".to_string()
    } else {
        "gilrs".to_string()
    }
}

impl Default for KeyboardShortcuts {
    fn default() -> Self {
        Self {
            channel_a_freq_up: "q".to_string(),
            channel_a_freq_down: "a".to_string(),
            channel_a_int_up: "r".to_string(),
            channel_a_int_down: "f".to_string(),
            channel_a_freq_bal_up: "w".to_string(),
            channel_a_freq_bal_down: "s".to_string(),
            channel_a_int_bal_up: "e".to_string(),
            channel_a_int_bal_down: "d".to_string(),
            channel_b_freq_up: "[".to_string(),
            channel_b_freq_down: "'".to_string(),
            channel_b_int_up: "i".to_string(),
            channel_b_int_down: "k".to_string(),
            channel_b_freq_bal_up: "p".to_string(),
            channel_b_freq_bal_down: ";".to_string(),
            channel_b_int_bal_up: "o".to_string(),
            channel_b_int_bal_down: "l".to_string(),
            help: "?".to_string(),
            settings: ",".to_string(),
            toggle_output_pause: " ".to_string(), // Space bar
            cycle_preset: String::new(),
            cycle_preset_forward: String::new(),
            cycle_preset_back: String::new(),
            extra: std::collections::BTreeMap::new(),
        }
    }
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            no_input_behavior: "hold".to_string(),
            no_input_decay_ms: 1000,
            update_rate_ms: 50,
            save_rate_ms: 500,
            show_tcode_monitor: false,
            processing_engine: ProcessingEngineType::V2Smooth,
            output_paused: false,
            gamepad_engine: default_gamepad_engine(),
            gamepad_stick_sensitivity: default_stick_sensitivity(),
            gamepad_button_repeat_delay_ms: default_button_repeat_delay_ms(),
            gamepad_button_repeat_interval_ms: default_button_repeat_interval_ms(),
            channel_a_max_intensity: default_channel_max_intensity(),
            channel_b_max_intensity: default_channel_max_intensity(),
            selected_gamepad: String::new(),
        }
    }
}

/// Script player settings (`scripts` section). Every field defaults, so
/// settings files from before the script player load unchanged.
///
/// The behavior fields (`global_offset_ms`, `axes`, `seek_ease_ms`,
/// `patterns_while_paused`, `patterns_without_script`) are the working copy
/// of the active profile: every edit is written back to it, and switching
/// profiles loads the other profile's values here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScriptSettings {
    /// Folders searched (recursively) for `.funscript` files, in priority order.
    pub folders: Vec<String>,
    /// Active media player: "off", "vlc" or "deovr".
    pub player: String,
    pub vlc_host: String,
    pub vlc_port: u16,
    pub vlc_password: String,
    pub deovr_host: String,
    pub deovr_port: u16,
    /// Script file suffix -> T-Code axis. `""` is the bare `name.funscript`.
    /// Earlier entries win when two map to the same axis.
    pub axis_map: Vec<ScriptAxisMapEntry>,
    /// Global timing offset in ms. The script is sampled at
    /// `position - global_offset_ms - axis offset`, so a positive offset
    /// plays the script later (the same sign as MultiFunPlayer).
    pub global_offset_ms: f64,
    pub global_offset_step_ms: f64,
    /// Per-axis settings keyed by axis name (L0..R2).
    pub axes: std::collections::BTreeMap<String, ScriptAxisSettings>,
    /// Ease-in after a seek or (re)start, ms. 0 disables.
    pub seek_ease_ms: u32,
    /// How far the clock may run past the last player report, media ms.
    /// Never below 2 s (see `script::extrapolation_cap`).
    pub max_extrapolation_ms: u32,
    pub interpolation: crate::script::sampler::Interpolation,
    /// Keep blended patterns running while the media is paused.
    pub patterns_while_paused: bool,
    /// Drive pattern-only axes on videos with no matching script. Off by
    /// default, so a saved blend does not start a pattern on any video.
    pub patterns_without_script: bool,
    /// Named behavior profiles. Empty in a file from before profiles: the
    /// built-in set is installed on load and "MFP" becomes active.
    #[serde(default)]
    pub profiles: Vec<ScriptProfile>,
    #[serde(default)]
    pub active_profile: String,
    /// Which set of default script gamepad bindings has been merged into
    /// `gamepadBindings` (0 = none yet). Merged once, so a binding the user
    /// clears stays cleared.
    #[serde(default)]
    pub default_bindings_version: u32,
    /// Default bindings that were not added because their combo was already
    /// bound to something else ("action: existing action").
    #[serde(default)]
    pub binding_conflicts: Vec<String>,
    /// Height (px) of each axis's wave in the "Now playing" strip. View
    /// only; does not affect output.
    #[serde(default = "default_trace_height_px")]
    pub trace_height_px: u32,
    /// Quick-pick values in the "Now playing" dropdowns. A UI convenience,
    /// so global rather than part of a behavior profile.
    #[serde(default)]
    pub presets: ScriptPresets,
}

/// Preset chips for the "Now playing" dropdowns. Sorted, no duplicates.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScriptPresets {
    /// Pattern blend, 0..1.
    pub blend: Vec<f64>,
    /// Pattern speed (MFP multiplier).
    pub speed: Vec<f64>,
    /// Time offsets (ms), shared by the axis offsets and the global offset.
    pub offset_ms: Vec<f64>,
}

impl Default for ScriptPresets {
    fn default() -> Self {
        Self {
            blend: vec![0.0, 0.25, 0.5, 1.0],
            speed: vec![0.5, 1.0, 2.0, 4.0, 8.0, 16.0],
            offset_ms: vec![-200.0, -100.0, 0.0, 100.0, 200.0],
        }
    }
}

/// Sort each preset list, drop non-finite values and near-duplicates.
pub fn normalize_presets(p: &mut ScriptPresets) {
    for list in [&mut p.blend, &mut p.speed, &mut p.offset_ms] {
        list.retain(|v| v.is_finite());
        list.sort_by(|a, b| a.partial_cmp(b).unwrap());
        list.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    }
}

pub const TRACE_HEIGHT_MIN_PX: u32 = 16;
pub const TRACE_HEIGHT_MAX_PX: u32 = 160;

fn default_trace_height_px() -> u32 {
    40
}

/// A named set of script behavior. See `script::profiles`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScriptProfile {
    pub name: String,
    pub description: String,
    pub global_offset_ms: f64,
    pub axes: std::collections::BTreeMap<String, ScriptAxisSettings>,
    pub seek_ease_ms: u32,
    pub patterns_while_paused: bool,
    pub patterns_without_script: bool,
}

impl Default for ScriptProfile {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            global_offset_ms: 0.0,
            axes: std::collections::BTreeMap::new(),
            seek_ease_ms: 500,
            patterns_while_paused: false,
            patterns_without_script: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScriptAxisMapEntry {
    pub suffix: String,
    pub axis: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScriptAxisSettings {
    pub offset_ms: f64,
    pub offset_step_ms: f64,
    pub pattern: crate::script::pattern::PatternKind,
    /// Pattern speed as in MultiFunPlayer: a multiplier on a 4 s base
    /// period, so 1 = 0.25 cycles per second and 16 = 4 per second.
    pub pattern_speed: f64,
    /// 0..1: 0 = script only, 1 = pattern only.
    pub pattern_blend: f64,
    pub blend_step: f64,
    /// Speed step, in the same units as `pattern_speed`.
    pub speed_step: f64,
}

impl Default for ScriptAxisSettings {
    fn default() -> Self {
        Self {
            offset_ms: 0.0,
            offset_step_ms: 10.0,
            pattern: crate::script::pattern::PatternKind::Sine,
            pattern_speed: 1.0,
            pattern_blend: 0.0,
            blend_step: 0.02,
            speed_step: 0.25,
        }
    }
}

pub fn default_script_axis_map() -> Vec<ScriptAxisMapEntry> {
    [("", "L0"), ("stroke", "L0"), ("surge", "L1"), ("sway", "L2"), ("twist", "R0"), ("roll", "R1"), ("pitch", "R2")]
        .iter()
        .map(|(s, a)| ScriptAxisMapEntry { suffix: s.to_string(), axis: a.to_string() })
        .collect()
}

impl Default for ScriptSettings {
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            player: "off".to_string(),
            vlc_host: "127.0.0.1".to_string(),
            vlc_port: 8080,
            vlc_password: String::new(),
            deovr_host: "127.0.0.1".to_string(),
            deovr_port: 23554,
            axis_map: default_script_axis_map(),
            global_offset_ms: 0.0,
            global_offset_step_ms: 10.0,
            axes: std::collections::BTreeMap::new(),
            seek_ease_ms: 500,
            max_extrapolation_ms: 2000,
            interpolation: crate::script::sampler::Interpolation::Pchip,
            patterns_while_paused: false,
            patterns_without_script: false,
            profiles: Vec::new(),
            active_profile: String::new(),
            default_bindings_version: 0,
            binding_conflicts: Vec::new(),
            trace_height_px: default_trace_height_px(),
            presets: ScriptPresets::default(),
        }
    }
}
/// Complete application settings
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub connection: ConnectionSettings,
    pub bluetooth: BluetoothSettings,
    pub output: OutputSettings,
    pub channel_a: ChannelSettings,
    pub channel_b: ChannelSettings,
    pub shortcuts: KeyboardShortcuts,
    pub general: GeneralSettings,
    #[serde(default)]
    pub gamepad_bindings: GamepadBindings,
    #[serde(default)]
    pub scripts: ScriptSettings,
    /// Last selected preset per ecosystem ("tcode" / "buttplug"), restored at
    /// startup so the selector does not come up as "None".
    #[serde(default)]
    pub selected_presets: std::collections::BTreeMap<String, String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            connection: ConnectionSettings::default(),
            bluetooth: BluetoothSettings::default(),
            output: OutputSettings::default(),
            channel_a: ChannelSettings::default_for_channel('A'),
            channel_b: ChannelSettings::default_for_channel('B'),
            shortcuts: KeyboardShortcuts::default(),
            general: GeneralSettings::default(),
            gamepad_bindings: GamepadBindings::default(),
            scripts: ScriptSettings::default(),
            selected_presets: Default::default(),
        }
    }
}

// ============================================================================
// Global State
// ============================================================================

/// Global settings state
static SETTINGS: tokio::sync::OnceCell<Arc<RwLock<AppSettings>>> =
    tokio::sync::OnceCell::const_new();

/// Get settings file path (alongside the executable for portability)
fn get_settings_path() -> PathBuf {
    // Get the directory containing the executable
    let exe_path = std::env::current_exe().expect("Failed to get executable path");
    let exe_dir = exe_path
        .parent()
        .expect("Failed to get executable directory");
    exe_dir.join("settings.json")
}

/// Initialize settings (call once at startup)
pub async fn init_settings() -> &'static Arc<RwLock<AppSettings>> {
    SETTINGS
        .get_or_init(|| async {
            let settings = load_settings_from_disk();
            Arc::new(RwLock::new(settings))
        })
        .await
}

/// Legacy app settings for migration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyAppSettings {
    pub connection: ConnectionSettings,
    pub bluetooth: BluetoothSettings,
    pub output: OutputSettings,
    pub channel_a: LegacyChannelSettings,
    pub channel_b: LegacyChannelSettings,
    pub shortcuts: KeyboardShortcuts,
    #[serde(default)]
    pub general: GeneralSettings,
}

impl LegacyAppSettings {
    fn migrate(self) -> AppSettings {
        AppSettings {
            connection: self.connection,
            bluetooth: self.bluetooth,
            output: self.output,
            channel_a: self.channel_a.migrate('A'),
            channel_b: self.channel_b.migrate('B'),
            shortcuts: self.shortcuts,
            general: self.general,
            gamepad_bindings: GamepadBindings::default(),
            scripts: ScriptSettings::default(),
            selected_presets: Default::default(),
        }
    }
}

/// Load settings from disk with automatic migration from legacy format
fn load_settings_from_disk() -> AppSettings {
    let path = get_settings_path();
    println!("[Settings] Looking for settings at: {:?}", path);

    if path.exists() {
        match fs::read_to_string(&path) {
            Ok(contents) => {
                // First try the new format
                match serde_json::from_str::<AppSettings>(&contents) {
                    Ok(mut settings) => {
                        println!("[Settings] Loaded from {:?}", path);
                        if crate::script::upgrade_settings(&mut settings) {
                            if let Err(e) = save_settings_to_disk(&settings) {
                                println!("[Settings] Failed to save upgraded settings: {}", e);
                            }
                        }
                        return settings;
                    }
                    Err(new_err) => {
                        println!("[Settings] New format parse failed: {}", new_err);

                        // Try legacy format
                        match serde_json::from_str::<LegacyAppSettings>(&contents) {
                            Ok(legacy) => {
                                println!("[Settings] Detected legacy format, migrating...");
                                let mut migrated = legacy.migrate();
                                crate::script::upgrade_settings(&mut migrated);

                                // Save migrated settings
                                if let Err(e) = save_settings_to_disk(&migrated) {
                                    println!("[Settings] Failed to save migrated settings: {}", e);
                                } else {
                                    println!("[Settings] Migration complete, saved new format");
                                }

                                return migrated;
                            }
                            Err(legacy_err) => {
                                println!(
                                    "[Settings] Legacy format parse also failed: {}",
                                    legacy_err
                                );
                                println!(
                                    "[Settings] Will use defaults and overwrite corrupted file"
                                );
                            }
                        }
                    }
                }
            }
            Err(e) => {
                println!("[Settings] Failed to read settings file: {}", e);
            }
        }
    } else {
        println!("[Settings] No settings file found, using defaults");
    }

    let mut defaults = AppSettings::default();
    crate::script::upgrade_settings(&mut defaults);
    // Save defaults to disk so the file exists
    if let Err(e) = save_settings_to_disk(&defaults) {
        println!("[Settings] Failed to save defaults: {}", e);
    }
    defaults
}

/// Save settings to disk
fn save_settings_to_disk(settings: &AppSettings) -> Result<(), String> {
    let path = get_settings_path();
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("Failed to serialize settings: {}", e))?;
    fs::write(&path, json).map_err(|e| format!("Failed to write settings: {}", e))?;
    println!("[Settings] Saved to {:?}", path);
    Ok(())
}

// ============================================================================
// Public API
// ============================================================================

/// Get current settings
pub async fn get_settings() -> AppSettings {
    let state = init_settings().await;
    state.read().await.clone()
}

/// Update all settings
pub async fn update_settings(updates: AppSettings) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    *settings = updates;
    save_settings_to_disk(&settings)
}

/// Update just channel A settings
pub async fn update_channel_a(channel: ChannelSettings) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    settings.channel_a = channel;
    save_settings_to_disk(&settings)
}

/// Update just channel B settings
pub async fn update_channel_b(channel: ChannelSettings) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    settings.channel_b = channel;
    save_settings_to_disk(&settings)
}

/// Update just output settings
pub async fn update_output(output: OutputSettings) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    settings.output = output;
    save_settings_to_disk(&settings)
}

/// Update just connection settings
pub async fn update_connection(connection: ConnectionSettings) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    settings.connection = connection;
    save_settings_to_disk(&settings)
}

/// Update just bluetooth settings
pub async fn update_bluetooth(bluetooth: BluetoothSettings) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    settings.bluetooth = bluetooth;
    save_settings_to_disk(&settings)
}

/// Update just shortcuts
pub async fn update_shortcuts(shortcuts: KeyboardShortcuts) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    settings.shortcuts = shortcuts;
    save_settings_to_disk(&settings)
}

/// Update just gamepad bindings
pub async fn update_gamepad_bindings(bindings: GamepadBindings) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    settings.gamepad_bindings = bindings;
    save_settings_to_disk(&settings)
}

/// Get current gamepad bindings
pub async fn get_gamepad_bindings() -> GamepadBindings {
    let state = init_settings().await;
    state.read().await.gamepad_bindings.clone()
}

/// Update just the script player settings
pub async fn update_scripts(scripts: ScriptSettings) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    settings.scripts = scripts;
    save_settings_to_disk(&settings)
}

/// Remember (or with an empty name, forget) the selected preset for an
/// ecosystem. Writes only when it changed.
pub async fn set_selected_preset(ecosystem: String, name: String) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    let changed = if name.is_empty() {
        settings.selected_presets.remove(&ecosystem).is_some()
    } else {
        settings.selected_presets.insert(ecosystem, name.clone()).as_deref() != Some(name.as_str())
    };
    if changed {
        save_settings_to_disk(&settings)?;
    }
    Ok(())
}

/// Update just general settings
pub async fn update_general(general: GeneralSettings) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    settings.general = general;
    save_settings_to_disk(&settings)
}

// ============================================================================
// Output Pause State
// ============================================================================

/// Get current output pause state
pub async fn get_output_paused() -> bool {
    let state = init_settings().await;
    state.read().await.general.output_paused
}

/// Set output pause state and persist to disk
pub async fn set_output_paused(paused: bool) -> Result<(), String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    settings.general.output_paused = paused;
    save_settings_to_disk(&settings)
}

/// Toggle output pause state and return the new state
pub async fn toggle_output_paused() -> Result<bool, String> {
    let state = init_settings().await;
    let mut settings = state.write().await;
    settings.general.output_paused = !settings.general.output_paused;
    let new_state = settings.general.output_paused;
    save_settings_to_disk(&settings)?;
    Ok(new_state)
}

// ============================================================================
// Presets Management
// ============================================================================

/// Global presets state
static PRESETS: tokio::sync::OnceCell<Arc<RwLock<Vec<ChannelPreset>>>> =
    tokio::sync::OnceCell::const_new();

/// Get presets file path
fn get_presets_path() -> PathBuf {
    let exe_path = std::env::current_exe().expect("Failed to get executable path");
    let exe_dir = exe_path
        .parent()
        .expect("Failed to get executable directory");
    exe_dir.join("presets.json")
}

/// Initialize presets (call once at startup)
pub async fn init_presets() -> &'static Arc<RwLock<Vec<ChannelPreset>>> {
    PRESETS
        .get_or_init(|| async {
            let presets = load_presets_from_disk();
            Arc::new(RwLock::new(presets))
        })
        .await
}

/// Load presets from disk
fn load_presets_from_disk() -> Vec<ChannelPreset> {
    let path = get_presets_path();
    println!("[Presets] Looking for presets at: {:?}", path);

    if path.exists() {
        match fs::read_to_string(&path) {
            Ok(contents) => match serde_json::from_str::<Vec<ChannelPreset>>(&contents) {
                Ok(presets) => {
                    println!("[Presets] Loaded {} presets from {:?}", presets.len(), path);
                    return presets;
                }
                Err(e) => {
                    println!("[Presets] Failed to parse presets: {}", e);
                }
            },
            Err(e) => {
                println!("[Presets] Failed to read presets file: {}", e);
            }
        }
    } else {
        println!("[Presets] No presets file found");
    }

    Vec::new()
}

/// Save presets to disk
fn save_presets_to_disk(presets: &[ChannelPreset]) -> Result<(), String> {
    let path = get_presets_path();
    let json = serde_json::to_string_pretty(presets)
        .map_err(|e| format!("Failed to serialize presets: {}", e))?;
    fs::write(&path, json).map_err(|e| format!("Failed to write presets: {}", e))?;
    println!("[Presets] Saved {} presets to {:?}", presets.len(), path);
    Ok(())
}

/// Get all presets
pub async fn get_presets() -> Vec<ChannelPreset> {
    let state = init_presets().await;
    state.read().await.clone()
}

/// Save a new preset or update existing one with same name
pub async fn save_preset(preset: ChannelPreset) -> Result<(), String> {
    let state = init_presets().await;
    let mut presets = state.write().await;

    // Check if preset with same name exists
    if let Some(existing) = presets.iter_mut().find(|p| p.name == preset.name) {
        *existing = preset;
    } else {
        presets.push(preset);
    }

    save_presets_to_disk(&presets)
}

/// Delete a preset by name
pub async fn delete_preset(name: &str) -> Result<(), String> {
    let state = init_presets().await;
    let mut presets = state.write().await;

    let original_len = presets.len();
    presets.retain(|p| p.name != name);

    if presets.len() == original_len {
        return Err(format!("Preset '{}' not found", name));
    }

    save_presets_to_disk(&presets)
}

/// Reorder presets to match the supplied name list. Names not present in the
/// list keep their relative order and trail the reordered group, so a partial
/// reorder (e.g. just one ecosystem) does not lose entries from the other.
/// Unknown names are ignored.
pub async fn reorder_presets(names: Vec<String>) -> Result<(), String> {
    let state = init_presets().await;
    let mut presets = state.write().await;

    let mut original: Vec<Option<ChannelPreset>> =
        presets.drain(..).map(Some).collect();
    let mut reordered: Vec<ChannelPreset> = Vec::with_capacity(original.len());

    for n in names {
        if let Some(slot) = original
            .iter_mut()
            .find(|s| s.as_ref().map(|p| p.name == n).unwrap_or(false))
        {
            if let Some(p) = slot.take() {
                reordered.push(p);
            }
        }
    }
    // Append any presets not mentioned (preserves their original relative
    // order — important when the UI only sends one ecosystem).
    for slot in original {
        if let Some(p) = slot {
            reordered.push(p);
        }
    }

    *presets = reordered;
    save_presets_to_disk(&presets)
}

/// Rename a preset
pub async fn rename_preset(old_name: &str, new_name: &str) -> Result<(), String> {
    let state = init_presets().await;
    let mut presets = state.write().await;

    // Check if new name already exists
    if presets.iter().any(|p| p.name == new_name) {
        return Err(format!("Preset '{}' already exists", new_name));
    }

    // Find and rename
    if let Some(preset) = presets.iter_mut().find(|p| p.name == old_name) {
        preset.name = new_name.to_string();
        save_presets_to_disk(&presets)
    } else {
        Err(format!("Preset '{}' not found", old_name))
    }
}
