// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;
use tauri::{AppHandle, Emitter, Manager};

mod bluetooth;
mod buttplug;
mod device;
mod diagnostic;
mod gamepad;
/// Golden-trace fixture generator. Test-only: it drives the production signal
/// path over fixed input traces and writes `docs/spikes/pwa/fixtures/*.json`
/// so a TypeScript port can be verified byte-for-byte against this engine.
#[cfg(test)]
mod golden;
mod logging;
mod lovense;
pub(crate) mod input_bus;
mod modulation;
pub(crate) mod net;
mod processing;
mod protocol;
pub(crate) mod resolver;
pub(crate) mod script;
mod settings;
pub(crate) mod settings_convert;
pub(crate) mod tcode_input;
// Transform variants + apply dispatch lands in sub D; the resolver
// rewrite in sub E is the first reader. Allow dead-code through the
// staging window so sub D's self-contained tests stay quiet.
#[allow(dead_code)]
pub(crate) mod transforms;
mod waveform;

// Global AppHandle for emitting events from anywhere
static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();

/// Store the AppHandle for global access
pub fn set_app_handle(handle: AppHandle) {
    let _ = APP_HANDLE.set(handle);
}

/// Get the stored AppHandle
pub fn get_app_handle() -> Option<&'static AppHandle> {
    APP_HANDLE.get()
}

/// Payload for `bus-update` events. Fired per-write inside the
/// `ProcessingState::bus_write` helper, source-tagged by axis name
/// prefix (T-Code: bare `L0`/`R2`/...; gamepad: `GP_*`; buttplug or
/// lovense: `bp:*`). Sub G.3 introduced this event and retired the
/// batched `axis-update` / `buttplug-features` events; the frontend's
/// `inputBus` store consolidates the per-write stream into a flat
/// `Map<axis, value>` for the InputMonitor and the transforms editor's
/// axis discovery dropdown.
#[derive(Clone, Serialize)]
pub struct BusUpdatePayload {
    pub axis: String,
    pub value: f64,
    pub timestamp_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_ms: Option<u32>,
}

/// Payload for connection status change events
#[derive(Clone, Serialize)]
pub struct ConnectionChangedPayload {
    pub connection_type: String, // "websocket" or "bluetooth"
    pub connected: bool,
    pub device_address: Option<String>,
    pub timestamp: u64,
}

/// Payload for output pause state change events
#[derive(Clone, Serialize)]
pub struct OutputPauseChangedPayload {
    pub paused: bool,
    pub timestamp: u64,
}

/// Payload for battery level change events
#[derive(Clone, Serialize)]
pub struct BatteryChangedPayload {
    pub level: u8,
    pub timestamp: u64,
}

/// Full connection status for HMR recovery
#[derive(Clone, Serialize)]
pub struct ConnectionStatus {
    pub websocket_running: bool,
    pub detected_input_protocol: String, // "none", "tcode", "buttplug", or "lovense"
    pub bluetooth_connected: bool,
    pub bluetooth_device_address: Option<String>,
    pub battery_level: Option<u8>,
    pub discovered_devices: Vec<BluetoothDevice>,
}

/// Full application state for HMR recovery (stateless frontend)
#[derive(Clone, Serialize)]
pub struct FullAppState {
    pub connection: ConnectionStatus,
    pub channel_a: ChannelStateSnapshot,
    pub channel_b: ChannelStateSnapshot,
    pub output_options: OutputOptionsSnapshot,
    pub timestamp: u64,
}

#[derive(Clone, Serialize)]
pub struct ChannelStateSnapshot {
    pub frequency: f64,
    pub freq_balance: u8,
    pub int_balance: u8,
    pub range_min: u8,
    pub range_max: u8,
    pub current_intensity: f64,
}

#[derive(Clone, Serialize)]
pub struct OutputOptionsSnapshot {
    pub processing_engine: String,
    pub peak_fill: String,
}

/// Emit one bus-axis write to the frontend. Fired per-write inside
/// `ProcessingState::bus_write` (T-Code, gamepad, buttplug, lovense
/// all funnel through one helper) so the cadence matches the input
/// stream rather than the 10Hz device tick. The frontend's `inputBus`
/// store consolidates the per-write stream into a flat axis map.
pub fn emit_bus_update(axis: &str, value: f64, timestamp_ms: u64, interval_ms: Option<u32>) {
    if let Some(handle) = get_app_handle() {
        let payload = BusUpdatePayload {
            axis: axis.to_string(),
            value,
            timestamp_ms,
            interval_ms,
        };
        let _ = handle.emit("bus-update", payload);
    }
}

/// Emit connection status change to frontend
pub fn emit_connection_changed(
    connection_type: &str,
    connected: bool,
    device_address: Option<String>,
) {
    if let Some(handle) = get_app_handle() {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        let payload = ConnectionChangedPayload {
            connection_type: connection_type.to_string(),
            connected,
            device_address,
            timestamp,
        };

        let _ = handle.emit("connection-changed", payload);
    }
}

/// Emit output pause state change to frontend
pub fn emit_output_pause_changed(paused: bool) {
    if let Some(handle) = get_app_handle() {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        let payload = OutputPauseChangedPayload { paused, timestamp };

        let _ = handle.emit("output-pause-changed", payload);
    }
}

/// Emit waveform sample to frontend (called from device loop at 10Hz when sending to device)
pub fn emit_waveform_sample(sample: waveform::WaveformSample) {
    if let Some(handle) = get_app_handle() {
        let _ = handle.emit("waveform-sample", sample);
    }
}

/// Emit battery level change to frontend. Fired after the initial read on
/// connect and from the 30s polling task in `bluetooth::start_battery_monitor`.
pub fn emit_battery_changed(level: u8) {
    if let Some(handle) = get_app_handle() {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        let payload = BatteryChangedPayload { level, timestamp };
        let _ = handle.emit("battery-changed", payload);
    }
}

#[derive(Clone, Serialize)]
pub struct DevicesDiscoveredPayload {
    pub devices: Vec<BluetoothDevice>,
    pub timestamp: u64,
}

/// Emit the current discovered-device list to the frontend. Fired once per
/// poll by the backend scan loop (`bluetooth::run_scan_loop`) so the output
/// panel reflects scan results without invoking a command on a timer.
pub fn emit_devices_discovered(devices: Vec<bluetooth::BluetoothDevice>) {
    if let Some(handle) = get_app_handle() {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        let payload = DevicesDiscoveredPayload {
            devices: devices.into_iter().map(BluetoothDevice::from).collect(),
            timestamp,
        };
        let _ = handle.emit("devices-discovered", payload);
    }
}

