//! A small, defensive MP4 (ISO-BMFF) muxer for H.264 + up to three AAC tracks, plus the clip
//! metadata box.
//!
//! Only what a clip needs is written: `ftyp`, `moov` (one video track and the audio tracks),
//! `mdat`, and the metadata `uuid` box last. `moov` goes **before** `mdat` (fast start) so the
//! file can begin playing before it is fully read, and the trailing `uuid` can be rewritten by
//! truncating the file, which never touches a chunk offset.
//!
//! The muxer is fed access units exactly as the capture encoder emits them (Annex-B with
//! SPS/PPS in front of every IDR) and converts them to length-prefixed samples. Nothing here
//! trusts the input: box sizes and NAL lengths are checked, and a malformed file is refused
//! instead of panicking (the app builds with `panic = "abort"`).
//!
//! Audio tracks are kept separate (mic / voice / app) so the player and the editor can mix them
//! with individual toggles; each one is an independent AAC stream with its own `trak`.

use std::io;
use std::path::Path;

use super::meta::{ClipMeta, CLIP_BOX_ID};

#[derive(Debug, thiserror::Error)]
pub enum Mp4Error {
    #[error("mp4: {0}")]
    Io(#[from] io::Error),
    #[error("mp4: {0}")]
    Bad(String),
}

pub type Result<T> = std::result::Result<T, Mp4Error>;

fn bad<T>(why: impl Into<String>) -> Result<T> {
    Err(Mp4Error::Bad(why.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AacConfig {
    pub sample_rate: u32,
    pub channels: u16,
    /// AudioSpecificConfig from the encoder (2 bytes for AAC-LC 48 kHz stereo).
    pub asc: Vec<u8>,
    pub bitrate: u32,
}

/// One H.264 access unit (Annex-B).
pub struct VideoSample<'a> {
    pub data: &'a [u8],
    pub keyframe: bool,
    pub ts_us: i64,
}

/// One raw AAC frame (1024 samples).
pub struct AudioSample<'a> {
    pub data: &'a [u8],
    pub ts_us: i64,
}

/// One audio track: its codec configuration and samples on the same monotonic clock as video.
pub struct AudioTrack<'a> {
    pub cfg: &'a AacConfig,
    pub samples: &'a [AudioSample<'a>],
}

// ------------------------------------------------------------------ box writing

fn be32(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

fn be16(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}

/// `size` + type + payload.
fn mp4_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(8 + payload.len());
    v.extend_from_slice(&be32((8 + payload.len()) as u32));
    v.extend_from_slice(kind);
    v.extend_from_slice(payload);
    v
}

fn full_box(version_flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + payload.len());
    v.extend_from_slice(&version_flags.to_be_bytes());
    v.extend_from_slice(payload);
    v
}

const IDENTITY_MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

fn matrix() -> Vec<u8> {
    let mut v = Vec::with_capacity(36);
    for n in IDENTITY_MATRIX {
        v.extend_from_slice(&n.to_be_bytes());
    }
    v
}

// ------------------------------------------------------------------ NAL handling

