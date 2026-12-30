//! The rolling capture service: one `Recorder` fed by the hardware encoder, the game's audio,
//! the microphone tap and the voice-mix tap, driven by a small message pump.
//!
//! The encoder and the audio devices run on their own threads and never touch the recorder: each
//! callback copies its payload into a bounded queue ([`Msg`]) and a dedicated `clips-mux` thread
//! owns the ring buffer and the (slow) AAC + MP4 save. Audio at 100 blocks/s and 30 fps video
//! never wait for a save.
//!
//! The microphone and the room voice reach the recorder through the taps added in
//! `audio::device` ([`MicTap`]) and `audio::mixer` ([`ClipTap`]). The room track is the
//! conversation at unity gain: it records what was said even while the user had somebody muted
//! or was deafened.
//!
//! The game's process tree is the application-audio track. When the game produces no audio at
//! all (silent process, audio in another process), a watchdog replaces the capture with
//! `SystemExcludingProcessTree` of our own process after a few seconds, so the clip still has
//! the game sound.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tracing::{info, warn};
use vox_capture::clips::aac::{new_encoder, AacEncoder};
use vox_capture::clips::recorder::{
    AudioTrackKind, Recorder, RecorderConfig, SaveError, SavedClip, AUDIO_CHANNELS, AUDIO_RATE,
};
use vox_capture::clips::{thumb, ClipMethod, SignalKind};
use vox_capture::{
    AudioCallback, AudioCapture, AudioTarget, EncodeConfig, EncodedCallback, EncodedFrame,
    EncodedVideoCapture, EncoderBackend, FrameCallback, Nv12Frame, PreviewConfig, ScreenPreview,
    VideoConfig, VideoTarget,
};

use crate::audio::{MicTap, Mixer};

use super::autoclip::{AutoClipper, AUTO_MAX_PER_SESSION};
use super::events::{GameEvent, GameEventsConfig, GAME_COOLDOWN_US, POST_ROLL_MS};

/// The lengths the clip menu offers (30 s / 1 min / 2 min).
pub const CLIP_LENGTHS_MS: [u64; 3] = [30_000, 60_000, 120_000];

/// Room in the queue for roughly ten seconds of video and audio.
const QUEUE_CAPACITY: usize = 2048;
/// How long the game's process tree may stay silent before the system-wide fallback starts.
const FALLBACK_AFTER: Duration = Duration::from_secs(3);

/// Settings of the capture. The app persists them; the service applies what it can live.
#[derive(Debug, Clone)]
pub struct ClipsConfig {
    /// Folder the finished clips go to (on this machine only).
    pub dir: PathBuf,
    /// Clip length the save keeps (30 s / 1 min / 2 min).
    pub length_ms: u64,
    /// Frames per second of the rolling capture.
    pub fps: u32,
    /// Video bitrate of the clip copy (the Go Live stream has its own).
    pub bitrate_bps: u32,
    /// The clip is downscaled to fit inside this size, keeping the aspect.
    pub max_width: u32,
    pub max_height: u32,
    /// AAC bitrate of each of the three audio tracks.
    pub audio_bitrate: u32,
    pub record_mic: bool,
    pub record_voice: bool,
    pub record_app: bool,
    /// Record the rest of the system when the game's process tree produces no audio.
    pub audio_fallback: bool,
    /// Save a clip on its own when the detector hears a highlight.
    pub auto_clip: bool,
    /// Which highlights count ("Risadas" / "Gritos").
    pub auto_laugh: bool,
    pub auto_shout: bool,
    /// Per-game event integrations (CS2, Dota 2, League, Rocket League): an event saves a clip
    /// after [`game_post_roll_ms`](Self::game_post_roll_ms) so the play is not the last frame.
    pub game_events: GameEventsConfig,
    pub game_post_roll_ms: u64,
}

impl ClipsConfig {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            length_ms: 30_000,
            fps: 30,
            bitrate_bps: 4_500_000,
            max_width: 1920,
            max_height: 1080,
            audio_bitrate: 128_000,
            record_mic: true,
            record_voice: true,
            record_app: true,
            audio_fallback: true,
            auto_clip: false,
            auto_laugh: true,
            auto_shout: true,
            game_events: GameEventsConfig::default(),
            game_post_roll_ms: POST_ROLL_MS,
        }
    }
}

/// What to record: a monitor or window, the name shown on the card, and the game process whose
/// tree is the application-audio track.
#[derive(Debug, Clone)]
pub struct ClipTarget {
    pub video: VideoTarget,
    pub app: String,
    pub pid: u32,
}

/// Nothing is recorded until [`ClipsService::start`] succeeds: only the video capture can refuse
/// (no hardware encoder, GPU lost, window gone). Audio devices are best effort.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("vídeo: {0}")]
    Video(String),
}

/// Pushed to the app: recording started/stopped, a clip landed on disk, or the capture changed
/// itself (the window closed, the audio source moved to the system mix).
#[derive(Debug)]
pub enum ClipEvent {
    Started {
        app: String,
    },
    Saved(SavedClip),
    Stopped,
    /// The video capture thread exited (window closed, GPU lost): the session is over.
    VideoLost,
    /// The game's process tree had no audio; the rest of the system is being recorded instead.
    AudioFallback,
}

/// Live numbers for the recording pill: how much is buffered and where each track's clock is.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClipsStats {
    pub buffered_ms: u64,
    pub video_end_us: Option<i64>,
    pub audio_end_us: [Option<i64>; 3],
    pub app_fallback: bool,
}

type AacFactory = Arc<dyn Fn(u32, u16, u32) -> Result<Box<dyn AacEncoder>, String> + Send + Sync>;

fn default_aac() -> AacFactory {
    Arc::new(new_encoder)
}

enum Msg {
    Video {
        data: Vec<u8>,
        key: bool,
        ts: i64,
        width: u32,
        height: u32,
    },
    Audio {
        track: AudioTrackKind,
        pcm: Vec<i16>,
        ts: i64,
    },
    Thumb {
        jpg: Vec<u8>,
        ts: i64,
    },
    Length(u64),
    /// The automatic detector's switches changed (settings page).
    Auto {
        on: bool,
        laugh: bool,
        shout: bool,
    },
    /// The game-event switches changed (settings page).
    GameEvents {
        cfg: GameEventsConfig,
        post_roll_ms: u64,
    },
    /// A game event arrived from one of the integrations.
    GameEvent(GameEvent),
    Save {
        method: ClipMethod,
        title: Option<String>,
        ack: SyncSender<Result<SavedClip, SaveError>>,
    },
    Stats {
        ack: SyncSender<ClipsStats>,
    },
    Stop,
}

#[derive(Clone)]
struct VoiceHooks {
    mixer: Arc<Mixer>,
    mic: MicTap,
    /// The taps' synthetic timelines. They live here, not inside the tap closures: a settings
    /// change re-attaches the taps, and a clock restarted from arrival time can land behind the
    /// recorder's last timestamp and get its chunks eaten as duplicates.
    voice_clock: Arc<TapClock>,
    mic_clock: Arc<TapClock>,
}

