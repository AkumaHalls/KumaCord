//! Media Foundation implementation: decode for the player, re-encode for "save as".
//!
//! Reading asks the decoder for its native `NV12` output and converts the picture here: the
//! source reader's video processor (`RGB32` out) costs a full HD pass per frame on the CPU, which
//! made a 1080p clip play at a few frames per second on a machine without a fast GPU. Files whose
//! decoder cannot hand out `NV12` fall back to the video processor. Audio streams are switched to
//! PCM 48 kHz / stereo / 16-bit; the source reader inserts the resampler when the stream is AAC.
//!
//! Writing uses `IMFSinkWriter` with an H.264 video stream and (optionally) one AAC audio stream;
//! the sink writer picks the encoder, converts RGB32 -> NV12 and muxes the MP4. The clip metadata
//! box is appended afterwards with [`crate::clips::mp4::update_meta`], so an exported file is a
//! normal clip for the gallery and for [`super::MediaInfo`].
//!
//! Everything here is offline work done on the calling thread; the app owns one [`ClipFile`] per
//! open player and drops it when the player closes.

use std::path::Path;
use std::ptr;
use std::sync::OnceLock;

use windows::core::{GUID, PCWSTR};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

use super::{crop_size, MediaInfo};
use crate::clips::meta::{ClipCrop, ClipEdit, ClipMeta};
use crate::clips::mp4;
use crate::win::ComInit;

const FIRST_VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// Upper bound when scanning a container's stream indexes (a clip has four at most).
const MAX_STREAMS: u32 = 32;
/// 100 ns ticks per millisecond (the Media Foundation time unit).
const TICKS_MS: i64 = 10_000;
const AUDIO_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u16 = 2;
/// Video bitrate used when the caller does not pick one (matches the recorder's 4500 kbps).
pub const DEFAULT_BITRATE: u32 = 4_500_000;

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("{0}")]
    Mf(String),
    #[error("this file cannot be played here: {0}")]
    Unsupported(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Bad(String),
}

fn err(what: &str, e: windows::core::Error) -> MediaError {
    MediaError::Mf(format!(
        "{what}: hr=0x{:08X} {}",
        e.code().0 as u32,
        e.message()
    ))
}

/// `MFStartup` once per process, never shut down (same reasoning as the capture encoders).
fn mf_startup() -> Result<(), MediaError> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    STARTED
        .get_or_init(|| unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(|e| format!("MFStartup: {e}"))
        })
        .clone()
        .map_err(MediaError::Mf)
}

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn pack2(a: u32, b: u32) -> u64 {
    ((a as u64) << 32) | b as u64
}

/// `IMFSourceReader::SetCurrentPosition` in the "playback time" form: `GUID_NULL` plus a
/// `VT_I8` PROPVARIANT in 100 ns units.
fn set_position(reader: &IMFSourceReader, ms: u64) -> Result<(), MediaError> {
    let pos = PROPVARIANT::from((ms as i64).saturating_mul(TICKS_MS));
    unsafe {
        reader
            .SetCurrentPosition(&GUID::zeroed(), &pos)
            .map_err(|e| err("SetCurrentPosition", e))
    }
}

/// Which of the clip's three audio tracks play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioMask {
    pub mic: bool,
    pub voice: bool,
    pub app: bool,
}

impl Default for AudioMask {
    fn default() -> Self {
        Self {
            mic: true,
            voice: true,
            app: true,
        }
    }
}

impl AudioMask {
    pub const ALL: Self = Self {
        mic: true,
        voice: true,
        app: true,
    };
    pub const NONE: Self = Self {
        mic: false,
        voice: false,
        app: false,
    };

    pub fn any(self) -> bool {
        self.mic || self.voice || self.app
    }

    /// Track `i` of the file (0 = mic, 1 = voice, 2 = app) is on.
    fn on(self, track: usize) -> bool {
        match track {
            0 => self.mic,
            1 => self.voice,
            _ => self.app,
        }
    }

