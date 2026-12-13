//! The rolling clip buffer: encoded video + three PCM tracks, cut and muxed on save.
//!
//! The recorder never decodes or re-encodes video. It keeps the access units exactly as the
//! capture encoder produced them (Annex-B, SPS/PPS in front of every IDR), drops whole old GOPs
//! so the buffer always starts on a keyframe, and on save hands the last N seconds to
//! [`super::mp4::mux`]. Audio is kept as interleaved 48 kHz stereo PCM (three separate tracks, so
//! the player and the editor can toggle microphone / voice / application audio independently)
//! and is encoded to AAC only at save time.
//!
//! All timestamps are the capture clock ([`crate::monotonic_now_us`]): video and audio share it,
//! so the cut is a comparison, not a drift calculation.

use std::collections::VecDeque;
use std::path::PathBuf;

use super::aac::{self, AacEncoder};
use super::meta::{ClipEdit, ClipMeta, ClipMethod, ClipSignal, SignalKind};
use super::mp4::{self, AudioSample, AudioTrack, VideoConfig, VideoSample};
use super::thumb;
use crate::Nv12Frame;

pub const AUDIO_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u16 = 2;
/// One AAC frame covers 1024 samples.
const AAC_FRAMES: usize = 1024;
/// Extra buffer kept beyond the configured clip length so a keyframe before the cut exists.
const MARGIN_MS: u64 = 5_000;

fn samples_us(n: usize) -> i64 {
    (n as i64 * 1_000_000) / AUDIO_RATE as i64
}

/// The three audio tracks, in the order they are written to the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioTrackKind {
    Mic = 0,
    Voice = 1,
    App = 2,
}

impl AudioTrackKind {
    pub fn index(self) -> usize {
        self as usize
    }

    /// Track id inside the MP4 (`trak` 1 is video).
    pub fn mp4_track(self) -> u32 {
        2 + self as u32
    }
}

#[derive(Debug, Clone)]
pub struct RecorderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Clip length the save keeps (30 / 60 / 120 s).
    pub length_ms: u64,
    /// Folder the finished clips go to.
    pub dir: PathBuf,
    /// Window/app name shown on the card.
    pub app: String,
    pub audio_bitrate: u32,
}

