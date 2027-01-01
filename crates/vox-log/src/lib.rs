//! Shared logging setup for every AkumaLabs binary.
//!
//! Policy (keeps logs useful for bug hunting without bloating disk or CPU):
//! - Default level is `info`; override with the `VOX_LOG` env var (same syntax as `RUST_LOG`,
//!   e.g. `VOX_LOG=debug` or `VOX_LOG=info,vox_capture=trace`).
//! - Files rotate daily and only the newest `MAX_FILES` are kept.
//! - Writes go through a non-blocking background thread, so logging never stalls audio/video.
//! - Hot paths (per frame / per audio packet) must NOT log. Emit aggregated stats instead,
//!   at most every `STATS_INTERVAL` (see [`RateLimiter`]).
//! - Panics are logged before the process dies.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{Builder, Rotation};
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

pub const MAX_FILES: usize = 5;
pub const STATS_INTERVAL: Duration = Duration::from_secs(30);
pub const ENV_VAR: &str = "VOX_LOG";
/// What an address becomes in a log line (v1.9: no log ever carries an IP — the home server's
/// address used to show up in connection errors, and the file is what gets pasted into a bug
/// report).
pub const IP_MASK: &str = "[ip]";

/// Replace every IPv4 / IPv6 literal in `text` with [`IP_MASK`] (`ip:port` included).
///
/// Addresses are the only tokens touched: a host name, a version (`1.6.2`), a timestamp
/// (`12:34:56`) and a Rust path (`vox::log`) all stay readable.
pub fn scrub_ips(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut token = String::new();
    for ch in text.chars() {
        if ch.is_ascii_hexdigit() || ch == '.' || ch == ':' {
            token.push(ch);
        } else {
            push_scrubbed(&mut out, &token);
            token.clear();
            out.push(ch);
        }
    }
    push_scrubbed(&mut out, &token);
    // A bracketed IPv6 (`[2001:db8::1]:443`): the brackets are literal, the mask brings its own.
    out.replace("[[ip]]", IP_MASK)
}

fn push_scrubbed(out: &mut String, token: &str) {
    if token.len() < 3 {
        out.push_str(token);
    } else if is_ipv6(token) {
        out.push_str(IP_MASK);
    } else if let Some((host, port)) = token.split_once(':') {
        // `203.0.113.5:7890` (the port is not an address on its own).
        match (host.parse::<std::net::Ipv4Addr>(), port.parse::<u16>()) {
            (Ok(_), Ok(_)) => out.push_str(IP_MASK),
            _ => out.push_str(token),
        }
    } else if token.parse::<std::net::Ipv4Addr>().is_ok() {
        out.push_str(IP_MASK);
    } else {
        out.push_str(token);
    }
}

/// An IPv6 literal, told apart from a Rust path: `core::audio` leaves the token `e::a`, which is
/// itself a valid compressed IPv6. A real address brings a digit (`fe80::1`) or a full group
/// (`dead::beef`).
fn is_ipv6(token: &str) -> bool {
    token.parse::<std::net::Ipv6Addr>().is_ok()
        && (token.bytes().any(|b| b.is_ascii_digit()) || token.split(':').any(|group| group.len() >= 4))
}

/// A writer that scrubs addresses out of every chunk before it reaches the file (or the console).
struct ScrubWriter<W>(W);

impl<W: std::io::Write> std::io::Write for ScrubWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // A chunk that is not whole UTF-8 (a multi-byte character split across writes) goes
        // through untouched: no address can be hiding inside it.
        match std::str::from_utf8(buf) {
            Ok(text) => self.0.write_all(scrub_ips(text).as_bytes())?,
            Err(_) => self.0.write_all(buf)?,
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}
/// SDK `log` records are bridged into tracing (the `tracing-log` feature), so the LiveKit SDK's
/// own warnings and errors reach the file too.
///
/// The one thing the SDK only logs at debug is the PeerConnection / ICE state (`connection
/// change, Connecting Publisher`), and that is exactly what explains a join that never completes
/// (Connecting, then Failed). The rest of that module's debug output dumps SDP and every
/// candidate, far too much for a normal log, so [`IceStateLayer`] picks just that line out and
/// re-emits it at info.
const ICE_STATE_SOURCE: &str = "livekit::rtc_engine::rtc_session";

struct IceStateLayer;

#[derive(Default)]
struct MessageText(String);

impl tracing::field::Visit for MessageText {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            use std::fmt::Write;
            let _ = write!(self.0, "{value:?}");
        }
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for IceStateLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        let mut text = MessageText::default();
        event.record(&mut text);
        if let Some(state) = text.0.strip_prefix("connection change, ") {
            tracing::info!(target: "livekit::ice", "PeerConnection state: {state}");
        }
    }
}

/// Keep this alive for the whole program; dropping it flushes and stops the log writer.
pub struct LogGuard {
    _file: WorkerGuard,
    pub log_dir: PathBuf,
}