/// Split Annex-B into NAL units (without start codes). Defensive: a trailing short NAL is kept.
fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut start: Option<usize> = None;
    while i + 2 < data.len() {
        let three = data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1;
        let four = i + 3 < data.len()
            && data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1;
        if four || three {
            if let Some(s) = start {
                let mut end = i;
                while end > s && data[end - 1] == 0 {
                    end -= 1;
                }
                if end > s {
                    out.push(&data[s..end]);
                }
            }
            i += if four { 4 } else { 3 };
            start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(s) = start {
        let mut end = data.len();
        while end > s && data[end - 1] == 0 {
            end -= 1;
        }
        if end > s {
            out.push(&data[s..end]);
        }
    }
    out
}

struct Avcc {
    sps: Vec<u8>,
    pps: Vec<u8>,
}

fn avcc_from_keyframe(data: &[u8]) -> Option<Avcc> {
    let mut sps = None;
    let mut pps = None;
    for n in nal_units(data) {
        match n.first().map(|b| b & 0x1f) {
            Some(7) if sps.is_none() => sps = Some(n.to_vec()),
            Some(8) if pps.is_none() => pps = Some(n.to_vec()),
            _ => {}
        }
    }
    match (sps, pps) {
        (Some(sps), Some(pps)) if sps.len() > 3 && !pps.is_empty() => Some(Avcc { sps, pps }),
        _ => None,
    }
}

fn avcc_box(a: &Avcc) -> Vec<u8> {
    let mut p = Vec::with_capacity(8 + a.sps.len() + a.pps.len());
    p.push(1);
    p.push(a.sps[1]);
    p.push(a.sps[2]);
    p.push(a.sps[3]);
    p.push(0xfc | 3); // 4-byte NAL lengths
    p.push(0xe0 | 1); // one SPS
    p.extend_from_slice(&be16(a.sps.len() as u16));
    p.extend_from_slice(&a.sps);
    p.push(1); // one PPS
    p.extend_from_slice(&be16(a.pps.len() as u16));
    p.extend_from_slice(&a.pps);
    mp4_box(b"avcC", &p)
}

fn to_avcc(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for n in nal_units(data) {
        // SPS/PPS live in avcC; the access unit delimiter carries no information.
        if matches!(n.first().map(|b| b & 0x1f), Some(7) | Some(8) | Some(9)) {
            continue;
        }
        if n.len() > u32::MAX as usize || n.is_empty() {
            continue;
        }
        out.extend_from_slice(&be32(n.len() as u32));
        out.extend_from_slice(n);
    }
    out
}

/// Ticks on `timescale` since `t0`, rounded to the nearest tick and never negative.
fn ticks(ts_us: i64, t0_us: i64, timescale: u32) -> u64 {
    let d = (ts_us - t0_us).max(0) as i128;
    ((d * timescale as i128 + 500_000) / 1_000_000).max(0) as u64
}

// ------------------------------------------------------------------ samples

struct VSample {
    data: Vec<u8>,
    key: bool,
    dts: u64,
}

struct ASample {
    data: Vec<u8>,
    dts: u64,
}

struct PreparedVideo {
    cfg: VideoConfig,
    avcc: Avcc,
    samples: Vec<VSample>,
    /// Duration of the last sample, in the 90 kHz timescale.
    fallback: u64,
}

struct PreparedAudio {
    cfg: AacConfig,
    samples: Vec<ASample>,
}

impl PreparedVideo {
    fn duration_ticks(&self) -> u64 {
        match self.samples.last() {
            Some(s) => s.dts + self.fallback,
            None => 0,
        }
    }
}

impl PreparedAudio {
    fn duration_ticks(&self) -> u64 {
        match self.samples.last() {
            Some(s) => s.dts + 1024,
            None => 0,
        }
    }
}

fn ms(ticks: u64, timescale: u32) -> u64 {
    ticks * 1000 / timescale.max(1) as u64
}

// ------------------------------------------------------------------ table boxes

/// Run-length `stts` from per-sample durations.
fn stts_box(deltas: &[u32]) -> Vec<u8> {
    let mut entries: Vec<(u32, u32)> = Vec::new();
    for &d in deltas {
        let d = d.max(1);
        match entries.last_mut() {
            Some((n, v)) if *v == d => *n += 1,
            _ => entries.push((1, d)),
        }
    }
    let mut p = Vec::with_capacity(4 + entries.len() * 8);
    p.extend_from_slice(&be32(entries.len() as u32));
    for (n, d) in entries {
        p.extend_from_slice(&be32(n));
        p.extend_from_slice(&be32(d));
    }
    mp4_box(b"stts", &full_box(0, &p))
}

fn sample_deltas(dts: &[u64], fallback: u64) -> Vec<u32> {
    let mut out = Vec::with_capacity(dts.len());
    for i in 0..dts.len() {
        let d = if i + 1 < dts.len() {
            dts[i + 1].saturating_sub(dts[i])
        } else {
            fallback
        };
        out.push(d.max(1).min(u32::MAX as u64) as u32);
    }
    out
}

fn stss_box(keys: &[bool]) -> Option<Vec<u8>> {
    if keys.iter().all(|k| *k) {
        return None;
    }
    let syncs: Vec<u32> = keys
        .iter()
        .enumerate()
        .filter(|(_, k)| **k)
        .map(|(i, _)| i as u32 + 1)
        .collect();
    if syncs.is_empty() {
        return None;
    }
    let mut p = Vec::with_capacity(4 + syncs.len() * 4);
    p.extend_from_slice(&be32(syncs.len() as u32));
    for s in syncs {
        p.extend_from_slice(&be32(s));
    }
    Some(mp4_box(b"stss", &full_box(0, &p)))
}

fn stsc_box() -> Vec<u8> {
    let mut p = Vec::with_capacity(16);
    p.extend_from_slice(&be32(1));
    p.extend_from_slice(&be32(1)); // first chunk
    p.extend_from_slice(&be32(1)); // samples per chunk
    p.extend_from_slice(&be32(1)); // sample description index
    mp4_box(b"stsc", &full_box(0, &p))
}

fn stsz_box(sizes: &[u32]) -> Vec<u8> {
    let mut p = Vec::with_capacity(8 + sizes.len() * 4);
    p.extend_from_slice(&be32(0));
    p.extend_from_slice(&be32(sizes.len() as u32));
    for s in sizes {
        p.extend_from_slice(&be32(*s));
    }
    mp4_box(b"stsz", &full_box(0, &p))
}

fn stco_box(offsets: &[u32]) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + offsets.len() * 4);
    p.extend_from_slice(&be32(offsets.len() as u32));
    for o in offsets {
        p.extend_from_slice(&be32(*o));
    }
    mp4_box(b"stco", &full_box(0, &p))
}

