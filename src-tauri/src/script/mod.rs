//! Script player: plays funscripts synced to VLC or DeoVR, so MultiFunPlayer
//! does not need to run alongside.
//!
//! The player writes ordinary T-Code axis names (L0..R2) into the same input
//! path WebSocket T-Code uses (`ProcessingState::process_command`), so presets
//! and `ParameterSource` links keep working unchanged. While it drives an axis
//! it owns it: inbound WebSocket T-Code for that axis is dropped
//! (`ownership.rs`). It keeps owning through a pause (the script player
//! overrides external input for the whole video) and releases only after
//! ramping the axis to 0. When nothing plays, everything behaves as before.
//!
//! Tasks:
//! - one source task (VLC poller or DeoVR connection) feeding [`SourceState`];
//! - the ~100 Hz player loop ([`run_player_loop`]) that loads scripts on media
//!   change, runs [`player::PlayerCore`] and applies its writes, and
//!   publishes status.
//!
//! Writes carry `interval_ms: None`. At 100 Hz each sample already *is* the
//! curve, so it is fed to the engine as dense instantaneous samples: the
//! selected engine's downsampler (and peak-fill strategy) shapes them into
//! the 25 ms device slots. A T-Code `I<n>` ramp per sample would instead make
//! the V2 ramp the authority for every window, bypass the downsampler, and
//! add up to one interval of lag for no gain in smoothness.

pub mod bindings;
pub mod clock;
pub mod deovr;
pub mod funscript;
pub mod library;
pub mod naming;
pub mod ownership;
pub mod pattern;
pub mod player;
pub mod profiles;
pub mod sampler;
pub mod source;
pub mod vlc;

use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::Emitter;

use crate::settings::{ScriptAxisSettings, ScriptSettings};
use crate::{get_app_handle, log_info, log_warn};
use library::{FolderReport, Library};
use player::{AxisDriver, CoreInput, PatternInput, PlayerCore, Snapshot};
use sampler::Sampler;
use source::{now_ms, LinkState, SourceState};

const TICK: Duration = Duration::from_millis(10);
const STATUS_EVERY_MS: f64 = 200.0;
/// The trace graph gets every tick's sample, batched into ~30 events a second.
const TRACE_EVERY_MS: f64 = 33.0;
/// Cap on buffered samples if emitting stalls (about 1 s at 100 Hz).
const TRACE_MAX_SAMPLES: usize = 100;
/// No report for this long and the player stops driving and releases its axes.
const VLC_STALE_MS: f64 = 2000.0;
const DEOVR_STALE_MS: f64 = 3000.0;
/// The clock may run this far (media ms) past the top of the last report's
/// window. VLC publishes changes up to ~550 ms apart and DeoVR about once a
/// second, so less than this would freeze the script between reports. The
/// stale window still stops and ramps down a player that stops answering.
const MIN_EXTRAPOLATION_MS: f64 = 2000.0;
/// DeoVR's reports are exact positions, within this network jitter (ms).
const DEOVR_TOLERANCE_MS: f64 = 60.0;

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

/// What a source connection is keyed on: changing any of it reconnects.
#[derive(Debug, Clone, PartialEq)]
struct SourceKey {
    kind: String,
    host: String,
    port: u16,
    password: String,
}

impl SourceKey {
    fn from(s: &ScriptSettings) -> Option<Self> {
        match s.player.as_str() {
            "vlc" => Some(Self {
                kind: "vlc".into(),
                host: s.vlc_host.trim().to_string(),
                port: s.vlc_port,
                password: s.vlc_password.clone(),
            }),
            "deovr" => Some(Self {
                kind: "deovr".into(),
                host: s.deovr_host.trim().to_string(),
                port: s.deovr_port,
                password: String::new(),
            }),
            _ => None,
        }
    }

    fn report_model(&self) -> clock::ReportModel {
        if self.kind == "deovr" {
            clock::ReportModel::Precise { tolerance_ms: DEOVR_TOLERANCE_MS }
        } else {
            clock::ReportModel::Quantized
        }
    }

    fn stale_ms(&self) -> f64 {
        if self.kind == "deovr" {
            DEOVR_STALE_MS
        } else {
            VLC_STALE_MS
        }
    }
}

/// The clock's extrapolation cap for a source kind. Not part of the key: a
/// change is applied to the running clock in place, without reconnecting.
fn extrapolation_cap(_kind: &str, s: &ScriptSettings) -> f64 {
    (s.max_extrapolation_ms as f64).max(MIN_EXTRAPOLATION_MS)
}

struct Shared {
    settings: Arc<ScriptSettings>,
    /// Bumped when anything that changes which scripts load changes.
    load_epoch: u64,
    /// Bumped by discrete jumps (resets) so every driven axis eases.
    jump_epoch: u64,
    source: Option<(SourceKey, Arc<Mutex<SourceState>>, tauri::async_runtime::JoinHandle<()>)>,
    status: ScriptStatus,
    folders: Vec<FolderReport>,
}

fn shared() -> &'static Mutex<Shared> {
    static SHARED: OnceLock<Mutex<Shared>> = OnceLock::new();
    SHARED.get_or_init(|| {
        Mutex::new(Shared {
            settings: Arc::new(ScriptSettings::default()),
            load_epoch: 0,
            jump_epoch: 0,
            source: None,
            status: ScriptStatus::default(),
            folders: Vec::new(),
        })
    })
}