    pub fn from_edit(e: &ClipEdit) -> Self {
        Self {
            mic: e.mic_audio,
            voice: e.voice_audio,
            app: e.app_audio,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------------------------

/// One decoded frame, RGBA, top-down.
#[derive(Debug, Clone)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub pts_ms: u64,
}

/// The three audio tracks of one file as interleaved stereo PCM at 48 kHz.
#[derive(Debug, Clone, Default)]
pub struct ClipAudio {
    pub tracks: Vec<Vec<i16>>,
}

impl ClipAudio {
    /// The window a mix covers: the sample range `[start, end)` and the tracks that play. Empty
    /// tracks contribute silence and never count against headroom; a single-track file (an exported
    /// or shared clip) plays that track regardless of the mask — there is nothing to choose
    /// between. The range is clamped to the longest track; shorter ones fall silent for the rest.
    fn window(&self, start_ms: u64, end_ms: u64, mask: AudioMask) -> Option<(usize, usize, Vec<&Vec<i16>>)> {
        let total = self.tracks.iter().map(|t| t.len()).max().unwrap_or(0) / 2;
        if total == 0 {
            return None;
        }
        let start = ((start_ms * AUDIO_RATE as u64 / 1000) as usize).min(total);
        let end = if end_ms == 0 {
            total
        } else {
            ((end_ms * AUDIO_RATE as u64 / 1000) as usize).min(total)
        };
        if end <= start {
            return None;
        }
        let single = self.tracks.len() == 1;
        let mut active: Vec<&Vec<i16>> = Vec::new();
        for (i, track) in self.tracks.iter().enumerate() {
            if !track.is_empty() && (single || mask.on(i)) {
                active.push(track);
            }
        }
        Some((start, end, active))
    }

    /// Sum the playing tracks over `[start_ms, end_ms)` into an i32 accumulator (not clipped yet)
    /// and report how many tracks played. `None` for an empty window.
    fn sum_window(&self, start_ms: u64, end_ms: u64, mask: AudioMask) -> Option<(Vec<i32>, usize)> {
        let (start, end, active) = self.window(start_ms, end_ms, mask)?;
        let base = start * 2;
        let mut acc = vec![0i32; (end - start) * 2];
        for track in &active {
            // A track shorter than the range contributes silence to the rest.
            for (k, slot) in acc.iter_mut().enumerate() {
                if let Some(v) = track.get(base + k) {
                    *slot += *v as i32;
                }
            }
        }
        Some((acc, active.len().max(1)))
    }

    /// The headroom divisor for a WHOLE selection: the number of playing tracks when their summed
    /// peak would exceed `i16` — giving every track `1/n` of its level then makes the sum fit — or
    /// `1` when the mix already fits. Decided in ONE pass over the whole selection, so the player
    /// (which mixes in 10 ms slices) and the export (which mixes the whole range) scale identically:
    /// no per-slice level steps, and the preview matches the exported file.
    pub fn headroom(&self, start_ms: u64, end_ms: u64, mask: AudioMask) -> usize {
        let Some((start, end, active)) = self.window(start_ms, end_ms, mask) else {
            return 1;
        };
        // Peak of the sum, per position, without materialising the whole accumulator (a 20-minute
        // selection would otherwise allocate hundreds of MB just to pick a divisor).
        let base = start * 2;
        let mut peak = 0i32;
        for k in 0..(end - start) * 2 {
            let mut sum = 0i32;
            for track in &active {
                if let Some(v) = track.get(base + k) {
                    sum += *v as i32;
                }
            }
            peak = peak.max(sum.abs());
        }
        if peak > i16::MAX as i32 {
            active.len().max(1)
        } else {
            1
        }
    }

    /// Mix `[start_ms, end_ms)` applying a pre-decided `scale` divisor (from [`headroom`]) to the
    /// summed tracks. The player calls this per 10 ms slice with the selection's scale, so every
    /// slice of one selection shares a single level decision.
    pub fn mix_at(&self, start_ms: u64, end_ms: u64, mask: AudioMask, scale: usize) -> Vec<i16> {
        let Some((acc, _)) = self.sum_window(start_ms, end_ms, mask) else {
            return Vec::new();
        };
        Self::scale_down(acc, scale)
    }

    /// Mix `[start_ms, end_ms)` deciding the headroom over that whole range in one pass — the
    /// export path (the whole file at once). The player uses `headroom` + `mix_at` per slice.
    pub fn mix(&self, start_ms: u64, end_ms: u64, mask: AudioMask) -> Vec<i16> {
        let Some((acc, n)) = self.sum_window(start_ms, end_ms, mask) else {
            return Vec::new();
        };
        let peak = acc.iter().map(|a| a.abs()).max().unwrap_or(0);
        // Too hot for i16: every track gets 1/n of its level, and the scaled sum fits by
        // construction — each track is at most i16::MAX, so the peak over n tracks is at most
        // n * i16::MAX, and dividing by n lands back inside i16 (truncation only shaves at most
        // a LSB per track, inaudible at this level).
        let scale = if peak > i16::MAX as i32 { n } else { 1 };
        Self::scale_down(acc, scale)
    }

    /// Divide a summed accumulator by `scale` and clamp into i16. `scale == 1` is a passthrough (a
    /// mix that fits — above all a single track — plays at full level).
    fn scale_down(acc: Vec<i32>, scale: usize) -> Vec<i16> {
        if scale > 1 {
            acc.into_iter().map(|a| (a / scale as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16).collect()
        } else {
            acc.into_iter().map(|a| a.clamp(i16::MIN as i32, i16::MAX as i32) as i16).collect()
        }
    }
}

/// One open clip file: the source reader, its negotiated video format and a one-frame lookahead.
pub struct ClipFile {
    reader: IMFSourceReader,
    info: MediaInfo,
    /// Pixel stride in bytes: the `NV12` luma stride, or the `RGB32` stride when the fallback
    /// path (video processor) was taken. Negative means bottom-up `RGB32` rows.
    stride: i32,
    /// The reader hands out `NV12` (the decoder's own output) instead of `RGB32`.
    nv12: bool,
    /// BT.709 (HD) instead of BT.601 (SD) when converting `NV12`.
    hd: bool,
    /// Size the frames are delivered at (the preview may ask for a smaller picture).
    out_width: u32,
    out_height: u32,
    /// Persistent RGBA scratch at the delivered size: the converters overwrite every pixel, so
    /// the buffer is kept across frames and only resized when the dimensions change. A fresh
    /// zeroed `vec![0; ow*oh*4]` per frame was a multi-megabyte memset plus first-touch page
    /// faults on the playback path. The frame is handed out as a copy of it — the caller owns
    /// and drops the pixels it shows, and `VideoFrame` stays a plain owned struct.
    rgba_buf: Vec<u8>,
    /// Full-size RGBA scratch for the RGB32 fallback (the reader's picture when it differs from
    /// the delivered size); same reuse rules as [`Self::rgba_buf`].
    full_buf: Vec<u8>,
    pending: Option<(VideoFrame, u64)>,
    eof: bool,
    // Declared last so the COM apartment outlives the reader that belongs to it.
    _com: ComInit,
}

impl ClipFile {
    /// Open `path`. `fps` comes from the clip metadata (the container does not keep it in a box
    /// we parse); 0 falls back to 30.
    pub fn open(path: &Path, fps: u32) -> Result<Self, MediaError> {
        Self::open_inner(path, fps, None)
    }

    /// Open `path` for playback: frames come back at most `max_width` wide. The player shows the
    /// picture in an 880 px pane, and sampling straight to that size is a third of the work of
    /// converting 1080p and downscaling afterwards.
    pub fn open_preview(path: &Path, fps: u32, max_width: u32) -> Result<Self, MediaError> {
        Self::open_inner(path, fps, Some(max_width.max(64)))
    }

    fn open_inner(path: &Path, fps: u32, max_width: Option<u32>) -> Result<Self, MediaError> {
        let _com = ComInit::mta();
        mf_startup()?;
        let info =
            MediaInfo::open(path, fps).ok_or_else(|| MediaError::Bad("not an MP4 clip".into()))?;
        let w = wide(path);
        unsafe {
            // 1) The decoder's own output: NV12, converted here. No video-processor pass, which is
            //    the difference between a watchable preview and a slideshow at 1080p.
            let reader = MFCreateSourceReaderFromURL(PCWSTR(w.as_ptr()), None::<&IMFAttributes>)
                .map_err(|e| err("MFCreateSourceReaderFromURL", e))?;
            reader
                .SetStreamSelection(FIRST_VIDEO, true)
                .map_err(|e| err("select video", e))?;
            if let Ok(out) = negotiate(&reader, &MFVideoFormat_NV12) {
                let (ow, oh) = preview_size(out.width, out.height, max_width);
                return Ok(Self {
                    reader,
                    info: MediaInfo {
                        width: out.width,
                        height: out.height,
                        ..info
                    },
                    stride: out.stride,
                    nv12: true,
                    hd: out.hd,
                    out_width: ow,
                    out_height: oh,
                    rgba_buf: Vec::new(),
                    full_buf: Vec::new(),
                    pending: None,
                    eof: false,
                    _com,
                });
            }

            // 2) A codec whose decoder cannot produce NV12 directly: let the source reader insert
            //    the video processor and hand out RGB32.
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2).map_err(|e| err("MFCreateAttributes", e))?;
            let attrs = attrs.ok_or_else(|| MediaError::Bad("no reader attributes".into()))?;
            let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
            let reader = MFCreateSourceReaderFromURL(PCWSTR(w.as_ptr()), &attrs)
                .map_err(|e| err("MFCreateSourceReaderFromURL", e))?;
            reader
                .SetStreamSelection(FIRST_VIDEO, true)
                .map_err(|e| err("select video", e))?;
            let out = negotiate(&reader, &MFVideoFormat_RGB32)?;
            let (ow, oh) = preview_size(out.width, out.height, max_width);
            Ok(Self {
                reader,
                info: MediaInfo {
                    width: out.width,
                    height: out.height,
                    ..info
                },
                stride: out.stride,
                nv12: false,
                hd: false,
                out_width: ow,
                out_height: oh,
                rgba_buf: Vec::new(),
                full_buf: Vec::new(),
                pending: None,
                eof: false,
                _com,
            })
        }
    }

    pub fn info(&self) -> MediaInfo {
        self.info
    }
}

/// Decode the audio tracks of `path` with a reader of their own, so the player's video reader is
/// never disturbed. Tracks come back interleaved stereo PCM at 48 kHz, all on the file clock
/// (silence is inserted when a track starts late or has a gap).
pub fn decode_audio(path: &Path, tracks: u8) -> Result<ClipAudio, MediaError> {
    let _com = ComInit::mta();
    mf_startup()?;
    let streams = audio_streams(path)?;
    let count = (tracks.min(3) as usize).min(streams.len());
    let mut out = Vec::with_capacity(count);
    for &stream in &streams[..count] {
        out.push(decode_track(path, stream)?);
    }
    // Media Foundation's MPEG-4 source numbers the streams of the presentation descriptor in
    // reverse `trak` order: the file's last track is stream 0 (measured on 10.0.19041 and pinned
    // by `the_three_audio_tracks_decode_in_file_order`). The player and the editor address the
    // tracks as mic, voice and app, so put them back in file order.
    out.reverse();
    Ok(ClipAudio { tracks: out })
}

/// The container's audio stream indexes. Media Foundation exposes them as plain zero-based stream
/// indexes; the `MF_SOURCE_READER_FIRST_*` constants only name the first one of each kind, so the
/// tracks are found by their native media type instead of arithmetic. The order is the source
/// reader's, not the file's (see [`decode_audio`]).
fn audio_streams(path: &Path) -> Result<Vec<u32>, MediaError> {
    let w = wide(path);
    let reader = unsafe {
        MFCreateSourceReaderFromURL(PCWSTR(w.as_ptr()), None::<&IMFAttributes>)
            .map_err(|e| err("MFCreateSourceReaderFromURL(audio)", e))?
    };
    let mut out = Vec::new();
    for i in 0..MAX_STREAMS {
        // SAFETY: `i` is only a candidate index; the reader answers an error past the last stream.
        let Ok(t) = (unsafe { reader.GetNativeMediaType(i, 0) }) else {
            break;
        };
        let Ok(major) = (unsafe { t.GetGUID(&MF_MT_MAJOR_TYPE) }) else {
            continue;
        };
        if major == MFMediaType_Audio {
            out.push(i);
        }
    }
    Ok(out)
}

/// One audio stream, with a reader of its own: switching streams and output types on a single
/// reader makes Media Foundation refuse to seek or even read (E_INVALIDARG), and three small
/// readers are simpler than working around that.
fn decode_track(path: &Path, stream: u32) -> Result<Vec<i16>, MediaError> {
    let w = wide(path);
    let reader = unsafe {
        MFCreateSourceReaderFromURL(PCWSTR(w.as_ptr()), None::<&IMFAttributes>)
            .map_err(|e| err("MFCreateSourceReaderFromURL(audio)", e))?
    };
    unsafe {
        let _ = reader.SetStreamSelection(FIRST_VIDEO, false);
        let _ = reader.SetStreamSelection(stream, true);
        let t = MFCreateMediaType().map_err(|e| err("MFCreateMediaType", e))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|e| err("audio major", e))?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
            .map_err(|e| err("audio subtype", e))?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS as u32)
            .map_err(|e| err("audio channels", e))?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_RATE)
            .map_err(|e| err("audio rate", e))?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
            .map_err(|e| err("audio bits", e))?;
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, (AUDIO_CHANNELS * 2) as u32)
            .map_err(|e| err("audio block", e))?;
        t.SetUINT32(
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            AUDIO_RATE * (AUDIO_CHANNELS * 2) as u32,
        )
        .map_err(|e| err("audio bytes/s", e))?;
        reader
            .SetCurrentMediaType(stream, None, &t)
            .map_err(|e| err("audio output type", e))?;
    }
    let mut out: Vec<i16> = Vec::new();
    loop {
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample: Option<IMFSample> = None;
        unsafe {
            reader
                .ReadSample(
                    stream,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample),
                )
                .map_err(|e| err("ReadSample(audio)", e))?;
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err(MediaError::Mf("the audio stream failed to decode".into()));
        }
        let Some(sample) = sample else { continue };
        let pcm = unsafe { sample_bytes(&sample)? };
        // The presentation timestamp comes from the container: a malicious or corrupt file can
        // carry one huge enough to explode the `resize` into an unbounded allocation (a clip
        // received by message reaches this path). Saturate the math and stop at the same ceiling
        // the loop enforces, so a broken timestamp can never become a giant allocation.
        const MAX_AUDIO_SAMPLES: usize = (20 * 60 + 60) * AUDIO_RATE as usize * AUDIO_CHANNELS as usize;
        let at = (ts.max(0) as u64)
            .saturating_mul(AUDIO_RATE as u64)
            .checked_div(10_000_000)
            .and_then(|s| usize::try_from(s).ok())
            .map(|s| s.saturating_mul(AUDIO_CHANNELS as usize))
            .unwrap_or(usize::MAX)
            .min(MAX_AUDIO_SAMPLES);
        if at >= MAX_AUDIO_SAMPLES {
            break; // timestamp past the ceiling: a broken container, stop instead of allocating
        }
        if at > out.len() {
            out.resize(at, 0);
        }
        out.extend(
            pcm.as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b)),
        );
        if out.len() > MAX_AUDIO_SAMPLES {
            break; // a broken container must not turn into an endless decode
        }
    }
    Ok(out)
}