/// Forward a backend log line to the frontend LogsPanel. Called from the
/// ring-buffer logger so every `log_info!`/`log_error!` etc. shows up in
/// the in-app panel, not just the on-disk file. No-ops before the app
/// handle is initialized (early startup logs still hit the file).
pub fn emit_backend_log(level: &str, message: &str) {
    if let Some(handle) = get_app_handle() {
        #[derive(serde::Serialize, Clone)]
        struct BackendLog<'a> {
            level: &'a str,
            message: &'a str,
        }
        let _ = handle.emit("backend-log", BackendLog { level, message });
    }
}


/// Emit per-tick resolver output for both channels. Sub G's
/// `resolved-update` event — fired at the 10Hz device tick alongside
/// `waveform-sample`, so the frontend's `resolvedState.ts` store can
/// render the post-curve position line on every linked-parameter
/// card. Static parameters carry `is_static: true` so the UI can hide
/// the position line for them.
pub fn emit_resolved_update(payload: resolver::ResolvedUpdatePayload) {
    if let Some(handle) = get_app_handle() {
        let _ = handle.emit("resolved-update", payload);
    }
}

use bluetooth::get_bluetooth_manager;
use device::{
    get_channel_a_params, get_channel_b_params, get_last_device_output, start_device_loop,
    stop_device_loop, update_channel_a_params, update_channel_b_params, ChannelParams,
    DeviceOutput,
};
use settings::{
    AppSettings, BluetoothSettings, ChannelPreset, ChannelSettings as SettingsChannelSettings,
    ConnectionSettings, GamepadBindings, GeneralSettings, KeyboardShortcuts, OutputSettings,
};
use net::{is_server_running, start_server, stop_server};
use resolver::get_current_intensities;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BluetoothDevice {
    address: String,
    name: Option<String>,
    product: Option<String>,
    rssi: Option<i16>,
}

impl From<bluetooth::BluetoothDevice> for BluetoothDevice {
    fn from(d: bluetooth::BluetoothDevice) -> Self {
        BluetoothDevice {
            address: d.address,
            name: d.name,
            product: d.product,
            rssi: d.rssi,
        }
    }
}

#[tauri::command]
async fn get_bluetooth_adapters() -> Result<Vec<String>, String> {
    match get_bluetooth_manager().await {
        Ok(manager) => {
            let manager = manager.lock().await;
            match manager.get_adapters().await {
                Ok(adapters) => Ok(adapters.into_iter().map(|a| a.name).collect()),
                Err(e) => Err(format!("Failed to get adapters: {}", e)),
            }
        }
        Err(e) => Err(format!("Failed to initialize Bluetooth: {}", e)),
    }
}

#[tauri::command]
async fn scan_bluetooth_devices(adapter_index: usize) -> Result<Vec<BluetoothDevice>, String> {
    match get_bluetooth_manager().await {
        Ok(manager) => {
            let mut manager = manager.lock().await;
            match manager.scan_devices(adapter_index).await {
                Ok(devices) => Ok(devices.into_iter().map(BluetoothDevice::from).collect()),
                Err(e) => Err(format!("Failed to scan devices: {}", e)),
            }
        }
        Err(e) => Err(format!("Failed to initialize Bluetooth: {}", e)),
    }
}

/// Get the list of discovered Bluetooth devices from the last scan (no new scan)
#[tauri::command]
async fn get_discovered_bluetooth_devices() -> Result<Vec<BluetoothDevice>, String> {
    match get_bluetooth_manager().await {
        Ok(manager) => {
            let manager = manager.lock().await;
            let devices = manager.get_discovered_devices();
            Ok(devices.into_iter().map(BluetoothDevice::from).collect())
        }
        Err(e) => Err(format!("Failed to get Bluetooth manager: {}", e)),
    }
}

/// Start the backend-owned continuous scan loop. The frontend calls this when
/// the output panel opens; results arrive via `devices-discovered` events.
#[tauri::command]
async fn start_device_scan(adapter_index: usize) -> Result<(), String> {
    bluetooth::start_device_scan(adapter_index);
    Ok(())
}

/// Stop the backend-owned scan loop. Called when the output panel closes.
#[tauri::command]
async fn stop_device_scan() -> Result<(), String> {
    bluetooth::stop_device_scan();
    Ok(())
}

#[tauri::command]
async fn start_websocket_server(port: u16) -> Result<String, String> {
    // Check if already running
    if is_server_running().await {
        return Ok("WebSocket server is already running".to_string());
    }

    match start_server(port).await {
        Ok(_) => {
            // Apply saved settings to ProcessingState
            apply_saved_settings_to_processing().await;

            // Start the 10Hz update loop for UI visualization
            // (works even without Bluetooth device connected)
            start_device_loop().await;

            // Emit connection changed event for stateless frontend
            emit_connection_changed("websocket", true, None);

            Ok(format!("WebSocket server started on port {}", port))
        }
        Err(e) => Err(format!("Failed to start WebSocket server: {}", e)),
    }
}

#[tauri::command]
async fn stop_websocket_server() -> Result<String, String> {
    // Stop the UI update loop
    stop_device_loop().await;

    match stop_server().await {
        Ok(_) => {
            // Emit connection changed event for stateless frontend
            emit_connection_changed("websocket", false, None);
            Ok("WebSocket server stopped".to_string())
        }
        Err(e) => Err(format!("Failed to stop WebSocket server: {}", e)),
    }
}

#[tauri::command]
async fn get_websocket_status() -> Result<bool, String> {
    Ok(is_server_running().await)
}

#[tauri::command]
async fn get_channel_intensities() -> Result<(f64, f64), String> {
    Ok(get_current_intensities().await)
}

#[tauri::command]
async fn get_axis_values() -> Result<HashMap<String, f64>, String> {
    use crate::resolver::get_axis_values_from_processing;
    Ok(get_axis_values_from_processing().await)
}

#[tauri::command]
async fn update_output_options(
    engine: Option<String>,
    peak_fill: Option<String>,
) -> Result<String, String> {
    set_output_options(engine, peak_fill).await;
    Ok("Output options updated".to_string())
}