static PERSIST_GEN: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Status published to the frontend
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AxisStatus {
    pub axis: String,
    /// Script file name driving this axis, if one matched.
    pub script: Option<String>,
    /// True while the player owns the axis (WebSocket T-Code is dropped).
    pub owned: bool,
    pub value: Option<f64>,
    pub offset_ms: f64,
    pub offset_step_ms: f64,
    pub pattern: pattern::PatternKind,
    /// MFP-style speed multiplier (see `pattern.rs`).
    pub pattern_speed: f64,
    pub pattern_blend: f64,
}

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInfo {
    pub name: String,
    pub description: String,
    pub builtin: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScriptStatus {
    pub player: String,
    pub link: LinkState,
    pub link_detail: Option<String>,
    pub media: Option<String>,
    pub playing: bool,
    pub position_ms: Option<f64>,
    pub duration_ms: Option<f64>,
    pub rate: f64,
    pub stale: bool,
    pub global_offset_ms: f64,
    pub global_offset_step_ms: f64,
    pub axes: Vec<AxisStatus>,
    pub load_errors: Vec<String>,
    pub scripts_found: usize,
    pub active_profile: String,
    pub profiles: Vec<ProfileInfo>,
}

impl Default for ScriptStatus {
    fn default() -> Self {
        Self {
            player: "off".into(),
            link: LinkState::Off,
            link_detail: None,
            media: None,
            playing: false,
            position_ms: None,
            duration_ms: None,
            rate: 1.0,
            stale: false,
            global_offset_ms: 0.0,
            global_offset_step_ms: 10.0,
            axes: Vec::new(),
            load_errors: Vec::new(),
            scripts_found: 0,
            active_profile: String::new(),
            profiles: Vec::new(),
        }
    }
}

/// One axis in one trace sample.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TraceAxis {
    pub axis: String,
    pub script: Option<f64>,
    pub pattern: Option<f64>,
    pub blend: f64,
    pub out: f64,
    /// Display only: predicted values `player::LOOKAHEAD_MS` ahead. `None`
    /// on release ramps. Never written to the device.
    pub script_ahead: Option<f64>,
    pub pattern_ahead: Option<f64>,
    pub out_ahead: Option<f64>,
}

/// Every axis the player wrote on one tick.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TraceSample {
    /// Player clock (ms, monotonic since app start).
    pub t: f64,
    pub axes: Vec<TraceAxis>,
}

/// The `script-player-trace` event: the samples since the last one.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TraceBatch {
    pub samples: Vec<TraceSample>,
}

/// Collects per-tick traces and hands out a batch every `TRACE_EVERY_MS`.
/// Ticks that write nothing add nothing, so an idle or paused player emits
/// no trace events.
#[derive(Debug, Default)]
struct TraceBatcher {
    pending: Vec<TraceSample>,
    last_emit_ms: f64,
}

impl TraceBatcher {
    fn push(&mut self, now_ms: f64, traces: &[(String, player::AxisTrace)]) {
        if traces.is_empty() {
            return;
        }
        if self.pending.len() >= TRACE_MAX_SAMPLES {
            self.pending.remove(0);
        }
        self.pending.push(TraceSample {
            t: now_ms,
            axes: traces
                .iter()
                .map(|(axis, tr)| TraceAxis {
                    axis: axis.clone(),
                    script: tr.script,
                    pattern: tr.pattern,
                    blend: tr.blend,
                    out: tr.out,
                    script_ahead: tr.script_ahead,
                    pattern_ahead: tr.pattern_ahead,
                    out_ahead: tr.out_ahead,
                })
                .collect(),
        });
    }

    fn take_due(&mut self, now_ms: f64) -> Option<TraceBatch> {
        if self.pending.is_empty() || now_ms - self.last_emit_ms < TRACE_EVERY_MS {
            return None;
        }
        self.last_emit_ms = now_ms;
        Some(TraceBatch { samples: std::mem::take(&mut self.pending) })
    }
}

fn axis_settings(s: &ScriptSettings, axis: &str) -> ScriptAxisSettings {
    s.axes.get(axis).cloned().unwrap_or_default()
}

/// The media name as a matcher should see it: basename, percent-decoded
/// (DeoVR sends URLs).
pub fn media_display_name(media: &str) -> String {
    vlc::percent_decode(naming::basename(media))
}

// ---------------------------------------------------------------------------
// Settings application
// ---------------------------------------------------------------------------

/// Edit the live settings atomically: `edit` runs on a copy under the shared
/// lock, so two concurrent edits (a held gamepad button and the settings
/// tab) cannot lose each other's change. `edit` returns whether the change
/// is a discrete jump that should ease. Does not persist.
pub fn update_settings<F>(edit: F) -> Result<ScriptSettings, String>
where
    F: FnOnce(&mut ScriptSettings) -> Result<bool, String>,
{
    let mut sh = shared().lock().unwrap();
    let mut next = (*sh.settings).clone();
    let jump = edit(&mut next)?;
    profiles::normalize(&mut next);
    profiles::sync_active(&mut next);
    crate::settings::normalize_presets(&mut next.presets);
    if jump {
        sh.jump_epoch += 1;
    }
    apply_locked(&mut sh, next.clone());
    Ok(next)
}

fn apply_locked(sh: &mut Shared, new: ScriptSettings) {
    let old = sh.settings.clone();
    let reload = old.folders != new.folders
        || old.axis_map != new.axis_map
        || old.interpolation != new.interpolation;
    let key = SourceKey::from(&new);
    if reload {
        sh.load_epoch += 1;
    }
    let current_key = sh.source.as_ref().map(|(k, _, _)| k.clone());
    if current_key != key {
        // The player loop sees the source go away and ramps owned axes down
        // before releasing them; nothing to do with ownership here.
        if let Some((_, _, handle)) = sh.source.take() {
            handle.abort();
        }
        if let Some(key) = key {
            log_info!("[script] player source: {} {}:{}", key.kind, key.host, key.port);
            let cap = extrapolation_cap(&key.kind, &new);
            let state = Arc::new(Mutex::new(SourceState::new(now_ms(), cap, key.report_model())));
            let st = state.clone();
            let k = key.clone();
            let handle = tauri::async_runtime::spawn(async move {
                if k.kind == "vlc" {
                    vlc::run(k.host, k.port, k.password, st).await
                } else {
                    deovr::run(k.host, k.port, st).await
                }
            });
            sh.source = Some((key, state, handle));
        }
    } else if let Some((key, state, _)) = &sh.source {
        let cap = extrapolation_cap(&key.kind, &new);
        state.lock().unwrap().clock.set_max_extrapolation_ms(cap);
    }
    sh.settings = Arc::new(new);
}

fn current_settings() -> Arc<ScriptSettings> {
    shared().lock().unwrap().settings.clone()
}

