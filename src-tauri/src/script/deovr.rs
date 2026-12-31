//! DeoVR (and HereSphere-compatible) remote control as a media clock.
//!
//! TCP, default port 23554. Each message is a little-endian `i32` length
//! followed by that many bytes of UTF-8 JSON; a zero (or negative) length is a
//! keepalive. The player drops a client it has not heard from for ~3 s, so we
//! send a keepalive every second. Framing and field semantics follow
//! coyote-socket-bridge `codec.rs` / `player.rs` and MFP `DeoVRMediaSource.cs`.
//!
//! **`playerState` is not trusted.** Against a real DeoVR it was observed to
//! echo the last value a remote client set rather than what the player is
//! doing (bridge `state.rs`). Playing is derived instead from whether
//! `currentTime` advanced between two packets by at least 10% of the wall time
//! between them, exactly as coyote-socket-web's bridge clock does. The first
//! packet after a connect or media change therefore reads as "not advancing";
//! that costs ~1 s at start and is the safe direction to be wrong in.
//!
//! DeoVR may accept only one remote client: a running coyote-socket-bridge or
//! MFP connected to the same headset can keep this one out.

use serde_json::Value;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use super::source::{now_ms, LinkState, Report, SourceState};

pub const DEFAULT_PORT: u16 = 23554;
pub const MAX_FRAME_BYTES: i32 = 1024 * 1024;
const KEEPALIVE: Duration = Duration::from_millis(1000);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_DELAY: Duration = Duration::from_secs(2);
/// No frame at all (not even a keepalive) for this long and the connection
/// is treated as half-open and redialled.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Fraction of elapsed wall time position must cover to count as advancing.
const ADVANCE_FRACTION: f64 = 0.1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Heartbeat,
    Json(String),
}

pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Frame> {
    let mut prefix = [0u8; 4];
    r.read_exact(&mut prefix).await?;
    let len = i32::from_le_bytes(prefix);
    if len <= 0 {
        return Ok(Frame::Heartbeat);
    }
    if len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {len} over the {MAX_FRAME_BYTES}-byte cap (stream out of sync)"),
        ));
    }
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload).await?;
    String::from_utf8(payload)
        .map(Frame::Json)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub async fn write_heartbeat<W: AsyncWrite + Unpin>(w: &mut W) -> io::Result<()> {
    w.write_all(&[0, 0, 0, 0]).await
}

/// Decoded fields of one player packet.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Packet {
    pub path: Option<String>,
    pub current_time: Option<f64>,
    pub duration: Option<f64>,
    pub speed: Option<f64>,
}

pub fn parse_packet(json: &str) -> Option<Packet> {
    let v: Value = serde_json::from_str(json).ok()?;
    let obj = v.as_object()?;
    Some(Packet {
        path: obj
            .get("path")
            .and_then(Value::as_str)
            .filter(|p| !p.trim().is_empty())
            .map(str::to_string),
        current_time: obj.get("currentTime").and_then(Value::as_f64).filter(|t| t.is_finite() && *t >= 0.0),
        duration: obj.get("duration").and_then(Value::as_f64).filter(|d| d.is_finite() && *d > 0.0),
        speed: obj.get("playbackSpeed").and_then(Value::as_f64).filter(|s| s.is_finite() && *s > 0.0),
    })
}

/// Turns a packet stream into reports, inferring play state from motion.
#[derive(Debug, Default)]
pub struct Interpreter {
    last: Option<(String, f64, f64)>, // (path, position_s, at_ms)
}

pub enum Outcome {
    Reset,
    Report(Report),
    Ignore,
}

impl Interpreter {
    pub fn on_packet(&mut self, p: &Packet, now: f64) -> Outcome {
        // MFP: a packet without a path means nothing is loaded.
        let Some(path) = p.path.clone() else {
            self.last = None;
            return Outcome::Reset;
        };
        let Some(pos) = p.current_time else {
            return Outcome::Ignore;
        };
        let advancing = match &self.last {
            Some((prev_path, prev_pos, prev_at)) if *prev_path == path => {
                let since_s = ((now - prev_at) / 1000.0).max(0.0);
                pos - prev_pos > ADVANCE_FRACTION * since_s
            }
            _ => false,
        };
        self.last = Some((path.clone(), pos, now));
        Outcome::Report(Report {
            media: path,
            playing: advancing,
            position_s: pos,
            duration_s: p.duration,
            rate: p.speed,
        })
    }
}