impl ClipFile {
    /// Jump to `ms` (the source reader seeks to the keyframe before it).
    pub fn seek(&mut self, ms: u64) -> Result<(), MediaError> {
        set_position(&self.reader, ms)?;
        self.pending = None;
        self.eof = false;
        Ok(())
    }

    fn read(&mut self, stream: u32) -> Result<(u32, i64, Option<IMFSample>), MediaError> {
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample: Option<IMFSample> = None;
        unsafe {
            self.reader
                .ReadSample(
                    stream,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample),
                )
                .map_err(|e| err("ReadSample", e))?;
        }
        Ok((flags, ts, sample))
    }

    /// The next frame in file order, with its timestamp in milliseconds.
    pub fn next_frame(&mut self) -> Result<Option<(VideoFrame, u64)>, MediaError> {
        if self.eof {
            return Ok(None);
        }
        loop {
            let (flags, ts, sample) = self.read(FIRST_VIDEO)?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                self.eof = true;
                return Ok(None);
            }
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                return Err(MediaError::Mf("the video stream failed to decode".into()));
            }
            let Some(sample) = sample else { continue };
            let frame = unsafe { self.convert(&sample)? };
            return Ok(Some((frame, (ts.max(0) / TICKS_MS) as u64)));
        }
    }

    /// The latest frame at or before `ms`, decoding ahead by at most one frame. `None` means "no
    /// new frame yet" (the caller keeps showing the last texture).
    pub fn advance(&mut self, ms: u64) -> Result<Option<VideoFrame>, MediaError> {
        let mut best = None;
        loop {
            if let Some((_, pts)) = &self.pending {
                if *pts <= ms {
                    best = self.pending.take().map(|(f, _)| f);
                    continue;
                }
                break;
            }
            match self.next_frame()? {
                Some((frame, pts)) if pts <= ms => best = Some(frame),
                Some((frame, pts)) => {
                    self.pending = Some((frame, pts));
                    break;
                }
                None => break,
            }
        }
        Ok(best)
    }

    unsafe fn convert(&mut self, sample: &IMFSample) -> Result<VideoFrame, MediaError> {
        let buf = sample
            .ConvertToContiguousBuffer()
            .map_err(|e| err("ConvertToContiguousBuffer", e))?;
        let mut ptr: *mut u8 = ptr::null_mut();
        let mut len = 0u32;
        buf.Lock(&mut ptr, None, Some(&mut len))
            .map_err(|e| err("Lock", e))?;
        let slice = std::slice::from_raw_parts(ptr, len as usize);
        let (w, h) = (self.info.width as usize, self.info.height as usize);
        let (ow, oh) = (self.out_width as usize, self.out_height as usize);
        // Persistent scratch: the converters write every pixel of a well-formed frame, so only a
        // size change costs a (re)allocation; the steady state is conversion into a resident
        // buffer. A malformed sample one of the converters refuses leaves the previous frame's
        // pixels in place instead of black — the stream is broken either way.
        let need = ow * oh * 4;
        if self.rgba_buf.len() != need {
            self.rgba_buf.resize(need, 0);
        }
        if self.nv12 {
            nv12_to_rgba(slice, self.stride, w, h, ow, oh, self.hd, &mut self.rgba_buf);
        } else if (ow, oh) == (w, h) {
            rgb32_to_rgba(slice, self.stride, w, h, &mut self.rgba_buf);
        } else {
            let full = w * h * 4;
            if self.full_buf.len() != full {
                self.full_buf.resize(full, 0);
            }
            rgb32_to_rgba(slice, self.stride, w, h, &mut self.full_buf);
            resample_rgba(&self.full_buf, w, h, ow, oh, &mut self.rgba_buf);
        }
        let _ = buf.Unlock();
        let pts_ms = sample
            .GetSampleTime()
            .map(|t| (t.max(0) / TICKS_MS) as u64)
            .unwrap_or(0);
        Ok(VideoFrame {
            width: ow as u32,
            height: oh as u32,
            // The pixels leave with the frame (the caller shows and drops them); the scratch
            // stays resident for the next frame.
            rgba: self.rgba_buf.clone(),
            pts_ms,
        })
    }
}

/// The delivered size: the source, unless the caller asked for a narrower picture (aspect kept,
/// even sides).
fn preview_size(w: u32, h: u32, max_width: Option<u32>) -> (u32, u32) {
    let Some(max) = max_width.filter(|m| *m < w) else {
        return (w, h);
    };
    let ow = (max & !1).max(2);
    let oh = (h.saturating_mul(ow) / w.max(1)) & !1;
    (ow, oh.max(2))
}