/// Persist the in-memory settings shortly after the last change, so a held
/// gamepad button does not write the settings file on every repeat.
fn schedule_persist() {
    let gen = PERSIST_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        if PERSIST_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        let s = (*current_settings()).clone();
        if let Err(e) = crate::settings::update_scripts(s).await {
            log_warn!("[script] failed to save settings: {}", e);
        }
    });
}

/// Pure settings edit behind the `script_nudge` command. `target` is
/// "global" or an axis name; `op` is "up", "down" or "reset"; `scale`
/// multiplies the step (stick deflection, 1.0 for buttons). Returns whether
/// the edit is a discrete jump (a reset or a shape change) that the output
/// should ease over; small steps apply instantly.
pub fn nudge_settings(s: &mut ScriptSettings, target: &str, field: &str, op: &str, scale: f64) -> Result<bool, String> {
    let dir = match op {
        "up" => 1.0,
        "down" => -1.0,
        "reset" => 0.0,
        _ => return Err(format!("unknown op {op}")),
    };
    let scale = if scale.is_finite() { scale.clamp(0.0, 1.0) } else { 1.0 };
    match (target, field) {
        ("global", "offset") => {
            if op == "reset" {
                s.global_offset_ms = 0.0;
            } else {
                s.global_offset_ms = round_ms(s.global_offset_ms + dir * s.global_offset_step_ms * scale);
            }
        }
        (axis, "offset" | "blend" | "speed" | "pattern") => {
            if ownership::axis_index(axis).is_none() {
                return Err(format!("unknown axis {axis}"));
            }
            let entry = s.axes.entry(axis.to_uppercase()).or_default();
            match (field, op) {
                ("offset", "reset") => entry.offset_ms = 0.0,
                ("offset", _) => {
                    entry.offset_ms = round_ms(entry.offset_ms + dir * entry.offset_step_ms * scale)
                }
                ("blend", "reset") => entry.pattern_blend = 0.0,
                ("blend", _) => {
                    entry.pattern_blend =
                        round_to(entry.pattern_blend + dir * entry.blend_step * scale, 1000.0).clamp(0.0, 1.0)
                }
                ("speed", "reset") => entry.pattern_speed = 1.0,
                ("speed", _) => {
                    entry.pattern_speed = round_to(entry.pattern_speed + dir * entry.speed_step * scale, 1000.0)
                        .clamp(0.0, pattern::MAX_SPEED)
                }
                ("pattern", "reset") => entry.pattern = pattern::PatternKind::Sine,
                ("pattern", _) => entry.pattern = cycle_pattern(entry.pattern, dir),
                _ => unreachable!(),
            }
        }
        _ => return Err(format!("unknown field {field}")),
    }
    Ok(op == "reset" || field == "pattern")
}

/// Pure settings edit behind `script_set_axis`: set `field` of `target`
/// ("global" or an axis) to an absolute `value`, clamped exactly as
/// `nudge_settings` clamps. `value` is a number, or a shape name for
/// "pattern". Returns whether the output should ease: a shape change, or a
/// blend jump larger than one blend step. Offset jumps past
/// `player::OFFSET_JUMP_MS` are eased by the player itself.
pub fn set_axis_settings(s: &mut ScriptSettings, target: &str, field: &str, value: &serde_json::Value) -> Result<bool, String> {
    let num = || {
        value
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("{field} needs a finite number, got {value}"))
    };
    match (target, field) {
        ("global", "offset") => {
            s.global_offset_ms = round_ms(num()?);
            Ok(false)
        }
        (axis, "offset" | "blend" | "speed" | "pattern") => {
            if ownership::axis_index(axis).is_none() {
                return Err(format!("unknown axis {axis}"));
            }
            let entry = s.axes.entry(axis.to_uppercase()).or_default();
            match field {
                "offset" => {
                    entry.offset_ms = round_ms(num()?);
                    Ok(false)
                }
                "blend" => {
                    let next = round_to(num()?, 1000.0).clamp(0.0, 1.0);
                    let jump = (next - entry.pattern_blend).abs() > entry.blend_step + 1e-9;
                    entry.pattern_blend = next;
                    Ok(jump)
                }
                "speed" => {
                    entry.pattern_speed = round_to(num()?, 1000.0).clamp(0.0, pattern::MAX_SPEED);
                    Ok(false)
                }
                _ => {
                    let name = value.as_str().ok_or("pattern needs a shape name")?;
                    let kind: pattern::PatternKind = serde_json::from_value(serde_json::Value::String(name.to_lowercase()))
                        .map_err(|_| format!("unknown pattern {name}"))?;
                    let changed = kind != entry.pattern;
                    entry.pattern = kind;
                    Ok(changed)
                }
            }
        }
        _ => Err(format!("unknown field {field}")),
    }
}

/// Pure edit behind `script_preset`: add or remove a preset chip. `kind` is
/// "blend", "speed" or "offset" (shared by the axis and global offsets).
/// Values are clamped like the settings they jump to, and each list stays
/// sorted and free of duplicates.
pub fn edit_preset(s: &mut ScriptSettings, kind: &str, op: &str, value: f64) -> Result<(), String> {
    if !value.is_finite() {
        return Err("preset needs a finite number".into());
    }
    let (list, v) = match kind {
        "blend" => (&mut s.presets.blend, round_to(value, 1000.0).clamp(0.0, 1.0)),
        "speed" => (&mut s.presets.speed, round_to(value, 1000.0).clamp(0.0, pattern::MAX_SPEED)),
        "offset" => (&mut s.presets.offset_ms, round_ms(value)),
        _ => return Err(format!("unknown preset kind {kind}")),
    };
    match op {
        "add" => list.push(v),
        "remove" => list.retain(|x| (x - v).abs() > 1e-6),
        _ => return Err(format!("unknown preset op {op}")),
    }
    crate::settings::normalize_presets(&mut s.presets);
    Ok(())
}

fn round_to(v: f64, per_unit: f64) -> f64 {
    (v * per_unit).round() / per_unit
}

fn cycle_pattern(k: pattern::PatternKind, dir: f64) -> pattern::PatternKind {
    use pattern::PatternKind::*;
    let all = [Sine, Triangle, Saw, Square];
    let i = all.iter().position(|x| *x == k).unwrap_or(0) as i32;
    let step = if dir < 0.0 { -1 } else { 1 };
    all[(i + step).rem_euclid(all.len() as i32) as usize]
}

