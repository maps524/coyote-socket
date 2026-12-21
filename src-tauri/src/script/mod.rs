//! Script player: plays funscripts synced to VLC or DeoVR, so MultiFunPlayer
//! does not need to run alongside.
//!
//! The player writes ordinary T-Code axis names (L0..R2) into the same input
//! path WebSocket T-Code uses (`ProcessingState::process_command`), so presets
//! and `ParameterSource` links keep working unchanged. While it drives an axis
//! it owns it: inbound WebSocket T-Code for that axis is dropped
//! (`ownership.rs`). When nothing plays, everything behaves as before.
//!
//! Tasks:
//! - one source task (VLC poller or DeoVR connection) feeding [`SourceState`];
//! - the ~100 Hz player loop ([`run_player_loop`]) that loads scripts on media
//!   change, samples each owned axis and writes it, and publishes status.

pub mod clock;
pub mod deovr;
pub mod funscript;
pub mod library;
pub mod naming;
pub mod ownership;
pub mod player;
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
use player::{AxisDriver, TickInput};
use sampler::Sampler;
use source::{now_ms, LinkState, SourceState};

const TICK: Duration = Duration::from_millis(10);
const STATUS_EVERY_MS: f64 = 200.0;
/// No report for this long and the player stops driving and releases its axes.
const VLC_STALE_MS: f64 = 2000.0;
const DEOVR_STALE_MS: f64 = 3000.0;
/// DeoVR reports about once a second, so a 500 ms extrapolation cap would
/// stall the script for half of every second. Its cap never goes below this.
const DEOVR_MIN_EXTRAPOLATION_MS: f64 = 1200.0;

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct SourceKey {
    kind: String,
    host: String,
    port: u16,
    password: String,
    cap_ms: u32,
}

impl SourceKey {
    fn from(s: &ScriptSettings) -> Option<Self> {
        match s.player.as_str() {
            "vlc" => Some(Self {
                kind: "vlc".into(),
                host: s.vlc_host.trim().to_string(),
                port: s.vlc_port,
                password: s.vlc_password.clone(),
                cap_ms: s.max_extrapolation_ms,
            }),
            "deovr" => Some(Self {
                kind: "deovr".into(),
                host: s.deovr_host.trim().to_string(),
                port: s.deovr_port,
                password: String::new(),
                cap_ms: s.max_extrapolation_ms,
            }),
            _ => None,
        }
    }