/// Nearest-neighbour resample of an RGBA picture (the preview downsample after the RGB32
/// fallback; the NV12 path samples during the conversion instead).
fn resample_rgba(src: &[u8], w: usize, h: usize, ow: usize, oh: usize, dst: &mut [u8]) {
    if ow == 0 || oh == 0 || src.len() < w * h * 4 || dst.len() < ow * oh * 4 {
        return;
    }
    let cols: Vec<usize> = (0..ow).map(|x| x * w / ow).collect();
    for y in 0..oh {
        let sy = y * h / oh;
        let row = &src[sy * w * 4..(sy + 1) * w * 4];
        let out = &mut dst[y * ow * 4..(y + 1) * ow * 4];
        for (x, &sx) in cols.iter().enumerate() {
            out[x * 4..x * 4 + 4].copy_from_slice(&row[sx * 4..sx * 4 + 4]);
        }
    }
}

/// The format the reader settled on: frame size and stride.
struct Negotiated {
    width: u32,
    height: u32,
    stride: i32,
    /// BT.709 (HD) instead of BT.601 (SD) for the `NV12` conversion.
    hd: bool,
}

/// Ask the reader for `subtype` and read back what it actually produces.
unsafe fn negotiate(reader: &IMFSourceReader, subtype: &GUID) -> Result<Negotiated, MediaError> {
    let out = MFCreateMediaType().map_err(|e| err("MFCreateMediaType", e))?;
    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
        .map_err(|e| err("video major", e))?;
    out.SetGUID(&MF_MT_SUBTYPE, subtype)
        .map_err(|e| err("video subtype", e))?;
    reader
        .SetCurrentMediaType(FIRST_VIDEO, None, &out)
        .map_err(|e| err("video output type", e))?;
    let actual = reader
        .GetCurrentMediaType(FIRST_VIDEO)
        .map_err(|e| err("video actual type", e))?;
    let size = actual.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or_default();
    let width = (size >> 32) as u32;
    let height = size as u32;
    if width == 0 || height == 0 {
        return Err(MediaError::Unsupported(
            "the file has no decodable video stream".into(),
        ));
    }
    let default_stride = match actual.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
        Ok(s) if s != 0 => s as i32,
        _ => (width * 4) as i32,
    };
    // The decoder's NV12 output carries no matrix attribute (NVENC and the Microsoft decoder both
    // leave it out), so use the convention every encoder follows: HD is BT.709, SD is BT.601.
    Ok(Negotiated {
        width,
        height,
        stride: default_stride,
        hd: height >= 720,
    })
}

/// The luma/chroma coefficients, in 10-bit fixed point, for the BT.601 and BT.709 matrices (both
/// studio range: 16..235 luma, 16..240 chroma).
struct YuvMatrix {
    y_scale: i32,
    r_v: i32,
    g_u: i32,
    g_v: i32,
    b_u: i32,
}

const BT601: YuvMatrix = YuvMatrix {
    y_scale: 1192,
    r_v: 1634,
    g_u: 401,
    g_v: 832,
    b_u: 2066,
}; // 1.164, 1.596, 0.391, 0.813, 2.018
const BT709: YuvMatrix = YuvMatrix {
    y_scale: 1192,
    r_v: 1836,
    g_u: 218,
    g_v: 546,
    b_u: 2162,
}; // 1.164, 1.793, 0.213, 0.533, 2.112

/// `NV12` (studio range) to RGBA, sampled straight to `ow × oh`. The chroma plane starts after the
/// *padded* luma plane (`MF` may align 1080 rows to 1088), so the offset is derived from the locked
/// buffer size and the stride instead of assuming `stride * height`.
#[allow(clippy::too_many_arguments)]
fn nv12_to_rgba(
    src: &[u8],
    stride: i32,
    w: usize,
    h: usize,
    ow: usize,
    oh: usize,
    hd: bool,
    dst: &mut [u8],
) {
    let stride = stride.unsigned_abs() as usize;
    if stride == 0 || w == 0 || h == 0 || src.len() < stride * h || dst.len() < ow * oh * 4 {
        return;
    }
    let padded_h = ((src.len() * 2 / 3) / stride).max(h);
    let uv_start = stride * padded_h;
    if uv_start >= src.len() {
        return;
    }
    let m = if hd { &BT709 } else { &BT601 };
    let (y_scale, r_v, g_u, g_v, b_u) = (m.y_scale, m.r_v, m.g_u, m.g_v, m.b_u);
    let cols: Vec<usize> = if ow == w {
        Vec::new()
    } else {
        (0..ow).map(|x| x * w / ow).collect()
    };
    let rows: Vec<usize> = if oh == h {
        Vec::new()
    } else {
        (0..oh).map(|y| y * h / oh).collect()
    };
    for oy in 0..oh {
        let sy = rows.get(oy).copied().unwrap_or(oy).min(h - 1);
        let yrow = &src[sy * stride..sy * stride + w];
        let uv_row = (uv_start + (sy / 2) * stride).min(src.len());
        let uvrow = &src[uv_row..src.len()];
        let out = &mut dst[oy * ow * 4..(oy + 1) * ow * 4];
        for (ox, px) in out.chunks_exact_mut(4).enumerate() {
            let sx = cols.get(ox).copied().unwrap_or(ox);
            let c = (yrow[sx] as i32 - 16) * y_scale;
            let u = uvrow.get(sx & !1).copied().unwrap_or(128) as i32 - 128;
            let v = uvrow.get(sx | 1).copied().unwrap_or(128) as i32 - 128;
            px[0] = ((c + r_v * v + 512) >> 10).clamp(0, 255) as u8;
            px[1] = ((c - g_u * u - g_v * v + 512) >> 10).clamp(0, 255) as u8;
            px[2] = ((c + b_u * u + 512) >> 10).clamp(0, 255) as u8;
            px[3] = 255;
        }
    }
}

/// `RGB32` (BGRA, top-down or bottom-up) to RGBA.
fn rgb32_to_rgba(src: &[u8], stride: i32, w: usize, h: usize, dst: &mut [u8]) {
    let abs = stride.unsigned_abs() as usize;
    let bottom_up = stride < 0;
    for y in 0..h {
        let sy = if bottom_up { h - 1 - y } else { y };
        let row = sy * abs;
        if row + w * 4 > src.len() {
            break;
        }
        let row = &src[row..row + w * 4];
        let out = &mut dst[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            out[x * 4] = row[x * 4 + 2];
            out[x * 4 + 1] = row[x * 4 + 1];
            out[x * 4 + 2] = row[x * 4];
            out[x * 4 + 3] = 255;
        }
    }
}

/// The center crop of an RGBA frame as the `RGB32` the encoder expects, with even offsets (the
/// encoders reject odd chroma origins).
fn crop_rgba_to_rgb32(src: &[u8], w: u32, h: u32, cw: u32, ch: u32, dst: &mut Vec<u8>) {
    let x0 = ((w.saturating_sub(cw)) / 2) & !1;
    let y0 = ((h.saturating_sub(ch)) / 2) & !1;
    dst.clear();
    dst.resize((cw * ch * 4) as usize, 0);
    for y in 0..ch {
        let s = (((y0 + y) * w + x0) * 4) as usize;
        let d = (y * cw * 4) as usize;
        if s + (cw * 4) as usize > src.len() {
            break;
        }
        for x in 0..cw as usize {
            dst[d + x * 4] = src[s + x * 4 + 2];
            dst[d + x * 4 + 1] = src[s + x * 4 + 1];
            dst[d + x * 4 + 2] = src[s + x * 4];
            dst[d + x * 4 + 3] = 255;
        }
    }
}