fn round_ms(v: f64) -> f64 {
    ((v * 10.0).round() / 10.0).clamp(-60_000.0, 60_000.0)
}

// ---------------------------------------------------------------------------
// Script loading
// ---------------------------------------------------------------------------

struct Loaded {
    drivers: BTreeMap<String, AxisDriver>,
    errors: Vec<String>,
    library: Library,
}

fn load_for_media(settings: &ScriptSettings, media: &str) -> Loaded {
    let library = library::scan(&settings.folders);
    let resolved = library.resolve(&media_display_name(media));
    let mut drivers = BTreeMap::new();
    let mut errors = Vec::new();
    let mut tried: Vec<String> = Vec::new();
    // Axis-map rows in order: the upper row wins an axis.
    for row in &settings.axis_map {
        let axis = row.axis.trim().to_uppercase();
        if ownership::axis_index(&axis).is_none() || drivers.contains_key(&axis) {
            continue;
        }
        let want = row.suffix.trim().to_lowercase();
        let Some((path, _)) = resolved
            .iter()
            .find(|(_, sfx)| sfx.as_deref().unwrap_or("") == want)
        else {
            continue;
        };
        if tried.contains(path) {
            continue;
        }
        tried.push(path.clone());
        let file = naming::basename(path).to_string();
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                errors.push(format!("{file}: {e}"));
                continue;
            }
        };
        match funscript::parse_funscript(&text) {
            Ok(parsed) => match Sampler::new(&parsed.script, settings.interpolation) {
                Some(s) => {
                    drivers.insert(axis, AxisDriver::new(s, file));
                }
                None => errors.push(format!("{file}: no actions")),
            },
            Err(e) => errors.push(format!("{file}: {e}")),
        }
    }
    Loaded { drivers, errors, library }
}

// ---------------------------------------------------------------------------
// Player loop
// ---------------------------------------------------------------------------

/// Bring a loaded settings file up to date: install the built-in profiles on
/// first run and merge the default script gamepad bindings once. Returns
/// whether anything changed (so the caller saves).
pub fn upgrade_settings(app: &mut crate::settings::AppSettings) -> bool {
    let mut changed = profiles::normalize(&mut app.scripts);
    if app.scripts.default_bindings_version < bindings::DEFAULT_BINDINGS_VERSION {
        let conflicts = bindings::merge_defaults(&mut app.gamepad_bindings);
        for c in &conflicts {
            println!("[Settings] script binding not pre-mapped: {c}");
        }
        app.scripts.binding_conflicts = conflicts;
        app.scripts.default_bindings_version = bindings::DEFAULT_BINDINGS_VERSION;
        changed = true;
    }
    changed
}

pub async fn init() {
    let s = crate::settings::get_settings().await.scripts;
    let _ = update_settings(|cur| {
        *cur = s;
        Ok(false)
    });
    tauri::async_runtime::spawn(run_player_loop());
}

/// One tick's view of the source.
#[derive(Debug, Clone)]
struct SourceView {
    link: LinkState,
    detail: Option<String>,
    media: Option<String>,
    media_epoch: u64,
    seek_epoch: u64,
    playing: bool,
    position_ms: f64,
    duration_ms: Option<f64>,
    rate: f64,
    fresh: bool,
}