pub async fn run(host: String, port: u16, state: Arc<Mutex<SourceState>>) {
    loop {
        state
            .lock()
            .unwrap()
            .set_link(LinkState::Connecting, Some(format!("{host}:{port}")));
        let err = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host.as_str(), port))).await {
            Err(_) => format!("DeoVR at {host}:{port} did not accept a connection within 3 s"),
            Ok(Err(e)) => format!(
                "cannot reach DeoVR at {host}:{port} ({e}). Is Remote Control enabled in DeoVR, and nothing else (bridge, MFP) connected to it?"
            ),
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                state
                    .lock()
                    .unwrap()
                    .set_link(LinkState::Connected, Some(format!("{host}:{port}")));
                serve(stream, &state).await
            }
        };
        {
            let mut s = state.lock().unwrap();
            if s.detail.as_deref() != Some(err.as_str()) {
                crate::log_warn!("[script/deovr] {}", err);
            }
            s.reset_media(now_ms());
            s.set_link(LinkState::Error, Some(err));
        }
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

/// Aborts the wrapped task when dropped. The keepalive task owns the socket's
/// write half; without this, aborting the connection task (settings change,
/// player switched off) would leave the keepalive running and the socket
/// open for ever, occupying DeoVR's single remote-client slot.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn serve(stream: TcpStream, state: &Arc<Mutex<SourceState>>) -> String {
    let (reader, writer) = stream.into_split();
    serve_halves(reader, writer, state).await
}

async fn serve_halves<R, W>(mut reader: R, mut writer: W, state: &Arc<Mutex<SourceState>>) -> String
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    // `read_frame` is not cancel-safe mid-frame, so the keepalive runs in its
    // own task rather than in a select! against the reader. The guard ties
    // its lifetime to this future.
    let _keepalive = AbortOnDrop(tokio::spawn(async move {
        let mut tick = tokio::time::interval(KEEPALIVE);
        loop {
            tick.tick().await;
            if write_heartbeat(&mut writer).await.is_err() {
                return;
            }
        }
    }));
    let mut interp = Interpreter::default();
    loop {
        // A timeout drops a half-read frame, but the connection is abandoned
        // right after, so the stream is never read out of sync.
        let frame = match tokio::time::timeout(READ_TIMEOUT, read_frame(&mut reader)).await {
            Err(_) => break "DeoVR went silent for 5 s; reconnecting".to_string(),
            Ok(f) => f,
        };
        match frame {
            Ok(Frame::Heartbeat) => {}
            Ok(Frame::Json(json)) => {
                let Some(packet) = parse_packet(&json) else { continue };
                let now = now_ms();
                let mut s = state.lock().unwrap();
                match interp.on_packet(&packet, now) {
                    Outcome::Reset => s.reset_media(now),
                    Outcome::Report(r) => s.apply(&r, now),
                    Outcome::Ignore => {}
                }
            }
            Err(e) => break format!("DeoVR connection ended: {e}"),
        }
    }
}