unsafe fn sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, MediaError> {
    let buf = sample
        .ConvertToContiguousBuffer()
        .map_err(|e| err("ConvertToContiguousBuffer", e))?;
    let mut ptr: *mut u8 = ptr::null_mut();
    let mut len = 0u32;
    buf.Lock(&mut ptr, None, Some(&mut len))
        .map_err(|e| err("Lock", e))?;
    let out = std::slice::from_raw_parts(ptr, len as usize).to_vec();
    let _ = buf.Unlock();
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------------------------

/// What "save as" should keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportOptions {
    pub start_ms: u64,
    /// 0 = to the end of the file.
    pub end_ms: u64,
    pub crop: ClipCrop,
    pub tracks: AudioMask,
    pub bitrate: u32,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            start_ms: 0,
            end_ms: 0,
            crop: ClipCrop::Original,
            tracks: AudioMask::ALL,
            bitrate: DEFAULT_BITRATE,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportReport {
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub bytes: u64,
}

/// Re-encode `src` into `dst` with the trim, the crop and the selected audio tracks. The output
/// carries a fresh clip metadata box (same id/title, new duration and a no-op edit).
pub fn export(
    src: &Path,
    dst: &Path,
    opts: &ExportOptions,
    meta: &ClipMeta,
) -> Result<ExportReport, MediaError> {
    mf_startup()?;
    let mut file = ClipFile::open(src, meta.fps)?;
    let info = file.info();
    let end_ms = if opts.end_ms == 0 || opts.end_ms > info.duration_ms {
        info.duration_ms
    } else {
        opts.end_ms
    };
    let start_ms = opts.start_ms.min(end_ms.saturating_sub(1));
    if end_ms.saturating_sub(start_ms) < 40 {
        return Err(MediaError::Bad("the selected range is empty".into()));
    }
    let (cw, ch) = crop_size(info.width, info.height, opts.crop);
    let fps = info.fps.max(1);
    let audio = if opts.tracks.any() && info.audio_tracks > 0 {
        let decoded = decode_audio(src, info.audio_tracks)?;
        decoded.mix(start_ms, end_ms, opts.tracks)
    } else {
        Vec::new()
    };

    let writer = unsafe {
        let w = wide(dst);
        MFCreateSinkWriterFromURL(PCWSTR(w.as_ptr()), None, None)
            .map_err(|e| err("MFCreateSinkWriterFromURL", e))?
    };
    let video_stream;
    let audio_stream;
    unsafe {
        let out = MFCreateMediaType().map_err(|e| err("MFCreateMediaType", e))?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| err("video major", e))?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
            .map_err(|e| err("video subtype", e))?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, opts.bitrate.max(200_000))
            .map_err(|e| err("video bitrate", e))?;
        out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| err("video interlace", e))?;
        out.SetUINT64(&MF_MT_FRAME_SIZE, pack2(cw, ch))
            .map_err(|e| err("video size", e))?;
        out.SetUINT64(&MF_MT_FRAME_RATE, pack2(fps, 1))
            .map_err(|e| err("video fps", e))?;
        out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack2(1, 1))
            .map_err(|e| err("video aspect", e))?;
        video_stream = writer
            .AddStream(&out)
            .map_err(|e| err("AddStream(video)", e))?;

        let inp = MFCreateMediaType().map_err(|e| err("MFCreateMediaType", e))?;
        inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| err("video major", e))?;
        inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|e| err("video subtype", e))?;
        inp.SetUINT32(&MF_MT_DEFAULT_STRIDE, cw * 4)
            .map_err(|e| err("video stride", e))?;
        inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| err("video interlace", e))?;
        inp.SetUINT64(&MF_MT_FRAME_SIZE, pack2(cw, ch))
            .map_err(|e| err("video size", e))?;
        inp.SetUINT64(&MF_MT_FRAME_RATE, pack2(fps, 1))
            .map_err(|e| err("video fps", e))?;
        inp.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack2(1, 1))
            .map_err(|e| err("video aspect", e))?;
        writer
            .SetInputMediaType(video_stream, &inp, None)
            .map_err(|e| err("SetInputMediaType(video)", e))?;

        audio_stream = if audio.is_empty() {
            None
        } else {
            let out = MFCreateMediaType().map_err(|e| err("MFCreateMediaType", e))?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .map_err(|e| err("audio major", e))?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
                .map_err(|e| err("audio subtype", e))?;
            out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                .map_err(|e| err("audio bits", e))?;
            out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_RATE)
                .map_err(|e| err("audio rate", e))?;
            out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS as u32)
                .map_err(|e| err("audio channels", e))?;
            out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)
                .map_err(|e| err("audio bytes/s", e))?;
            out.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)
                .map_err(|e| err("aac payload", e))?;
            let idx = writer
                .AddStream(&out)
                .map_err(|e| err("AddStream(audio)", e))?;

            let inp = MFCreateMediaType().map_err(|e| err("MFCreateMediaType", e))?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .map_err(|e| err("audio major", e))?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
                .map_err(|e| err("audio subtype", e))?;
            inp.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                .map_err(|e| err("audio bits", e))?;
            inp.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_RATE)
                .map_err(|e| err("audio rate", e))?;
            inp.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS as u32)
                .map_err(|e| err("audio channels", e))?;
            inp.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, (AUDIO_CHANNELS * 2) as u32)
                .map_err(|e| err("audio block", e))?;
            inp.SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                AUDIO_RATE * (AUDIO_CHANNELS * 2) as u32,
            )
            .map_err(|e| err("audio bytes/s", e))?;
            writer
                .SetInputMediaType(idx, &inp, None)
                .map_err(|e| err("SetInputMediaType(audio)", e))?;
            Some(idx)
        };
        writer.BeginWriting().map_err(|e| err("BeginWriting", e))?;
    }

    let frame_dur = (10_000_000f64 / fps as f64).round() as i64;
    let mut frames = 0u64;
    let mut rgb = Vec::new();
    let mut audio_at = 0usize;
    let mut audio_ts = 0i64;
    let audio_total = audio.len() / 2;
    let mut video_ts = 0i64;

    file.seek(start_ms)?;
    let result = (|| -> Result<u64, MediaError> {
        while let Some((frame, pts)) = file.next_frame()? {
            if pts < start_ms {
                continue;
            }
            if pts >= end_ms {
                break;
            }
            crop_rgba_to_rgb32(&frame.rgba, frame.width, frame.height, cw, ch, &mut rgb);
            unsafe {
                write_sample(&writer, video_stream, &rgb, video_ts, frame_dur)?;
            }
            video_ts += frame_dur;
            frames += 1;
            // Keep the audio a little ahead of the video so the muxer interleaves both streams.
            while audio_at < audio_total && audio_ts <= video_ts + 3_000_000 {
                let n = (audio_total - audio_at).min(AUDIO_RATE as usize / 100);
                let bytes: Vec<u8> = audio[audio_at * 2..(audio_at + n) * 2]
                    .iter()
                    .flat_map(|s| s.to_le_bytes())
                    .collect();
                unsafe {
                    if let Some(a) = audio_stream {
                        write_sample(
                            &writer,
                            a,
                            &bytes,
                            audio_ts,
                            n as i64 * 10_000_000 / AUDIO_RATE as i64,
                        )?;
                    }
                }
                audio_at += n;
                audio_ts += n as i64 * 10_000_000 / AUDIO_RATE as i64;
            }
        }
        if frames == 0 {
            return Err(MediaError::Bad("no frame in the selected range".into()));
        }
        while audio_at < audio_total {
            let n = (audio_total - audio_at).min(AUDIO_RATE as usize / 100);
            let bytes: Vec<u8> = audio[audio_at * 2..(audio_at + n) * 2]
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .collect();
            unsafe {
                if let Some(a) = audio_stream {
                    write_sample(
                        &writer,
                        a,
                        &bytes,
                        audio_ts,
                        n as i64 * 10_000_000 / AUDIO_RATE as i64,
                    )?;
                }
            }
            audio_at += n;
            audio_ts += n as i64 * 10_000_000 / AUDIO_RATE as i64;
        }
        Ok(frames)
    })();
    // Finalize even after a failed write so the sink can close the file handle.
    let finalized = unsafe { writer.Finalize() };
    drop(writer);
    let frames = result?;
    finalized.map_err(|e| err("Finalize", e))?;

    let duration_ms = frames * 1000 / fps as u64;
    let mut m = meta.clone();
    m.id = crate::clips::meta::new_id();
    m.created_at_ms = crate::clips::meta::now_ms();
    m.width = cw;
    m.height = ch;
    m.fps = fps;
    m.duration_ms = duration_ms;
    m.signals.clear();
    m.favorite = false;
    m.posted = false;
    m.edit = ClipEdit {
        start_ms: 0,
        end_ms: duration_ms,
        crop: ClipCrop::Original,
        mic_audio: opts.tracks.mic,
        voice_audio: opts.tracks.voice,
        app_audio: opts.tracks.app,
    };
    mp4::update_meta(dst, &m).map_err(|e| MediaError::Bad(format!("write metadata: {e}")))?;
    let bytes = std::fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
    Ok(ExportReport {
        width: cw,
        height: ch,
        duration_ms,
        bytes,
    })
}