async fn run_player_loop() {
    let mut interval = tokio::time::interval(TICK);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut core = PlayerCore::default();
    let mut load_errors: Vec<String> = Vec::new();
    let mut scripts_found = 0usize;
    let mut loaded_key: Option<(u64, u64, Option<String>)> = None; // (load_epoch, media_epoch, media)
    let mut last_status_ms = f64::MIN;
    let mut last_status: Option<ScriptStatus> = None;
    let mut last_mask = 0u8;
    let mut traces = TraceBatcher::default();

    loop {
        interval.tick().await;
        let now = now_ms();
        let (settings, load_epoch, jump_epoch, source) = {
            let sh = shared().lock().unwrap();
            (
                sh.settings.clone(),
                sh.load_epoch,
                sh.jump_epoch,
                sh.source.as_ref().map(|(k, s, _)| (k.clone(), s.clone())),
            )
        };

        let view = source.as_ref().map(|(key, st)| {
            let s = st.lock().unwrap();
            SourceView {
                link: s.link,
                detail: s.detail.clone(),
                media: s.media.clone(),
                media_epoch: s.media_epoch,
                seek_epoch: s.seek_epoch,
                playing: s.clock.playing(),
                position_ms: s.clock.position_ms(now),
                duration_ms: s.clock.duration_ms(),
                rate: s.clock.rate(),
                fresh: s.clock.report_age_ms(now).is_some_and(|a| a <= key.stale_ms()),
            }
        });
        let media = view.as_ref().and_then(|v| v.media.clone());

        // (Re)load scripts on media or settings change. Axes that lose their
        // driver are ramped down by the core on the next tick.
        let want = (load_epoch, view.as_ref().map(|v| v.media_epoch).unwrap_or(0), media.clone());
        if loaded_key.as_ref() != Some(&want) {
            let mut drivers = BTreeMap::new();
            load_errors.clear();
            if let Some(m) = media.clone() {
                let s = settings.clone();
                match tokio::task::spawn_blocking(move || load_for_media(&s, &m)).await {
                    Ok(l) => {
                        scripts_found = l.library.files.len();
                        shared().lock().unwrap().folders = l.library.folders.clone();
                        let name = media_display_name(media.as_deref().unwrap_or(""));
                        if l.drivers.is_empty() {
                            log_info!("[script] no script for {}", name);
                        } else {
                            log_info!(
                                "[script] loaded {} for {}",
                                l.drivers.iter().map(|(a, d)| format!("{a}={}", d.script_name.as_deref().unwrap_or("-"))).collect::<Vec<_>>().join(", "),
                                name
                            );
                        }
                        drivers = l.drivers;
                        load_errors = l.errors;
                    }
                    Err(e) => load_errors = vec![format!("script load failed: {e}")],
                }
            }
            core.replace_drivers(drivers, view.as_ref().map(|v| v.seek_epoch).unwrap_or(0));
            loaded_key = Some(want);
        }

        let live = view
            .as_ref()
            .is_some_and(|v| v.link == LinkState::Connected && v.fresh && v.media.is_some());
        let snap = match &view {
            Some(v) => Snapshot { live, playing: v.playing, position_ms: v.position_ms, seek_epoch: v.seek_epoch },
            None => Snapshot { live: false, ..Default::default() },
        };

        // A blended pattern can need a pattern-only driver before any exist.
        let wants_patterns = live && settings.axes.values().any(|a| a.pattern_blend > 0.0);
        let out = if core.is_idle() && !wants_patterns {
            Default::default()
        } else {
            let state = crate::processing::get_processing_state().await;
            let held: BTreeMap<String, f64> = {
                let guard = state.read().await;
                ownership::AXES
                    .iter()
                    .filter_map(|a| guard.input_bus.value(a).map(|v| (a.to_string(), v)))
                    .collect()
            };
            let input = CoreInput {
                now_ms: now,
                snap,
                global_offset_ms: settings.global_offset_ms,
                axis_offsets_ms: ownership::AXES
                    .iter()
                    .map(|a| (a.to_string(), axis_settings(&settings, a).offset_ms))
                    .collect(),
                ease_ms: settings.seek_ease_ms as f64,
                held,
                jump_epoch,
                patterns: ownership::AXES
                    .iter()
                    .map(|a| {
                        let ax = axis_settings(&settings, a);
                        (
                            a.to_string(),
                            PatternInput {
                                kind: ax.pattern,
                                speed_hz: pattern::speed_to_hz(ax.pattern_speed),
                                blend: ax.pattern_blend,
                                while_paused: settings.patterns_while_paused,
                            },
                        )
                    })
                    .collect(),
                patterns_without_script: settings.patterns_without_script,
            };
            let out = core.tick(&input);
            if !out.writes.is_empty() {
                let received_at = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let mut guard = state.write().await;
                for (axis, value) in &out.writes {
                    guard.process_command(&crate::processing::TCodeCommand {
                        axis: axis.clone(),
                        value: *value,
                        interval_ms: None,
                        received_at,
                    });
                }
            }
            out
        };
        if out.owned_mask != last_mask {
            ownership::set_owned_mask(out.owned_mask);
            last_mask = out.owned_mask;
        }

        traces.push(now, &out.traces);
        if let Some(batch) = traces.take_due(now) {
            if let Some(h) = get_app_handle() {
                let _ = h.emit("script-player-trace", &batch);
            }
        }

        if now - last_status_ms >= STATUS_EVERY_MS {
            last_status_ms = now;
            let status = build_status(&settings, view.as_ref(), live, &core, out.owned_mask, &load_errors, scripts_found);
            shared().lock().unwrap().status = status.clone();
            if last_status.as_ref() != Some(&status) {
                if let Some(h) = get_app_handle() {
                    let _ = h.emit("script-player-status", &status);
                }
                last_status = Some(status);
            }
        }
    }
}

fn build_status(
    settings: &ScriptSettings,
    view: Option<&SourceView>,
    live: bool,
    core: &PlayerCore,
    owned_mask: u8,
    load_errors: &[String],
    scripts_found: usize,
) -> ScriptStatus {
    let axes = ownership::AXES
        .iter()
        .map(|a| {
            let ax = axis_settings(settings, a);
            let d = core.drivers.get(*a);
            AxisStatus {
                axis: a.to_string(),
                script: d.and_then(|d| d.script_name.clone()),
                owned: ownership::is_owned_in(owned_mask, a),
                value: if live { d.and_then(|d| d.last_out()) } else { None },
                offset_ms: ax.offset_ms,
                offset_step_ms: ax.offset_step_ms,
                pattern: ax.pattern,
                pattern_speed: ax.pattern_speed,
                pattern_blend: ax.pattern_blend,
            }
        })
        .collect();
    let mut st = ScriptStatus {
        player: settings.player.clone(),
        global_offset_ms: settings.global_offset_ms,
        global_offset_step_ms: settings.global_offset_step_ms,
        axes,
        load_errors: load_errors.to_vec(),
        scripts_found,
        active_profile: settings.active_profile.clone(),
        profiles: settings
            .profiles
            .iter()
            .map(|p| ProfileInfo {
                name: p.name.clone(),
                description: p.description.clone(),
                builtin: profiles::builtin(&p.name).is_some(),
            })
            .collect(),
        ..Default::default()
    };
    if let Some(v) = view {
        st.link = v.link;
        st.link_detail = v.detail.clone();
        st.media = v.media.as_deref().map(media_display_name);
        st.playing = v.playing && live;
        st.position_ms = v.media.as_ref().map(|_| (v.position_ms / 100.0).round() * 100.0);
        st.duration_ms = v.duration_ms;
        st.rate = v.rate;
        st.stale = v.media.is_some() && !live;
    }
    st
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn script_get_settings() -> Result<ScriptSettings, String> {
    Ok((*current_settings()).clone())
}

#[tauri::command]
pub async fn script_save_settings(settings: ScriptSettings) -> Result<ScriptSettings, String> {
    let applied = update_settings(move |cur| {
        *cur = settings;
        Ok(false)
    })?;
    crate::settings::update_scripts(applied.clone()).await?;
    Ok(applied)
}

#[tauri::command]
pub async fn script_get_status() -> Result<ScriptStatus, String> {
    Ok(shared().lock().unwrap().status.clone())
}

#[tauri::command]
pub async fn script_nudge(target: String, field: String, op: String, scale: Option<f64>) -> Result<ScriptSettings, String> {
    let s = update_settings(|cur| nudge_settings(cur, &target, &field, &op, scale.unwrap_or(1.0)))?;
    schedule_persist();
    Ok(s)
}

/// Set one script value outright (pattern, blend, speed, offset, or the
/// global offset). Applied live, persisted after a short debounce, so a
/// slider drag applies every step but writes the file once.
#[tauri::command]
pub async fn script_set_axis(target: String, field: String, value: serde_json::Value) -> Result<ScriptSettings, String> {
    let s = update_settings(|cur| set_axis_settings(cur, &target, &field, &value))?;
    schedule_persist();
    Ok(s)
}

/// Add or remove a preset chip (`op` "add" or "remove").
#[tauri::command]
pub async fn script_preset(kind: String, op: String, value: f64) -> Result<ScriptSettings, String> {
    let s = update_settings(|cur| edit_preset(cur, &kind, &op, value).map(|_| false))?;
    schedule_persist();
    Ok(s)
}

/// Profile operations: `op` is "select" (by `name`), "number" (1-based
/// `number`), "next", "prev", "create" (`name`, from the current behavior),
/// "delete" (`name`) or "restore" (`name`, a built-in, to shipped values).
/// Switching is a discrete jump, so driven axes ease to the new behavior.
pub fn profile_op(s: &mut ScriptSettings, op: &str, name: Option<&str>, number: Option<usize>) -> Result<bool, String> {
    let need_name = || name.map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| format!("{op} needs a name"));
    match op {
        "select" => profiles::select(s, need_name()?)?,
        "number" => profiles::select_number(s, number.ok_or("number needs a number")?)?,
        "next" => profiles::step(s, 1)?,
        "prev" => profiles::step(s, -1)?,
        "create" => profiles::create(s, need_name()?)?,
        "delete" => profiles::delete(s, need_name()?)?,
        "restore" => profiles::restore(s, need_name()?)?,
        other => return Err(format!("unknown profile op {other}")),
    }
    Ok(true)
}

