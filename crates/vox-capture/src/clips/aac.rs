//! AAC-LC encoding for the clip audio tracks.
//!
//! The muxer needs raw AAC frames plus the AudioSpecificConfig; both come from the platform
//! encoder. Windows uses the Media Foundation AAC MFT (the same API family the H.264 encoder
//! already uses); other hosts get a clear error until their backend lands (macOS:
//! AudioToolbox).
//!
//! The encoder is fed interleaved 16-bit PCM at 48 kHz and is independent of the muxer, so the
//! recorder tests run with [`TestEncoder`] and never touch Media Foundation.

use super::mp4::AacConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AacFrame {
    pub data: Vec<u8>,
    pub ts_us: i64,
}

pub trait AacEncoder: Send {
    fn config(&self) -> AacConfig;
    /// Encode interleaved stereo PCM starting at `ts_us` (monotonic clock of the recorder).
    fn encode(&mut self, pcm: &[i16], ts_us: i64) -> Result<Vec<AacFrame>, String>;
    /// Flush the frames still buffered inside the encoder.
    fn finish(&mut self) -> Result<Vec<AacFrame>, String> {
        Ok(Vec::new())
    }
}

#[cfg(windows)]
#[path = "aac_win.rs"]
mod win;

pub fn new_encoder(
    sample_rate: u32,
    channels: u16,
    bitrate: u32,
) -> Result<Box<dyn AacEncoder>, String> {
    #[cfg(windows)]
    {
        Ok(Box::new(win::MfAac::new(sample_rate, channels, bitrate)?))
    }
    #[cfg(not(windows))]
    {
        let _ = (sample_rate, channels, bitrate);
        Err("AAC encoder not available on this platform yet".into())
    }
}

/// Test encoder: splits the PCM into 1024-sample frames without compressing. The muxer does not
/// interpret AAC payloads, so the resulting file is structurally valid for every test that does
/// not decode audio.
#[cfg(test)]
pub struct TestEncoder {
    cfg: AacConfig,
    seq: u64,
}

#[cfg(test)]
impl TestEncoder {
    pub fn new() -> Self {
        Self {
            cfg: AacConfig {
                sample_rate: 48_000,
                channels: 2,
                asc: vec![0x11, 0x90],
                bitrate: 128_000,
            },
            seq: 0,
        }
    }
}

#[cfg(test)]
impl Default for TestEncoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
impl AacEncoder for TestEncoder {
    fn config(&self) -> AacConfig {
        self.cfg.clone()
    }

    fn encode(&mut self, pcm: &[i16], ts_us: i64) -> Result<Vec<AacFrame>, String> {
        let frames = pcm.len() / 2;
        let mut out = Vec::new();
        let mut at = 0usize;
        while at < frames {
            let n = (frames - at).min(1024);
            // One byte per sample keeps the payload small; only the framing matters here.
            let data: Vec<u8> = (0..n).map(|i| (self.seq as usize + i) as u8).collect();
            self.seq += 1;
            out.push(AacFrame {
                data,
                ts_us: ts_us + (at as i64) * 1_000_000 / 48_000,
            });
            at += n;
        }
        Ok(out)
    }
}