// ------------------------------------------------------------------ descriptor boxes

fn desc(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut groups = vec![(payload.len() & 0x7f) as u8];
    let mut l = payload.len() >> 7;
    while l > 0 {
        groups.push((l & 0x7f) as u8);
        l >>= 7;
    }
    groups.reverse();
    let n = groups.len();
    for g in groups.iter_mut().take(n.saturating_sub(1)) {
        *g |= 0x80;
    }
    let mut v = Vec::with_capacity(2 + groups.len() + payload.len());
    v.push(tag);
    v.extend_from_slice(&groups);
    v.extend_from_slice(payload);
    v
}

fn esds_box(a: &AacConfig) -> Vec<u8> {
    let mut dcd = Vec::new();
    dcd.push(0x40); // MPEG-4 AAC
    dcd.push(0x15); // audio stream
    dcd.extend_from_slice(&[0, 0, 0]); // buffer size DB (the field is 24 bits)
    dcd.extend_from_slice(&be32(a.bitrate.max(1)));
    dcd.extend_from_slice(&be32(a.bitrate.max(1)));
    dcd.extend_from_slice(&desc(0x05, &a.asc));
    let mut es = Vec::new();
    es.extend_from_slice(&be16(1)); // ES_ID
    es.push(0); // flags
    es.extend_from_slice(&desc(0x04, &dcd));
    es.extend_from_slice(&desc(0x06, &[0x02])); // SLConfig: MP4
    let mut p = Vec::new();
    p.extend_from_slice(&desc(0x03, &es));
    mp4_box(b"esds", &full_box(0, &p))
}

// ------------------------------------------------------------------ tracks

fn tkhd(track_id: u32, duration_ms: u64, width: u32, height: u32, volume: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(80);
    p.extend_from_slice(&0u32.to_be_bytes()); // creation
    p.extend_from_slice(&0u32.to_be_bytes()); // modification
    p.extend_from_slice(&be32(track_id));
    p.extend_from_slice(&be32(0)); // reserved
    p.extend_from_slice(&be32(duration_ms.min(u32::MAX as u64) as u32));
    p.extend_from_slice(&[0; 8]); // reserved
    p.extend_from_slice(&be16(0)); // layer
    p.extend_from_slice(&be16(0)); // alternate group
    p.extend_from_slice(&be16(volume));
    p.extend_from_slice(&be16(0)); // reserved
    p.extend_from_slice(&matrix());
    p.extend_from_slice(&be32(width << 16));
    p.extend_from_slice(&be32(height << 16));
    mp4_box(b"tkhd", &full_box(3, &p))
}

fn mdhd(timescale: u32, duration: u64) -> Vec<u8> {
    let mut p = Vec::with_capacity(20);
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&be32(timescale));
    p.extend_from_slice(&be32(duration.min(u32::MAX as u64) as u32));
    p.extend_from_slice(&be16(0x55c4)); // "und"
    p.extend_from_slice(&be16(0));
    mp4_box(b"mdhd", &full_box(0, &p))
}

fn hdlr(kind: &[u8; 4], name: &str) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(kind);
    p.extend_from_slice(&[0; 12]);
    p.extend_from_slice(name.as_bytes());
    p.push(0);
    mp4_box(b"hdlr", &full_box(0, &p))
}

fn dinf() -> Vec<u8> {
    let url = mp4_box(b"url ", &full_box(1, &[]));
    let mut dref = Vec::new();
    dref.extend_from_slice(&be32(1));
    dref.extend_from_slice(&url);
    mp4_box(b"dinf", &mp4_box(b"dref", &full_box(0, &dref)))
}

fn vmhd() -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&be16(0));
    p.extend_from_slice(&[0; 6]);
    mp4_box(b"vmhd", &full_box(1, &p))
}

fn smhd() -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&be16(0));
    p.extend_from_slice(&be16(0));
    mp4_box(b"smhd", &full_box(0, &p))
}

fn avc1(cfg: VideoConfig, avcc: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(78 + avcc.len());
    p.extend_from_slice(&[0; 6]);
    p.extend_from_slice(&be16(1)); // data reference index
    p.extend_from_slice(&[0; 16]);
    p.extend_from_slice(&be16(cfg.width.min(u16::MAX as u32) as u16));
    p.extend_from_slice(&be16(cfg.height.min(u16::MAX as u32) as u16));
    p.extend_from_slice(&be32(0x0048_0000));
    p.extend_from_slice(&be32(0x0048_0000));
    p.extend_from_slice(&be32(0));
    p.extend_from_slice(&be16(1)); // frame count
    let mut name = [0u8; 32];
    let label = b"KumaCord";
    name[0] = label.len() as u8;
    name[1..1 + label.len()].copy_from_slice(label);
    p.extend_from_slice(&name);
    p.extend_from_slice(&be16(0x0018));
    p.extend_from_slice(&be16(0xffff));
    p.extend_from_slice(avcc);
    mp4_box(b"avc1", &p)
}