struct Session {
    id: u64,
    tx: SyncSender<Msg>,
    stop: Arc<AtomicBool>,
    pump: Option<thread::JoinHandle<()>>,
    video: Option<EncodedVideoCapture>,
    app_audio: Option<AudioCapture>,
    app_seen: Arc<AtomicU64>,
    app_fallback: Arc<AtomicBool>,
    /// The app track's refused-chunk counter, kept across the fallback switch so the count is
    /// continuous for the whole recording.
    app_drops: Arc<DropTally>,
    hooks: Option<VoiceHooks>,
    watchdog: Option<thread::JoinHandle<()>>,
}

struct Inner {
    cfg: Mutex<ClipsConfig>,
    /// Taps of the live voice session, attached when a recording starts.
    voice: Mutex<Option<VoiceHooks>>,
    state: Mutex<Option<Session>>,
    events: tokio::sync::mpsc::UnboundedSender<ClipEvent>,
    aac: Mutex<AacFactory>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let taken = { self.state.get_mut().take() };
        if let Some(s) = taken {
            self.finish(s, None);
        }
    }
}

/// Owns the rolling capture. Cheap to clone through an `Arc` in the app.
#[derive(Clone)]
pub struct ClipsService {
    inner: Arc<Inner>,
}

impl ClipsService {
    pub fn new(cfg: ClipsConfig) -> (Self, tokio::sync::mpsc::UnboundedReceiver<ClipEvent>) {
        let (events, rx) = tokio::sync::mpsc::unbounded_channel();
        let svc = Self {
            inner: Arc::new(Inner {
                cfg: Mutex::new(cfg),
                voice: Mutex::new(None),
                state: Mutex::new(None),
                events,
                aac: Mutex::new(default_aac()),
            }),
        };
        (svc, rx)
    }

    pub fn config(&self) -> ClipsConfig {
        self.inner.cfg.lock().clone()
    }

    pub fn is_recording(&self) -> bool {
        self.inner.state.lock().is_some()
    }

    /// Replaces the settings. Length and the mic/voice taps apply to a running recording at once;
    /// the application track needs a restart (its capture is bound to the game's process).
    pub fn set_config(&self, cfg: ClipsConfig) {
        let mut next = cfg;
        next.length_ms = next.length_ms.clamp(5_000, 300_000);
        *self.inner.cfg.lock() = next;
        let cfg = self.inner.cfg.lock().clone();
        if let Some(s) = self.inner.state.lock().as_mut() {
            let _ = s.tx.try_send(Msg::Length(cfg.length_ms));
            let _ = s.tx.try_send(Msg::Auto {
                on: cfg.auto_clip,
                laugh: cfg.auto_laugh,
                shout: cfg.auto_shout,
            });
            let _ = s.tx.try_send(Msg::GameEvents {
                cfg: cfg.game_events,
                post_roll_ms: cfg.game_post_roll_ms,
            });
            if let Some(h) = &s.hooks {
                attach_taps(h, &s.tx, &cfg);
            }
        }
    }

    /// Clip length used by the next save. Applied to the running ring immediately.
    pub fn set_length_ms(&self, ms: u64) {
        let ms = ms.clamp(5_000, 300_000);
        self.inner.cfg.lock().length_ms = ms;
        if let Some(s) = self.inner.state.lock().as_ref() {
            let _ = s.tx.try_send(Msg::Length(ms));
        }
    }

    /// Turns one audio track on or off. The mic and voice taps follow live; the application
    /// track needs a restart (the audio capture is bound to the game process).
    pub fn set_track(&self, kind: AudioTrackKind, on: bool) {
        {
            let mut cfg = self.inner.cfg.lock();
            match kind {
                AudioTrackKind::Mic => cfg.record_mic = on,
                AudioTrackKind::Voice => cfg.record_voice = on,
                AudioTrackKind::App => cfg.record_app = on,
            }
        }
        if kind == AudioTrackKind::App {
            return;
        }
        let cfg = self.inner.cfg.lock().clone();
        if let Some(s) = self.inner.state.lock().as_mut() {
            if let Some(h) = &s.hooks {
                attach_taps(h, &s.tx, &cfg);
            }
        }
    }

    /// The live voice session's mic and playback mixer. Replaces any previous session; while a
    /// recording is running the taps are moved to the new one immediately.
    pub fn attach_voice(&self, mixer: Arc<Mixer>, mic: MicTap) {
        let hooks = VoiceHooks {
            mixer,
            mic,
            voice_clock: Arc::new(TapClock::new()),
            mic_clock: Arc::new(TapClock::new()),
        };
        *self.inner.voice.lock() = Some(hooks.clone());
        let cfg = self.inner.cfg.lock().clone();
        if let Some(s) = self.inner.state.lock().as_mut() {
            if let Some(old) = s.hooks.replace(hooks.clone()) {
                old.mixer.set_clip_tap(None);
                old.mic.set(None);
            }
            attach_taps(&hooks, &s.tx, &cfg);
        }
    }

    /// The voice session is gone: stop the mic/voice taps (the recording keeps going with the
    /// application audio only).
    pub fn detach_voice(&self) {
        *self.inner.voice.lock() = None;
        if let Some(s) = self.inner.state.lock().as_mut() {
            if let Some(old) = s.hooks.take() {
                old.mixer.set_clip_tap(None);
                old.mic.set(None);
            }
        }
    }

    /// Starts the rolling capture. Call off the UI thread: opening the encoder can take a while.
    pub fn start(&self, target: ClipTarget) -> Result<(), StartError> {
        self.stop_quiet();
        let cfg = self.inner.cfg.lock().clone();
        let (tx, pump) = self.spawn_pump(&cfg, &target.app);

        // Thumbnail: the preview tap hands one small NV12 frame per second; the JPEG is encoded
        // here, on the capture thread, so the mux thread never stalls on a picture.
        let preview = ScreenPreview::new().ok().inspect(|p| {
            p.set(PreviewConfig {
                on: true,
                fps: 1,
                max_width: thumb::THUMB_MAX_SIDE,
                max_height: thumb::THUMB_MAX_SIDE,
            });
        });
        let preview_cb: Option<FrameCallback> = if preview.is_some() {
            let tx = tx.clone();
            let cb: FrameCallback = Box::new(move |f: &Nv12Frame<'_>| {
                let jpg = thumb::jpeg(f, thumb::THUMB_MAX_SIDE);
                let _ = tx.try_send(Msg::Thumb {
                    jpg,
                    ts: f.timestamp_us,
                });
            });
            Some(cb)
        } else {
            None
        };

