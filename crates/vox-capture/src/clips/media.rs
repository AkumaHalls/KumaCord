//! Playback, editing and export of a clip (Windows: Media Foundation).
//!
//! The recorder writes H.264 + three AAC tracks; this module reads that file back without a
//! player window of its own:
//!
//! - [`ClipFile`] decodes video to RGBA (the UI uploads it as a texture) and the three audio
//!   tracks to PCM, with seek; the app owns the clock, the mixing of the selected tracks and the
//!   output device.
//! - [`export`] re-encodes the file with the trim range, the crop and the selected audio tracks.
//!   The output is a normal clip: the metadata box is appended last exactly as the recorder does.
//!
//! macOS keeps the capture and the library; playback there stays with the system player (the
//! caller checks [`SUPPORTED`] before opening the editor).

use std::path::Path;

use crate::clips::meta::ClipCrop;

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::{
    decode_audio, export, AudioMask, ClipAudio, ClipFile, ExportOptions, ExportReport, MediaError,
    VideoFrame,
};

/// Whether this build can decode and edit clips itself. macOS and Linux: no (the UI opens the
/// file with the system player instead).
pub const SUPPORTED: bool = cfg!(windows);

/// What the file says about itself: enough for the editor to lay out the timeline before the
/// first frame arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaInfo {
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub fps: u32,
    /// Audio tracks after the video one (our recorder writes 3: mic, voice, app).
    pub audio_tracks: u8,
}

impl MediaInfo {
    /// Reads the container boxes (fast: no decoding). `fps` comes from the clip's metadata, which
    /// the container does not store in a single box we parse.
    pub fn open(path: &Path, fps: u32) -> Option<Self> {
        let probe = crate::clips::mp4::probe(path)?;
        Some(Self {
            width: probe.width,
            height: probe.height,
            duration_ms: probe.duration_ms,
            fps: if fps == 0 { 30 } else { fps },
            audio_tracks: probe.tracks.saturating_sub(1).min(3) as u8,
        })
    }

    /// The cropped picture the editor shows and exports.
    pub fn cropped(&self, crop: ClipCrop) -> (u32, u32) {
        crop_size(self.width, self.height, crop)
    }
}

/// The center crop for `crop`, rounded to even sides (the encoders require it).
pub fn crop_size(width: u32, height: u32, crop: ClipCrop) -> (u32, u32) {
    let (w, h) = (width.max(1), height.max(1));
    let target = match crop {
        ClipCrop::Original => return (w & !1, h & !1),
        ClipCrop::Portrait => 9.0 / 16.0,
        ClipCrop::Landscape => 16.0 / 9.0,
    };
    let aspect = w as f64 / h as f64;
    if (aspect - target).abs() < 0.01 {
        return (w & !1, h & !1);
    }
    if aspect > target {
        // Wider than the target: crop the sides.
        let cw = (h as f64 * target).round() as u32;
        ((cw.max(2) & !1), h & !1)
    } else {
        // Taller than the target: crop the top and bottom.
        let ch = (w as f64 / target).round() as u32;
        (w & !1, (ch.max(2) & !1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_original_keeps_the_frame_and_the_crops_are_centered_even_sizes() {
        assert_eq!(crop_size(1920, 1080, ClipCrop::Original), (1920, 1080));
        assert_eq!(crop_size(1921, 1081, ClipCrop::Original), (1920, 1080));
        // 16:9 source cropped to 9:16: keep the full height, take a centered column.
        assert_eq!(crop_size(1920, 1080, ClipCrop::Portrait), (608, 1080));
        // A square source to 16:9: crop the top and bottom.
        assert_eq!(crop_size(1080, 1080, ClipCrop::Landscape), (1080, 608));
        // Already the right ratio: unchanged.
        assert_eq!(crop_size(1080, 1920, ClipCrop::Portrait), (1080, 1920));
    }
}
