//! Clips: the rolling capture of the game screen and its three audio tracks, and the local
//! library that holds what was saved.
//!
//! [`service`] owns a [`vox_capture::clips::Recorder`], feeds it from the hardware encoder and
//! the audio devices, and exposes start/stop/save to the app. [`library`] reads the folder of
//! finished clips (each MP4 carries its own metadata box) and edits them. The muxer, the
//! metadata box and the thumbnails live in `vox-capture` and are UI-free.

pub mod autoclip;
pub mod events;
pub mod index;
pub mod library;
pub mod service;

pub use autoclip::{AutoClipper, Highlight};
pub use events::{
    Game, GameEvent, GameEventsConfig, GameEventsRuntime, IntegrationStatus, POST_ROLL_MS,
};
pub use index::Index;
pub use library::{Library, LibraryEntry, LibraryError, PrunePolicy, PruneScope};
pub use service::{ClipEvent, ClipTarget, ClipsConfig, ClipsService, ClipsStats, StartError};
pub use vox_capture::clips::{AudioTrackKind, ClipMethod, SaveError, SavedClip};