fn mp4a(a: &AacConfig) -> Vec<u8> {
    let mut p = Vec::with_capacity(28 + 40);
    p.extend_from_slice(&[0; 6]);
    p.extend_from_slice(&be16(1));
    p.extend_from_slice(&[0; 8]);
    p.extend_from_slice(&be16(a.channels));
    p.extend_from_slice(&be16(16));
    p.extend_from_slice(&be16(0));
    p.extend_from_slice(&be16(0));
    p.extend_from_slice(&be32(a.sample_rate << 16));
    p.extend_from_slice(&esds_box(a));
    mp4_box(b"mp4a", &p)
}

fn stbl(
    stsd_payload: &[u8],
    deltas: &[u32],
    keys: Option<&[bool]>,
    sizes: &[u32],
    offsets: &[u32],
) -> Vec<u8> {
    let mut v = Vec::new();
    let mut stsd = Vec::new();
    stsd.extend_from_slice(&be32(1));
    stsd.extend_from_slice(stsd_payload);
    v.extend_from_slice(&mp4_box(b"stsd", &full_box(0, &stsd)));
    v.extend_from_slice(&stts_box(deltas));
    if let Some(keys) = keys {
        if let Some(s) = stss_box(keys) {
            v.extend_from_slice(&s);
        }
    }
    v.extend_from_slice(&stsc_box());
    v.extend_from_slice(&stsz_box(sizes));
    v.extend_from_slice(&stco_box(offsets));
    mp4_box(b"stbl", &v)
}

fn trak_video(v: &PreparedVideo, offsets: &[u32]) -> Vec<u8> {
    let sizes: Vec<u32> = v.samples.iter().map(|s| s.data.len() as u32).collect();
    let dts: Vec<u64> = v.samples.iter().map(|s| s.dts).collect();
    let keys: Vec<bool> = v.samples.iter().map(|s| s.key).collect();
    let deltas = sample_deltas(&dts, v.fallback);
    let mut minf = vmhd();
    minf.extend_from_slice(&dinf());
    minf.extend_from_slice(&stbl(
        &avc1(v.cfg, &avcc_box(&v.avcc)),
        &deltas,
        Some(&keys),
        &sizes,
        offsets,
    ));
    let timescale = 90_000u32;
    let mut mdia = mdhd(timescale, v.duration_ticks());
    mdia.extend_from_slice(&hdlr(b"vide", "VideoHandler"));
    mdia.extend_from_slice(&mp4_box(b"minf", &minf));
    let mut t = tkhd(
        1,
        ms(v.duration_ticks(), timescale),
        v.cfg.width,
        v.cfg.height,
        0,
    );
    t.extend_from_slice(&mp4_box(b"mdia", &mdia));
    mp4_box(b"trak", &t)
}

fn trak_audio(a: &PreparedAudio, track_id: u32, offsets: &[u32]) -> Vec<u8> {
    let sizes: Vec<u32> = a.samples.iter().map(|s| s.data.len() as u32).collect();
    let dts: Vec<u64> = a.samples.iter().map(|s| s.dts).collect();
    let deltas = sample_deltas(&dts, 1024);
    let mut minf = smhd();
    minf.extend_from_slice(&dinf());
    minf.extend_from_slice(&stbl(&mp4a(&a.cfg), &deltas, None, &sizes, offsets));
    let timescale = a.cfg.sample_rate.max(1);
    let mut mdia = mdhd(timescale, a.duration_ticks());
    mdia.extend_from_slice(&hdlr(b"soun", "SoundHandler"));
    mdia.extend_from_slice(&mp4_box(b"minf", &minf));
    let mut t = tkhd(track_id, ms(a.duration_ticks(), timescale), 0, 0, 0x0100);
    t.extend_from_slice(&mp4_box(b"mdia", &mdia));
    mp4_box(b"trak", &t)
}

fn moov(v: &PreparedVideo, audio: &[PreparedAudio], v_off: &[u32], a_off: &[Vec<u32>]) -> Vec<u8> {
    let dur_ms = v
        .duration_ticks()
        .checked_mul(1000)
        .map(|t| t / 90_000)
        .unwrap_or(0)
        .max(
            audio
                .iter()
                .map(|a| ms(a.duration_ticks(), a.cfg.sample_rate.max(1)))
                .max()
                .unwrap_or(0),
        );
    let mut p = Vec::new();
    p.extend_from_slice(&mp4_box(b"mvhd", &mvhd(dur_ms, 6)));
    p.extend_from_slice(&trak_video(v, v_off));
    for (i, a) in audio.iter().enumerate() {
        let off = a_off.get(i).map(|v| v.as_slice()).unwrap_or(&[]);
        p.extend_from_slice(&trak_audio(a, 2 + i as u32, off));
    }
    mp4_box(b"moov", &p)
}