        let encode = EncodeConfig {
            video: VideoConfig {
                max_fps: cfg.fps,
                max_width: cfg.max_width,
                max_height: cfg.max_height,
                capture_cursor: true,
            },
            bitrate_bps: cfg.bitrate_bps,
            backend: EncoderBackend::Auto,
            degradation: Default::default(),
            adapter_luid: None,
        };
        let video_cb: EncodedCallback = {
            let tx = tx.clone();
            Box::new(move |f: &EncodedFrame<'_>| {
                let _ = tx.try_send(Msg::Video {
                    data: f.data.to_vec(),
                    key: f.keyframe,
                    ts: f.timestamp_us,
                    width: f.width,
                    height: f.height,
                });
            })
        };
        let started = match (preview.as_ref(), preview_cb) {
            (Some(p), Some(cb)) => vox_capture::start_video_encoded_with_preview(
                target.video,
                encode,
                video_cb,
                Some((p, cb)),
            ),
            _ => vox_capture::start_video_encoded(target.video, encode, video_cb),
        };
        let video = match started {
            Ok(v) => v,
            Err(e) => {
                drop(tx);
                let _ = pump.join();
                return Err(StartError::Video(format!("{e:#}")));
            }
        };

        // The game's audio: best effort. A machine without loopback still records video. With no
        // game (pid 0: a monitor or a window recorded on purpose) the track is the rest of the
        // system from the start — there is no process tree to wait for.
        let app_seen = Arc::new(AtomicU64::new(0));
        let mut app_audio = None;
        let app_fallback = Arc::new(AtomicBool::new(target.pid == 0));
        let app_drops = Arc::new(DropTally::new());
        if cfg.record_app {
            let cb = audio_cb(
                tx.clone(),
                AudioTrackKind::App,
                Some(app_seen.clone()),
                app_drops.clone(),
            );
            let app_target = if target.pid == 0 {
                AudioTarget::SystemExcludingProcessTree {
                    pid: std::process::id(),
                }
            } else {
                AudioTarget::ProcessTree { pid: target.pid }
            };
            match vox_capture::start_audio(app_target, cb) {
                Ok(c) => app_audio = Some(c),
                Err(e) => {
                    warn!(pid = target.pid, error = %format!("{e:#}"), "clips: application audio unavailable")
                }
            }
        }

        let hooks = self.inner.voice.lock().clone();
        if let Some(h) = &hooks {
            attach_taps(h, &tx, &cfg);
        }

        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        let watchdog =
            self.spawn_watchdog(id, target.pid, app_seen.clone(), stop.clone(), cfg.clone());
        let session = Session {
            id,
            tx,
            stop,
            pump: Some(pump),
            video: Some(video),
            app_audio,
            app_seen,
            app_fallback,
            app_drops,
            hooks,
            watchdog: Some(watchdog),
        };
        *self.inner.state.lock() = Some(session);
        let _ = self.inner.events.send(ClipEvent::Started {
            app: target.app.clone(),
        });
        info!(app = %target.app, pid = target.pid, length_ms = cfg.length_ms, "clips: recording started");
        Ok(())
    }

    /// Ends the recording and discards the ring buffer.
    pub fn stop(&self) {
        if let Some(s) = self.inner.state.lock().take() {
            self.inner.finish(s, Some(ClipEvent::Stopped));
        }
    }

    /// Same as [`ClipsService::stop`] without the `Stopped` event (used when restarting).
    fn stop_quiet(&self) {
        if let Some(s) = self.inner.state.lock().take() {
            self.inner.finish(s, None);
        }
    }

    /// Cuts the last `length_ms` and writes the MP4 + sidecar thumbnail. The recording keeps
    /// running. Blocks while the mux thread encodes (tens to a few hundred milliseconds).
    pub fn save(&self, method: ClipMethod, title: Option<String>) -> Result<SavedClip, SaveError> {
        let state = self.inner.state.lock();
        let Some(s) = state.as_ref() else {
            return Err(SaveError::Nothing);
        };
        let (ack, rx) = sync_channel(1);
        if s.tx.send(Msg::Save { method, title, ack }).is_err() {
            return Err(SaveError::Nothing);
        }
        let result = rx.recv().map_err(|_| SaveError::Nothing)?;
        if let Ok(saved) = &result {
            let _ = self.inner.events.send(ClipEvent::Saved(saved.clone()));
        }
        result
    }

    /// A game event (kill, ace, goal, ...) from one of the local integrations. The pump groups
    /// events that land inside the same post-roll and saves when the clip has the whole play.
    pub fn push_game_event(&self, ev: GameEvent) {
        if let Some(s) = self.inner.state.lock().as_ref() {
            let _ = s.tx.try_send(Msg::GameEvent(ev));
        }
    }

    pub fn stats(&self) -> Option<ClipsStats> {
        let (tx, fallback) = {
            let state = self.inner.state.lock();
            let s = state.as_ref()?;
            (s.tx.clone(), s.app_fallback.clone())
        };
        let (ack, rx) = sync_channel(1);
        tx.send(Msg::Stats { ack }).ok()?;
        let mut stats = rx.recv_timeout(Duration::from_millis(250)).ok()?;
        stats.app_fallback = fallback.load(Ordering::Relaxed);
        Some(stats)
    }

    pub fn buffered_ms(&self) -> u64 {
        self.stats().map_or(0, |s| s.buffered_ms)
    }

    fn spawn_pump(
        &self,
        cfg: &ClipsConfig,
        app: &str,
    ) -> (SyncSender<Msg>, thread::JoinHandle<()>) {
        let mut rc =
            RecorderConfig::new(app, cfg.max_width, cfg.max_height, cfg.fps, cfg.dir.clone());
        rc.length_ms = cfg.length_ms;
        rc.audio_bitrate = cfg.audio_bitrate;
        let rec = Recorder::new(rc);
        let (tx, rx) = sync_channel::<Msg>(QUEUE_CAPACITY);
        let aac = self.inner.aac.lock().clone();
        let events = self.inner.events.clone();
        let clipper = AutoClipper::new(cfg.auto_laugh, cfg.auto_shout);
        let auto_on = cfg.auto_clip;
        let game_events = cfg.game_events;
        let post_roll_ms = cfg.game_post_roll_ms;
        let pump = thread::Builder::new()
            .name("clips-mux".into())
            .spawn(move || {
                pump_loop(
                    rec,
                    rx,
                    aac,
                    events,
                    clipper,
                    auto_on,
                    game_events,
                    post_roll_ms,
                )
            })
            .expect("spawn clips-mux");
        (tx, pump)
    }

    fn spawn_watchdog(
        &self,
        id: u64,
        pid: u32,
        app_seen: Arc<AtomicU64>,
        stop: Arc<AtomicBool>,
        cfg: ClipsConfig,
    ) -> thread::JoinHandle<()> {
        let weak = std::sync::Arc::downgrade(&self.inner);
        thread::Builder::new()
            .name("clips-watch".into())
            .spawn(move || {
                let started = Instant::now();
                let mut fallback_done = false;
                // The encoder is set up for a long GOP and only emits an IDR on request (that is
                // what live streaming wants). A clip needs the opposite: the ring buffer can only
                // drop old frame groups at a keyframe, and a save can only cut at one. Without a
                // periodic request the whole recording becomes a single GOP, so saves keep
                // everything since the recording started and seeking decodes from the first frame.
                let mut ticks: u32 = 0;
                loop {
                    thread::sleep(Duration::from_millis(250));
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let Some(inner) = weak.upgrade() else { return };
                    let alive = {
                        let state = inner.state.lock();
                        match state.as_ref() {
                            Some(s) if s.id == id => {
                                s.video.as_ref().map(|v| (v.is_running(), v.control()))
                            }
                            _ => return,
                        }
                    };
                    let Some((true, control)) = alive else {
                        inner.lost_video(id);
                        return;
                    };
                    ticks += 1;
                    if ticks % 8 == 0 {
                        control.request_keyframe();
                    }
                    if !fallback_done
                        && pid != 0
                        && cfg.record_app
                        && cfg.audio_fallback
                        && started.elapsed() >= FALLBACK_AFTER
                        && app_seen.load(Ordering::Relaxed) == 0
                    {
                        fallback_done = inner.fallback_app_audio(id, pid);
                    }
                }
            })
            .expect("spawn clips-watch")
    }
}