#[tauri::command]
async fn connect_bluetooth_device(adapter_index: usize, address: String) -> Result<String, String> {
    // Stop scanning before we connect — Windows is unhappy scanning alongside
    // an active GATT link, and we don't need new discoveries once we're linking.
    bluetooth::stop_device_scan();

    match get_bluetooth_manager().await {
        Ok(manager) => {
            let mut manager = manager.lock().await;
            match manager.connect_device(adapter_index, &address).await {
                Ok(_) => {
                    // Read battery level right after connecting
                    let battery_level = match manager.read_battery().await {
                        Ok(level) => {
                            println!("[BATTERY] Device battery level: {}%", level);
                            Some(level)
                        }
                        Err(e) => {
                            println!("[BATTERY] Failed to read battery: {}", e);
                            None
                        }
                    };

                    drop(manager); // Release lock before starting loop

                    // Clear BF snapshot so the first tick resends balance +
                    // soft-limit params (device flash persists BF across
                    // reconnects, so we can't trust what's there).
                    device::reset_bf_snapshot().await;

                    // Start the 10Hz device update loop
                    start_device_loop().await;

                    // Emit connection changed event for stateless frontend
                    emit_connection_changed("bluetooth", true, Some(address.clone()));

                    // Push the initial battery reading and spawn the 30s
                    // refresh task so the frontend stays in sync without
                    // polling us for it.
                    if let Some(level) = battery_level {
                        emit_battery_changed(level);
                    }
                    bluetooth::start_battery_monitor();

                    let battery_info = battery_level
                        .map(|l| format!(" (Battery: {}%)", l))
                        .unwrap_or_default();
                    Ok(format!(
                        "Connected to Bluetooth device: {}{}",
                        address, battery_info
                    ))
                }
                Err(e) => Err(format!("Failed to connect: {}", e)),
            }
        }
        Err(e) => Err(format!("Failed to initialize Bluetooth: {}", e)),
    }
}

#[tauri::command]
async fn disconnect_bluetooth_device() -> Result<String, String> {
    // Stop the device loop first
    stop_device_loop().await;

    // Clear BF snapshot so the next reconnect rewrites from scratch rather
    // than assuming the device still holds our prior values.
    device::reset_bf_snapshot().await;

    match get_bluetooth_manager().await {
        Ok(manager) => {
            let mut manager = manager.lock().await;
            match manager.disconnect_device().await {
                Ok(_) => {
                    // Emit connection changed event for stateless frontend
                    emit_connection_changed("bluetooth", false, None);
                    Ok("Disconnected from Bluetooth device".to_string())
                }
                Err(e) => Err(format!("Failed to disconnect: {}", e)),
            }
        }
        Err(e) => Err(format!("Failed to initialize Bluetooth: {}", e)),
    }
}

#[tauri::command]
async fn send_coyote_command(command_data: Vec<u8>) -> Result<String, String> {
    match get_bluetooth_manager().await {
        Ok(manager) => {
            let manager = manager.lock().await;
            if !manager.is_connected() {
                return Err("No device connected".to_string());
            }
            match manager.write_command(&command_data).await {
                Ok(_) => Ok(format!("Sent {} bytes to device", command_data.len())),
                Err(e) => Err(format!("Failed to send command: {}", e)),
            }
        }
        Err(e) => Err(format!("Bluetooth not available: {}", e)),
    }
}

#[tauri::command]
async fn send_device_response(response: String) -> Result<String, String> {
    Ok(format!("Sent response: {}", response))
}

#[tauri::command]
async fn get_device_output() -> Result<DeviceOutput, String> {
    Ok(get_last_device_output().await)
}

// ============================================================================
// State Query Commands (for HMR-resilient stateless frontend)
// ============================================================================

/// Get current connection status for both WebSocket and Bluetooth
#[tauri::command]
async fn get_connection_status() -> Result<ConnectionStatus, String> {
    use crate::net::get_detected_protocol;

    let ws_running = is_server_running().await;
    let detected_protocol = get_detected_protocol().await.as_str().to_string();

    let (bt_connected, bt_address, discovered) = match get_bluetooth_manager().await {
        Ok(manager) => {
            let manager = manager.lock().await;
            let connected = manager.is_connected();
            let address = manager.get_connected_device_address();
            let devices = manager
                .get_discovered_devices()
                .into_iter()
                .map(BluetoothDevice::from)
                .collect();
            (connected, address, devices)
        }
        Err(_) => (false, None, Vec::new()),
    };

    let battery = if bt_connected {
        match get_bluetooth_manager().await {
            Ok(manager) => {
                let manager = manager.lock().await;
                manager.read_battery().await.ok()
            }
            Err(_) => None,
        }
    } else {
        None
    };

    Ok(ConnectionStatus {
        websocket_running: ws_running,
        detected_input_protocol: detected_protocol,
        bluetooth_connected: bt_connected,
        bluetooth_device_address: bt_address,
        battery_level: battery,
        discovered_devices: discovered,
    })
}

/// Get full application state for HMR recovery
/// This returns all live state so the frontend can restore after reload
#[tauri::command]
async fn get_full_state() -> Result<FullAppState, String> {
    use crate::processing::get_processing_state;

    let connection = get_connection_status().await?;

    // Device-side mirror for frequency/balance; ranges come from processing state.
    let params_a_dev = get_channel_a_params().await;
    let params_b_dev = get_channel_b_params().await;

    let (intensity_a, intensity_b) = get_current_intensities().await;

    // Pull engine/peak_fill + per-channel ranges from processing state in one
    // read lock. Ranges live on the intensity ParameterLinkConfig, not on device
    // params anymore.
    let (engine_str, peak_fill_str, range_a, range_b) = {
        let state = get_processing_state().await;
        let state_guard = state.read().await;
        let engine = state_guard.options.processing_engine.as_str();
        let range_for = |id: crate::processing::ChannelId| -> (u8, u8) {
            // Ordered, matching `resolver::build_channel_snapshot` and
            // `device::scale_intensity`. Without this a transposed range
            // would be echoed back verbatim here while every other path
            // reported it sorted.
            let (min, max) = state_guard.channel(id).config.intensity.ordered_range();
            (min as u8, max as u8)
        };
        (
            engine.to_string(),
            state_guard.options.peak_fill.as_str().to_string(),
            range_for(crate::processing::ChannelId::A),
            range_for(crate::processing::ChannelId::B),
        )
    };

    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;

    Ok(FullAppState {
        connection,
        channel_a: ChannelStateSnapshot {
            frequency: params_a_dev.frequency,
            freq_balance: params_a_dev.freq_balance,
            int_balance: params_a_dev.int_balance,
            range_min: range_a.0,
            range_max: range_a.1,
            current_intensity: intensity_a,
        },
        channel_b: ChannelStateSnapshot {
            frequency: params_b_dev.frequency,
            freq_balance: params_b_dev.freq_balance,
            int_balance: params_b_dev.int_balance,
            range_min: range_b.0,
            range_max: range_b.1,
            current_intensity: intensity_b,
        },
        output_options: OutputOptionsSnapshot {
            processing_engine: engine_str,
            peak_fill: peak_fill_str,
        },
        timestamp,
    })
}