fn mvhd(duration_ms: u64, next_id: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(100);
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&be32(1000)); // timescale
    p.extend_from_slice(&be32(duration_ms.min(u32::MAX as u64) as u32));
    p.extend_from_slice(&be32(0x0001_0000)); // rate 1.0
    p.extend_from_slice(&be16(0x0100)); // volume 1.0
    p.extend_from_slice(&be16(0));
    p.extend_from_slice(&[0; 8]);
    p.extend_from_slice(&matrix());
    p.extend_from_slice(&[0; 24]);
    p.extend_from_slice(&be32(next_id));
    full_box(0, &p)
}

// ------------------------------------------------------------------ writer

/// Mux one clip in memory. The returned bytes are a complete, fast-start MP4 with the metadata
/// box last.
pub fn mux(
    video_cfg: VideoConfig,
    video: &[VideoSample<'_>],
    audio: &[AudioTrack<'_>],
    meta: &ClipMeta,
) -> Result<Vec<u8>> {
    if video.is_empty() {
        return bad("no video samples");
    }
    if video_cfg.width == 0 || video_cfg.height == 0 {
        return bad("video has no size");
    }
    let first_key = video
        .iter()
        .position(|s| s.keyframe)
        .ok_or_else(|| Mp4Error::Bad("no keyframe".into()))?;
    let avcc = avcc_from_keyframe(video[first_key].data)
        .ok_or_else(|| Mp4Error::Bad("SPS/PPS missing from the keyframe".into()))?;
    let t0 = video[first_key].ts_us;

    let mut vs: Vec<VSample> = Vec::with_capacity(video.len() - first_key);
    for s in &video[first_key..] {
        let data = to_avcc(s.data);
        if data.is_empty() {
            continue;
        }
        vs.push(VSample {
            data,
            key: s.keyframe,
            dts: ticks(s.ts_us, t0, 90_000),
        });
    }
    if vs.is_empty() {
        return bad("no decodable video samples");
    }
    for i in 1..vs.len() {
        if vs[i].dts <= vs[i - 1].dts {
            vs[i].dts = vs[i - 1].dts + 1;
        }
    }

    let mut prepared: Vec<PreparedAudio> = Vec::new();
    for track in audio {
        if track.cfg.sample_rate == 0 || track.cfg.asc.is_empty() {
            return bad("audio track without a codec configuration");
        }
        let mut asm: Vec<ASample> = Vec::new();
        for a in track.samples {
            // Keep the frame that straddles the cut (its samples fill the first 21 ms).
            if a.data.is_empty() || a.ts_us + 21_334 <= t0 {
                continue;
            }
            asm.push(ASample {
                data: a.data.to_vec(),
                dts: ticks(a.ts_us, t0, track.cfg.sample_rate),
            });
        }
        for i in 1..asm.len() {
            if asm[i].dts <= asm[i - 1].dts {
                asm[i].dts = asm[i - 1].dts + 1024;
            }
        }
        if !asm.is_empty() {
            prepared.push(PreparedAudio {
                cfg: track.cfg.clone(),
                samples: asm,
            });
        }
    }

    let pv = PreparedVideo {
        cfg: video_cfg,
        avcc,
        samples: vs,
        fallback: (90_000 / video_cfg.fps.max(1) as u64).max(1),
    };

    // Pass 1: size of moov with zeroed offsets (its size does not depend on their values).
    let zero_v = vec![0u32; pv.samples.len()];
    let zero_a: Vec<Vec<u32>> = prepared
        .iter()
        .map(|a| vec![0u32; a.samples.len()])
        .collect();
    let moov_len = moov(&pv, &prepared, &zero_v, &zero_a).len();

    let mdat_payload: usize = pv.samples.iter().map(|s| s.data.len()).sum::<usize>()
        + prepared
            .iter()
            .flat_map(|a| a.samples.iter())
            .map(|s| s.data.len())
            .sum::<usize>();
    let ftyp = ftyp();
    let data_start = ftyp.len() + moov_len + 8;
    if data_start + mdat_payload > u32::MAX as usize {
        return bad("clip larger than 4 GiB");
    }
    let mut at = data_start;
    let mut v_off = Vec::with_capacity(pv.samples.len());
    for s in &pv.samples {
        v_off.push(at as u32);
        at += s.data.len();
    }
    let mut a_off: Vec<Vec<u32>> = Vec::with_capacity(prepared.len());
    for a in &prepared {
        let mut off = Vec::with_capacity(a.samples.len());
        for s in &a.samples {
            off.push(at as u32);
            at += s.data.len();
        }
        a_off.push(off);
    }
    let moov_bytes = moov(&pv, &prepared, &v_off, &a_off);
    if moov_bytes.len() != moov_len {
        return bad("moov size changed between passes");
    }

    let meta_box = uuid_box(&meta.to_json());
    let mut out = Vec::with_capacity(data_start + mdat_payload + meta_box.len());
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov_bytes);
    out.extend_from_slice(&be32((8 + mdat_payload) as u32));
    out.extend_from_slice(b"mdat");
    for s in &pv.samples {
        out.extend_from_slice(&s.data);
    }
    for a in &prepared {
        for s in &a.samples {
            out.extend_from_slice(&s.data);
        }
    }
    out.extend_from_slice(&meta_box);
    Ok(out)
}

fn ftyp() -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(b"isom");
    p.extend_from_slice(&be32(0x0000_0200));
    for b in [b"isom".as_slice(), b"iso2", b"avc1", b"mp41"] {
        p.extend_from_slice(b);
    }
    mp4_box(b"ftyp", &p)
}