impl Inner {
    fn finish(&self, s: Session, reason: Option<ClipEvent>) {
        s.stop.store(true, Ordering::SeqCst);
        if let Some(h) = &s.hooks {
            h.mixer.set_clip_tap(None);
            h.mic.set(None);
        }
        // Dropping the captures joins their threads; the taps die with the closures. Once every
        // sender is gone the pump drains the queue and exits, so the last messages are not lost.
        drop(s.video);
        drop(s.app_audio);
        let _ = s.tx.send(Msg::Stop);
        drop(s.tx);
        if let Some(p) = s.pump {
            let _ = p.join();
        }
        // The watchdog holds only a `Weak`: it wakes on its own tick, sees the stop flag (or a
        // different session id) and exits.
        drop(s.watchdog);
        if let Some(ev) = reason {
            let _ = self.events.send(ev);
        }
    }

    fn lost_video(self: &Arc<Self>, id: u64) {
        let taken = {
            let mut state = self.state.lock();
            match state.as_ref() {
                Some(s) if s.id == id => state.take(),
                _ => None,
            }
        };
        if let Some(s) = taken {
            warn!("clips: video capture stopped, ending the recording");
            self.finish(s, Some(ClipEvent::VideoLost));
        }
    }

    /// The game's process tree produced no audio: record the rest of the system instead (all
    /// processes except ours, so the voice chat is not echoed into the clip's app track).
    fn fallback_app_audio(self: &Arc<Self>, id: u64, pid: u32) -> bool {
        let mut state = self.state.lock();
        let Some(s) = state.as_mut() else {
            return false;
        };
        if s.id != id || s.stop.load(Ordering::Relaxed) {
            return false;
        }
        s.app_audio = None;
        let cb = audio_cb(
            s.tx.clone(),
            AudioTrackKind::App,
            Some(s.app_seen.clone()),
            s.app_drops.clone(),
        );
        match vox_capture::start_audio(
            AudioTarget::SystemExcludingProcessTree {
                pid: std::process::id(),
            },
            cb,
        ) {
            Ok(c) => {
                s.app_audio = Some(c);
                s.app_fallback.store(true, Ordering::Relaxed);
                info!(
                    game_pid = pid,
                    "clips: game has no process audio, recording the rest of the system"
                );
                let _ = self.events.send(ClipEvent::AudioFallback);
                true
            }
            Err(e) => {
                warn!(error = %format!("{e:#}"), "clips: system audio unavailable");
                false
            }
        }
    }
}

/// How far a tap's synthetic timeline may fall behind wall clock before it skips ahead. Matches
/// the app-audio catch-up window (`MAX_CATCHUP_US` in win/audio.rs): a deeper stall is a hole in
/// the capture, not a backlog to replay.
const TAP_CATCHUP_US: i64 = 500_000;
/// Rate-limit of the per-track "queue full" warning: the first drop logs at once, the rest at
/// most this often per track.
const DROP_LOG_INTERVAL: Duration = Duration::from_secs(5);

/// A track's refused-chunk counter: the queue was full when the chunk arrived. Counted and
/// warned instead of discarded in silence — a full queue eating audio is exactly the failure
/// this path must not hide.
struct DropTally {
    drops: AtomicU64,
    gate: vox_log::RateLimiter,
}

impl DropTally {
    fn new() -> Self {
        Self {
            drops: AtomicU64::new(0),
            gate: vox_log::RateLimiter::new(),
        }
    }

    fn note(&self, track: AudioTrackKind) {
        let n = self.drops.fetch_add(1, Ordering::Relaxed) + 1;
        if self.gate.ready(DROP_LOG_INTERVAL) {
            warn!(track = ?track, drops = n, "clips: audio queue full, chunk dropped");
        }
    }
}

/// One tap's synthetic timeline: chunk timestamps come from a clock that advances by the chunk's
/// own duration, not from the moment the capture thread happened to deliver it. A stalled thread
/// delivers chunks in bursts; stamped at arrival, a burst carries nearly equal timestamps and the
/// recorder's duplicate guard (`ts < prev_end`) eats real audio as "duplicates". The app-audio
/// loopback already stamps this way (`timeline_us` in win/audio.rs); the taps copy the pattern.
struct TapClock {
    next_ts: AtomicI64,
    drops: DropTally,
}

impl TapClock {
    fn new() -> Self {
        Self {
            next_ts: AtomicI64::new(vox_capture::monotonic_now_us()),
            drops: DropTally::new(),
        }
    }

    /// Stamps one chunk with the synthetic timeline and advances the clock by the chunk's own
    /// duration.
    fn stamp(&self, chunk_dur_us: i64) -> i64 {
        let now = vox_capture::monotonic_now_us();
        let (ts, next) = tap_timeline_step(self.next_ts.load(Ordering::Relaxed), chunk_dur_us, now);
        self.next_ts.store(next, Ordering::Relaxed);
        ts
    }
}

/// Advances one tap's synthetic timeline: returns the timestamp to stamp the chunk with and the
/// clock's next value. Pure — no atomics, no thread — so the burst and stall behavior is
/// testable without an audio thread.
fn tap_timeline_step(next_ts: i64, chunk_dur_us: i64, now_us: i64) -> (i64, i64) {
    // Deeper than the catch-up window the backlog is a hole in the capture, not audio to replay:
    // skip to now (the same treatment the app-audio timeline gives a stalled thread) instead of
    // stamping the next chunks minutes stale.
    let next_ts = if next_ts < now_us - TAP_CATCHUP_US {
        now_us
    } else {
        next_ts
    };
    (next_ts, next_ts + chunk_dur_us)
}

