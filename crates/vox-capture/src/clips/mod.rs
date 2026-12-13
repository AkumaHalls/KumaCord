//! Clips: a rolling screen buffer saved as a self-describing MP4.
//!
//! The pieces are deliberately UI-free and testable without a GPU:
//! - [`mp4`] — a small ISO-BMFF muxer (H.264 + AAC) and the metadata reader/updater;
//! - [`meta`] — the JSON stored in the file's `uuid` box;
//! - [`thumb`] — NV12 to JPEG for the gallery card;
//! - [`aac`] — raw AAC frames + AudioSpecificConfig (Media Foundation on Windows);
//! - [`recorder`] — the encoded ring buffer and the save path (video + 3 audio tracks);
//! - [`media`] — the player's decoder and the editor's "save as" (Media Foundation).
//!
//! The metadata box is always the **last** top-level box, so updating it (or removing it
//! before a share upload) never moves a chunk offset: it is a truncate plus an append.
//!
//! Audio track order is a file contract: `trak` 2 = microphone, 3 = voice/soundboard mix,
//! 4 = application audio.

pub mod aac;
pub mod media;
pub mod meta;
pub mod mp4;
pub mod recorder;
pub mod thumb;

pub use aac::{AacEncoder, AacFrame};
pub use media::MediaInfo;
#[cfg(windows)]
pub use media::VideoFrame;
pub use meta::{ClipCrop, ClipEdit, ClipMeta, ClipMethod, ClipSignal, SignalKind};
pub use mp4::{AacConfig, AudioSample, AudioTrack, Mp4Error, VideoConfig, VideoSample};
pub use recorder::{AudioTrackKind, Recorder, RecorderConfig, SaveError, SavedClip};