// ============================================================================
// Settings Commands
// ============================================================================

/// Apply one channel's persisted settings to ProcessingState: writes the
/// ChannelConfig + (when present) the Buttplug link config under one write
/// lock.
///
/// Single source of truth for settings→runtime sync. Used by the
/// `apply_channel_config` Tauri command and by `sync_settings_to_state` when
/// loading/saving a full AppSettings. No disk I/O; callers persist if needed.
async fn apply_channel_config_to_state(
    channel_id: processing::ChannelId,
    channel_settings: &SettingsChannelSettings,
) {
    use crate::modulation::ChannelLinkRuntime;

    let new_config = crate::settings_convert::convert_channel_settings(channel_settings);

    let state = processing::get_processing_state().await;
    let mut state_guard = state.write().await;
    let ch = state_guard.channel_mut(channel_id);
    // Reset transform state in lockstep with the new config so the
    // resolver doesn't carry over phase / smoothing / hold-peak slots
    // from a different transform list. `for_config` produces one slot
    // per `TransformConfig` in declaration order — matches what the
    // resolver expects on the next tick.
    ch.link_runtime = ChannelLinkRuntime::for_config(&new_config);
    ch.config = new_config;
}

/// Snapshot static fallback values for HMR recovery. When a source is linked,
/// seed the mirror with a sensible middle-of-range so reload shows something
/// reasonable until the next input tick repopulates it.
fn derive_hmr_channel_params(s: &SettingsChannelSettings) -> ChannelParams {
    let frequency = if s.frequency_source.source_type == settings::ParameterSourceType::Static {
        s.frequency_source.static_value
    } else {
        (s.frequency_source.range_min + s.frequency_source.range_max) / 2.0
    };
    let freq_balance =
        if s.frequency_balance_source.source_type == settings::ParameterSourceType::Static {
            s.frequency_balance_source.static_value as u8
        } else {
            128
        };
    let int_balance =
        if s.intensity_balance_source.source_type == settings::ParameterSourceType::Static {
            s.intensity_balance_source.static_value as u8
        } else {
            128
        };
    ChannelParams {
        frequency,
        freq_balance,
        int_balance,
    }
}

/// Sync a full AppSettings to ProcessingState by applying each channel.
async fn sync_settings_to_state(settings: &AppSettings) {
    apply_channel_config_to_state(processing::ChannelId::A, &settings.channel_a).await;
    apply_channel_config_to_state(processing::ChannelId::B, &settings.channel_b).await;
}

/// Push the engine + peak-fill choice into ProcessingState. Thin string-to-
/// enum wrapper around `ProcessingState::set_options` used by the
/// `update_output_options` and `save_output_settings` Tauri commands.
async fn set_output_options(engine: Option<String>, peak_fill: Option<String>) {
    use processing::{OutputOptions, PeakFillStrategy, ProcessingEngineType};

    let state = processing::get_processing_state().await;
    let mut state_guard = state.write().await;

    let engine_type = engine
        .map(|e| ProcessingEngineType::from_str(&e))
        .unwrap_or(state_guard.options.processing_engine);

    let fill = peak_fill
        .map(|s| PeakFillStrategy::from_str(&s))
        .unwrap_or(state_guard.options.peak_fill);

    state_guard.set_options(OutputOptions {
        processing_engine: engine_type,
        peak_fill: fill,
    });
}

/// Apply saved settings to the running ProcessingState. Called from
/// `start_websocket_server` so a fresh start picks up the persisted
/// no-input behavior, decay, channel configs (including Buttplug link
/// config), and output options.
///
/// Routes per-channel state through `apply_channel_config_to_state` so
/// Buttplug-link config restoration matches the live save / update path
/// — pre-refactor this function wrote `channel.config` directly and
/// silently dropped saved Buttplug links until the next per-channel save.
async fn apply_saved_settings_to_processing() {
    use crate::modulation::NoInputBehavior;

    let all_settings = settings::get_settings().await;

    let behavior = match all_settings.general.no_input_behavior.as_str() {
        "hold" => NoInputBehavior::Hold,
        "default" => NoInputBehavior::Default,
        "decay" => NoInputBehavior::Decay,
        "zero" => NoInputBehavior::Zero,
        _ => NoInputBehavior::Hold,
    };

    // Per-channel config + Buttplug link via the same helper save uses.
    sync_settings_to_state(&all_settings).await;

    // Cross-channel state (no-input semantics, output options) lives on
    // ProcessingState directly; one extra write lock to set it.
    let state = processing::get_processing_state().await;
    let mut state_guard = state.write().await;
    state_guard.no_input_behavior = behavior;
    state_guard.no_input_decay_ms = all_settings.general.no_input_decay_ms;
    state_guard.options.processing_engine = all_settings.output.processing_engine;
    state_guard.options.peak_fill = all_settings.output.peak_fill;
}

#[tauri::command]
async fn get_app_settings() -> Result<AppSettings, String> {
    let settings = settings::get_settings().await;
    sync_settings_to_state(&settings).await;
    Ok(settings)
}

#[tauri::command]
async fn save_app_settings(settings: AppSettings) -> Result<String, String> {
    settings::update_settings(settings.clone()).await?;
    sync_settings_to_state(&settings).await;
    Ok("Settings saved".to_string())
}