/// The mic and room taps follow the settings; the closures only copy into the queue (they run
/// on the capture/audio threads, inside the mixer lock for the room tap). Each tap stamps its
/// chunks from its own synthetic timeline (see [`TapClock`]), never from arrival time.
fn attach_taps(h: &VoiceHooks, tx: &SyncSender<Msg>, cfg: &ClipsConfig) {
    if cfg.record_voice {
        let tx = tx.clone();
        let clock = h.voice_clock.clone();
        h.mixer.set_clip_tap(Some(Arc::new(move |pcm: &[i16]| {
            // The mix tap hands stereo interleaved 48 kHz frames: len/2 frames per chunk.
            let dur_us = (pcm.len() as i64 / 2 * 1_000_000) / AUDIO_RATE as i64;
            let ts = clock.stamp(dur_us);
            match tx.try_send(Msg::Audio {
                track: AudioTrackKind::Voice,
                pcm: pcm.to_vec(),
                ts,
            }) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => clock.drops.note(AudioTrackKind::Voice),
                Err(TrySendError::Disconnected(_)) => {}
            }
        })));
    } else {
        h.mixer.set_clip_tap(None);
    }
    if cfg.record_mic {
        let tx = tx.clone();
        let clock = h.mic_clock.clone();
        h.mic.set(Some(Arc::new(move |chunk: &[i16]| {
            // Mono 48 kHz (480 samples = the ten milliseconds that just ended), widened to
            // stereo below: len frames per chunk.
            let dur_us = (chunk.len() as i64 * 1_000_000) / AUDIO_RATE as i64;
            let ts = clock.stamp(dur_us);
            let mut pcm = Vec::with_capacity(chunk.len() * 2);
            for &s in chunk {
                pcm.push(s);
                pcm.push(s);
            }
            match tx.try_send(Msg::Audio {
                track: AudioTrackKind::Mic,
                pcm,
                ts,
            }) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => clock.drops.note(AudioTrackKind::Mic),
                Err(TrySendError::Disconnected(_)) => {}
            }
        })));
    } else {
        h.mic.set(None);
    }
}

fn audio_cb(
    tx: SyncSender<Msg>,
    track: AudioTrackKind,
    seen: Option<Arc<AtomicU64>>,
    drops: Arc<DropTally>,
) -> AudioCallback {
    Box::new(move |chunk: &vox_capture::AudioChunk<'_>| {
        if let Some(seen) = &seen {
            // Process loopback synthesizes silence when the tree has nothing playing, so only
            // audible blocks count: a tree that never makes a sound is treated as unrecordable
            // and the watchdog moves the app track to the rest of the system.
            if chunk.samples.iter().any(|s| s.unsigned_abs() > 8) {
                seen.fetch_add(1, Ordering::Relaxed);
            }
        }
        // The app track's timestamps already come from the loopback's synthetic timeline; only
        // the drops need counting here.
        match tx.try_send(Msg::Audio {
            track,
            pcm: chunk.samples.to_vec(),
            ts: chunk.timestamp_us,
        }) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => drops.note(track),
            Err(TrySendError::Disconnected(_)) => {}
        }
    })
}

fn pump_loop(
    mut rec: Recorder,
    rx: Receiver<Msg>,
    aac: AacFactory,
    events: tokio::sync::mpsc::UnboundedSender<ClipEvent>,
    mut clipper: AutoClipper,
    mut auto_on: bool,
    mut game_cfg: GameEventsConfig,
    mut post_roll_ms: u64,
) {
    // A game event waits for its post-roll so the clip contains the play and what comes after it.
    // One plan at a time: a kill sequence becomes one clip, stamped with its strongest signal.
    struct Plan {
        save_at_us: i64,
        signal_at_us: i64,
        kind: SignalKind,
    }
    let mut plan: Option<Plan> = None;
    let mut last_game_save_us: Option<i64> = None;
    let mut game_saves: u32 = 0;
    loop {
        let msg = match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(m) => Some(m),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if let Some(msg) = msg {
            match msg {
                Msg::Video {
                    data,
                    key,
                    ts,
                    width,
                    height,
                } => rec.push_video_frame(&data, key, ts, width, height),
                Msg::Audio { track, pcm, ts } => {
                    rec.push_audio(track, &pcm, ts);
                    let hit = if auto_on {
                        clipper.push(track, &pcm, ts)
                    } else {
                        None
                    };
                    if let Some(hit) = hit {
                        if clipper.can_save(ts, rec.buffered_ms()) {
                            match save_with_signals(
                                &mut rec,
                                ClipMethod::Auto,
                                None,
                                &[(hit.ts_us, hit.kind)],
                                &aac,
                            ) {
                                Ok(clip) => {
                                    clipper.note_saved(ts);
                                    info!(signals = ?clip.meta.signals, "clips: automatic highlight saved");
                                    let _ = events.send(ClipEvent::Saved(clip));
                                }
                                Err(e) => warn!(error = %e, "clips: automatic save failed"),
                            }
                        }
                    }
                }
                Msg::GameEvent(ev) => {
                    let inside_cooldown =
                        last_game_save_us.is_some_and(|t| ev.at_us - t < GAME_COOLDOWN_US);
                    let under_cap = clipper.saved() + game_saves < AUTO_MAX_PER_SESSION;
                    if game_cfg.allows(ev.game) && !inside_cooldown && under_cap {
                        match &mut plan {
                            Some(p) if ev.at_us <= p.save_at_us => {
                                // The event belongs to the clip already scheduled: keep the first
                                // event's moment and the strongest signal of the sequence.
                                if ev.kind.weight() > p.kind.weight() {
                                    p.kind = ev.kind;
                                }
                            }
                            Some(p) => {
                                // The previous plan is already due; the loop below saves it. This
                                // event is inside that clip too, so only its signal can improve it.
                                if ev.kind.weight() > p.kind.weight() {
                                    p.kind = ev.kind;
                                }
                            }
                            None => {
                                plan = Some(Plan {
                                    save_at_us: ev.at_us + post_roll_ms as i64 * 1000,
                                    signal_at_us: ev.at_us,
                                    kind: ev.kind,
                                })
                            }
                        }
                    }
                }
                Msg::Thumb { jpg, ts } => rec.set_thumbnail_jpeg(jpg, ts),
                Msg::Length(ms) => rec.set_length_ms(ms),
                Msg::Auto { on, laugh, shout } => {
                    auto_on = on;
                    clipper.set_kinds(laugh, shout);
                }
                Msg::GameEvents {
                    cfg,
                    post_roll_ms: ms,
                } => {
                    game_cfg = cfg;
                    post_roll_ms = ms;
                }
                Msg::Stats { ack } => {
                    let _ = ack.send(stats_of(&rec));
                }
                Msg::Save { method, title, ack } => {
                    let _ = ack.send(save_with(&mut rec, method, title, &aac));
                }
                Msg::Stop => break,
            }
        }
        // The save is due when the capture clock reached it. The video's own timestamps are the
        // clock (the event arrived on the same clock); a stalled capture falls back to wall time.
        if let Some(p) = &plan {
            let clock = rec
                .newest_ts_us()
                .unwrap_or_else(vox_capture::monotonic_now_us);
            if clock >= p.save_at_us {
                let (signal_at, kind) = (p.signal_at_us, p.kind);
                match save_with_signals(
                    &mut rec,
                    ClipMethod::Auto,
                    None,
                    &[(signal_at, kind)],
                    &aac,
                ) {
                    Ok(clip) => {
                        game_saves += 1;
                        last_game_save_us = Some(p.save_at_us);
                        info!(signals = ?clip.meta.signals, game = ?kind, "clips: game event saved");
                        let _ = events.send(ClipEvent::Saved(clip));
                    }
                    Err(e) => warn!(error = %e, "clips: game event save failed"),
                }
                plan = None;
            }
        }
    }
}

