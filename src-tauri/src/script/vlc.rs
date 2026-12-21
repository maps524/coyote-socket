//! VLC's HTTP interface as a media clock.
//!
//! Behaviour follows coyote-socket-bridge `vlc.rs`, itself a port of
//! MultiFunPlayer's `VlcMediaSource.cs`: poll `/requests/status.json` every
//! 200 ms with Basic auth (empty username, the password), 500 ms per request.
//! `apiversion` 3 gives position as a fraction of the duration; 4 gives `time`
//! in seconds. The media name comes from
//! `information.category.meta.filename`, falling back to the current leaf of
//! `/requests/playlist.json` when VLC does not publish one.

use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::source::{now_ms, LinkState, Report, SourceState};

pub const DEFAULT_PORT: u16 = 8080;
const TICK: Duration = Duration::from_millis(200);
const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
const RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_BODY: usize = 4 * 1024 * 1024;
const STATUS_PATH: &str = "/requests/status.json";
const PLAYLIST_PATH: &str = "/requests/playlist.json";

pub fn basic_auth(password: &str) -> String {
    format!("Basic {}", base64_encode(format!(":{password}").as_bytes()))
}

fn base64_encode(input: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { A[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { A[n as usize & 63] as char } else { '=' });
    }
    out
}

// ---------------------------------------------------------------------------
// Minimal HTTP/1.1 GET (Connection: close). No new crate for one endpoint.
// ---------------------------------------------------------------------------

pub async fn http_get(host: &str, port: u16, path: &str, auth: &str) -> Result<Vec<u8>, String> {
    let fut = async {
        let mut stream = TcpStream::connect((host, port))
            .await
            .map_err(|e| format!("cannot reach VLC at {host}:{port} ({e})"))?;
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nAuthorization: {auth}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = stream.read(&mut chunk).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.len() > MAX_BODY {
                return Err("VLC answer too large".to_string());
            }
        }
        Ok::<Vec<u8>, String>(buf)
    };
    let raw = tokio::time::timeout(REQUEST_TIMEOUT, fut)
        .await
        .map_err(|_| format!("VLC at {host}:{port} did not answer within 500 ms"))??;
    parse_http_response(&raw)
}

/// Split a raw response into status + body, de-chunking if needed.
pub fn parse_http_response(raw: &[u8]) -> Result<Vec<u8>, String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response".to_string())?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = &raw[split + 4..];
    let status_line = head.lines().next().unwrap_or("");
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| format!("malformed status line: {status_line}"))?;
    if code == 401 {
        return Err("VLC refused the password (401). Set the same password in VLC's Lua HTTP settings and here.".into());
    }
    if code != 200 {
        return Err(format!("VLC answered HTTP {code}"));
    }
    let chunked = head
        .lines()
        .any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
    if chunked {
        dechunk(body)
    } else {
        Ok(body.to_vec())
    }
}

fn dechunk(mut body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let eol = body
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("bad chunked body")?;
        let size_str = String::from_utf8_lossy(&body[..eol]);
        let size = usize::from_str_radix(size_str.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| "bad chunk size")?;
        body = &body[eol + 2..];
        if size == 0 {
            return Ok(out);
        }
        if body.len() < size {
            return Err("truncated chunk".into());
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size..];
        if body.starts_with(b"\r\n") {
            body = &body[2..];
        }
    }
}

// ---------------------------------------------------------------------------
// Status interpretation
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
pub struct Tracked {
    playlist_id: Option<i64>,
    duration_s: Option<f64>,
    media: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Tick {
    /// Nothing usable this time (no playlist id, or v3 with no duration yet).
    Skip,
    /// Nothing is loaded.
    Reset,
    /// Need the playlist to learn the filename.
    NeedPlaylist,
    Report(Report),
}

/// Interpret one status document against what has been seen so far.
pub fn evaluate(status: &Value, tracked: &mut Tracked) -> Tick {
    let version = status.get("apiversion").and_then(Value::as_i64).unwrap_or(3);
    let Some(playlist_id) = status.get("currentplid").and_then(Value::as_i64) else {
        return Tick::Skip;
    };
    let state = status.get("state").and_then(Value::as_str).unwrap_or("");
    let stopped = if version >= 4 {
        state.eq_ignore_ascii_case("stopped")
    } else {
        playlist_id < 0 || state.eq_ignore_ascii_case("stopped")
    };
    if stopped {
        *tracked = Tracked::default();
        return Tick::Reset;
    }

    let playlist_changed = tracked.playlist_id != Some(playlist_id);
    if playlist_changed {
        tracked.playlist_id = Some(playlist_id);
        tracked.duration_s = None;
        tracked.media = None;
    }

    if let Some(name) = status
        .pointer("/information/category/meta/filename")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        tracked.media = Some(name.to_string());
    }
    let Some(media) = tracked.media.clone() else {
        return Tick::NeedPlaylist;
    };