/// Single entry point for one-channel settings updates from the frontend.
///
/// Replaces the four pre-refactor commands (`save_channel_settings`,
/// `update_channel_config`, `update_parameter_source`, `update_buttplug_links`)
/// with one that takes the full channel payload + a `persist` flag.
///
/// `persist=false` is the fast path the frontend uses while a slider is being
/// dragged — runtime state updates immediately, no disk I/O. `persist=true`
/// runs behind a longer debounce, writes to disk first (so on failure the
/// processing state stays consistent with disk), then refreshes the
/// HMR-recovery `ChannelParams` mirror in `device.rs`, then writes runtime
/// state. `persist=true` is therefore a strict superset of `persist=false`
/// — both update runtime state, only `persist=true` also writes disk + mirror.
///
/// **Failure semantics:**
/// - An invalid `channel` string returns an error before any disk write or
///   state mutation. No partial application possible from a bad channel name.
/// - A disk-write failure (`persist=true`) propagates and skips the mirror +
///   runtime-state writes, leaving the runtime consistent with disk.
///
/// **Concurrency:** the three steps (disk → mirror → runtime state) hold
/// three independent locks; this function does NOT serialize concurrent
/// calls for the same channel. Two overlapping `persist=true` calls or a
/// `persist=false` racing the trailing `persist=true` from the same drag can
/// interleave such that disk reflects payload N while runtime ends on N-1.
/// Pre-refactor `save_channel_settings` had the same disk→state lock split;
/// this function adds the params-mirror update between them but does not
/// fundamentally change the contention model. The bundled phase
/// (Steps 5+6+7 in `docs/plans/pipeline-refactor.md`) replaces this
/// orchestration with a snapshot-based bus model that addresses the race.
#[tauri::command]
async fn apply_channel_config(
    channel: String,
    channel_settings: SettingsChannelSettings,
    persist: bool,
) -> Result<String, String> {
    let channel_id = processing::ChannelId::from_str(&channel)
        .ok_or_else(|| format!("Unknown channel: {}", channel))?;

    if persist {
        // Disk write first. If it fails the in-memory state stays consistent
        // with what's on disk.
        match channel_id {
            processing::ChannelId::A => settings::update_channel_a(channel_settings.clone()).await?,
            processing::ChannelId::B => settings::update_channel_b(channel_settings.clone()).await?,
        }
        let params = derive_hmr_channel_params(&channel_settings);
        match channel_id {
            processing::ChannelId::A => update_channel_a_params(params).await,
            processing::ChannelId::B => update_channel_b_params(params).await,
        }
    }

    apply_channel_config_to_state(channel_id, &channel_settings).await;

    Ok(if persist {
        format!("Channel {} settings saved", channel)
    } else {
        format!("Channel {} config updated", channel)
    })
}

#[tauri::command]
async fn save_output_settings(
    processing_engine: String,
    peak_fill: Option<String>,
) -> Result<String, String> {
    let fill = peak_fill
        .as_deref()
        .map(processing::PeakFillStrategy::from_str)
        .unwrap_or_default();

    // Update processing options immediately
    set_output_options(
        Some(processing_engine.clone()),
        Some(fill.as_str().to_string()),
    )
    .await;

    // Persist to settings file
    let output_settings = OutputSettings {
        processing_engine: processing::ProcessingEngineType::from_str(&processing_engine),
        peak_fill: fill,
    };
    settings::update_output(output_settings).await?;
    Ok("Output settings saved".to_string())
}

#[tauri::command]
async fn save_connection_settings(
    websocket_port: u16,
    auto_open: bool,
    show_tcode_monitor: bool,
) -> Result<String, String> {
    let connection_settings = ConnectionSettings {
        websocket_port,
        auto_open,
        show_tcode_monitor,
    };
    settings::update_connection(connection_settings).await?;
    Ok("Connection settings saved".to_string())
}

/// Get just the WebSocket port from settings (for frontend to use with connect)
#[tauri::command]
async fn get_websocket_port() -> Result<u16, String> {
    let settings = settings::get_settings().await;
    Ok(settings.connection.websocket_port)
}

#[tauri::command]
async fn save_bluetooth_settings(
    selected_interface: usize,
    auto_scan: bool,
    auto_connect: bool,
    saved_devices: Vec<settings::SavedBluetoothDevice>,
    last_device: Option<String>,
) -> Result<String, String> {
    let bluetooth_settings = BluetoothSettings {
        selected_interface,
        auto_scan,
        auto_connect,
        saved_devices,
        last_device,
    };
    settings::update_bluetooth(bluetooth_settings).await?;
    Ok("Bluetooth settings saved".to_string())
}

#[tauri::command]
async fn save_shortcuts(
    channel_a_freq_up: String,
    channel_a_freq_down: String,
    channel_a_int_up: String,
    channel_a_int_down: String,
    channel_a_freq_bal_up: String,
    channel_a_freq_bal_down: String,
    channel_a_int_bal_up: String,
    channel_a_int_bal_down: String,
    channel_b_freq_up: String,
    channel_b_freq_down: String,
    channel_b_int_up: String,
    channel_b_int_down: String,
    channel_b_freq_bal_up: String,
    channel_b_freq_bal_down: String,
    channel_b_int_bal_up: String,
    channel_b_int_bal_down: String,
    help: String,
    settings_key: String,
    toggle_output_pause: Option<String>,
    cycle_preset: Option<String>,
    cycle_preset_forward: Option<String>,
    cycle_preset_back: Option<String>,
    extra: Option<std::collections::BTreeMap<String, String>>,
) -> Result<String, String> {
    let shortcuts = KeyboardShortcuts {
        channel_a_freq_up,
        channel_a_freq_down,
        channel_a_int_up,
        channel_a_int_down,
        channel_a_freq_bal_up,
        channel_a_freq_bal_down,
        channel_a_int_bal_up,
        channel_a_int_bal_down,
        channel_b_freq_up,
        channel_b_freq_down,
        channel_b_int_up,
        channel_b_int_down,
        channel_b_freq_bal_up,
        channel_b_freq_bal_down,
        channel_b_int_bal_up,
        channel_b_int_bal_down,
        help,
        settings: settings_key,
        toggle_output_pause: toggle_output_pause.unwrap_or_else(|| " ".to_string()),
        cycle_preset: cycle_preset.unwrap_or_default(),
        cycle_preset_forward: cycle_preset_forward.unwrap_or_default(),
        cycle_preset_back: cycle_preset_back.unwrap_or_default(),
        // Parameterized actions (script player, profiles); empty keys dropped.
        extra: extra.unwrap_or_default().into_iter().filter(|(_, v)| !v.is_empty()).collect(),
    };
    settings::update_shortcuts(shortcuts).await?;
    Ok("Shortcuts saved".to_string())
}

#[tauri::command]
async fn save_gamepad_bindings(bindings: GamepadBindings) -> Result<String, String> {
    settings::update_gamepad_bindings(bindings.clone()).await?;
    gamepad::set_active_bindings(bindings).await;
    Ok("Gamepad bindings saved".to_string())
}

#[tauri::command]
async fn get_gamepad_bindings() -> Result<GamepadBindings, String> {
    Ok(settings::get_gamepad_bindings().await)
}