fn uuid_box(json: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(16 + json.len());
    p.extend_from_slice(&CLIP_BOX_ID);
    p.extend_from_slice(json);
    mp4_box(b"uuid", &p)
}

// ------------------------------------------------------------------ reading

/// One top-level box: its offset, size and payload (after the 8-byte header).
struct TopBox<'a> {
    offset: usize,
    kind: [u8; 4],
    payload: &'a [u8],
}

fn walk(data: &[u8]) -> Result<Vec<TopBox<'_>>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 8 <= data.len() {
        let size = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
        let mut kind = [0u8; 4];
        kind.copy_from_slice(&data[i + 4..i + 8]);
        let (size, header) = match size {
            0 => (data.len() - i, 8usize),
            1 => {
                if i + 16 > data.len() {
                    return bad("truncated 64-bit box");
                }
                let mut b = [0u8; 8];
                b.copy_from_slice(&data[i + 8..i + 16]);
                (u64::from_be_bytes(b) as usize, 16usize)
            }
            n => (n, 8usize),
        };
        // `size` can be a 64-bit largesize: add it checked so a hostile value cannot wrap
        // past the bounds test (a 24-byte clip used to panic here with panic = "abort").
        let Some(end) = i.checked_add(size) else {
            return bad("box out of bounds");
        };
        if size < header || end > data.len() {
            return bad("box out of bounds");
        }
        out.push(TopBox {
            offset: i,
            kind,
            payload: &data[i + header..end],
        });
        i = end;
    }
    if i != data.len() {
        return bad("trailing bytes after the last box");
    }
    Ok(out)
}

/// Read the metadata box of a file. `None` when there is no box (an older/foreign file) or it is
/// not valid JSON.
pub fn read_meta(path: &Path) -> Option<ClipMeta> {
    let data = std::fs::read(path).ok()?;
    read_meta_bytes(&data)
}

pub fn read_meta_bytes(data: &[u8]) -> Option<ClipMeta> {
    let boxes = walk(data).ok()?;
    let b = boxes
        .iter()
        .rev()
        .find(|b| b.kind == *b"uuid" && b.payload.len() > 16 && b.payload[..16] == CLIP_BOX_ID)?;
    ClipMeta::from_json(&b.payload[16..])
}

/// Minimal information the library needs when a file has no metadata box.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Probe {
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    /// Number of `trak` boxes (1 video + N audio).
    pub tracks: u32,
}

pub fn probe(path: &Path) -> Option<Probe> {
    let data = std::fs::read(path).ok()?;
    probe_bytes(&data)
}