    fn cap(&self) -> f64 {
        let c = self.cap_ms as f64;
        if self.kind == "deovr" {
            c.max(DEOVR_MIN_EXTRAPOLATION_MS)
        } else {
            c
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

struct Shared {
    settings: Arc<ScriptSettings>,
    /// Bumped when anything that changes which scripts load changes.
    load_epoch: u64,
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
        }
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

/// Apply new script settings to the running player (does not persist).
pub fn apply_settings(new: ScriptSettings) {
    let mut sh = shared().lock().unwrap();
    let old = sh.settings.clone();
    let reload = old.folders != new.folders
        || old.axis_map != new.axis_map
        || old.interpolation != new.interpolation;
    let key = SourceKey::from(&new);
    sh.settings = Arc::new(new);
    if reload {
        sh.load_epoch += 1;
    }
    let current_key = sh.source.as_ref().map(|(k, _, _)| k.clone());
    if current_key != key {
        if let Some((_, _, handle)) = sh.source.take() {
            handle.abort();
        }
        ownership::set_owned_mask(0);
        if let Some(key) = key {
            log_info!("[script] player source: {} {}:{}", key.kind, key.host, key.port);
            let state = Arc::new(Mutex::new(SourceState::new(now_ms(), key.cap())));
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
    }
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
/// multiplies the step (stick deflection, 1.0 for buttons).
pub fn nudge_settings(s: &mut ScriptSettings, target: &str, field: &str, op: &str, scale: f64) -> Result<(), String> {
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
        (axis, "offset") => {
            if ownership::axis_index(axis).is_none() {
                return Err(format!("unknown axis {axis}"));
            }
            let entry = s.axes.entry(axis.to_uppercase()).or_default();
            if op == "reset" {
                entry.offset_ms = 0.0;
            } else {
                entry.offset_ms = round_ms(entry.offset_ms + dir * entry.offset_step_ms * scale);
            }
        }
        _ => return Err(format!("unknown field {field}")),
    }
    Ok(())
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
    let name = media_display_name(media);
    let mut drivers = BTreeMap::new();
    let mut errors = Vec::new();
    for (path, suffix) in library.resolve(&name) {
        let sfx = suffix.unwrap_or_default();
        let Some(axis) = settings
            .axis_map
            .iter()
            .find(|e| e.suffix.trim().eq_ignore_ascii_case(&sfx))
            .map(|e| e.axis.trim().to_uppercase())
        else {
            continue;
        };
        if ownership::axis_index(&axis).is_none() || drivers.contains_key(&axis) {
            continue;
        }
        let file = naming::basename(&path).to_string();
        let text = match std::fs::read_to_string(&path) {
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

pub async fn init() {
    let s = crate::settings::get_settings().await.scripts;
    apply_settings(s);
    tauri::async_runtime::spawn(run_player_loop());
}

async fn run_player_loop() {
    let mut interval = tokio::time::interval(TICK);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut drivers: BTreeMap<String, AxisDriver> = BTreeMap::new();
    let mut load_errors: Vec<String> = Vec::new();
    let mut scripts_found = 0usize;
    let mut loaded_key: Option<(u64, u64, Option<String>)> = None; // (load_epoch, media_epoch, media)
    let mut seen_seek_epoch = 0u64;
    let mut last_status_ms = f64::MIN;
    let mut last_status: Option<ScriptStatus> = None;

    loop {
        interval.tick().await;
        let now = now_ms();
        let (settings, load_epoch, source) = {
            let sh = shared().lock().unwrap();
            (
                sh.settings.clone(),
                sh.load_epoch,
                sh.source.as_ref().map(|(k, s, _)| (k.clone(), s.clone())),
            )
        };

        // Snapshot the source.
        let snap = source.as_ref().map(|(key, st)| {
            let s = st.lock().unwrap();
            let age = s.clock.report_age_ms(now);
            (
                key.clone(),
                s.link,
                s.detail.clone(),
                s.media.clone(),
                s.media_epoch,
                s.seek_epoch,
                s.clock.playing(),
                s.clock.position_ms(now),
                s.clock.duration_ms(),
                s.clock.rate(),
                age,
            )
        });

        let media = snap.as_ref().and_then(|s| s.3.clone());
        let media_epoch = snap.as_ref().map(|s| s.4).unwrap_or(0);

        // (Re)load scripts on media or settings change.
        let want = (load_epoch, media_epoch, media.clone());
        if loaded_key.as_ref() != Some(&want) {
            drivers.clear();
            load_errors.clear();
            ownership::set_owned_mask(0);
            if let Some(m) = media.clone() {
                let s = settings.clone();
                match tokio::task::spawn_blocking(move || load_for_media(&s, &m)).await {
                    Ok(l) => {
                        scripts_found = l.library.files.len();
                        shared().lock().unwrap().folders = l.library.folders.clone();
                        if l.drivers.is_empty() {
                            log_info!("[script] no script for {}", media_display_name(media.as_deref().unwrap_or("")));
                        } else {
                            log_info!(
                                "[script] loaded {} for {}",
                                l.drivers.iter().map(|(a, d)| format!("{a}={}", d.script_name)).collect::<Vec<_>>().join(", "),
                                media_display_name(media.as_deref().unwrap_or(""))
                            );
                        }
                        drivers = l.drivers;
                        load_errors = l.errors;
                    }
                    Err(e) => load_errors = vec![format!("script load failed: {e}")],
                }
            }
            loaded_key = Some(want);
            if let Some(s) = &snap {
                seen_seek_epoch = s.5;
            }
        }

        // Decide whether to drive.
        let (live, playing, position, seeked) = match &snap {
            Some((key, link, _, Some(_), _, seek_epoch, playing, pos, _, _, age)) => {
                let fresh = age.is_some_and(|a| a <= key.stale_ms());
                let seeked = *seek_epoch != seen_seek_epoch;
                seen_seek_epoch = *seek_epoch;
                (*link == LinkState::Connected && fresh, *playing, *pos, seeked)
            }
            _ => (false, false, 0.0, false),
        };

        let mut writes: Vec<(String, f64)> = Vec::new();
        let mut owned_mask = 0u8;
        if live {
            for (axis, driver) in drivers.iter_mut() {
                owned_mask |= ownership::mask_for([axis.as_str()]);
                let ax = axis_settings(&settings, axis);
                let inp = TickInput {
                    now_ms: now,
                    position_ms: position,
                    playing,
                    seeked,
                    global_offset_ms: settings.global_offset_ms,
                    axis_offset_ms: ax.offset_ms,
                    ease_ms: settings.seek_ease_ms as f64,
                };
                if let Some(v) = driver.step(&inp) {
                    writes.push((axis.clone(), v));
                }
            }
        }
        ownership::set_owned_mask(owned_mask);

        if !writes.is_empty() {
            let received_at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let state = crate::processing::get_processing_state().await;
            let mut guard = state.write().await;
            for (axis, value) in &writes {
                guard.process_command(&crate::processing::TCodeCommand {
                    axis: axis.clone(),
                    value: *value,
                    interval_ms: None,
                    received_at,
                });
            }
        }

        // Status.
        if now - last_status_ms >= STATUS_EVERY_MS {
            last_status_ms = now;
            let status = build_status(&settings, &snap, live, &drivers, owned_mask, &load_errors, scripts_found);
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

#[allow(clippy::type_complexity)]
fn build_status(
    settings: &ScriptSettings,
    snap: &Option<(SourceKey, LinkState, Option<String>, Option<String>, u64, u64, bool, f64, Option<f64>, f64, Option<f64>)>,
    live: bool,
    drivers: &BTreeMap<String, AxisDriver>,
    owned_mask: u8,
    load_errors: &[String],
    scripts_found: usize,
) -> ScriptStatus {
    let axes = ownership::AXES
        .iter()
        .map(|a| {
            let ax = axis_settings(settings, a);
            let d = drivers.get(*a);
            AxisStatus {
                axis: a.to_string(),
                script: d.map(|d| d.script_name.clone()),
                owned: ownership::is_owned_in(owned_mask, a),
                value: if live { d.and_then(|d| d.last_out()) } else { None },
                offset_ms: ax.offset_ms,
                offset_step_ms: ax.offset_step_ms,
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
        ..Default::default()
    };
    if let Some((_, link, detail, media, _, _, playing, pos, dur, rate, _)) = snap {
        st.link = *link;
        st.link_detail = detail.clone();
        st.media = media.as_deref().map(media_display_name);
        st.playing = *playing && live;
        st.position_ms = media.as_ref().map(|_| (pos / 100.0).round() * 100.0);
        st.duration_ms = *dur;
        st.rate = *rate;
        st.stale = media.is_some() && !live;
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
    crate::settings::update_scripts(settings.clone()).await?;
    apply_settings(settings.clone());
    Ok(settings)
}

#[tauri::command]
pub async fn script_get_status() -> Result<ScriptStatus, String> {
    Ok(shared().lock().unwrap().status.clone())
}

#[tauri::command]
pub async fn script_nudge(target: String, field: String, op: String, scale: Option<f64>) -> Result<ScriptSettings, String> {
    let mut s = (*current_settings()).clone();
    nudge_settings(&mut s, &target, &field, &op, scale.unwrap_or(1.0))?;
    apply_settings(s.clone());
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
        nudge_settings(&mut s, "global", "offset", "up", 1.0).unwrap();
        nudge_settings(&mut s, "global", "offset", "up", 0.5).unwrap();
        assert_eq!(s.global_offset_ms, 15.0);
        nudge_settings(&mut s, "R2", "offset", "down", 1.0).unwrap();
        assert_eq!(s.axes["R2"].offset_ms, -10.0);
        assert_eq!(s.axes.get("L0"), None, "other axes untouched");
        nudge_settings(&mut s, "r2", "offset", "reset", 1.0).unwrap();
        assert_eq!(s.axes["R2"].offset_ms, 0.0);
        assert!(nudge_settings(&mut s, "Z9", "offset", "up", 1.0).is_err());
        assert!(nudge_settings(&mut s, "global", "offset", "sideways", 1.0).is_err());
    }

    #[test]
    fn deovr_cap_has_a_floor_and_vlc_uses_the_setting() {
        let mut s = ScriptSettings { player: "deovr".into(), ..Default::default() };
        assert_eq!(SourceKey::from(&s).unwrap().cap(), DEOVR_MIN_EXTRAPOLATION_MS);
        s.player = "vlc".into();
        assert_eq!(SourceKey::from(&s).unwrap().cap(), 500.0);
        s.player = "off".into();
        assert!(SourceKey::from(&s).is_none());
    }

    #[test]
    fn loads_scripts_through_the_axis_map() {
        let root = std::env::temp_dir().join(format!("cs-load-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let body = r#"{"actions":[{"at":0,"pos":0},{"at":1000,"pos":100}]}"#;
        std::fs::write(root.join("CH-Hyper-Bounce.funscript"), body).unwrap();
        std::fs::write(root.join("CH-Hyper-Bounce.pitch.funscript"), body).unwrap();
        std::fs::write(root.join("CH-Hyper-Bounce.stroke.funscript"), body).unwrap();
        std::fs::write(root.join("CH-Hyper-Bounce.wobble.funscript"), body).unwrap();
        std::fs::write(root.join("CH-Hyper-Bounce.twist.funscript"), "garbage").unwrap();
        let s = ScriptSettings { folders: vec![root.to_string_lossy().to_string()], ..Default::default() };
        let l = load_for_media(&s, "file:///E:/videos/CH-Hyper-Bounce.mp4");
        let got: Vec<(String, String)> = l.drivers.iter().map(|(a, d)| (a.clone(), d.script_name.clone())).collect();
        assert_eq!(
            got,
            vec![
                ("L0".to_string(), "CH-Hyper-Bounce.funscript".to_string()),
                ("R2".to_string(), "CH-Hyper-Bounce.pitch.funscript".to_string()),
            ],
            "bare beats .stroke for L0; unmapped .wobble is ignored"
        );
        assert_eq!(l.errors.len(), 1, "the broken twist file is reported: {:?}", l.errors);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn media_names_are_decoded_basenames() {
        assert_eq!(media_display_name("http://quest/videos/My%20Clip.mp4"), "My Clip.mp4");
        assert_eq!(media_display_name("C:\\v\\a.mkv"), "a.mkv");
    }
}
