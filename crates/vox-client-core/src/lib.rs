//! UI-agnostic client core. The future desktop UI is a thin shell over this crate.
//! Implemented by the client-core agent; see docs/PLANO.md.
//!
//! - [`hub`]: HTTP API + reconnecting event WebSocket (`vox-proto`).
//! - [`images`]: compression of chat images before they are sent.
//! - [`voice`]: LiveKit room = voice channel; mic publish, playback mixer, mute/deafen,
//!   active speakers, Go Live publish/watch entry points.
//! - [`golive`]: screen/window share publishing (vox-capture or test sources) and the viewer.
//! - [`stats`]: periodic per-stream and process CPU/RAM statistics.
//! - [`token`]: local LiveKit token minting for direct (hub-less) testing.

pub mod audio;
pub mod clips;
pub mod crypto;
pub mod golive;
pub mod hub;
pub mod images;
pub mod soundboard;
pub mod stats;
pub mod testmode;
pub mod token;
pub mod voice;

pub use golive::{ShareOptions, ShareSnapshots, ShareSource};
pub use clips::{ClipEvent, ClipTarget, ClipsConfig, ClipsService, ClipsStats, StartError};
pub use hub::{HubClient, HubEvent, HubSender};
pub use audio::{AlertKind, GateConfig, GateMode, MicTap, MicTest, MicTestConfig, NoiseControl, NoiseLevel, UiPlayer, UserAudio, VoiceEffect, VoiceFxConfig, VoiceGate};
pub use voice::{JoinError, JoinReport, JoinStep, VoiceConfig, VoiceEvent, VoiceSession, WatchLimit, MAX_WATCHED};

/// rustls 0.23 will not choose between its two compiled-in providers by itself: LiveKit's own
/// reqwest brings AWS-LC, while the hub, the event WebSocket and the E2EE module use ring. The
/// stack standardizes on ring (the hub already does), so every process that speaks TLS — the app,
/// the CLI, the hub — installs this provider once, before the first connection. Calling it twice
/// is harmless: the second call finds a provider already installed and leaves it alone.
pub fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
