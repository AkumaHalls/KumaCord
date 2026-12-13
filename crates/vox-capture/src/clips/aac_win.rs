//! Media Foundation AAC-LC encoder (Windows).
//!
//! A synchronous MFT: PCM 16-bit in, raw AAC access units out. The `AudioSpecificConfig` for
//! the `esds` box is read back from the negotiated output type (`MF_MT_USER_DATA` = a 12-byte
//! `HEAACWAVEINFO` followed by the ASC).
//!
//! The transform is used from the single thread that owns the [`MfAac`]; Media Foundation MFTs
//! are free-threaded once COM is in the MTA, and the recorder never shares the encoder.

use std::mem::ManuallyDrop;
use std::sync::OnceLock;

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

use super::{AacEncoder, AacFrame};
use crate::clips::mp4::AacConfig;

/// PCM frames per `ProcessInput` (100 ms): fewer allocations than per-frame feeding, and the
/// MFT buffers internally anyway.
const FEED_FRAMES: usize = 4_800;

/// `MFStartup` once per process, never shut down (same reasoning as the capture encoders).
fn mf_startup() -> Result<(), String> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    STARTED
        .get_or_init(|| unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(|e| format!("MFStartup: {e}"))
        })
        .clone()
}

fn hr(what: &str, e: windows::core::Error) -> String {
    format!("{what}: hr=0x{:08X} {}", e.code().0 as u32, e.message())
}

pub struct MfAac {
    transform: IMFTransform,
    cfg: AacConfig,
    out_cb: u32,
    finished: bool,
}

// SAFETY: one thread at a time owns the encoder; the MFT itself is free-threaded in the MTA.
unsafe impl Send for MfAac {}