#[tauri::command]
async fn set_gamepad_engine(engine: String) -> Result<String, String> {
    let parsed = gamepad::GamepadEngine::from_str(&engine);
    gamepad::set_engine(parsed).await;
    // Persist the choice to general settings.
    let mut general = settings::get_settings().await.general;
    general.gamepad_engine = parsed.as_str().to_string();
    settings::update_general(general).await?;
    Ok(format!("Gamepad engine set to {}", parsed.as_str()))
}

/// Return the current gamepad connection snapshot. Used by the frontend on
/// mount / HMR to seed the status pill before any change event arrives.
#[tauri::command]
async fn get_gamepad_status() -> Result<gamepad::GamepadStatusPayload, String> {
    Ok(gamepad::current_status())
}

/// Pick which connected controller drives input. Pass an empty string / null
/// to clear the explicit selection (which falls back to auto-picking the
/// first connected controller).
#[tauri::command]
async fn set_selected_gamepad(id: Option<String>) -> Result<String, String> {
    gamepad::set_selected_controller(id.clone());
    let mut general = settings::get_settings().await.general;
    general.selected_gamepad = id.clone().unwrap_or_default();
    settings::update_general(general).await?;
    Ok(format!(
        "Selected gamepad set to {}",
        id.unwrap_or_else(|| "auto".to_string())
    ))
}

#[tauri::command]
async fn save_general_settings(
    no_input_behavior: String,
    no_input_decay_ms: u32,
    update_rate_ms: u32,
    save_rate_ms: u32,
    show_tcode_monitor: bool,
    processing_engine: String,
) -> Result<String, String> {
    use crate::modulation::NoInputBehavior;
    use crate::processing::{get_processing_state, ProcessingEngineType};

    // Single source of truth for engine string parsing — same fallback
    // (legacy "v1" → default V2-Balanced) the deserialize wrapper uses.
    let engine = ProcessingEngineType::from_str(&processing_engine);

    // Parse no_input_behavior string to enum
    let behavior = match no_input_behavior.as_str() {
        "hold" => NoInputBehavior::Hold,
        "default" => NoInputBehavior::Default,
        "decay" => NoInputBehavior::Decay,
        "zero" => NoInputBehavior::Zero,
        _ => NoInputBehavior::Hold,
    };

    // Apply to running ProcessingState
    {
        let state = get_processing_state().await;
        let mut state_guard = state.write().await;
        state_guard.no_input_behavior = behavior;
        state_guard.no_input_decay_ms = no_input_decay_ms;
    }

    // Get current output_paused + gamepad_engine to preserve them
    let current = settings::get_settings().await.general;

    let general_settings = GeneralSettings {
        no_input_behavior,
        no_input_decay_ms,
        update_rate_ms,
        save_rate_ms,
        show_tcode_monitor,
        processing_engine: engine,
        output_paused: current.output_paused,
        gamepad_engine: current.gamepad_engine,
        gamepad_stick_sensitivity: current.gamepad_stick_sensitivity,
        gamepad_button_repeat_delay_ms: current.gamepad_button_repeat_delay_ms,
        gamepad_button_repeat_interval_ms: current.gamepad_button_repeat_interval_ms,
        channel_a_max_intensity: current.channel_a_max_intensity,
        channel_b_max_intensity: current.channel_b_max_intensity,
        selected_gamepad: current.selected_gamepad,
    };
    settings::update_general(general_settings).await?;
    Ok("General settings saved".to_string())
}

/// Set per-channel device intensity cap ("soft mode"). 0-200 (clamped).
/// Persisted in general settings; device.rs reads it per tick to set the BF
/// soft limit and clamp scaled values.
#[tauri::command]
async fn set_channel_max_intensity(channel: String, value: u8) -> Result<String, String> {
    let clamped = value.min(200);
    let mut general = settings::get_settings().await.general;
    match channel.as_str() {
        "A" | "a" => general.channel_a_max_intensity = clamped,
        "B" | "b" => general.channel_b_max_intensity = clamped,
        _ => return Err(format!("Unknown channel: {}", channel)),
    }
    settings::update_general(general).await?;
    // Force BF resend on next tick so the new cap reaches the device immediately.
    device::reset_bf_snapshot().await;
    Ok(format!("Channel {} max intensity set to {}", channel, clamped))
}

#[tauri::command]
async fn set_gamepad_stick_sensitivity(value: f64) -> Result<String, String> {
    let mut general = settings::get_settings().await.general;
    general.gamepad_stick_sensitivity = value.clamp(0.05, 5.0);
    settings::update_general(general).await?;
    Ok("Stick sensitivity saved".to_string())
}

#[tauri::command]
async fn set_gamepad_button_repeat(delay_ms: u32, interval_ms: u32) -> Result<String, String> {
    let mut general = settings::get_settings().await.general;
    general.gamepad_button_repeat_delay_ms = delay_ms.clamp(50, 5000);
    general.gamepad_button_repeat_interval_ms = interval_ms.clamp(20, 2000);
    settings::update_general(general).await?;
    Ok("Button repeat saved".to_string())
}

// ============================================================================
// Output Pause Commands
// ============================================================================

#[tauri::command]
async fn get_output_paused() -> Result<bool, String> {
    Ok(settings::get_output_paused().await)
}

#[tauri::command]
async fn set_output_paused(paused: bool) -> Result<String, String> {
    // When pausing, we need to send a zero signal first
    // This is handled by the device loop checking the pause state
    settings::set_output_paused(paused).await?;
    emit_output_pause_changed(paused);

    if paused {
        // Send immediate zero command to stop all output
        device::send_zero_command().await;
    }

    Ok(format!("Output paused: {}", paused))
}

#[tauri::command]
async fn toggle_output_paused() -> Result<bool, String> {
    let new_state = settings::toggle_output_paused().await?;
    emit_output_pause_changed(new_state);

    if new_state {
        // Send immediate zero command to stop all output
        device::send_zero_command().await;
    }

    Ok(new_state)
}

// ============================================================================
// Preset Commands
// ============================================================================

/// Last selected preset per ecosystem, so the selector restores at startup.
#[tauri::command]
async fn get_selected_presets() -> Result<std::collections::BTreeMap<String, String>, String> {
    Ok(settings::get_settings().await.selected_presets)
}

#[tauri::command]
async fn set_selected_preset(ecosystem: String, name: String) -> Result<(), String> {
    settings::set_selected_preset(ecosystem, name).await
}

#[tauri::command]
async fn get_presets() -> Result<Vec<ChannelPreset>, String> {
    Ok(settings::get_presets().await)
}