/// One-shot check for the settings "Test" button: connect and wait up to 3 s
/// for the first packet.
pub async fn test(host: &str, port: u16) -> Result<String, String> {
    let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port)))
        .await
        .map_err(|_| format!("DeoVR at {host}:{port} did not accept a connection within 3 s"))?
        .map_err(|e| format!("cannot reach DeoVR at {host}:{port} ({e})"))?;
    let _ = write_heartbeat(&mut stream).await;
    let first = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match read_frame(&mut stream).await? {
                Frame::Heartbeat => continue,
                Frame::Json(j) => return Ok::<String, io::Error>(j),
            }
        }
    })
    .await;
    match first {
        Ok(Ok(json)) => {
            let p = parse_packet(&json).unwrap_or_default();
            Ok(match p.path {
                Some(path) => format!("DeoVR connected: {}", crate::script::naming::basename(&path)),
                None => "DeoVR connected, nothing playing".to_string(),
            })
        }
        Ok(Err(e)) => Err(format!("DeoVR connected but the stream failed: {e}")),
        Err(_) => Ok("Connected, but DeoVR sent nothing within 3 s (is a video open?)".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(json: &str) -> Vec<u8> {
        let mut v = (json.len() as i32).to_le_bytes().to_vec();
        v.extend_from_slice(json.as_bytes());
        v
    }

    #[tokio::test]
    async fn reads_frames_and_heartbeats() {
        let mut wire = framed(r#"{"path":"a.mp4"}"#);
        wire.extend_from_slice(&[0, 0, 0, 0]);
        wire.extend_from_slice(&(-1i32).to_le_bytes());
        wire.extend(framed(r#"{"currentTime":3.0}"#));
        let mut r: &[u8] = &wire;
        assert_eq!(read_frame(&mut r).await.unwrap(), Frame::Json(r#"{"path":"a.mp4"}"#.into()));
        assert_eq!(read_frame(&mut r).await.unwrap(), Frame::Heartbeat);
        assert_eq!(read_frame(&mut r).await.unwrap(), Frame::Heartbeat);
        assert_eq!(read_frame(&mut r).await.unwrap(), Frame::Json(r#"{"currentTime":3.0}"#.into()));
    }

    #[tokio::test]
    async fn oversized_length_is_an_error_not_an_allocation() {
        let mut r: &[u8] = &(MAX_FRAME_BYTES + 1).to_le_bytes();
        assert!(read_frame(&mut r).await.is_err());
    }

    #[tokio::test]
    async fn heartbeat_is_four_zero_bytes() {
        let mut out = Vec::new();
        write_heartbeat(&mut out).await.unwrap();
        assert_eq!(out, vec![0, 0, 0, 0]);
    }

    /// Dropping the connection future (what aborting the source task does)
    /// must stop the keepalive and release the write half, so the peer sees
    /// the socket close.
    #[tokio::test]
    async fn dropping_serve_closes_the_write_half() {
        let (client, mut peer) = tokio::io::duplex(64);
        let (r, w) = tokio::io::split(client);
        let state = Arc::new(Mutex::new(SourceState::new(0.0, 2000.0, crate::script::clock::ReportModel::Precise { tolerance_ms: 60.0 })));
        let fut = serve_halves(r, w, &state);
        // Run it briefly, then drop it.
        let _ = tokio::time::timeout(Duration::from_millis(50), fut).await;
        let mut buf = Vec::new();
        let closed = tokio::time::timeout(Duration::from_secs(3), peer.read_to_end(&mut buf)).await;
        assert!(closed.is_ok(), "peer never saw EOF: the keepalive kept the write half alive");
        assert_eq!(&buf[..4], &[0, 0, 0, 0], "it did send a keepalive first");
    }

    fn pkt(path: &str, t: f64) -> Packet {
        Packet { path: Some(path.into()), current_time: Some(t), duration: Some(600.0), speed: Some(1.0) }
    }

    fn playing(o: Outcome) -> bool {
        match o {
            Outcome::Report(r) => r.playing,
            _ => panic!("expected a report"),
        }
    }

    #[test]
    fn play_state_comes_from_motion_not_player_state() {
        // playerState is deliberately not even parsed.
        let p = parse_packet(r#"{"path":"a.mp4","currentTime":5,"playerState":1,"playbackSpeed":1}"#).unwrap();
        let mut i = Interpreter::default();
        assert!(!playing(i.on_packet(&p, 0.0)), "first packet has nothing to compare against");
        assert!(playing(i.on_packet(&pkt("a.mp4", 6.0), 1000.0)), "advanced 1 s in 1 s");
        assert!(!playing(i.on_packet(&pkt("a.mp4", 6.01), 2000.0)), "0.01x is paused");
        assert!(!playing(i.on_packet(&pkt("b.mp4", 7.0), 3000.0)), "new media restarts inference");
    }

    #[test]
    fn a_packet_without_a_path_resets() {
        let mut i = Interpreter::default();
        let p = parse_packet(r#"{"currentTime":5}"#).unwrap();
        assert!(matches!(i.on_packet(&p, 0.0), Outcome::Reset));
        let p = parse_packet(r#"{"path":"  ","currentTime":5}"#).unwrap();
        assert!(matches!(i.on_packet(&p, 0.0), Outcome::Reset));
    }

    #[test]
    fn junk_fields_are_dropped() {
        let p = parse_packet(r#"{"path":"a","currentTime":-1,"duration":0,"playbackSpeed":"x"}"#).unwrap();
        assert_eq!(p, Packet { path: Some("a".into()), ..Default::default() });
        assert!(parse_packet("not json").is_none());
    }
}