    let length = status.get("length").and_then(Value::as_f64).filter(|l| *l > 0.0);
    let fraction = status.get("position").and_then(Value::as_f64);
    let time = status.get("time").and_then(Value::as_f64);

    if let Some(length) = length {
        let mut d = tracked.duration_s.unwrap_or(0.0).max(length);
        // v3's `length` is whole seconds; time/fraction refines it. Guard the
        // fraction==0 case MFP does not (time/0 = inf would stick).
        if version < 4 {
            if let (Some(f), Some(t)) = (fraction, time) {
                if f > 0.0 && (t / f).is_finite() {
                    d = d.max(t / f);
                }
            }
        }
        tracked.duration_s = Some(d);
    }

    let position_s = if version >= 4 {
        time
    } else {
        match (fraction, tracked.duration_s) {
            (Some(f), Some(d)) => Some(f * d),
            _ => None,
        }
    };
    let Some(position_s) = position_s.filter(|p| p.is_finite() && *p >= 0.0) else {
        return Tick::Skip;
    };

    Tick::Report(Report {
        media,
        playing: state.eq_ignore_ascii_case("playing"),
        position_s,
        duration_s: tracked.duration_s,
        rate: status.get("rate").and_then(Value::as_f64).filter(|r| *r > 0.0),
    })
}

/// The `uri` of the playlist leaf VLC marks current, at any depth.
pub fn current_leaf_uri(node: &Value) -> Option<&str> {
    if node.get("type").and_then(Value::as_str) == Some("leaf")
        && node.get("current").and_then(Value::as_str) == Some("current")
    {
        return node.get("uri").and_then(Value::as_str);
    }
    match node {
        Value::Object(map) => map.values().find_map(current_leaf_uri),
        Value::Array(items) => items.iter().find_map(current_leaf_uri),
        _ => None,
    }
}