#[tauri::command]
async fn save_preset(preset: ChannelPreset) -> Result<String, String> {
    settings::save_preset(preset).await?;
    Ok("Preset saved".to_string())
}

#[tauri::command]
async fn delete_preset(name: String) -> Result<String, String> {
    settings::delete_preset(&name).await?;
    Ok(format!("Preset '{}' deleted", name))
}

#[tauri::command]
async fn rename_preset(old_name: String, new_name: String) -> Result<String, String> {
    settings::rename_preset(&old_name, &new_name).await?;
    Ok(format!(
        "Preset renamed from '{}' to '{}'",
        old_name, new_name
    ))
}

#[tauri::command]
async fn reorder_presets(names: Vec<String>) -> Result<String, String> {
    settings::reorder_presets(names).await?;
    Ok("Presets reordered".to_string())
}

// ============================================================================
// Logging Commands
// ============================================================================

/// Get the path to the log file (for agents/debugging)
#[tauri::command]
fn get_log_path() -> Result<String, String> {
    logging::get_log_path()
        .map(|p| p.to_string_lossy().to_string())
        .ok_or_else(|| "Logger not initialized".to_string())
}

/// Read the last N lines from the log file (default 100)
#[tauri::command]
fn read_logs(lines: Option<usize>) -> Result<Vec<String>, String> {
    use std::fs::File;
    use std::io::{BufRead, BufReader};

    let path = logging::get_log_path().ok_or_else(|| "Logger not initialized".to_string())?;

    let file = File::open(&path).map_err(|e| format!("Failed to open log file: {}", e))?;

    let reader = BufReader::new(file);
    let all_lines: Vec<String> = reader.lines().filter_map(|l| l.ok()).collect();

    let count = lines.unwrap_or(100);
    let start = all_lines.len().saturating_sub(count);

    Ok(all_lines[start..].to_vec())
}

// ============================================================================
// Diagnostic Capture Commands
// ============================================================================

/// Start a diagnostic capture session. Returns the planned output CSV path.
/// `duration_ms` is the auto-stop window (default 30000 if None).
///
/// Async on purpose: `diagnostic::start` schedules the auto-stop with
/// `tokio::spawn`, which requires being called from a tokio runtime
/// context. Sync Tauri commands run on a non-tokio worker and would panic.
#[tauri::command]
async fn start_diagnostic_capture(duration_ms: Option<u64>) -> Result<String, String> {
    let dur = duration_ms.unwrap_or(30_000);
    diagnostic::start(dur).map(|p| p.to_string_lossy().to_string())
}

/// Stop the active diagnostic capture and flush to CSV. Returns the file path.
#[tauri::command]
fn stop_diagnostic_capture() -> Result<String, String> {
    diagnostic::stop().map(|p| p.to_string_lossy().to_string())
}

/// Read-only status of the diagnostic capture system.
#[tauri::command]
fn get_diagnostic_status() -> diagnostic::DiagnosticStatus {
    diagnostic::status()
}

// ============================================================================
// Window Management
// ============================================================================

#[tauri::command]
async fn close_splashscreen(window: tauri::Window) -> Result<(), String> {
    // Get the app handle from the window
    let app = window.app_handle();

    // Close the splashscreen
    if let Some(splash) = app.get_webview_window("splashscreen") {
        splash
            .close()
            .map_err(|e| format!("Failed to close splashscreen: {}", e))?;
    }

    // Show the main window (don't force focus to avoid stealing it during dev rebuilds)
    if let Some(main_window) = app.get_webview_window("main") {
        main_window
            .show()
            .map_err(|e| format!("Failed to show main window: {}", e))?;
    }

    Ok(())
}