unsafe fn write_sample(
    writer: &IMFSinkWriter,
    stream: u32,
    data: &[u8],
    ts: i64,
    dur: i64,
) -> Result<(), MediaError> {
    let buf =
        MFCreateMemoryBuffer(data.len() as u32).map_err(|e| err("MFCreateMemoryBuffer", e))?;
    let mut ptr: *mut u8 = ptr::null_mut();
    let mut max = 0u32;
    buf.Lock(&mut ptr, Some(&mut max), None)
        .map_err(|e| err("Lock(write)", e))?;
    ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    let _ = buf.Unlock();
    buf.SetCurrentLength(data.len() as u32)
        .map_err(|e| err("SetCurrentLength", e))?;
    let sample = MFCreateSample().map_err(|e| err("MFCreateSample", e))?;
    sample.AddBuffer(&buf).map_err(|e| err("AddBuffer", e))?;
    sample
        .SetSampleTime(ts)
        .map_err(|e| err("SetSampleTime", e))?;
    sample
        .SetSampleDuration(dur)
        .map_err(|e| err("SetSampleDuration", e))?;
    writer
        .WriteSample(stream, &sample)
        .map_err(|e| err("WriteSample", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clips::meta::{ClipMeta, ClipMethod};

    /// A 320x240 / 30 fps clip with one silent AAC track, encoded by Media Foundation itself.
    /// Returns false when this machine has no H.264 encoder (a headless server, for example).
    fn write_synthetic(path: &Path, seconds: u32) -> bool {
        let _com = ComInit::mta();
        if mf_startup().is_err() {
            return false;
        }
        let (w, h, fps) = (320u32, 240u32, 30u32);
        let Ok(writer) = (unsafe {
            let p = wide(path);
            MFCreateSinkWriterFromURL(PCWSTR(p.as_ptr()), None, None)
        }) else {
            return false;
        };
        let (vs, as_) = unsafe {
            let out = MFCreateMediaType().expect("video type");
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .expect("major");
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .expect("h264");
            out.SetUINT32(&MF_MT_AVG_BITRATE, 600_000).expect("bitrate");
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .expect("interlace");
            out.SetUINT64(&MF_MT_FRAME_SIZE, pack2(w, h)).expect("size");
            out.SetUINT64(&MF_MT_FRAME_RATE, pack2(fps, 1))
                .expect("fps");
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack2(1, 1))
                .expect("aspect");
            let vs = match writer.AddStream(&out) {
                Ok(v) => v,
                Err(_) => return false,
            };
            let inp = MFCreateMediaType().expect("input video type");
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .expect("major");
            inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .expect("rgb");
            inp.SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4).expect("stride");
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .expect("interlace");
            inp.SetUINT64(&MF_MT_FRAME_SIZE, pack2(w, h)).expect("size");
            inp.SetUINT64(&MF_MT_FRAME_RATE, pack2(fps, 1))
                .expect("fps");
            inp.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack2(1, 1))
                .expect("aspect");
            if writer.SetInputMediaType(vs, &inp, None).is_err() {
                return false;
            }
            let out = MFCreateMediaType().expect("audio type");
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .expect("major");
            out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
                .expect("aac");
            out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                .expect("bits");
            out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_RATE)
                .expect("rate");
            out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)
                .expect("channels");
            out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)
                .expect("bytes/s");
            out.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0).expect("payload");
            let as_ = match writer.AddStream(&out) {
                Ok(a) => a,
                Err(_) => return false,
            };
            let inp = MFCreateMediaType().expect("input audio type");
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .expect("major");
            inp.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
                .expect("pcm");
            inp.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                .expect("bits");
            inp.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_RATE)
                .expect("rate");
            inp.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)
                .expect("channels");
            inp.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)
                .expect("block");
            inp.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_RATE * 4)
                .expect("bytes/s");
            if writer.SetInputMediaType(as_, &inp, None).is_err() {
                return false;
            }
            writer.BeginWriting().expect("begin");
            (vs, as_)
        };
        let frame_dur = 10_000_000i64 / fps as i64;
        let frames = seconds * fps;
        let mut rgb = vec![0u8; (w * h * 4) as usize];
        let silent = vec![0u8; AUDIO_RATE as usize / 100 * 4];
        let mut audio_ts = 0i64;
        for n in 0..frames {
            for y in 0..h {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    rgb[i] = (x + n * 3) as u8;
                    rgb[i + 1] = y as u8;
                    rgb[i + 2] = n as u8;
                    rgb[i + 3] = 255;
                }
            }
            let ts = n as i64 * frame_dur;
            unsafe {
                write_sample(&writer, vs, &rgb, ts, frame_dur).expect("video sample");
            }
            while audio_ts <= ts + 1_000_000 {
                unsafe {
                    write_sample(
                        &writer,
                        as_,
                        &silent,
                        audio_ts,
                        480 * 10_000_000 / AUDIO_RATE as i64,
                    )
                    .expect("audio sample");
                }
                audio_ts += 480 * 10_000_000 / AUDIO_RATE as i64;
            }
        }
        unsafe {
            writer.Finalize().expect("finalize");
        }
        drop(writer);
        true
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("vox-media-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn rgba_conversion_handles_both_strides() {
        // Two rows, BGRA: top row red-ish, bottom row blue-ish.
        let top = [0u8, 0, 255, 0, 0, 0, 255, 0];
        let bottom = [255u8, 0, 0, 0, 255, 0, 0, 0];
        let mut src = Vec::new();
        src.extend_from_slice(&top);
        src.extend_from_slice(&bottom);
        let mut out = vec![0u8; 4 * 2 * 4];
        rgb32_to_rgba(&src, 8, 2, 2, &mut out);
        assert_eq!(&out[0..4], &[255, 0, 0, 255]);
        assert_eq!(&out[8..12], &[0, 0, 255, 255]);

        // Same bytes bottom-up: the first output row is the blue one.
        let mut flip = vec![0u8; 4 * 2 * 4];
        rgb32_to_rgba(&src, -8, 2, 2, &mut flip);
        assert_eq!(&flip[0..4], &[0, 0, 255, 255]);
        assert_eq!(&flip[8..12], &[255, 0, 0, 255]);
    }

    #[test]
    fn nv12_conversion_finds_the_chroma_after_the_padded_luma() {
        // 4x2 visible, stride 6, luma padded to 4 rows (as Media Foundation does for 1080p).
        // Visible luma is white (235) on top of a black padded area; chroma is neutral (128).
        let stride = 6usize;
        let padded_h = 4usize;
        let mut src = vec![128u8; stride * padded_h + stride * (padded_h / 2)];
        for y in 0..2 {
            for x in 0..4 {
                src[y * stride + x] = 235;
            }
        }
        for y in 2..padded_h {
            for x in 0..stride {
                src[y * stride + x] = 16;
            }
        }
        // A red chroma pair in the *real* chroma plane: the first visible pixel must pick it up
        // (proves the offset is `stride * padded_h`, not `stride * height`).
        let uv_start = stride * padded_h;
        src[0] = 81; // mid luma, so the colour is visible instead of saturating white
        src[uv_start] = 90; // U low
        src[uv_start + 1] = 240; // V high -> red

        let mut out = vec![0u8; 4 * 2 * 4];
        nv12_to_rgba(&src, stride as i32, 4, 2, 4, 2, false, &mut out);
        assert!((out[0] as i32 - 254).abs() <= 1, "red, got {}", out[0]);
        assert_eq!(out[1], 0, "no green");
        assert_eq!(out[2], 0, "no blue");
        assert_eq!(out[3], 255);

        // The same chroma with the HD matrix: red clamps higher and green picks up more.
        let mut hd = vec![0u8; 4 * 2 * 4];
        nv12_to_rgba(&src, stride as i32, 4, 2, 4, 2, true, &mut hd);
        assert!(hd[0] >= out[0], "BT.709 red {} vs BT.601 {}", hd[0], out[0]);
        assert!(
            hd[1] > out[1],
            "BT.709 green {} vs BT.601 {}",
            hd[1],
            out[1]
        );

        // Downscaled delivery: 4x2 -> 2x2 keeps the aspect and the pixels.
        let mut small = vec![0u8; 2 * 2 * 4];
        nv12_to_rgba(&src, stride as i32, 4, 2, 2, 2, false, &mut small);
        assert_eq!(small.len(), 2 * 2 * 4);
        assert_eq!(small[3], 255);
    }

    #[test]
    fn the_preview_size_keeps_the_aspect_and_never_upscales() {
        assert_eq!(preview_size(1920, 1080, Some(1280)), (1280, 720));
        assert_eq!(preview_size(1920, 1080, Some(880)), (880, 494));
        assert_eq!(preview_size(1920, 1080, None), (1920, 1080));
        assert_eq!(preview_size(1280, 720, Some(1920)), (1280, 720));
        assert_eq!(preview_size(1080, 1920, Some(1280)), (1080, 1920));
    }

    #[test]
    fn the_crop_is_centered_and_even() {
        // 10x6 RGBA marked with the x coordinate in the red channel.
        let (w, h) = (10u32, 6u32);
        let mut src = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                src[i] = x as u8;
                src[i + 3] = 255;
            }
        }
        let (cw, ch) = crop_size(w, h, ClipCrop::Portrait);
        assert_eq!((cw, ch), (2, 6));
        let mut out = Vec::new();
        crop_rgba_to_rgb32(&src, w, h, cw, ch, &mut out);
        assert_eq!(out.len(), (cw * ch * 4) as usize);
        // BGRA: red is the third byte.
        let first_red = out[2];
        assert_eq!(
            first_red,
            ((w - cw) / 2) as u8,
            "the crop starts at the centered column"
        );
    }

    #[test]
    fn the_mask_selects_tracks_and_missing_samples_are_silence() {
        let audio = ClipAudio {
            tracks: vec![
                vec![100, 100, 200, 200],
                vec![10, 10, 20, 20],
                vec![1, 1, 2, 2],
            ],
        };
        let all = audio.mix(0, 1, AudioMask::ALL);
        assert_eq!(all, vec![111, 111, 222, 222]);
        let mic = audio.mix(
            0,
            1,
            AudioMask {
                mic: true,
                voice: false,
                app: false,
            },
        );
        assert_eq!(mic, vec![100, 100, 200, 200]);
        // The second half of a shorter track is silence, not a stop.
        let short = ClipAudio {
            tracks: vec![vec![5, 5], vec![1, 1, 1, 1]],
        };
        assert_eq!(short.mix(0, 1, AudioMask::ALL), vec![6, 6, 1, 1]);
        // A single-track file ignores the mask.
        let single = ClipAudio {
            tracks: vec![vec![7, 7, 8, 8]],
        };
        assert_eq!(single.mix(0, 1, AudioMask::NONE), vec![7, 7, 8, 8]);
    }

    #[test]
    fn a_trim_maps_to_the_right_sample_window() {
        let audio = ClipAudio {
            tracks: vec![(0..96_000).map(|i| (i % 30_000) as i16).collect()],
        };
        let out = audio.mix(500, 750, AudioMask::ALL);
        assert_eq!(out.len(), 250 * 48 * 2);
        assert_eq!(
            out[0],
            (48_000 % 30_000) as i16,
            "the first sample is at 500 ms"
        );
    }

    #[test]
    fn three_hot_tracks_mix_within_i16_and_a_single_track_keeps_full_level() {
        // Game + mic + voice all hot: the old sum clipped at i16 into distortion.
        let hot = || vec![20_000i16; 4];
        let audio = ClipAudio {
            tracks: vec![hot(), hot(), hot()],
        };
        // 3 x 20 000 would be 60 000: the mix scales by 1/3 instead, and 60 000 / 3 is exact.
        assert_eq!(audio.mix(0, 1, AudioMask::ALL), vec![20_000, 20_000, 20_000, 20_000]);
        // Full-scale tracks too: the scaled sum still fits i16.
        let loud = ClipAudio {
            tracks: vec![vec![i16::MAX; 4], vec![i16::MAX; 4], vec![i16::MAX; 4]],
        };
        assert!(loud.mix(0, 1, AudioMask::ALL).iter().all(|&s| s == i16::MAX));
        // Negative hot sums scale the same way.
        let neg = ClipAudio {
            tracks: vec![vec![-20_000; 4], vec![-20_000; 4], vec![-20_000; 4]],
        };
        assert!(neg.mix(0, 1, AudioMask::ALL).iter().all(|&s| s == -20_000));
        // Two hot tracks: 1/2 headroom.
        let two = ClipAudio {
            tracks: vec![vec![20_000; 4], vec![20_000; 4]],
        };
        assert!(two.mix(0, 1, AudioMask::ALL).iter().all(|&s| s == 20_000));
        // A single track never scales: full level, whatever the mask.
        let single = ClipAudio {
            tracks: vec![vec![30_000, 30_000, -30_000, -30_000]],
        };
        assert_eq!(
            single.mix(0, 1, AudioMask::NONE),
            vec![30_000, 30_000, -30_000, -30_000]
        );
        // A quiet multi-track mix is untouched (no scaling below the i16 peak): 100+10+1 = 111.
        let quiet = ClipAudio {
            tracks: vec![vec![100; 4], vec![10; 4], vec![1; 4]],
        };
        assert_eq!(quiet.mix(0, 1, AudioMask::ALL), vec![111, 111, 111, 111]);
        // An empty track does not count against the headroom of the one that plays.
        let with_empty = ClipAudio {
            tracks: vec![vec![30_000; 4], Vec::new(), vec![]],
        };
        assert!(with_empty.mix(0, 1, AudioMask::ALL).iter().all(|&s| s == 30_000));
    }

    #[test]
    fn the_selection_headroom_is_what_both_the_slices_and_the_export_use() {
        // One level decision for the whole selection: the player's slices (mix_at with the
        // selection's scale) concatenate to exactly what the export produces (mix over the range),
        // so the preview and the exported file play at the same level and no slice steps.
        // 20 ms of 3 hot tracks (96 interleaved samples per ms → 1920 per track).
        let hot = || vec![20_000i16; 1920];
        let audio = ClipAudio { tracks: vec![hot(), hot(), hot()] };
        let scale = audio.headroom(0, 20, AudioMask::ALL);
        assert_eq!(scale, 3, "3 x 20 000 = 60 000 > i16 → the divisor is the tracks playing");
        let whole = audio.mix(0, 20, AudioMask::ALL);
        let mut sliced = audio.mix_at(0, 10, AudioMask::ALL, scale);
        sliced.extend(audio.mix_at(10, 20, AudioMask::ALL, scale));
        assert_eq!(sliced, whole, "slices with the selection scale == the export");
        assert!(whole.iter().all(|&s| s == 20_000), "60 000 / 3 = 20 000");
        // A quiet selection keeps full level (divisor 1): 3 x 100 = 300, inside i16.
        let quiet = || vec![100i16; 1920];
        let qa = ClipAudio { tracks: vec![quiet(), quiet(), quiet()] };
        assert_eq!(qa.headroom(0, 20, AudioMask::ALL), 1);
        assert_eq!(qa.mix(0, 20, AudioMask::ALL), vec![300; 1920]);
    }

    #[test]
    fn the_decoder_returns_frames_and_the_audio_track() {
        let dir = temp_dir("decode");
        let src = dir.join("src.mp4");
        if !write_synthetic(&src, 2) {
            eprintln!("no Media Foundation H.264 encoder here; skipping");
            return;
        }
        let mut file = ClipFile::open(&src, 30).expect("open");
        let info = file.info();
        assert_eq!((info.width, info.height), (320, 240));
        assert!(info.duration_ms >= 1800, "duration {}", info.duration_ms);
        assert_eq!(info.audio_tracks, 1);

        let audio = decode_audio(&src, info.audio_tracks).expect("audio");
        assert_eq!(audio.tracks.len(), 1);
        assert!(
            audio.tracks[0].len() >= 48_000 * 2,
            "decoded {} samples",
            audio.tracks[0].len()
        );

        let first = file
            .advance(0)
            .expect("first frame")
            .expect("a frame at t=0");
        assert_eq!((first.width, first.height), (320, 240));
        assert_eq!(first.rgba.len(), 320 * 240 * 4);
        let later = file
            .advance(1000)
            .expect("seek frame")
            .expect("a frame at t=1s");
        assert!(
            later.pts_ms <= 1000 && later.pts_ms > 900,
            "pts {}",
            later.pts_ms
        );

        file.seek(500).expect("seek");
        let back = file
            .advance(500)
            .expect("frame after seek")
            .expect("a frame near 500 ms");
        assert!(
            back.pts_ms <= 500 && back.pts_ms >= 300,
            "pts {}",
            back.pts_ms
        );
    }

    #[test]
    fn export_trims_crops_and_writes_a_clip() {
        let dir = temp_dir("export");
        let src = dir.join("src.mp4");
        if !write_synthetic(&src, 2) {
            eprintln!("no Media Foundation H.264 encoder here; skipping");
            return;
        }
        let src_meta = ClipMeta::new("Teste".into(), 320, 240, 30, 2000, ClipMethod::Manual);
        let dst = dir.join("dst.mp4");
        let opts = ExportOptions {
            start_ms: 500,
            end_ms: 1500,
            crop: ClipCrop::Portrait,
            tracks: AudioMask::ALL,
            bitrate: 800_000,
        };
        let report = export(&src, &dst, &opts, &src_meta).expect("export");
        let want = crop_size(320, 240, ClipCrop::Portrait);
        assert_eq!((report.width, report.height), want);
        assert!(
            (report.duration_ms as i64 - 1000).abs() <= 100,
            "duration {}",
            report.duration_ms
        );

        let probe = mp4::probe(&dst).expect("probe the exported file");
        assert_eq!((probe.width, probe.height), want);
        assert!(probe.tracks >= 2, "video + audio, got {}", probe.tracks);
        let meta = mp4::read_meta(&dst).expect("the exported file carries a clip");
        assert_eq!(meta.duration_ms, report.duration_ms);
        assert_eq!(meta.edit.end_ms, report.duration_ms);
        assert_eq!(
            meta.edit.crop,
            ClipCrop::Original,
            "the crop is baked into the pixels"
        );
        assert_eq!(meta.title, src_meta.title);

        // The export is itself playable: the editor can open what it wrote.
        let mut back = ClipFile::open(&dst, 30).expect("open the export");
        assert!(back.advance(0).expect("first frame").is_some());
        assert_eq!(back.info().audio_tracks, 1);
    }

    fn tone(hz: f64, frames: usize) -> Vec<i16> {
        let mut out = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (12_000.0
                * (2.0 * std::f64::consts::PI * hz * i as f64 / AUDIO_RATE as f64).sin())
                as i16;
            out.push(s);
            out.push(s);
        }
        out
    }

    /// Which of `candidates` is loudest in the first half second of `pcm`.
    fn dominant(pcm: &[i16], candidates: &[f64]) -> f64 {
        let mono: Vec<f64> = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .take(AUDIO_RATE as usize / 2)
            .map(|c| c[0] as f64)
            .collect();
        let mut best = (0.0, -1.0);
        for &hz in candidates {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, s) in mono.iter().enumerate() {
                let a = 2.0 * std::f64::consts::PI * hz * i as f64 / AUDIO_RATE as f64;
                re += s * a.cos();
                im -= s * a.sin();
            }
            let mag = re * re + im * im;
            if mag > best.1 {
                best = (hz, mag);
            }
        }
        best.0
    }

    /// The player addresses the decoded tracks as mic, voice and app, in the file's `trak` order.
    /// Media Foundation's MPEG-4 source hands the audio streams out backwards, so `decode_audio`
    /// reverses them; this pins that behaviour (the reason the game audio once played as the mic).
    #[test]
    fn the_three_audio_tracks_decode_in_file_order() {
        let _com = ComInit::mta();
        if mf_startup().is_err() {
            eprintln!("no Media Foundation here; skipping");
            return;
        }
        use crate::clips::aac;
        use crate::clips::mp4::{mux, AudioSample, AudioTrack, VideoConfig, VideoSample};

        let dir = temp_dir("track-order");
        let path = dir.join("three-tones.mp4");
        let frames = AUDIO_RATE as usize / 2; // half a second is plenty for the tone test
        let tones = [300.0, 900.0, 1_800.0];
        let mut configs = Vec::new();
        let mut encoded: Vec<Vec<(Vec<u8>, i64)>> = Vec::new();
        for hz in tones {
            let mut enc =
                aac::new_encoder(AUDIO_RATE, AUDIO_CHANNELS, 128_000).expect("AAC encoder");
            configs.push(enc.config());
            let pcm = tone(hz, frames);
            let mut out = Vec::new();
            for f in enc.encode(&pcm, 0).expect("encode") {
                out.push((f.data, f.ts_us));
            }
            for f in enc.finish().expect("flush") {
                out.push((f.data, f.ts_us));
            }
            encoded.push(out);
        }
        let samples: Vec<Vec<AudioSample<'_>>> = encoded
            .iter()
            .map(|v| {
                v.iter()
                    .map(|(d, ts)| AudioSample {
                        data: d,
                        ts_us: *ts,
                    })
                    .collect()
            })
            .collect();
        let tracks: Vec<AudioTrack<'_>> = configs
            .iter()
            .zip(samples.iter())
            .map(|(cfg, s)| AudioTrack { cfg, samples: s })
            .collect();
        // A real SPS/PPS so the muxer has an `avcC`; the decoder is never asked for video here.
        let sps = [
            0x67u8, 0x42, 0x00, 0x1e, 0x95, 0xa8, 0x14, 0x01, 0x6e, 0x9b, 0x80,
        ];
        let pps = [0x68u8, 0xce, 0x3c, 0x80];
        let idr = [0x65u8, 0x88, 0x84, 0x00, 0x21];
        let mut key = Vec::new();
        for n in [sps.as_slice(), pps.as_slice(), idr.as_slice()] {
            key.extend_from_slice(&[0, 0, 0, 1]);
            key.extend_from_slice(n);
        }
        let video: Vec<VideoSample<'_>> = (0..15)
            .map(|i| VideoSample {
                data: &key,
                keyframe: i == 0,
                ts_us: i as i64 * 1_000_000 / 30,
            })
            .collect();
        let meta = ClipMeta::new("Tom".into(), 320, 180, 30, 600, ClipMethod::Manual);
        let bytes = mux(
            VideoConfig {
                width: 320,
                height: 180,
                fps: 30,
            },
            &video,
            &tracks,
            &meta,
        )
        .expect("mux");
        std::fs::write(&path, bytes).expect("write");

        let audio = decode_audio(&path, 3).expect("decode");
        assert_eq!(audio.tracks.len(), 3);
        for (i, track) in audio.tracks.iter().enumerate() {
            let peak = track.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
            assert!(peak > 1_000, "track {i} is silent (peak {peak})");
            assert_eq!(
                dominant(track, &tones),
                tones[i],
                "track {i} is not the {}-Hz tone",
                tones[i]
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