/// Percent-decode, keeping the input when it does not decode cleanly.
pub fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 3 > bytes.len() {
                return raw.to_string();
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                Some(b) => {
                    out.push(b);
                    i += 3;
                    continue;
                }
                None => return raw.to_string(),
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

// ---------------------------------------------------------------------------
// Connection task
// ---------------------------------------------------------------------------

pub async fn run(host: String, port: u16, password: String, state: Arc<Mutex<SourceState>>) {
    let auth = basic_auth(&password);
    let mut tracked = Tracked::default();
    state.lock().unwrap().set_link(LinkState::Connecting, Some(format!("{host}:{port}")));
    loop {
        match poll_once(&host, port, &auth, &mut tracked, &state).await {
            Ok(()) => {
                {
                    let mut s = state.lock().unwrap();
                    if s.link != LinkState::Connected {
                        s.set_link(LinkState::Connected, Some(format!("{host}:{port}")));
                    }
                }
                tokio::time::sleep(TICK).await;
            }
            Err(e) => {
                {
                    let mut s = state.lock().unwrap();
                    if s.detail.as_deref() != Some(e.as_str()) {
                        crate::log_warn!("[script/vlc] {}", e);
                    }
                    s.set_link(LinkState::Error, Some(e));
                }
                tracked = Tracked::default();
                tokio::time::sleep(RETRY_DELAY).await;
            }
        }
    }
}

async fn poll_once(
    host: &str,
    port: u16,
    auth: &str,
    tracked: &mut Tracked,
    state: &Arc<Mutex<SourceState>>,
) -> Result<(), String> {
    let body = http_get(host, port, STATUS_PATH, auth).await?;
    let status: Value =
        serde_json::from_slice(&body).map_err(|e| format!("not a VLC status document ({e})"))?;
    let mut tick = evaluate(&status, tracked);
    if tick == Tick::NeedPlaylist {
        let body = http_get(host, port, PLAYLIST_PATH, auth).await?;
        let playlist: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        match current_leaf_uri(&playlist).filter(|u| !u.trim().is_empty()) {
            Some(uri) => {
                tracked.media = Some(percent_decode(uri));
                tick = evaluate(&status, tracked);
            }
            None => tick = Tick::Reset,
        }
    }
    let now = now_ms();
    let mut s = state.lock().unwrap();
    match tick {
        Tick::Report(r) => s.apply(&r, now),
        Tick::Reset => s.reset_media(now),
        Tick::Skip | Tick::NeedPlaylist => {}
    }
    Ok(())
}

/// One-shot check for the settings "Test" button.
pub async fn test(host: &str, port: u16, password: &str) -> Result<String, String> {
    let body = http_get(host, port, STATUS_PATH, &basic_auth(password)).await?;
    let status: Value =
        serde_json::from_slice(&body).map_err(|e| format!("not a VLC status document ({e})"))?;
    let version = status.get("apiversion").and_then(Value::as_i64).unwrap_or(0);
    let state = status.get("state").and_then(Value::as_str).unwrap_or("unknown");
    let file = status
        .pointer("/information/category/meta/filename")
        .and_then(Value::as_str)
        .unwrap_or("nothing loaded");
    Ok(format!("VLC answered (API v{version}): {state}, {file}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn basic_credential_is_empty_user_and_password() {
        assert_eq!(basic_auth("secret"), "Basic OnNlY3JldA==");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
    }

    fn status(v: Value) -> Tick {
        evaluate(&v, &mut Tracked::default())
    }

    #[test]
    fn v4_takes_time_and_meta_filename() {
        let t = status(json!({
            "apiversion": 4, "currentplid": 3, "state": "playing", "length": 600, "time": 12.5,
            "position": 0.5, "rate": 1.5,
            "information": {"category": {"meta": {"filename": "CH-Hyper-Bounce.mp4"}}}
        }));
        assert_eq!(
            t,
            Tick::Report(Report {
                media: "CH-Hyper-Bounce.mp4".into(),
                playing: true,
                position_s: 12.5,
                duration_s: Some(600.0),
                rate: Some(1.5)
            })
        );
    }

    #[test]
    fn v3_takes_position_from_fraction_times_refined_duration() {
        let t = status(json!({
            "apiversion": 3, "currentplid": 1, "state": "paused", "length": 7693, "time": 2067,
            "position": 0.26876196265221, "rate": 1,
            "information": {"category": {"meta": {"filename": "a.mkv"}}}
        }));
        let Tick::Report(r) = t else { panic!("{t:?}") };
        assert!(!r.playing);
        let d = r.duration_s.unwrap();
        assert!(d >= 7693.0);
        assert!((r.position_s - 0.26876196265221 * d).abs() < 1e-9);
    }

    #[test]
    fn fraction_zero_cannot_poison_duration() {
        let t = status(json!({
            "apiversion": 3, "currentplid": 1, "state": "playing", "length": 600, "time": 5, "position": 0.0,
            "information": {"category": {"meta": {"filename": "a.mkv"}}}
        }));
        let Tick::Report(r) = t else { panic!() };
        assert_eq!(r.duration_s, Some(600.0));
        assert_eq!(r.position_s, 0.0);
    }

    #[test]
    fn stopped_is_a_reset_in_both_versions() {
        assert_eq!(status(json!({"apiversion": 3, "currentplid": -1, "state": "playing"})), Tick::Reset);
        assert_eq!(status(json!({"apiversion": 4, "currentplid": 7, "state": "stopped"})), Tick::Reset);
    }

    #[test]
    fn missing_filename_asks_for_the_playlist() {
        assert_eq!(
            status(json!({"apiversion": 4, "currentplid": 2, "state": "playing", "time": 1.0})),
            Tick::NeedPlaylist
        );
        assert_eq!(status(json!({"state": "playing"})), Tick::Skip);
    }

    #[test]
    fn playlist_change_forgets_the_previous_files_name_and_duration() {
        let mut tr = Tracked::default();
        evaluate(
            &json!({"apiversion": 4, "currentplid": 1, "state": "playing", "length": 900, "time": 1.0,
                    "information": {"category": {"meta": {"filename": "a.mp4"}}}}),
            &mut tr,
        );
        let t = evaluate(&json!({"apiversion": 4, "currentplid": 2, "state": "playing", "time": 1.0}), &mut tr);
        assert_eq!(t, Tick::NeedPlaylist, "must not report the new file under the old name");
        assert_eq!(tr.duration_s, None);
    }

    #[test]
    fn finds_current_leaf_at_any_depth() {
        let p = json!({"children": [{"type": "node", "children": [
            {"type": "leaf", "uri": "file:///a.mp4"},
            {"type": "leaf", "current": "current", "uri": "file:///C:/v/My%20Movie.mp4"}
        ]}]});
        assert_eq!(current_leaf_uri(&p), Some("file:///C:/v/My%20Movie.mp4"));
        assert_eq!(percent_decode("file:///C:/v/My%20Movie.mp4"), "file:///C:/v/My Movie.mp4");
        assert_eq!(percent_decode("50%"), "50%");
        assert_eq!(percent_decode("a%zzb"), "a%zzb");
    }

    #[test]
    fn http_response_parsing() {
        let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"a\":1}";
        assert_eq!(parse_http_response(ok).unwrap(), b"{\"a\":1}");
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n4\r\n\":1}\r\n0\r\n\r\n";
        assert_eq!(parse_http_response(chunked).unwrap(), b"{\"a\":1}");
        let denied = b"HTTP/1.0 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"VLC stream\"\r\n\r\n";
        assert!(parse_http_response(denied).unwrap_err().contains("password"));
    }
}