fn main() {
    // When the dev-server skill sets COYOTE_REMOTE_DEBUG_PORT, enable the
    // WebView2 Chrome DevTools Protocol endpoint on that port so the
    // tauri-panels skill can attach via agent-browser and drive/inspect the
    // live UI. Must be set before the webview is created (before Builder runs).
    // Production builds never set the env var, so CDP stays off in shipped
    // binaries. Mirrors the DEV_URL gating pattern used below.
    if let Ok(port) = std::env::var("COYOTE_REMOTE_DEBUG_PORT") {
        if !port.trim().is_empty() {
            std::env::set_var(
                "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
                format!("--remote-debugging-port={}", port.trim()),
            );
        }
    }

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_bluetooth_adapters,
            scan_bluetooth_devices,
            get_discovered_bluetooth_devices,
            start_device_scan,
            stop_device_scan,
            start_websocket_server,
            stop_websocket_server,
            get_websocket_status,
            get_channel_intensities,
            get_axis_values,
            update_output_options,
            connect_bluetooth_device,
            disconnect_bluetooth_device,
            send_coyote_command,
            send_device_response,
            get_device_output,
            // State query commands (HMR recovery)
            get_connection_status,
            get_full_state,
            close_splashscreen,
            // Settings commands
            get_app_settings,
            save_app_settings,
            apply_channel_config,
            save_output_settings,
            save_connection_settings,
            get_websocket_port,
            save_bluetooth_settings,
            save_shortcuts,
            save_gamepad_bindings,
            get_gamepad_bindings,
            set_gamepad_engine,
            get_gamepad_status,
            set_selected_gamepad,
            set_gamepad_stick_sensitivity,
            set_gamepad_button_repeat,
            save_general_settings,
            set_channel_max_intensity,
            // Output pause commands
            get_output_paused,
            set_output_paused,
            toggle_output_paused,
            // Preset commands
            get_presets,
            get_selected_presets,
            set_selected_preset,
            save_preset,
            delete_preset,
            rename_preset,
            reorder_presets,
            // Logging commands
            get_log_path,
            read_logs,
            // Diagnostic capture commands
            start_diagnostic_capture,
            stop_diagnostic_capture,
            get_diagnostic_status,
            // Script player commands
            script::script_get_settings,
            script::script_save_settings,
            script::script_get_status,
            script::script_nudge,
            script::script_set_axis,
            script::script_preset,
            script::script_profile,
            script::script_scan_folders,
            script::script_rescan,
            script::script_test_connection,
            script::script_set_trace_height
        ])
        .setup(|app| {
            // Initialize the ring buffer logger
            // Log file will be at <app_dir>/coyote-socket.log
            let app_dir = app.path().app_data_dir().ok();
            logging::init_logger(app_dir);
            // Diagnostic CSV captures live next to the executable so both
            // dev (target/debug) and release builds drop the file in an
            // easy-to-find location. Falls back to cwd if exe path can't
            // be resolved.
            let diag_dir = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|p| p.to_path_buf()))
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            diagnostic::init(diag_dir);
            log_info!("CoyoteSocket starting up");

            // Store the AppHandle for global event emission
            set_app_handle(app.handle().clone());

            // Initialize gamepad bindings from settings + start the configured
            // engine (gilrs / xinput / off). Runs in a detached task so setup
            // stays sync.
            tauri::async_runtime::spawn(async {
                let app_settings = settings::get_settings().await;
                let bindings = app_settings.gamepad_bindings.clone();
                gamepad::init_active_bindings(bindings).await;
                // Restore the saved controller selection before the engine
                // starts so the first batch of events from the right pad
                // pass through immediately. Empty string = no explicit
                // selection (auto-pick first available).
                let saved_pick = app_settings.general.selected_gamepad.clone();
                gamepad::set_selected_controller(if saved_pick.is_empty() {
                    None
                } else {
                    Some(saved_pick)
                });
                let engine = gamepad::GamepadEngine::from_str(
                    &app_settings.general.gamepad_engine,
                );
                gamepad::set_engine(engine).await;
            });

            // Script player: restore settings, start the source task (if a
            // player is chosen) and the playback loop.
            tauri::async_runtime::spawn(async {
                script::init().await;
            });

            // DEV_URL override: when set (e.g. http://localhost:1421), redirect
            // config-created windows to the Vite dev server. Allows release
            // builds run under the dev-server skill's shadow-copy hot-swap to
            // pick up frontend HMR without re-bundling assets.
            if let Ok(dev_url) = std::env::var("DEV_URL") {
                let base = dev_url.trim_end_matches('/').to_string();
                log_info!("DEV_URL override active: {}", base);
                if let Some(main) = app.get_webview_window("main") {
                    if let Ok(url) = base.parse::<tauri::Url>() {
                        let _ = main.navigate(url);
                    }
                }
                if let Some(splash) = app.get_webview_window("splashscreen") {
                    if let Ok(url) = format!("{}/splashscreen.html", base).parse::<tauri::Url>() {
                        let _ = splash.navigate(url);
                    }
                }
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{
        ChannelSettings, ParameterSourceSettings, ParameterSourceType,
    };

    fn static_source(value: f64) -> ParameterSourceSettings {
        ParameterSourceSettings {
            source_type: ParameterSourceType::Static,
            static_value: value,
            source_axis: "L0".to_string(),
            range_min: 0.0,
            range_max: 200.0,
            curve: "linear".to_string(),
            curve_strength: 2.0,
            midpoint: false,
            delay_enabled: false,
            delay_ms: 0,
            transforms: Vec::new(),
        }
    }

    fn linked_source(min: f64, max: f64) -> ParameterSourceSettings {
        ParameterSourceSettings {
            source_type: ParameterSourceType::Linked,
            static_value: 0.0,
            source_axis: "L0".to_string(),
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

    fn channel_with(
        frequency: ParameterSourceSettings,
        frequency_balance: ParameterSourceSettings,
        intensity_balance: ParameterSourceSettings,
        intensity: ParameterSourceSettings,
    ) -> ChannelSettings {
        ChannelSettings {
            frequency_source: frequency,
            frequency_balance_source: frequency_balance,
            intensity_balance_source: intensity_balance,
            intensity_source: intensity,
        }
    }

    #[test]
    fn hmr_params_use_static_value_when_source_is_static() {
        // All four parameter sources static → mirror should pull each
        // static_value directly. (intensity isn't on ChannelParams; it's
        // sourced from the engine instead, so only freq/freq_bal/int_bal
        // matter here.)
        let settings = channel_with(
            static_source(150.0),
            static_source(100.0),
            static_source(75.0),
            static_source(50.0),
        );
        let p = derive_hmr_channel_params(&settings);
        assert_eq!(p.frequency, 150.0);
        assert_eq!(p.freq_balance, 100);
        assert_eq!(p.int_balance, 75);
    }

    #[test]
    fn hmr_params_seed_midpoint_when_source_is_linked() {
        // Linked sources can't be sampled at HMR-recovery time, so the
        // mirror seeds frequency to the midpoint of its range and balances
        // to a neutral 128. Until the next input tick repopulates the bus,
        // these defaults drive the device-side mirror.
        let settings = channel_with(
            linked_source(20.0, 80.0),
            linked_source(0.0, 255.0),
            linked_source(0.0, 255.0),
            linked_source(10.0, 90.0),
        );
        let p = derive_hmr_channel_params(&settings);
        assert_eq!(p.frequency, 50.0);
        assert_eq!(p.freq_balance, 128);
        assert_eq!(p.int_balance, 128);
    }

    #[test]
    fn hmr_params_mix_static_and_linked_per_field() {
        // Each field decides independently: static frequency keeps its
        // value, linked balances fall back to neutral 128.
        let settings = channel_with(
            static_source(120.0),
            linked_source(0.0, 255.0),
            static_source(200.0),
            linked_source(10.0, 90.0),
        );
        let p = derive_hmr_channel_params(&settings);
        assert_eq!(p.frequency, 120.0);
        assert_eq!(p.freq_balance, 128);
        assert_eq!(p.int_balance, 200);
    }

    #[test]
    fn hmr_params_intensity_source_does_not_affect_output() {
        // intensity_source isn't part of ChannelParams (the device-side
        // mirror), so changing it shouldn't move freq / freq_bal / int_bal.
        let base = channel_with(
            static_source(100.0),
            static_source(128.0),
            static_source(128.0),
            static_source(50.0),
        );
        let mut variant = base.clone();
        variant.intensity_source = linked_source(10.0, 90.0);

        let a = derive_hmr_channel_params(&base);
        let b = derive_hmr_channel_params(&variant);
        assert_eq!(a.frequency, b.frequency);
        assert_eq!(a.freq_balance, b.freq_balance);
        assert_eq!(a.int_balance, b.int_balance);
    }

    #[test]
    fn hmr_params_freq_balance_truncates_static_value_to_u8() {
        // freq_balance / int_balance are u8 on the mirror; static_value is
        // f64 on settings. Confirm the cast doesn't panic on out-of-range
        // and that a sane in-range value round-trips.
        let settings = channel_with(
            static_source(100.0),
            static_source(255.0),
            static_source(0.0),
            static_source(50.0),
        );
        let p = derive_hmr_channel_params(&settings);
        assert_eq!(p.freq_balance, 255);
        assert_eq!(p.int_balance, 0);
    }

}