pub fn probe_bytes(data: &[u8]) -> Option<Probe> {
    let boxes = walk(data).ok()?;
    let moov = boxes.iter().find(|b| b.kind == *b"moov")?.payload;
    let subs = walk(moov).ok()?;
    let mut out = Probe::default();
    for b in &subs {
        match &b.kind {
            b"mvhd" => {
                // version/flags (4), creation (4), modification (4), timescale (4), duration (4)
                if b.payload.len() >= 20 && b.payload[0] == 0 {
                    let ts = u32::from_be_bytes([
                        b.payload[12],
                        b.payload[13],
                        b.payload[14],
                        b.payload[15],
                    ]);
                    let d = u32::from_be_bytes([
                        b.payload[16],
                        b.payload[17],
                        b.payload[18],
                        b.payload[19],
                    ]);
                    if ts > 0 {
                        out.duration_ms = d as u64 * 1000 / ts as u64;
                    }
                }
            }
            b"trak" => {
                out.tracks += 1;
                if let Ok(t) = walk(b.payload) {
                    for tb in t {
                        if tb.kind == *b"tkhd" && out.width == 0 && tb.payload.len() >= 84 {
                            let w = u32::from_be_bytes([
                                tb.payload[76],
                                tb.payload[77],
                                tb.payload[78],
                                tb.payload[79],
                            ]);
                            let h = u32::from_be_bytes([
                                tb.payload[80],
                                tb.payload[81],
                                tb.payload[82],
                                tb.payload[83],
                            ]);
                            out.width = w >> 16;
                            out.height = h >> 16;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some(out)
}

/// Rewrite the metadata box: truncate the trailing `uuid` (when present) and append the new one.
/// The rest of the file is copied byte for byte; chunk offsets never move.
pub fn update_meta(path: &Path, meta: &ClipMeta) -> Result<()> {
    let mut data = std::fs::read(path)?;
    update_meta_bytes(&mut data, meta)?;
    write_atomic(path, &data)
}

/// [`update_meta`] over an in-memory file (the recorder corrects the duration after muxing).
pub fn update_meta_bytes(data: &mut Vec<u8>, meta: &ClipMeta) -> Result<()> {
    let boxes = walk(data)?;
    let cut = match boxes.last() {
        Some(b) if b.kind == *b"uuid" && b.payload.len() > 16 && b.payload[..16] == CLIP_BOX_ID => {
            b.offset
        }
        Some(_) => data.len(),
        None => return bad("empty file"),
    };
    let json = meta.to_json();
    data.truncate(cut);
    data.reserve(64 + json.len());
    data.extend_from_slice(&uuid_box(&json));
    Ok(())
}

/// Copy the file without the trailing metadata box (the variant that may be uploaded).
pub fn strip_meta(src: &Path, dst: &Path) -> Result<()> {
    let data = std::fs::read(src)?;
    let boxes = walk(&data)?;
    let cut = match boxes.last() {
        Some(b) if b.kind == *b"uuid" && b.payload.len() > 16 && b.payload[..16] == CLIP_BOX_ID => {
            b.offset
        }
        _ => data.len(),
    };
    write_atomic(dst, &data[..cut])
}

/// Copy the file without the trailing metadata box, returning the bytes.
pub fn stripped_bytes(data: &[u8]) -> Result<Vec<u8>> {
    let boxes = walk(data)?;
    let cut = match boxes.last() {
        Some(b) if b.kind == *b"uuid" && b.payload.len() > 16 && b.payload[..16] == CLIP_BOX_ID => {
            b.offset
        }
        _ => data.len(),
    };
    Ok(data[..cut].to_vec())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clips::meta::{ClipMeta, ClipMethod};

    /// A tiny but structurally valid Annex-B IDR: SPS, PPS and one slice NAL with fake payload.
    fn fake_keyframe() -> Vec<u8> {
        let sps = [
            0x67u8, 0x42, 0x00, 0x1e, 0x95, 0xa8, 0x14, 0x01, 0x6e, 0x9b, 0x80,
        ];
        let pps = [0x68u8, 0xce, 0x3c, 0x80];
        let idr = [0x65u8, 0x88, 0x84, 0x00, 0x21];
        let mut v = Vec::new();
        for n in [sps.as_slice(), pps.as_slice(), idr.as_slice()] {
            v.extend_from_slice(&[0, 0, 0, 1]);
            v.extend_from_slice(n);
        }
        v
    }

    fn fake_p() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&[0, 0, 1]);
        v.extend_from_slice(&[0x41, 0x9a, 0x22, 0x33]);
        v
    }

    fn cfg() -> AacConfig {
        AacConfig {
            sample_rate: 48_000,
            channels: 2,
            asc: vec![0x11, 0x90],
            bitrate: 128_000,
        }
    }

    #[test]
    fn mux_produces_faststart_with_trailing_meta() {
        let key = fake_keyframe();
        let p = fake_p();
        let v = [
            VideoSample {
                data: &key,
                keyframe: true,
                ts_us: 1_000_000,
            },
            VideoSample {
                data: &p,
                keyframe: false,
                ts_us: 1_033_000,
            },
            VideoSample {
                data: &p,
                keyframe: false,
                ts_us: 1_066_000,
            },
        ];
        let a1 = [0x21u8, 0x10, 0x05, 0x60];
        let a2 = [0x21u8, 0x10, 0x05, 0x60];
        let s1 = [
            AudioSample {
                data: &a1,
                ts_us: 1_000_000,
            },
            AudioSample {
                data: &a1,
                ts_us: 1_021_333,
            },
        ];
        let s2 = [AudioSample {
            data: &a2,
            ts_us: 1_000_000,
        }];
        let cfg = cfg();
        let tracks = [
            AudioTrack {
                cfg: &cfg,
                samples: &s1,
            },
            AudioTrack {
                cfg: &cfg,
                samples: &s2,
            },
            AudioTrack {
                cfg: &cfg,
                samples: &[],
            },
        ];
        let meta = ClipMeta::new("Teste".into(), 640, 360, 30, 1000, ClipMethod::Manual);
        let bytes = mux(
            VideoConfig {
                width: 640,
                height: 360,
                fps: 30,
            },
            &v,
            &tracks,
            &meta,
        )
        .unwrap();
        let boxes = walk(&bytes).unwrap();
        let kinds: Vec<String> = boxes
            .iter()
            .map(|b| String::from_utf8_lossy(&b.kind).to_string())
            .collect();
        assert_eq!(kinds, vec!["ftyp", "moov", "mdat", "uuid"]);
        assert_eq!(read_meta_bytes(&bytes).unwrap(), meta);
        let probe = probe_bytes(&bytes).unwrap();
        assert_eq!(probe.width, 640);
        assert_eq!(probe.tracks, 3);
        let mdat_off = boxes[2].offset;
        assert!(boxes[2].offset > boxes[1].offset);

        // Every stco entry points inside the mdat payload.
        fn collect_stco(payload: &[u8], out: &mut Vec<u32>) {
            if let Ok(bs) = walk(payload) {
                for b in bs {
                    if b.kind == *b"stco" {
                        let n = u32::from_be_bytes([
                            b.payload[4],
                            b.payload[5],
                            b.payload[6],
                            b.payload[7],
                        ]) as usize;
                        for i in 0..n {
                            let o = 8 + i * 4;
                            out.push(u32::from_be_bytes([
                                b.payload[o],
                                b.payload[o + 1],
                                b.payload[o + 2],
                                b.payload[o + 3],
                            ]));
                        }
                    } else if matches!(&b.kind, b"stbl" | b"minf" | b"mdia" | b"trak") {
                        collect_stco(b.payload, out);
                    }
                }
            }
        }
        let mut offsets = Vec::new();
        collect_stco(boxes[1].payload, &mut offsets);
        assert_eq!(offsets.len(), 3 + 2 + 1);
        for o in offsets {
            assert!((o as usize) >= mdat_off + 8, "offset {o} outside mdat");
            assert!((o as usize) < bytes.len());
        }
    }

    #[test]
    fn meta_update_keeps_video_bytes() {
        let dir = std::env::temp_dir().join(format!("kuma-clips-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("a.mp4");
        let key = fake_keyframe();
        let v = [VideoSample {
            data: &key,
            keyframe: true,
            ts_us: 0,
        }];
        let meta = ClipMeta::new("A".into(), 320, 180, 30, 100, ClipMethod::Manual);
        let bytes = mux(
            VideoConfig {
                width: 320,
                height: 180,
                fps: 30,
            },
            &v,
            &[],
            &meta,
        )
        .unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let mut m2 = meta.clone();
        m2.favorite = true;
        update_meta(&path, &m2).unwrap();
        let after = std::fs::read(&path).unwrap();
        let cut = bytes.len() - (16 + meta.to_json().len() + 8);
        assert_eq!(&after[..cut], &bytes[..cut]);
        assert_eq!(read_meta(&path).unwrap(), m2);
        assert_eq!(stripped_bytes(&after).unwrap(), after[..cut].to_vec());
        let stripped = dir.join("b.mp4");
        strip_meta(&path, &stripped).unwrap();
        assert!(read_meta(&stripped).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn walker_refuses_truncated_and_out_of_bounds() {
        assert!(walk(&[0, 0, 0, 100, b'f', b't', b'y', b'p']).is_err());
        assert!(walk(&[0, 0, 0, 4, b'f', b't', b'y', b'p']).is_err());
        // A 24-byte clip: a `free` box followed by a largesize box whose size wraps around
        // when added to its offset (0xFFFFFFFFFFFFFFF8 + 8 == 0).
        let hostile = [
            0, 0, 0, 8, b'f', b'r', b'e', b'e', 0, 0, 0, 1, b'f', b'r', b'e', b'e', 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xf8,
        ];
        assert!(matches!(walk(&hostile), Err(Mp4Error::Bad(ref m)) if m == "box out of bounds"));
        assert!(read_meta_bytes(&hostile).is_none());
    }

    #[test]
    fn no_keyframe_is_refused() {
        let p = fake_p();
        let v = [VideoSample {
            data: &p,
            keyframe: false,
            ts_us: 0,
        }];
        let meta = ClipMeta::new("A".into(), 320, 180, 30, 100, ClipMethod::Manual);
        assert!(mux(
            VideoConfig {
                width: 320,
                height: 180,
                fps: 30
            },
            &v,
            &[],
            &meta
        )
        .is_err());
    }

    #[test]
    fn audio_before_the_cut_is_dropped() {
        let key = fake_keyframe();
        let v = [VideoSample {
            data: &key,
            keyframe: true,
            ts_us: 5_000_000,
        }];
        let a = [0u8, 1, 2, 3];
        let samples = [
            AudioSample {
                data: &a,
                ts_us: 1_000_000,
            },
            AudioSample {
                data: &a,
                ts_us: 5_000_000,
            },
        ];
        let cfg = cfg();
        let tracks = [AudioTrack {
            cfg: &cfg,
            samples: &samples,
        }];
        let meta = ClipMeta::new("A".into(), 320, 180, 30, 100, ClipMethod::Manual);
        let bytes = mux(
            VideoConfig {
                width: 320,
                height: 180,
                fps: 30,
            },
            &v,
            &tracks,
            &meta,
        )
        .unwrap();
        // mdat holds one video sample (IDR length-prefixed, 9 bytes) and one audio frame.
        let boxes = walk(&bytes).unwrap();
        let mdat_len = boxes[2].payload.len();
        assert_eq!(mdat_len, 9 + 4);
    }
}