impl MfAac {
    pub fn new(sample_rate: u32, channels: u16, bitrate: u32) -> Result<Self, String> {
        mf_startup()?;
        let _com = crate::win::ComInit::mta();
        unsafe {
            let in_t = MFCreateMediaType().map_err(|e| hr("MFCreateMediaType", e))?;
            in_t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .map_err(|e| hr("major", e))?;
            in_t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
                .map_err(|e| hr("subtype", e))?;
            in_t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)
                .map_err(|e| hr("channels", e))?;
            in_t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)
                .map_err(|e| hr("sample rate", e))?;
            in_t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                .map_err(|e| hr("bits", e))?;
            in_t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels as u32 * 2)
                .map_err(|e| hr("block align", e))?;
            in_t.SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                sample_rate * channels as u32 * 2,
            )
            .map_err(|e| hr("avg bytes", e))?;

            let in_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Audio,
                guidSubtype: MFAudioFormat_PCM,
            };
            let out_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Audio,
                guidSubtype: MFAudioFormat_AAC,
            };
            let flags = MFT_ENUM_FLAG(
                MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_LOCALMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0,
            );
            let mut arr: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut n = 0u32;
            let r = MFTEnumEx(
                MFT_CATEGORY_AUDIO_ENCODER,
                flags,
                Some(&in_info),
                Some(&out_info),
                &mut arr,
                &mut n,
            );
            if r.is_err() || n == 0 {
                if !arr.is_null() {
                    CoTaskMemFree(Some(arr as *const _));
                    arr = std::ptr::null_mut();
                    n = 0;
                }
                MFTEnumEx(
                    MFT_CATEGORY_AUDIO_ENCODER,
                    flags,
                    Some(&in_info),
                    None,
                    &mut arr,
                    &mut n,
                )
                .map_err(|e| hr("MFTEnumEx(AAC)", e))?;
            }
            if n == 0 || arr.is_null() {
                return Err("no AAC encoder MFT on this system".into());
            }
            let activate = (*arr).take().ok_or("AAC encoder activation is null")?;
            CoTaskMemFree(Some(arr as *const _));
            let transform: IMFTransform = activate
                .ActivateObject()
                .map_err(|e| hr("ActivateObject", e))?;

            transform
                .SetInputType(0, &in_t, 0)
                .map_err(|e| hr("SetInputType(PCM)", e))?;

            // Prefer raw AAC (payload type 0) with the LC profile, as MP4 expects.
            let mut chosen = None;
            for i in 0.. {
                let Ok(t) = transform.GetOutputAvailableType(0, i) else {
                    break;
                };
                if t.GetGUID(&MF_MT_SUBTYPE).ok() != Some(MFAudioFormat_AAC) {
                    continue;
                }
                let _ = t.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0);
                let _ = t.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29);
                if bitrate > 0 {
                    let _ = t.SetUINT32(&MF_MT_AVG_BITRATE, bitrate);
                }
                if transform.SetOutputType(0, &t, 0).is_ok() {
                    chosen = Some(t);
                    break;
                }
            }
            let chosen =
                chosen.ok_or_else(|| "the AAC encoder refused every output type".to_string())?;

            let blob_len = chosen.GetBlobSize(&MF_MT_USER_DATA).unwrap_or(0) as usize;
            let mut blob = vec![0u8; blob_len];
            if blob_len > 0 {
                chosen
                    .GetBlob(&MF_MT_USER_DATA, &mut blob, None)
                    .map_err(|e| hr("MF_MT_USER_DATA", e))?;
            }
            let asc = if blob.len() > 12 {
                blob[12..].to_vec()
            } else {
                blob.clone()
            };
            if asc.is_empty() || asc.len() > 64 {
                return Err("the AAC encoder did not expose an AudioSpecificConfig".into());
            }
            let real_rate = chosen
                .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                .unwrap_or(sample_rate);
            let real_ch = chosen
                .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
                .unwrap_or(channels as u32);
            let real_bitrate = chosen
                .GetUINT32(&MF_MT_AVG_BITRATE)
                .unwrap_or(bitrate.max(96_000));

            let info = transform
                .GetOutputStreamInfo(0)
                .map_err(|e| hr("GetOutputStreamInfo", e))?;
            let out_cb = info.cbSize.max(4_096);

            transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)
                .map_err(|e| hr("FLUSH", e))?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| hr("BEGIN_STREAMING", e))?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| hr("START_OF_STREAM", e))?;

            Ok(Self {
                transform,
                cfg: AacConfig {
                    sample_rate: real_rate,
                    channels: real_ch.min(u16::MAX as u32) as u16,
                    asc,
                    bitrate: real_bitrate,
                },
                out_cb,
                finished: false,
            })
        }
    }

    fn feed(&mut self, pcm: &[i16], ts_us: i64, frames: usize) -> Result<Vec<AacFrame>, String> {
        unsafe {
            let bytes = frames * 2 * std::mem::size_of::<i16>();
            let buffer =
                MFCreateMemoryBuffer(bytes as u32).map_err(|e| hr("MFCreateMemoryBuffer", e))?;
            let mut ptr = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .map_err(|e| hr("Lock(input)", e))?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr() as *const u8, ptr, bytes);
            let _ = buffer.Unlock();
            buffer
                .SetCurrentLength(bytes as u32)
                .map_err(|e| hr("SetCurrentLength", e))?;

            let sample = MFCreateSample().map_err(|e| hr("MFCreateSample", e))?;
            sample.AddBuffer(&buffer).map_err(|e| hr("AddBuffer", e))?;
            sample
                .SetSampleTime(ts_us * 10)
                .map_err(|e| hr("SetSampleTime", e))?;
            sample
                .SetSampleDuration(
                    (frames as i64 * 10_000_000) / self.cfg.sample_rate.max(1) as i64,
                )
                .map_err(|e| hr("SetSampleDuration", e))?;

            let mut r = self.transform.ProcessInput(0, &sample, 0);
            if let Err(e) = &r {
                if e.code() == MF_E_NOTACCEPTING {
                    let _ = self.drain();
                    r = self.transform.ProcessInput(0, &sample, 0);
                }
            }
            r.map_err(|e| hr("ProcessInput", e))?;
        }
        self.drain()
    }

    fn drain(&mut self) -> Result<Vec<AacFrame>, String> {
        let mut out = Vec::new();
        loop {
            unsafe {
                let sample = MFCreateSample().map_err(|e| hr("MFCreateSample", e))?;
                let b =
                    MFCreateMemoryBuffer(self.out_cb).map_err(|e| hr("MFCreateMemoryBuffer", e))?;
                sample.AddBuffer(&b).map_err(|e| hr("AddBuffer", e))?;
                let mut db = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(Some(sample)),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                let r = self.transform.ProcessOutput(0, &mut db, &mut status);
                let sample = ManuallyDrop::take(&mut db[0].pSample);
                drop(ManuallyDrop::take(&mut db[0].pEvents));
                match r {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(e) => return Err(hr("ProcessOutput", e)),
                }
                let Some(sample) = sample else { continue };
                let ts = sample.GetSampleTime().unwrap_or(0);
                let mb = sample
                    .ConvertToContiguousBuffer()
                    .map_err(|e| hr("ContiguousBuffer", e))?;
                let mut ptr = std::ptr::null_mut();
                let mut len = 0u32;
                mb.Lock(&mut ptr, None, Some(&mut len))
                    .map_err(|e| hr("Lock(output)", e))?;
                let data = std::slice::from_raw_parts(ptr as *const u8, len as usize).to_vec();
                let _ = mb.Unlock();
                if !data.is_empty() {
                    out.push(AacFrame {
                        data,
                        ts_us: ts / 10,
                    });
                }
            }
        }
        Ok(out)
    }
}