/// Default log directory: `%LOCALAPPDATA%\AkumaLabs\logs\<app>` on Windows,
/// `~/Library/Logs/AkumaLabs/<app>` on macOS (an app opened from Finder starts in `/`, which it can't
/// write), `./logs/<app>` elsewhere.
pub fn default_log_dir(app: &str) -> PathBuf {
    if let Some(d) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(d).join("AkumaLabs").join("logs").join(app);
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Library").join("Logs").join("AkumaLabs").join(app);
    }
    PathBuf::from("logs").join(app)
}

/// Initialise logging to a rotating file (always) and stderr (when `console` is true).
pub fn init(app: &str, log_dir: Option<&Path>, console: bool) -> LogGuard {
    let log_dir = log_dir.map(Path::to_path_buf).unwrap_or_else(|| default_log_dir(app));
    let _ = std::fs::create_dir_all(&log_dir);

    let appender = Builder::new()
        .rotation(Rotation::DAILY)
        .filename_prefix(app)
        .filename_suffix("log")
        .max_log_files(MAX_FILES)
        .build(&log_dir)
        .expect("failed to create log file appender");
    let (file_writer, guard) = tracing_appender::non_blocking(appender);

    let filter = || EnvFilter::try_from_env(ENV_VAR).unwrap_or_else(|_| EnvFilter::new("info"));

    let file_layer = fmt::layer()
        .with_writer({
            let w = file_writer;
            move || ScrubWriter(w.clone())
        })
        .with_ansi(false)
        .with_target(true)
        .with_thread_names(true)
        .compact()
        .with_filter(filter());

    let console_layer = console.then(|| {
        fmt::layer()
            .with_writer(|| ScrubWriter(std::io::stderr()))
            .with_target(false)
            .compact()
            .with_filter(filter())
    });

    let ice_layer = IceStateLayer.with_filter(EnvFilter::new(format!("{ICE_STATE_SOURCE}=debug")));

    tracing_subscriber::registry().with(file_layer).with(console_layer).with(ice_layer).init();

    let prev = std::panic::take_hook();
    let sidecar = log_dir.clone();
    std::panic::set_hook(Box::new(move |info| {
        // Synchronous sidecar write: the non-blocking appender can lose this line when
        // `panic = "abort"` kills the writer thread before it flushes — a dying process must
        // leave a trace even when the log pipeline dies with it.
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!("{stamp} {info}\n");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(sidecar.join("panic.log")) {
            let _ = std::io::Write::write_all(&mut f, line.as_bytes());
            let _ = std::io::Write::flush(&mut f);
        }
        tracing::error!(target: "panic", "{info}");
        prev(info);
    }));

    tracing::info!(app, version = env!("CARGO_PKG_VERSION"), dir = %log_dir.display(), "logging started");
    LogGuard { _file: guard, log_dir }
}

/// Lock-free "at most once per interval" gate for stats logging from hot paths.
///
/// ```ignore
/// static STATS: RateLimiter = RateLimiter::new();
/// if STATS.ready(vox_log::STATS_INTERVAL) { tracing::info!(fps, "capture stats"); }
/// ```
pub struct RateLimiter {
    last_ms: AtomicU64,
}

impl RateLimiter {
    pub const fn new() -> Self {
        Self { last_ms: AtomicU64::new(0) }
    }

    pub fn ready(&self, every: Duration) -> bool {
        let now = now_ms();
        let last = self.last_ms.load(Ordering::Relaxed);
        if last != 0 && now.saturating_sub(last) < every.as_millis() as u64 {
            return false;
        }
        self.last_ms
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    }
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    // +1 so the first call never reads as "0 = never fired".
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_address_survives_a_log_line() {
        assert_eq!(scrub_ips("connecting to http://203.0.113.5:7890/api"), "connecting to http://[ip]/api");
        assert_eq!(scrub_ips("peer 10.0.0.2 joined"), "peer [ip] joined");
        assert_eq!(scrub_ips("candidate [2001:db8::1]:443"), "candidate [ip]:443");
        assert_eq!(scrub_ips("v6 fe80::1 link"), "v6 [ip] link");
        assert_eq!(scrub_ips("ws://kumacord.akuma-labs.duckdns.org/ws"), "ws://kumacord.akuma-labs.duckdns.org/ws");
    }

    #[test]
    fn versions_times_and_paths_stay_readable() {
        assert_eq!(scrub_ips("version 1.6.2"), "version 1.6.2");
        assert_eq!(scrub_ips("at 2026-11-22T12:34:56.789Z"), "at 2026-11-22T12:34:56.789Z");
        assert_eq!(scrub_ips("target vox::log::init"), "target vox::log::init");
        assert_eq!(scrub_ips("porta 7890 aberta"), "porta 7890 aberta");
    }
}