fn stats_of(rec: &Recorder) -> ClipsStats {
    ClipsStats {
        buffered_ms: rec.buffered_ms(),
        video_end_us: rec.newest_ts_us(),
        audio_end_us: [
            rec.newest_audio_end_us(AudioTrackKind::Mic),
            rec.newest_audio_end_us(AudioTrackKind::Voice),
            rec.newest_audio_end_us(AudioTrackKind::App),
        ],
        app_fallback: false,
    }
}

fn save_with(
    rec: &mut Recorder,
    method: ClipMethod,
    title: Option<String>,
    aac: &AacFactory,
) -> Result<SavedClip, SaveError> {
    save_with_signals(rec, method, title, &[], aac)
}

fn save_with_signals(
    rec: &mut Recorder,
    method: ClipMethod,
    title: Option<String>,
    signals: &[(i64, SignalKind)],
    aac: &AacFactory,
) -> Result<SavedClip, SaveError> {
    let bitrate = rec.config().audio_bitrate;
    let mut encoders: Vec<Box<dyn AacEncoder>> = Vec::with_capacity(3);
    for _ in 0..3 {
        encoders.push(aac(AUDIO_RATE, AUDIO_CHANNELS, bitrate).map_err(SaveError::Audio)?);
    }
    let encoders: [Box<dyn AacEncoder>; 3] = encoders
        .try_into()
        .map_err(|_| SaveError::Audio("AAC encoder setup failed".into()))?;
    rec.save_with_signals(method, title, signals, encoders)
}