#[tauri::command]
pub async fn script_profile(op: String, name: Option<String>, number: Option<usize>) -> Result<ScriptSettings, String> {
    let s = update_settings(|cur| profile_op(cur, &op, name.as_deref(), number))?;
    crate::settings::update_scripts(s.clone()).await?;
    Ok(s)
}

/// Height of the "Now playing" waves (view only). Saved after a short debounce.
#[tauri::command]
pub async fn script_set_trace_height(px: u32) -> Result<ScriptSettings, String> {
    let px = px.clamp(crate::settings::TRACE_HEIGHT_MIN_PX, crate::settings::TRACE_HEIGHT_MAX_PX);
    let s = update_settings(|cur| {
        cur.trace_height_px = px;
        Ok(false)
    })?;
    schedule_persist();
    Ok(s)
}

#[tauri::command]
pub async fn script_scan_folders(folders: Vec<String>) -> Result<Vec<FolderReport>, String> {
    tokio::task::spawn_blocking(move || library::scan(&folders).folders)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn script_rescan() -> Result<(), String> {
    shared().lock().unwrap().load_epoch += 1;
    Ok(())
}

#[tauri::command]
pub async fn script_test_connection(
    player: String,
    host: String,
    port: u16,
    password: Option<String>,
) -> Result<String, String> {
    match player.as_str() {
        "vlc" => vlc::test(host.trim(), port, &password.unwrap_or_default()).await,
        "deovr" => deovr::test(host.trim(), port).await,
        other => Err(format!("unknown player {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nudge_steps_offsets_and_resets() {
        let mut s = ScriptSettings::default();
        assert_eq!(nudge_settings(&mut s, "global", "offset", "up", 1.0), Ok(false));
        nudge_settings(&mut s, "global", "offset", "up", 0.5).unwrap();
        assert_eq!(s.global_offset_ms, 15.0);
        nudge_settings(&mut s, "R2", "offset", "down", 1.0).unwrap();
        assert_eq!(s.axes["R2"].offset_ms, -10.0);
        assert_eq!(s.axes.get("L0"), None, "other axes untouched");
        assert_eq!(nudge_settings(&mut s, "r2", "offset", "reset", 1.0), Ok(true), "a reset is a jump");
        assert_eq!(s.axes["R2"].offset_ms, 0.0);
        assert!(nudge_settings(&mut s, "Z9", "offset", "up", 1.0).is_err());
        assert!(nudge_settings(&mut s, "global", "offset", "sideways", 1.0).is_err());
    }

    #[test]
    fn nudge_blend_and_speed_clamp_and_reset() {
        let mut s = ScriptSettings::default();
        for _ in 0..3 {
            assert_eq!(nudge_settings(&mut s, "L0", "blend", "up", 1.0), Ok(false), "small steps are instant");
        }
        assert!((s.axes["L0"].pattern_blend - 0.06).abs() < 1e-9);
        for _ in 0..10 {
            nudge_settings(&mut s, "L0", "blend", "down", 1.0).unwrap();
        }
        assert_eq!(s.axes["L0"].pattern_blend, 0.0, "never below 0");
        s.axes.get_mut("L0").unwrap().pattern_blend = 0.99;
        nudge_settings(&mut s, "L0", "blend", "up", 1.0).unwrap();
        assert_eq!(s.axes["L0"].pattern_blend, 1.0, "never above 1");
        assert_eq!(nudge_settings(&mut s, "L0", "blend", "reset", 1.0), Ok(true), "reset eases");

        nudge_settings(&mut s, "R2", "speed", "up", 1.0).unwrap();
        assert_eq!(s.axes["R2"].pattern_speed, 1.25, "MFP's 0.25 speed step");
        for _ in 0..10 {
            nudge_settings(&mut s, "R2", "speed", "down", 1.0).unwrap();
        }
        assert_eq!(s.axes["R2"].pattern_speed, 0.0);
        s.axes.get_mut("R2").unwrap().pattern_speed = pattern::MAX_SPEED;
        nudge_settings(&mut s, "R2", "speed", "up", 1.0).unwrap();
        assert_eq!(s.axes["R2"].pattern_speed, pattern::MAX_SPEED, "never above the cap");
        nudge_settings(&mut s, "R2", "speed", "reset", 1.0).unwrap();
        assert_eq!(s.axes["R2"].pattern_speed, 1.0);

        assert_eq!(nudge_settings(&mut s, "R2", "pattern", "up", 1.0), Ok(true), "a shape change eases");
        assert_eq!(s.axes["R2"].pattern, pattern::PatternKind::Triangle);
        nudge_settings(&mut s, "R2", "pattern", "down", 1.0).unwrap();
        nudge_settings(&mut s, "R2", "pattern", "down", 1.0).unwrap();
        assert_eq!(s.axes["R2"].pattern, pattern::PatternKind::Square, "wraps");
    }

    #[test]
    fn set_axis_clamps_like_nudge_and_eases_big_jumps() {
        use serde_json::json;
        let mut s = ScriptSettings::default();
        assert_eq!(set_axis_settings(&mut s, "global", "offset", &json!(-250.04)), Ok(false));
        assert_eq!(s.global_offset_ms, -250.0);
        set_axis_settings(&mut s, "global", "offset", &json!(1e9)).unwrap();
        assert_eq!(s.global_offset_ms, 60_000.0, "offsets clamp like nudge");
        set_axis_settings(&mut s, "l0", "offset", &json!(125.0)).unwrap();
        assert_eq!(s.axes["L0"].offset_ms, 125.0);

        let step = s.axes["L0"].blend_step;
        assert_eq!(set_axis_settings(&mut s, "L0", "blend", &json!(step)), Ok(false), "one step is instant");
        assert_eq!(set_axis_settings(&mut s, "L0", "blend", &json!(0.5)), Ok(true), "a big jump eases");
        assert_eq!(set_axis_settings(&mut s, "L0", "blend", &json!(0.0)), Ok(true), "a big drop eases too");
        set_axis_settings(&mut s, "L0", "blend", &json!(7.0)).unwrap();
        assert_eq!(s.axes["L0"].pattern_blend, 1.0, "blend clamps to 1");
        set_axis_settings(&mut s, "L0", "blend", &json!(-1.0)).unwrap();
        assert_eq!(s.axes["L0"].pattern_blend, 0.0);

        set_axis_settings(&mut s, "R2", "speed", &json!(1000.0)).unwrap();
        assert_eq!(s.axes["R2"].pattern_speed, pattern::MAX_SPEED);
        set_axis_settings(&mut s, "R2", "speed", &json!(-3.0)).unwrap();
        assert_eq!(s.axes["R2"].pattern_speed, 0.0);
        assert_eq!(set_axis_settings(&mut s, "R2", "speed", &json!(2.0004)), Ok(false));
        assert_eq!(s.axes["R2"].pattern_speed, 2.0);

        assert_eq!(set_axis_settings(&mut s, "R2", "pattern", &json!("Saw")), Ok(true), "a shape change eases");
        assert_eq!(s.axes["R2"].pattern, pattern::PatternKind::Saw);
        assert_eq!(set_axis_settings(&mut s, "R2", "pattern", &json!("saw")), Ok(false), "same shape: no ease");

        assert!(set_axis_settings(&mut s, "Z9", "blend", &json!(0.1)).is_err());
        assert!(set_axis_settings(&mut s, "L0", "blend", &json!("lots")).is_err());
        assert!(set_axis_settings(&mut s, "L0", "pattern", &json!("wobble")).is_err());
        assert!(set_axis_settings(&mut s, "global", "blend", &json!(0.1)).is_err());
        assert!(set_axis_settings(&mut s, "L0", "colour", &json!(0.1)).is_err());
    }

    #[test]
    fn presets_stay_sorted_deduped_and_clamped() {
        let mut s = ScriptSettings::default();
        assert_eq!(s.presets.speed, vec![0.5, 1.0, 2.0, 4.0, 8.0, 16.0]);
        edit_preset(&mut s, "speed", "add", 3.0).unwrap();
        edit_preset(&mut s, "speed", "add", 3.0).unwrap();
        assert_eq!(s.presets.speed, vec![0.5, 1.0, 2.0, 3.0, 4.0, 8.0, 16.0]);
        edit_preset(&mut s, "speed", "remove", 0.5).unwrap();
        assert_eq!(s.presets.speed[0], 1.0);
        edit_preset(&mut s, "blend", "add", 3.0).unwrap();
        assert_eq!(*s.presets.blend.last().unwrap(), 1.0, "clamped into range, and deduped with 1.0");
        assert_eq!(s.presets.blend.iter().filter(|v| **v == 1.0).count(), 1);
        edit_preset(&mut s, "offset", "add", -150.0).unwrap();
        assert_eq!(s.presets.offset_ms, vec![-200.0, -150.0, -100.0, 0.0, 100.0, 200.0]);
        assert!(edit_preset(&mut s, "speed", "add", f64::NAN).is_err());
        assert!(edit_preset(&mut s, "colour", "add", 1.0).is_err());
        assert!(edit_preset(&mut s, "speed", "toggle", 1.0).is_err());
        // Old settings files have no presets: the defaults load.
        let old: ScriptSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.presets, crate::settings::ScriptPresets::default());
        // And presets are not part of a behavior profile.
        profiles::normalize(&mut s);
        profile_op(&mut s, "next", None, None).unwrap();
        assert!(s.presets.speed.contains(&3.0), "switching profile keeps presets");
    }

    #[test]
    fn the_cap_has_a_two_second_floor() {
        let old = ScriptSettings { max_extrapolation_ms: 500, ..Default::default() };
        assert_eq!(extrapolation_cap("deovr", &old), MIN_EXTRAPOLATION_MS);
        assert_eq!(extrapolation_cap("vlc", &old), MIN_EXTRAPOLATION_MS, "a saved 500 ms is raised");
        let more = ScriptSettings { max_extrapolation_ms: 3000, ..Default::default() };
        assert_eq!(extrapolation_cap("vlc", &more), 3000.0);
        let off = ScriptSettings { player: "off".into(), ..Default::default() };
        assert!(SourceKey::from(&off).is_none());
    }

    #[test]
    fn the_cap_is_not_part_of_the_connection_key() {
        let a = ScriptSettings { player: "vlc".into(), ..Default::default() };
        let b = ScriptSettings { max_extrapolation_ms: 900, ..a.clone() };
        assert_eq!(SourceKey::from(&a), SourceKey::from(&b), "changing the cap must not reconnect");
    }

    /// Concurrent edits through `update_settings` must not lose updates.
    #[test]
    fn concurrent_nudges_are_not_lost() {
        let _ = update_settings(|s| {
            *s = ScriptSettings::default();
            Ok(false)
        });
        let threads: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(|| {
                    for _ in 0..25 {
                        update_settings(|s| nudge_settings(s, "L1", "offset", "up", 1.0)).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(current_settings().axes["L1"].offset_ms, 8.0 * 25.0 * 10.0);
    }

    fn write_scripts(dir: &std::path::Path, names: &[&str]) {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        let body = r#"{"actions":[{"at":0,"pos":0},{"at":1000,"pos":100}]}"#;
        for n in names {
            let text = if n.contains("twist") { "garbage" } else { body };
            std::fs::write(dir.join(n), text).unwrap();
        }
    }

    #[test]
    fn loads_scripts_through_the_axis_map() {
        let root = std::env::temp_dir().join(format!("cs-load-test-{}", std::process::id()));
        write_scripts(
            &root,
            &[
                "CH-Hyper-Bounce.funscript",
                "CH-Hyper-Bounce.pitch.funscript",
                "CH-Hyper-Bounce.wobble.funscript",
                "CH-Hyper-Bounce.twist.funscript",
            ],
        );
        let s = ScriptSettings { folders: vec![root.to_string_lossy().to_string()], ..Default::default() };
        let l = load_for_media(&s, "file:///E:/videos/CH-Hyper-Bounce.mp4");
        let got: Vec<(String, String)> = l.drivers.iter().map(|(a, d)| (a.clone(), d.script_name.clone().unwrap_or_default())).collect();
        assert_eq!(
            got,
            vec![
                ("L0".to_string(), "CH-Hyper-Bounce.funscript".to_string()),
                ("R2".to_string(), "CH-Hyper-Bounce.pitch.funscript".to_string()),
            ],
            "unmapped .wobble is ignored"
        );
        assert_eq!(l.errors.len(), 1, "the broken twist file is reported: {:?}", l.errors);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// "The upper row wins": with a capitalised `.Stroke` file, filename sort
    /// puts it before the bare file, so only map-row order can pick right.
    #[test]
    fn the_upper_axis_map_row_wins_regardless_of_filename_order() {
        let root = std::env::temp_dir().join(format!("cs-rows-test-{}", std::process::id()));
        write_scripts(&root, &["X.Stroke.funscript", "X.funscript"]);
        let mut s = ScriptSettings { folders: vec![root.to_string_lossy().to_string()], ..Default::default() };
        let l = load_for_media(&s, "X.mp4");
        assert_eq!(l.drivers["L0"].script_name.as_deref(), Some("X.funscript"), "bare row is above stroke");
        s.axis_map.swap(0, 1);
        let l = load_for_media(&s, "X.mp4");
        assert_eq!(l.drivers["L0"].script_name.as_deref(), Some("X.Stroke.funscript"), "now stroke is above");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn upgrade_installs_profiles_and_merges_bindings_once() {
        let mut app = crate::settings::AppSettings::default();
        assert!(upgrade_settings(&mut app));
        assert_eq!(app.scripts.active_profile, profiles::MFP);
        assert!(app.scripts.binding_conflicts.is_empty(), "{:?}", app.scripts.binding_conflicts);
        assert!(app.gamepad_bindings.0.contains_key("patternBlendUp:R2"));
        assert_eq!(app.gamepad_bindings.0["help"], crate::settings::GamepadBinding::Button { index: 8 }, "stock binding kept");
        // A binding cleared afterwards is not re-added.
        app.gamepad_bindings.0.remove("patternBlendUp:R2");
        assert!(!upgrade_settings(&mut app));
        assert!(!app.gamepad_bindings.0.contains_key("patternBlendUp:R2"));
    }

    #[test]
    fn profile_ops_switch_and_report_errors() {
        let mut s = ScriptSettings::default();
        profiles::normalize(&mut s);
        assert_eq!(profile_op(&mut s, "next", None, None), Ok(true), "a switch is a jump that eases");
        assert_eq!(s.active_profile, "Script pure");
        profile_op(&mut s, "number", None, Some(1)).unwrap();
        assert_eq!(s.active_profile, profiles::MFP);
        assert!(profile_op(&mut s, "select", Some("  "), None).is_err());
        assert!(profile_op(&mut s, "explode", None, None).is_err());
    }

    #[test]
    fn trace_batches_every_tick_and_stays_quiet_when_idle() {
        let tr = player::AxisTrace {
            script: Some(0.2),
            pattern: Some(0.8),
            blend: 0.5,
            out: 0.5,
            script_ahead: Some(0.3),
            pattern_ahead: Some(0.1),
            out_ahead: Some(0.2),
        };
        let mut b = TraceBatcher::default();
        b.push(0.0, &[]);
        assert_eq!(b.take_due(100.0), None, "nothing written, nothing emitted");
        b.push(100.0, &[("L0".into(), tr)]);
        b.push(110.0, &[("L0".into(), tr)]);
        let batch = b.take_due(110.0).expect("due");
        assert_eq!(batch.samples.len(), 2, "every tick's sample is kept");
        assert_eq!(batch.samples[1].t, 110.0);
        assert_eq!(
            batch.samples[0].axes[0],
            TraceAxis {
                axis: "L0".into(),
                script: Some(0.2),
                pattern: Some(0.8),
                blend: 0.5,
                out: 0.5,
                script_ahead: Some(0.3),
                pattern_ahead: Some(0.1),
                out_ahead: Some(0.2),
            }
        );
        let ax = serde_json::to_value(&batch.samples[0].axes[0]).unwrap();
        assert_eq!(ax["outAhead"], 0.2, "ahead fields reach the wire in camelCase");
        assert!(ax.get("scriptAhead").is_some() && ax.get("patternAhead").is_some());
        b.push(120.0, &[("L0".into(), tr)]);
        assert_eq!(b.take_due(130.0), None, "not yet: ~30 events a second");
        assert!(b.take_due(143.0).is_some());
        let json = serde_json::to_value(TraceBatch { samples: vec![] }).unwrap();
        assert!(json.get("samples").is_some());
    }

    #[test]
    fn media_names_are_decoded_basenames() {
        assert_eq!(media_display_name("http://quest/videos/My%20Clip.mp4"), "My Clip.mp4");
        assert_eq!(media_display_name("C:\\v\\a.mkv"), "a.mkv");
    }
}