impl AacEncoder for MfAac {
    fn config(&self) -> AacConfig {
        self.cfg.clone()
    }

    fn encode(&mut self, pcm: &[i16], ts_us: i64) -> Result<Vec<AacFrame>, String> {
        let frames = pcm.len() / self.cfg.channels.max(1) as usize;
        let mut out = Vec::new();
        let mut at = 0usize;
        while at < frames {
            let n = (frames - at).min(FEED_FRAMES);
            let start = at * self.cfg.channels as usize;
            let end = start + n * self.cfg.channels as usize;
            let ts = ts_us + (at as i64) * 1_000_000 / self.cfg.sample_rate.max(1) as i64;
            out.extend(self.feed(&pcm[start..end], ts, n)?);
            at += n;
        }
        Ok(out)
    }

    fn finish(&mut self) -> Result<Vec<AacFrame>, String> {
        if self.finished {
            return Ok(Vec::new());
        }
        self.finished = true;
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
        self.drain()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real Media Foundation round trip: 1 s of 48 kHz stereo silence must produce raw AAC
    /// frames and an AudioSpecificConfig. Skipped (not failed) on systems without the MFT.
    #[test]
    fn encodes_one_second_of_silence() {
        let mut enc = match MfAac::new(48_000, 2, 128_000) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("AAC MFT unavailable: {e}");
                return;
            }
        };
        let cfg = enc.config();
        assert_eq!(cfg.sample_rate, 48_000);
        assert_eq!(cfg.channels, 2);
        assert!(!cfg.asc.is_empty(), "no AudioSpecificConfig");
        let pcm = vec![0i16; 48_000 * 2];
        let frames = enc.encode(&pcm, 1_000_000).expect("encode");
        let tail = enc.finish().expect("finish");
        let total: usize = frames.iter().chain(tail.iter()).map(|f| f.data.len()).sum();
        assert!(!frames.is_empty(), "no AAC frames");
        assert!(total > 4_000, "payload too small: {total} bytes");
        let first = frames.first().unwrap().ts_us;
        let last = frames.iter().chain(tail.iter()).last().unwrap().ts_us;
        assert!(
            last > first,
            "timestamps did not advance: {first} -> {last}"
        );
        assert!(frames.iter().all(|f| !f.data.is_empty()));
    }
}