/// One per started session, so a watchdog left over from a previous recording cannot touch the
/// new one.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use vox_capture::clips::mp4;
    use vox_capture::clips::AacConfig;

    struct DummyAac;

    impl AacEncoder for DummyAac {
        fn config(&self) -> AacConfig {
            AacConfig {
                sample_rate: 48_000,
                channels: 2,
                asc: vec![0x11, 0x90],
                bitrate: 128_000,
            }
        }

        fn encode(
            &mut self,
            _pcm: &[i16],
            ts_us: i64,
        ) -> Result<Vec<vox_capture::clips::AacFrame>, String> {
            Ok(vec![vox_capture::clips::AacFrame {
                data: vec![0xaa, (ts_us & 0xff) as u8],
                ts_us,
            }])
        }
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kuma-clips-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn service(dir: &Path, length_ms: u64) -> (ClipsService, SyncSender<Msg>) {
        let mut cfg = ClipsConfig::new(dir);
        cfg.length_ms = length_ms;
        let (svc, _events) = ClipsService::new(cfg);
        svc.set_aac_factory(Arc::new(|_, _, _| {
            Ok(Box::new(DummyAac) as Box<dyn AacEncoder>)
        }));
        let tx = svc.begin_test();
        (svc, tx)
    }

    /// The same with the detector on, and the event stream kept (the automatic save answers there).
    fn service_auto(
        dir: &Path,
        length_ms: u64,
    ) -> (
        ClipsService,
        SyncSender<Msg>,
        tokio::sync::mpsc::UnboundedReceiver<ClipEvent>,
    ) {
        let mut cfg = ClipsConfig::new(dir);
        cfg.length_ms = length_ms;
        cfg.auto_clip = true;
        let (svc, events) = ClipsService::new(cfg);
        svc.set_aac_factory(Arc::new(|_, _, _| {
            Ok(Box::new(DummyAac) as Box<dyn AacEncoder>)
        }));
        let tx = svc.begin_test();
        (svc, tx, events)
    }

    impl ClipsService {
        fn set_aac_factory(&self, f: AacFactory) {
            *self.inner.aac.lock() = f;
        }

        /// A session with no capture behind it: the tests feed the same queue the callbacks use.
        fn begin_test(&self) -> SyncSender<Msg> {
            self.stop_quiet();
            let cfg = self.inner.cfg.lock().clone();
            let (tx, pump) = self.spawn_pump(&cfg, "Teste");
            let session = Session {
                id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
                tx: tx.clone(),
                stop: Arc::new(AtomicBool::new(false)),
                pump: Some(pump),
                video: None,
                app_audio: None,
                app_seen: Arc::new(AtomicU64::new(0)),
                app_fallback: Arc::new(AtomicBool::new(false)),
                app_drops: Arc::new(DropTally::new()),
                hooks: None,
                watchdog: None,
            };
            *self.inner.state.lock() = Some(session);
            tx
        }
    }

    fn keyframe(i: usize) -> Vec<u8> {
        let sps = [
            0x67u8, 0x42, 0x00, 0x1e, 0x95, 0xa8, 0x14, 0x01, 0x6e, 0x9b, 0x80,
        ];
        let pps = [0x68u8, 0xce, 0x3c, 0x80];
        let idr = [0x65u8, (i & 0xff) as u8, 0x84, 0x00, 0x21];
        let mut v = Vec::new();
        for n in [sps.as_slice(), pps.as_slice(), idr.as_slice()] {
            v.extend_from_slice(&[0, 0, 0, 1]);
            v.extend_from_slice(n);
        }
        v
    }

    fn inter(i: usize) -> Vec<u8> {
        let mut v = vec![0u8, 0, 1, 0x41];
        v.extend_from_slice(&[(i & 0xff) as u8, 0x22, 0x33, 0x44]);
        v
    }

    /// `seconds` of 30 fps video and 10 ms blocks on the app track, all on one clock.
    fn feed(tx: &SyncSender<Msg>, start_us: i64, seconds: f32) {
        let frames = (seconds * 30.0) as usize;
        for i in 0..frames {
            let ts = start_us + (i as i64) * 1_000_000 / 30;
            let (data, key) = if i % 30 == 0 {
                (keyframe(i / 30), true)
            } else {
                (inter(i), false)
            };
            tx.send(Msg::Video {
                data,
                key,
                ts,
                width: 640,
                height: 360,
            })
            .unwrap();
        }
        let blocks = (seconds * 100.0) as usize;
        for b in 0..blocks {
            let ts = start_us + (b as i64) * 10_000;
            tx.send(Msg::Audio {
                track: AudioTrackKind::App,
                pcm: vec![100i16; 960],
                ts,
            })
            .unwrap();
        }
    }

    /// One 10 ms block at a level (the mic and voice taps' own size).
    fn block(db: f32) -> Vec<i16> {
        let amp = 32_767.0 * 10f32.powf(db / 20.0);
        let s = amp.round().clamp(1.0, 32_767.0) as i16;
        vec![s; 960]
    }

    /// Feeds 10 ms blocks of a level, starting at `ts_us`, and returns the time after them.
    fn feed_tone(tx: &SyncSender<Msg>, track: AudioTrackKind, db: f32, ms: u32, ts_us: i64) -> i64 {
        for b in 0..ms / 10 {
            let ts = ts_us + i64::from(b) * 10_000;
            tx.send(Msg::Audio {
                track,
                pcm: block(db),
                ts,
            })
            .unwrap();
        }
        ts_us + i64::from(ms) * 1_000
    }

    /// The laughter pattern on the given track ("ha-ha-ha-ha").
    fn feed_laugh(tx: &SyncSender<Msg>, track: AudioTrackKind, mut ts: i64) -> i64 {
        for _ in 0..5 {
            ts = feed_tone(tx, track, -18.0, 140, ts);
            ts = feed_tone(tx, track, -100.0, 90, ts);
        }
        ts
    }

    /// The next event, waiting up to `secs` (the pump saves on its own thread).
    fn next_event(
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<ClipEvent>,
        secs: u64,
    ) -> Option<ClipEvent> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Ok(ev) = rx.try_recv() {
                return Some(ev);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stats requested through the test's own sender: the pump sees every message fed before it.
    fn stats_via(tx: &SyncSender<Msg>) -> ClipsStats {
        let (ack, rx) = sync_channel(1);
        tx.send(Msg::Stats { ack }).unwrap();
        rx.recv().unwrap()
    }

    fn duration_ms(path: &Path) -> u64 {
        mp4::probe(path).expect("saved clip must parse").duration_ms
    }

    #[test]
    fn video_and_audio_share_the_same_clock_within_40ms() {
        let d = temp("sync");
        let (svc, tx) = service(&d, 30_000);
        feed(&tx, 5_000_000, 5.0);
        let st = stats_via(&tx);
        let video_end = st.video_end_us.expect("video");
        let app_end = st.audio_end_us[AudioTrackKind::App.index()].expect("app audio");
        assert!(
            (video_end + 33_333 - app_end).abs() <= 40_000,
            "video end {video_end}, app end {app_end}"
        );
        assert!(
            st.buffered_ms >= 4_900 && st.buffered_ms <= 5_100,
            "{}",
            st.buffered_ms
        );
        svc.stop();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_three_lengths_cut_the_requested_window() {
        let d = temp("lengths");
        let (svc, tx) = service(&d, 120_000);
        feed(&tx, 1_000_000, 125.0);

        let saved = svc
            .save(ClipMethod::Manual, None)
            .unwrap_or_else(|e| panic!("120 s: {e}"));
        let ms = duration_ms(&saved.path);
        assert!((120_000..=121_600).contains(&ms), "120 s clip is {ms} ms");

        svc.set_length_ms(60_000);
        let saved = svc.save(ClipMethod::Manual, None).expect("60 s");
        let ms = duration_ms(&saved.path);
        assert!((60_000..=61_600).contains(&ms), "60 s clip is {ms} ms");

        svc.set_length_ms(30_000);
        let saved = svc.save(ClipMethod::Manual, None).expect("30 s");
        let ms = duration_ms(&saved.path);
        assert!((30_000..=31_600).contains(&ms), "30 s clip is {ms} ms");

        // Three files, each with its own metadata box.
        let count = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "mp4"))
            .count();
        assert_eq!(count, 3);
        svc.stop();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cancel_discards_without_writing_a_file() {
        let d = temp("cancel");
        let (svc, tx) = service(&d, 30_000);
        feed(&tx, 1_000_000, 4.0);
        svc.stop();
        assert!(!svc.is_recording());
        assert!(matches!(
            svc.save(ClipMethod::Manual, None),
            Err(SaveError::Nothing)
        ));
        assert_eq!(
            std::fs::read_dir(&d).unwrap().count(),
            0,
            "cancel must leave no file behind"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_broken_destination_is_reported_not_panicked() {
        let d = temp("disk");
        let blocker = d.join("blocker");
        std::fs::write(&blocker, b"not a folder").unwrap();
        let (svc, tx) = service(&blocker.join("sub"), 30_000);
        feed(&tx, 1_000_000, 2.0);
        match svc.save(ClipMethod::Manual, None) {
            Err(SaveError::Io(_)) => {}
            other => panic!("expected an IO error, got {other:?}"),
        }
        svc.stop();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_mixer_and_mic_taps_reach_their_own_tracks() {
        let d = temp("taps");
        let (svc, tx) = service(&d, 30_000);
        let mixer = Arc::new(Mixer::new());
        let mic = MicTap::default();
        svc.attach_voice(mixer.clone(), mic.clone());
        feed(&tx, 1_000_000, 2.0);

        let id = mixer.add_source();
        mixer.push(id, &vec![500i16; 960]);
        let mut out = vec![0i16; 960];
        mixer.mix(&mut out);
        mic.emit(&vec![300i16; 480]);

        let st = stats_via(&tx);
        assert!(
            st.audio_end_us[AudioTrackKind::Mic.index()].is_some(),
            "mic track is empty"
        );
        assert!(
            st.audio_end_us[AudioTrackKind::Voice.index()].is_some(),
            "voice track is empty"
        );
        svc.detach_voice();
        svc.stop();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn turning_a_track_off_detaches_only_its_tap() {
        let d = temp("toggle");
        let (svc, tx) = service(&d, 30_000);
        let mixer = Arc::new(Mixer::new());
        let mic = MicTap::default();
        svc.attach_voice(mixer.clone(), mic.clone());
        svc.set_track(AudioTrackKind::Voice, false);
        feed(&tx, 1_000_000, 1.0);
        let id = mixer.add_source();
        mixer.push(id, &vec![500i16; 960]);
        let mut out = vec![0i16; 960];
        mixer.mix(&mut out);
        mic.emit(&vec![100i16; 480]);
        // The room tap is gone (the mixer was called, but nothing was queued).
        mixer.mix(&mut out);
        mic.emit(&vec![100i16; 480]);
        let st = stats_via(&tx);
        assert!(
            st.audio_end_us[AudioTrackKind::Voice.index()].is_none(),
            "room tap still attached"
        );
        assert!(
            st.audio_end_us[AudioTrackKind::Mic.index()].is_some(),
            "mic tap was detached too"
        );
        svc.detach_voice();
        svc.stop();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_new_start_replaces_the_previous_session() {
        let d = temp("restart");
        let (svc, tx) = service(&d, 30_000);
        feed(&tx, 1_000_000, 2.0);
        assert!(svc.buffered_ms() > 1_500);
        let tx2 = svc.begin_test();
        assert_eq!(
            stats_via(&tx2).buffered_ms,
            0,
            "the new session starts empty"
        );
        svc.stop();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The detector hears a laugh in the microphone and the pump writes the clip on its own, with
    /// the highlight in the metadata box and the same `Saved` event a manual save sends.
    #[test]
    fn an_automatic_highlight_saves_a_clip_with_its_signal() {
        let d = temp("autoclip");
        let (svc, tx, mut events) = service_auto(&d, 30_000);
        feed(&tx, 0, 8.0);
        let end = feed_laugh(&tx, AudioTrackKind::Mic, 5_000_000);
        assert!(end > 6_000_000);

        let saved = loop {
            match next_event(&mut events, 10) {
                Some(ClipEvent::Saved(clip)) => break clip,
                Some(_) => continue,
                None => panic!("no automatic clip was saved"),
            }
        };
        assert_eq!(
            saved.meta.method,
            ClipMethod::Auto,
            "the card and the filter read this"
        );
        assert_eq!(saved.meta.signals.len(), 1);
        assert_eq!(saved.meta.signals[0].kind, SignalKind::Laughter);
        assert!(saved.meta.signals[0].at_ms < saved.meta.duration_ms);
        assert!(saved.path.exists());
        let meta = mp4::read_meta(&saved.path).expect("the box round-trips");
        assert_eq!(meta.method, ClipMethod::Auto);
        assert_eq!(meta.signals, saved.meta.signals);
        svc.stop();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A game event waits for its post-roll and is saved as an Auto clip with its own signal.
    #[test]
    fn a_game_event_saves_after_its_post_roll() {
        let d = temp("gameevent");
        let mut cfg = ClipsConfig::new(&d);
        cfg.length_ms = 30_000;
        cfg.game_post_roll_ms = 400;
        let (svc, mut events) = ClipsService::new(cfg);
        svc.set_aac_factory(Arc::new(|_, _, _| {
            Ok(Box::new(DummyAac) as Box<dyn AacEncoder>)
        }));
        let tx = svc.begin_test();
        let t0 = 10_000_000;
        feed(&tx, t0, 5.0);
        let at = t0 + 5_000_000;
        tx.send(Msg::GameEvent(GameEvent {
            game: crate::clips::events::Game::Cs2,
            kind: SignalKind::Ace,
            at_us: at,
        }))
        .unwrap();
        // The capture keeps running past the post-roll: the clip has the ace and what follows.
        feed(&tx, t0 + 5_000_000, 2.0);

        let saved = loop {
            match next_event(&mut events, 10) {
                Some(ClipEvent::Saved(clip)) => break clip,
                Some(_) => continue,
                None => panic!("no game-event clip was saved"),
            }
        };
        assert_eq!(saved.meta.method, ClipMethod::Auto);
        assert_eq!(saved.meta.signals.len(), 1);
        assert_eq!(saved.meta.signals[0].kind, SignalKind::Ace);
        assert_eq!(saved.meta.signals[0].at_ms, 5_000);
        // The save waited for the post-roll: the clip runs past the event instead of ending on it.
        assert!(
            saved.meta.duration_ms >= 5_400,
            "the clip must include the post-roll: {}",
            saved.meta.duration_ms
        );
        svc.stop();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A session with the detector off (the default) never saves on its own.
    #[test]
    fn the_detector_off_saves_nothing() {
        let d = temp("autooff");
        let mut cfg = ClipsConfig::new(&d);
        cfg.length_ms = 30_000;
        let (svc, mut events) = ClipsService::new(cfg);
        svc.set_aac_factory(Arc::new(|_, _, _| {
            Ok(Box::new(DummyAac) as Box<dyn AacEncoder>)
        }));
        let tx = svc.begin_test();
        feed(&tx, 0, 8.0);
        feed_laugh(&tx, AudioTrackKind::Mic, 5_000_000);
        feed_laugh(&tx, AudioTrackKind::Voice, 6_000_000);
        assert!(next_event(&mut events, 1).is_none());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        svc.stop();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The recorder eats a chunk whose start lands before the previous chunk's end
    /// (`push_audio`: `ts < prev_end`), so a burst must never produce an overlapping timestamp.
    #[test]
    fn a_burst_of_chunks_stays_contiguous_and_monotonic() {
        // The thread fell 200 ms behind and then delivered fifty 10 ms chunks at the same
        // instant — the burst that used to stamp them all with the arrival time. The synthetic
        // clock advances by each chunk's own duration, so the backlog drains contiguously:
        // every chunk lands exactly where the previous one ended, nothing for the recorder's
        // duplicate guard to eat.
        let now = 1_000_000_000;
        let mut next = now - 200_000;
        let mut prev_end = i64::MIN;
        for i in 0..50 {
            let (ts, advanced) = tap_timeline_step(next, 10_000, now);
            assert_eq!(ts, now - 200_000 + i as i64 * 10_000, "burst chunk {i}");
            assert!(ts >= prev_end, "chunk {i} overlaps the previous block");
            prev_end = ts + 10_000;
            next = advanced;
        }
        assert_eq!(next, now + 300_000);
    }

    #[test]
    fn the_catchup_clamp_skips_a_timeline_more_than_500ms_behind() {
        let now = 1_000_000_000;
        // 600 ms behind: skip to now — an honest hole instead of a burst of stale timestamps.
        let (ts, advanced) = tap_timeline_step(now - 600_000, 10_000, now);
        assert_eq!(ts, now);
        assert_eq!(advanced, now + 10_000);
        // 400 ms behind: inside the window the synthetic timeline keeps going, no hole yet.
        let (ts, advanced) = tap_timeline_step(now - 400_000, 10_000, now);
        assert_eq!(ts, now - 400_000);
        assert_eq!(advanced, now - 390_000);
        // Exactly at the edge: not behind enough to skip.
        let (ts, _) = tap_timeline_step(now - 500_000, 10_000, now);
        assert_eq!(ts, now - 500_000);
    }

    #[test]
    fn the_two_taps_advance_the_clock_by_their_own_chunk_length() {
        // Voice: stereo interleaved 48 kHz — 960 samples are 480 frames = 10 ms.
        assert_eq!((960i64 / 2 * 1_000_000) / AUDIO_RATE as i64, 10_000);
        // Mic: mono 48 kHz — 480 samples are 480 frames = 10 ms.
        assert_eq!((480i64 * 1_000_000) / AUDIO_RATE as i64, 10_000);
    }
}