impl RecorderConfig {
    pub fn new(app: impl Into<String>, width: u32, height: u32, fps: u32, dir: PathBuf) -> Self {
        Self {
            width,
            height,
            fps,
            length_ms: 30_000,
            dir,
            app: app.into(),
            audio_bitrate: 128_000,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("nada foi gravado ainda")]
    Nothing,
    #[error("áudio: {0}")]
    Audio(String),
    #[error("mp4: {0}")]
    Mp4(#[from] mp4::Mp4Error),
    #[error("disco: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub struct SavedClip {
    pub path: PathBuf,
    pub thumb: Option<PathBuf>,
    pub meta: ClipMeta,
}

struct VideoBlock {
    data: Vec<u8>,
    keyframe: bool,
    ts_us: i64,
}

struct PcmBlock {
    ts_us: i64,
    /// Stereo frames.
    frames: usize,
    data: Vec<i16>,
}

pub struct Recorder {
    cfg: RecorderConfig,
    video: VecDeque<VideoBlock>,
    audio: [VecDeque<PcmBlock>; 3],
    thumb: Option<Vec<u8>>,
    thumb_ts_us: i64,
    dropped_video: u64,
}

impl Recorder {
    pub fn new(cfg: RecorderConfig) -> Self {
        Self {
            cfg,
            video: VecDeque::new(),
            audio: [VecDeque::new(), VecDeque::new(), VecDeque::new()],
            thumb: None,
            thumb_ts_us: i64::MIN / 2,
            dropped_video: 0,
        }
    }

    pub fn config(&self) -> &RecorderConfig {
        &self.cfg
    }

    pub fn set_length_ms(&mut self, length_ms: u64) {
        self.cfg.length_ms = length_ms.clamp(1_000, 300_000);
        self.trim();
    }

    /// Newest video access unit, if any.
    pub fn newest_ts_us(&self) -> Option<i64> {
        self.video.back().map(|s| s.ts_us)
    }

    /// End of the newest audio block of `track` (start + its own duration), if any. Used by the
    /// capture service to check that every track shares the video's clock.
    pub fn newest_audio_end_us(&self, track: AudioTrackKind) -> Option<i64> {
        self.audio[track.index()]
            .back()
            .map(|b| b.ts_us + samples_us(b.frames))
    }

    pub fn buffered_ms(&self) -> u64 {
        match (self.video.front(), self.video.back()) {
            (Some(a), Some(b)) if b.ts_us > a.ts_us => ((b.ts_us - a.ts_us) / 1000) as u64,
            _ => 0,
        }
    }

    pub fn has_video(&self) -> bool {
        !self.video.is_empty()
    }

    /// One encoded access unit that knows its own size (the capture encoder reports it, and a
    /// window resize changes it mid-recording). A different size clears the buffer: a single
    /// MP4 has one resolution, so the clip starts again at the first keyframe of the new size.
    pub fn push_video_frame(
        &mut self,
        data: &[u8],
        keyframe: bool,
        ts_us: i64,
        width: u32,
        height: u32,
    ) {
        if width != 0 && height != 0 && (width != self.cfg.width || height != self.cfg.height) {
            self.video.clear();
            for q in &mut self.audio {
                q.clear();
            }
            self.dropped_video = 0;
            self.cfg.width = width;
            self.cfg.height = height;
        }
        self.push_video(data, keyframe, ts_us);
    }

    /// The window/app name stored in the next saved clip (the recorded window can change).
    pub fn set_app(&mut self, app: impl Into<String>) {
        self.cfg.app = app.into();
    }

    pub fn dropped_video(&self) -> u64 {
        self.dropped_video
    }

    /// One encoded access unit from the capture encoder.
    pub fn push_video(&mut self, data: &[u8], keyframe: bool, ts_us: i64) {
        if data.is_empty() {
            return;
        }
        if let Some(last) = self.video.back() {
            if ts_us <= last.ts_us {
                return;
            }
        }
        self.video.push_back(VideoBlock {
            data: data.to_vec(),
            keyframe,
            ts_us,
        });
        self.trim();
    }

    /// Interleaved 48 kHz stereo PCM (a trailing odd sample is dropped).
    pub fn push_audio(&mut self, track: AudioTrackKind, samples: &[i16], ts_us: i64) {
        let mut frames = samples.len() / 2;
        if frames == 0 {
            return;
        }
        let mut data = samples[..frames * 2].to_vec();
        let mut ts = ts_us;
        let q = &mut self.audio[track.index()];
        if let Some(prev) = q.back() {
            let prev_end = prev.ts_us + samples_us(prev.frames);
            if ts < prev_end {
                // Overlap (a duplicated chunk): keep only the part after the previous block.
                let skip =
                    (((prev_end - ts) as i128 * AUDIO_RATE as i128) / 1_000_000).max(0) as usize;
                if skip >= frames {
                    return;
                }
                data.drain(..skip * 2);
                frames -= skip;
                ts = prev_end;
            }
        }
        q.push_back(PcmBlock {
            ts_us: ts,
            frames,
            data,
        });
        self.trim();
    }

    /// The newest preview frame, rate-limited to one JPEG per second. The recorder keeps only the
    /// encoded thumbnail (tens of KB), never the NV12 frame.
    pub fn set_preview(&mut self, frame: &Nv12Frame<'_>) {
        if self.thumb.is_some() && frame.timestamp_us - self.thumb_ts_us < 1_000_000 {
            return;
        }
        let jpg = thumb::jpeg(frame, thumb::THUMB_MAX_SIDE);
        self.set_thumbnail_jpeg(jpg, frame.timestamp_us);
    }

    /// [`Recorder::set_preview`] with the JPEG already encoded (the preview tap does that on the
    /// capture thread, so the recorder lock is never taken just to encode a picture).
    pub fn set_thumbnail_jpeg(&mut self, jpg: Vec<u8>, ts_us: i64) {
        if jpg.is_empty() || ts_us - self.thumb_ts_us < 1_000_000 {
            return;
        }
        self.thumb = Some(jpg);
        self.thumb_ts_us = ts_us;
    }

    pub fn thumbnail(&self) -> Option<&[u8]> {
        self.thumb.as_deref()
    }

    /// Keep at most `length + margin` seconds: drop old GOPs, and audio older than the oldest
    /// video we keep.
    fn trim(&mut self) {
        let Some(last) = self.video.back() else {
            return;
        };
        let cutoff = last.ts_us - ((self.cfg.length_ms + MARGIN_MS) * 1000) as i64;
        while self.video.len() > 1 {
            if self.video[0].ts_us >= cutoff {
                break;
            }
            let Some(rel) = self.video.iter().skip(1).position(|s| s.keyframe) else {
                break;
            };
            let next = rel + 1;
            if self.video[next].ts_us > cutoff {
                break;
            }
            for _ in 0..next {
                self.video.pop_front();
                self.dropped_video += 1;
            }
        }
        for q in &mut self.audio {
            while let Some(front) = q.front() {
                if front.ts_us + samples_us(front.frames) > cutoff {
                    break;
                }
                q.pop_front();
            }
        }
    }

    /// Cut the last `length_ms` and write the MP4 (plus the sidecar thumbnail).
    pub fn save(
        &mut self,
        method: ClipMethod,
        title: Option<String>,
    ) -> Result<SavedClip, SaveError> {
        let mut encoders: Vec<Box<dyn AacEncoder>> = Vec::with_capacity(3);
        for _ in 0..3 {
            encoders.push(
                aac::new_encoder(AUDIO_RATE, AUDIO_CHANNELS, self.cfg.audio_bitrate)
                    .map_err(SaveError::Audio)?,
            );
        }
        let encoders: [Box<dyn AacEncoder>; 3] = encoders
            .try_into()
            .map_err(|_| SaveError::Audio("AAC encoder setup failed".into()))?;
        self.save_with(method, title, encoders)
    }

    /// Same as [`Recorder::save`], with the AAC encoders supplied by the caller (tests, or a
    /// future platform backend).
    pub fn save_with(
        &mut self,
        method: ClipMethod,
        title: Option<String>,
        encoders: [Box<dyn AacEncoder>; 3],
    ) -> Result<SavedClip, SaveError> {
        self.save_with_signals(method, title, &[], encoders)
    }

    /// [`Recorder::save_with`] with the highlights the detector heard: `signals` carries their
    /// capture-clock timestamps, which are moved onto the saved clip's own clock here.
    pub fn save_with_signals(
        &mut self,
        method: ClipMethod,
        title: Option<String>,
        signals: &[(i64, SignalKind)],
        mut encoders: [Box<dyn AacEncoder>; 3],
    ) -> Result<SavedClip, SaveError> {
        let Some(last) = self.video.back() else {
            return Err(SaveError::Nothing);
        };
        let frame_us = (1_000_000 / self.cfg.fps.max(1) as i64).max(1);
        let end_us = last.ts_us + frame_us;
        let target = end_us - (self.cfg.length_ms.max(100) as i64) * 1000;
        tracing::info!(
            frames = self.video.len(),
            keyframes = self.video.iter().filter(|s| s.keyframe).count(),
            first_ms = self.video.front().map(|s| s.ts_us / 1000),
            end_ms = end_us / 1000,
            length_ms = self.cfg.length_ms,
            "clips: cutting the saved clip"
        );

        // Start at the last keyframe at or before the requested cut (a decoder cannot start
        // mid-GOP, so the clip may be a little longer than requested, never shorter).
        let Some(first_key) = self.video.iter().position(|s| s.keyframe) else {
            return Err(SaveError::Nothing);
        };
        let mut start_idx = first_key;
        for (i, s) in self.video.iter().enumerate().skip(first_key) {
            if s.ts_us > target {
                break;
            }
            if s.keyframe {
                start_idx = i;
            }
        }
        let t0 = self.video[start_idx].ts_us;
        if end_us - t0 < frame_us * 2 {
            return Err(SaveError::Nothing);
        }

        let frames = (((end_us - t0) as i128 * AUDIO_RATE as i128) / 1_000_000).max(1) as usize;
        let duration_ms = ((end_us - t0) / 1000).max(1) as u64;

        let vs: Vec<VideoSample<'_>> = self
            .video
            .iter()
            .skip(start_idx)
            .map(|s| VideoSample {
                data: &s.data,
                keyframe: s.keyframe,
                ts_us: s.ts_us,
            })
            .collect();

        // Three independent AAC tracks, cut on the same clock as the video.
        type Encoded = (mp4::AacConfig, Vec<(Vec<u8>, i64)>);
        let mut encoded: Vec<Encoded> = Vec::with_capacity(3);
        for (k, enc) in encoders.iter_mut().enumerate() {
            let pcm = cut_track(&self.audio[k], t0, frames);
            let mut out = Vec::new();
            let mut at = 0usize;
            while at < frames {
                let n = (frames - at).min(AAC_FRAMES * 16);
                let ts = t0 + samples_us(at);
                for f in enc
                    .encode(&pcm[at * 2..(at + n) * 2], ts)
                    .map_err(SaveError::Audio)?
                {
                    out.push((f.data, f.ts_us));
                }
                at += n;
            }
            for f in enc.finish().map_err(SaveError::Audio)? {
                out.push((f.data, f.ts_us));
            }
            encoded.push((enc.config(), out));
        }
        let audio_samples: Vec<Vec<AudioSample<'_>>> = encoded
            .iter()
            .map(|(_, v)| {
                v.iter()
                    .map(|(d, ts)| AudioSample {
                        data: d,
                        ts_us: *ts,
                    })
                    .collect()
            })
            .collect();
        let tracks: Vec<AudioTrack<'_>> = encoded
            .iter()
            .zip(audio_samples.iter())
            .map(|((cfg, _), samples)| AudioTrack { cfg, samples })
            .collect();

        let mut meta = ClipMeta::new(
            self.cfg.app.clone(),
            self.cfg.width,
            self.cfg.height,
            self.cfg.fps,
            duration_ms,
            method,
        );
        meta.edit = ClipEdit {
            end_ms: duration_ms,
            ..Default::default()
        };
        meta.title = title.filter(|t| !t.trim().is_empty());
        // The detector's timestamps are on the capture clock; the clip's own clock starts at the
        // keyframe the cut chose.
        meta.signals = signals
            .iter()
            .filter_map(|(ts, kind)| {
                let at_ms = (ts - t0).max(0) as u64 / 1000;
                (at_ms <= duration_ms).then_some(ClipSignal { at_ms, kind: *kind })
            })
            .collect();

        let mut bytes = mp4::mux(
            VideoConfig {
                width: self.cfg.width,
                height: self.cfg.height,
                fps: self.cfg.fps.max(1),
            },
            &vs,
            &tracks,
            &meta,
        )?;
        // The muxer pads the last AAC frame to 1024 samples; take the duration it really wrote so
        // the card, the metadata and the file always agree.
        if let Some(p) = mp4::probe_bytes(&bytes) {
            if p.duration_ms != meta.duration_ms {
                meta.duration_ms = p.duration_ms;
                meta.edit.end_ms = p.duration_ms;
                mp4::update_meta_bytes(&mut bytes, &meta)?;
            }
        }

        std::fs::create_dir_all(&self.cfg.dir)?;
        let name = format!(
            "{:013}-{}.mp4",
            meta.created_at_ms,
            &meta.id[..8.min(meta.id.len())]
        );
        let path = self.cfg.dir.join(name);
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, &path)?;

        let thumb = self.thumb.as_ref().and_then(|jpg| {
            let p = path.with_extension("jpg");
            std::fs::write(&p, jpg).ok().map(|_| p)
        });

        Ok(SavedClip { path, thumb, meta })
    }
}

/// Copy `frames` stereo frames of `q` starting at `t0`, silence where the track has no data.
fn cut_track(q: &VecDeque<PcmBlock>, t0: i64, frames: usize) -> Vec<i16> {
    let end_us = t0 + samples_us(frames);
    let mut out = vec![0i16; frames * 2];
    for b in q {
        let b_end = b.ts_us + samples_us(b.frames);
        if b_end <= t0 || b.ts_us >= end_us {
            continue;
        }
        let rel = t0 - b.ts_us; // > 0 when the block starts before the cut
        let skip = if rel > 0 {
            (((rel as i128 * AUDIO_RATE as i128) / 1_000_000).max(0) as usize).min(b.frames)
        } else {
            0
        };
        let at = if rel < 0 {
            (((-rel) as i128 * AUDIO_RATE as i128) / 1_000_000).max(0) as usize
        } else {
            0
        };
        for i in skip..b.frames {
            let o = at + (i - skip);
            if o >= frames {
                break;
            }
            out[o * 2] = b.data[i * 2];
            out[o * 2 + 1] = b.data[i * 2 + 1];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clips::aac::TestEncoder;
    use crate::clips::mp4;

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

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kuma-rec-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Feed `seconds` of 30 fps video (a keyframe every second) and 10 ms audio blocks.
    fn fill(r: &mut Recorder, seconds: f32) {
        let fps = 30usize;
        let frames = (seconds * fps as f32) as usize;
        for i in 0..frames {
            let ts = 1_000_000 + (i as i64) * 1_000_000 / fps as i64;
            if i % fps == 0 {
                r.push_video(&keyframe(i / fps), true, ts);
            } else {
                r.push_video(&inter(i), false, ts);
            }
        }
        let blocks = (seconds * 100.0) as usize;
        for b in 0..blocks {
            let ts = 1_000_000 + (b as i64) * 10_000;
            let pcm = vec![b as i16 % 300; 480 * 2];
            for k in 0..3 {
                let kind = [
                    AudioTrackKind::Mic,
                    AudioTrackKind::Voice,
                    AudioTrackKind::App,
                ][k];
                r.push_audio(kind, &pcm, ts);
            }
        }
    }

    fn encoders() -> [Box<dyn AacEncoder>; 3] {
        [
            Box::new(TestEncoder::new()),
            Box::new(TestEncoder::new()),
            Box::new(TestEncoder::new()),
        ]
    }

    #[test]
    fn saves_a_valid_clip_with_three_audio_tracks() {
        let d = dir("save");
        let mut r = Recorder::new(RecorderConfig::new("Jogo", 640, 360, 30, d.clone()));
        r.set_length_ms(2_000);
        fill(&mut r, 3.0);
        let saved = r
            .save_with(ClipMethod::Manual, Some("Boa jogada".into()), encoders())
            .unwrap();
        assert!(saved.path.exists());
        let probe = mp4::probe(&saved.path).expect("probe");
        assert_eq!(probe.width, 640);
        assert_eq!(probe.tracks, 4);
        assert!(
            probe.duration_ms >= 1_900 && probe.duration_ms <= 3_100,
            "duration {}",
            probe.duration_ms
        );
        let meta = mp4::read_meta(&saved.path).expect("meta");
        assert_eq!(meta.title.as_deref(), Some("Boa jogada"));
        assert_eq!(meta.method, ClipMethod::Manual);
        assert_eq!(meta.duration_ms, probe.duration_ms);
        assert!(saved.thumb.is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn short_buffer_saves_what_exists() {
        let d = dir("short");
        let mut r = Recorder::new(RecorderConfig::new("Jogo", 320, 180, 30, d.clone()));
        r.set_length_ms(30_000);
        fill(&mut r, 1.0);
        let saved = r.save_with(ClipMethod::Auto, None, encoders()).unwrap();
        let probe = mp4::probe(&saved.path).unwrap();
        assert!(
            probe.duration_ms >= 800 && probe.duration_ms <= 1_200,
            "duration {}",
            probe.duration_ms
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn nothing_buffered_is_an_error() {
        let d = dir("empty");
        let mut r = Recorder::new(RecorderConfig::new("Jogo", 320, 180, 30, d.clone()));
        assert!(matches!(
            r.save_with(ClipMethod::Manual, None, encoders()),
            Err(SaveError::Nothing)
        ));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn trims_old_gops_and_starts_on_a_keyframe() {
        let d = dir("trim");
        let mut r = Recorder::new(RecorderConfig::new("Jogo", 320, 180, 30, d));
        r.set_length_ms(2_000);
        fill(&mut r, 10.0);
        // 2 s of window + 5 s of margin, plus at most one GOP.
        assert!(
            r.buffered_ms() <= 2_000 + 5_000 + 1_100,
            "buffered {}",
            r.buffered_ms()
        );
        assert!(r.buffered_ms() >= 2_000);
        assert!(r.dropped_video() > 0);
        let saved = r.save_with(ClipMethod::Manual, None, encoders()).unwrap();
        let probe = mp4::probe(&saved.path).unwrap();
        assert!(
            probe.duration_ms >= 1_900 && probe.duration_ms <= 8_200,
            "duration {}",
            probe.duration_ms
        );
        let _ = std::fs::remove_dir_all(saved.path.parent().unwrap());
    }

    #[test]
    fn a_window_resize_restarts_the_buffer_at_the_new_size() {
        let d = dir("resize");
        let mut r = Recorder::new(RecorderConfig::new("Jogo", 640, 360, 30, d.clone()));
        fill(&mut r, 2.0);
        assert!(r.has_video());
        r.push_video_frame(&keyframe(0), true, 3_000_000, 1280, 720);
        assert_eq!(r.buffered_ms(), 0, "old-size GOPs are gone");
        assert_eq!((r.cfg.width, r.cfg.height), (1280, 720));
        r.push_video_frame(&keyframe(1), true, 3_033_000, 1280, 720);
        r.push_video_frame(&inter(1), false, 3_066_000, 1280, 720);
        assert!(r.has_video());
        let saved = r.save_with(ClipMethod::Manual, None, encoders()).unwrap();
        let probe = mp4::probe(&saved.path).unwrap();
        assert_eq!((probe.width, probe.height), (1280, 720));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_pre_encoded_thumbnail_is_rate_limited() {
        let d = dir("thumb");
        let mut r = Recorder::new(RecorderConfig::new("Jogo", 320, 180, 30, d));
        r.set_thumbnail_jpeg(vec![1, 2, 3], 10_000_000);
        assert_eq!(r.thumbnail(), Some(&[1u8, 2, 3][..]));
        r.set_thumbnail_jpeg(vec![4, 5], 10_500_000);
        assert_eq!(
            r.thumbnail(),
            Some(&[1u8, 2, 3][..]),
            "less than a second later: ignored"
        );
        r.set_thumbnail_jpeg(vec![4, 5], 11_000_000);
        assert_eq!(r.thumbnail(), Some(&[4u8, 5][..]));
        r.set_thumbnail_jpeg(Vec::new(), 12_000_000);
        assert_eq!(r.thumbnail(), Some(&[4u8, 5][..]), "empty JPEG is ignored");
    }

    #[test]
    fn audio_overlap_is_not_doubled() {
        let d = dir("overlap");
        let mut r = Recorder::new(RecorderConfig::new("Jogo", 320, 180, 30, d));
        let pcm = vec![100i16; 480 * 2];
        r.push_audio(AudioTrackKind::Mic, &pcm, 1_000_000);
        // The same block again, plus 5 ms: only the new tail is kept.
        r.push_audio(AudioTrackKind::Mic, &pcm, 1_000_000);
        assert_eq!(r.audio[0].len(), 1);
        let total: usize = r.audio[0].iter().map(|b| b.frames).sum();
        assert_eq!(total, 480);
    }
}
