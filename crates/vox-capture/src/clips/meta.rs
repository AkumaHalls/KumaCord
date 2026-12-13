//! Metadata of one clip, stored as JSON inside the MP4's `uuid` box.
//!
//! It is local data: nothing here is sent to the hub. The box travels with the file (so the
//! library can be rebuilt from the folder alone), and the app strips it before uploading.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The `uuid` box user type: "KUMACLIPS1" in ASCII.
pub const CLIP_BOX_ID: [u8; 16] = [
    b'K', b'U', b'M', b'A', b'C', b'L', b'I', b'P', b'S', b'1', 0, 0, 0, 0, 0, 1,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ClipMethod {
    #[default]
    Manual,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ClipCrop {
    #[default]
    Original,
    #[serde(rename = "9:16")]
    Portrait,
    #[serde(rename = "16:9")]
    Landscape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    #[default]
    Laughter,
    Shouting,
    LoudVoice,
    Manual,
    /// Game events, written by the per-game integrations (`vox_client_core::clips::events`).
    Kill,
    Multikill,
    Ace,
    BombPlanted,
    BombDefused,
    BombExploded,
    RoundWin,
    Death,
    Goal,
    Assist,
    EpicSave,
    Demolition,
    /// A map objective (dragon, baron, tower, inhibitor, ...).
    Objective,
}

impl SignalKind {
    /// "Morte no CS2", "Gol no Rocket League": the toast and the clip card's seal.
    pub fn label(self) -> &'static str {
        match self {
            SignalKind::Laughter => "Risada",
            SignalKind::Shouting => "Grito",
            SignalKind::LoudVoice => "Voz alta",
            SignalKind::Manual => "Manual",
            SignalKind::Kill => "Abate",
            SignalKind::Multikill => "Multikill",
            SignalKind::Ace => "Ace",
            SignalKind::BombPlanted => "Bomba plantada",
            SignalKind::BombDefused => "Bomba defusada",
            SignalKind::BombExploded => "Bomba explodiu",
            SignalKind::RoundWin => "Round vencido",
            SignalKind::Death => "Morte",
            SignalKind::Goal => "Gol",
            SignalKind::Assist => "Assistência",
            SignalKind::EpicSave => "Defesa",
            SignalKind::Demolition => "Demolição",
            SignalKind::Objective => "Objetivo",
        }
    }

    /// The seal on the card: the event itself when a game marked it, "Auto" for the voice
    /// detector (the card has little room, so the long labels stay in the toast).
    pub fn short_label(self) -> &'static str {
        match self {
            SignalKind::Kill => "Abate",
            SignalKind::Multikill => "Multikill",
            SignalKind::Ace => "Ace",
            SignalKind::BombPlanted => "Bomba",
            SignalKind::BombDefused => "Defuse",
            SignalKind::BombExploded => "Explosão",
            SignalKind::RoundWin => "Round",
            SignalKind::Death => "Morte",
            SignalKind::Goal => "Gol",
            SignalKind::Assist => "Assist.",
            SignalKind::EpicSave => "Defesa",
            SignalKind::Demolition => "Demolição",
            SignalKind::Objective => "Objetivo",
            _ => "Auto",
        }
    }

    /// Is this a game event (as opposed to the voice detector or the keybind)?
    pub fn is_game_event(self) -> bool {
        matches!(
            self,
            SignalKind::Kill
                | SignalKind::Multikill
                | SignalKind::Ace
                | SignalKind::BombPlanted
                | SignalKind::BombDefused
                | SignalKind::BombExploded
                | SignalKind::RoundWin
                | SignalKind::Death
                | SignalKind::Goal
                | SignalKind::Assist
                | SignalKind::EpicSave
                | SignalKind::Demolition
                | SignalKind::Objective
        )
    }

    /// How much a highlight matters when several land inside the same clip: an ace beats a    /// multikill, which beats a single kill. The audio detector's values stay in their own lane.
    pub fn weight(self) -> u8 {
        match self {
            SignalKind::Ace => 100,
            SignalKind::RoundWin => 90,
            SignalKind::BombDefused => 85,
            SignalKind::BombPlanted => 80,
            SignalKind::BombExploded => 75,
            SignalKind::Multikill => 70,
            SignalKind::Kill => 60,
            SignalKind::Goal => 55,
            SignalKind::EpicSave => 50,
            SignalKind::Demolition => 45,
            SignalKind::Assist => 40,
            SignalKind::Objective => 35,
            SignalKind::Death => 30,
            SignalKind::Shouting => 20,
            SignalKind::Laughter => 15,
            SignalKind::LoudVoice => 10,
            SignalKind::Manual => 0,
        }
    }
}

/// One detected highlight, on the clip's own clock (milliseconds from the first frame).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipSignal {
    pub at_ms: u64,
    pub kind: SignalKind,
}

/// Non-destructive edit. Applied when playing, exporting or sharing; the stored MP4 keeps the
/// full keyframe-to-end range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipEdit {
    #[serde(default)]
    pub start_ms: u64,
    #[serde(default)]
    pub end_ms: u64,
    #[serde(default)]
    pub crop: ClipCrop,
    #[serde(default = "yes")]
    pub app_audio: bool,
    #[serde(default = "yes")]
    pub voice_audio: bool,
    #[serde(default = "yes")]
    pub mic_audio: bool,
}

fn yes() -> bool {
    true
}

impl Default for ClipEdit {
    fn default() -> Self {
        Self {
            start_ms: 0,
            end_ms: 0,
            crop: ClipCrop::Original,
            app_audio: true,
            voice_audio: true,
            mic_audio: true,
        }
    }
}

impl ClipEdit {
    /// The visible length, falling back to the whole file when the edit has no end.
    pub fn length_ms(&self, duration_ms: u64) -> u64 {
        let end = if self.end_ms == 0 || self.end_ms > duration_ms {
            duration_ms
        } else {
            self.end_ms
        };
        end.saturating_sub(self.start_ms.min(end))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipMeta {
    pub v: u32,
    pub id: String,
    pub created_at_ms: u64,
    #[serde(default)]
    pub app: String,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub fps: u32,
    pub duration_ms: u64,
    #[serde(default)]
    pub method: ClipMethod,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<ClipSignal>,
    #[serde(default)]
    pub edit: ClipEdit,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub posted: bool,
    #[serde(default)]
    pub title: Option<String>,
}

impl ClipMeta {
    /// A clip that has just been written: duration and first visible frame span the whole file.
    pub fn new(
        app: String,
        width: u32,
        height: u32,
        fps: u32,
        duration_ms: u64,
        method: ClipMethod,
    ) -> Self {
        Self {
            v: 1,
            id: new_id(),
            created_at_ms: now_ms(),
            app,
            width,
            height,
            fps,
            duration_ms,
            method,
            signals: Vec::new(),
            edit: ClipEdit {
                end_ms: duration_ms,
                ..Default::default()
            },
            favorite: false,
            posted: false,
            title: None,
        }
    }

    /// Name shown on the card: a custom title, else "App · 12:34".
    pub fn display_name(&self) -> String {
        if let Some(t) = self.title.as_deref().filter(|t| !t.trim().is_empty()) {
            return t.to_string();
        }
        let app = if self.app.trim().is_empty() {
            "Clipe"
        } else {
            self.app.trim()
        };
        format!("{app} · {}", clock(self.created_at_ms))
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_else(|_| b"{}".to_vec())
    }

    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }
}

/// `HH:MM` of a Unix time in local time is not available without a time crate; the card prints
/// the UTC clock (documented) and the date comes from the file list. Kept deterministic in tests.
pub fn clock(ms: u64) -> String {
    let secs = ms / 1000 % 86_400;
    format!("{:02}:{:02}", secs / 3600, secs / 60 % 60)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A 32-hex-digit local id: time, a counter and a hash of both. Not a secret; it only has to be
/// unique within one library.
pub fn new_id() -> String {
    let nano = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in nano.to_le_bytes().iter().chain(n.to_le_bytes().iter()) {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{nano:016x}{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip_and_defaults() {
        let mut m = ClipMeta::new("Canal".into(), 1920, 1080, 60, 30_000, ClipMethod::Manual);
        assert_eq!(m.edit.end_ms, 30_000);
        m.signals.push(ClipSignal {
            at_ms: 1200,
            kind: SignalKind::Laughter,
        });
        m.title = Some("Boa".into());
        let back = ClipMeta::from_json(&m.to_json()).expect("parse");
        assert_eq!(back, m);
        assert_eq!(back.display_name(), "Boa");
    }

    #[test]
    fn old_json_gets_defaults() {
        let raw = br#"{"v":1,"id":"x","created_at_ms":0,"width":0,"height":0,"duration_ms":1000}"#;
        let m = ClipMeta::from_json(raw).expect("parse");
        assert_eq!(m.edit, ClipEdit::default());
        assert_eq!(m.method, ClipMethod::Manual);
        assert_eq!(m.edit.length_ms(1000), 1000);
    }

    #[test]
    fn ids_differ() {
        assert_ne!(new_id(), new_id());
        assert_eq!(new_id().len(), 32);
    }

    #[test]
    fn edit_clamps() {
        let e = ClipEdit {
            start_ms: 900,
            end_ms: 500,
            ..Default::default()
        };
        assert_eq!(e.length_ms(1000), 0);
        let e = ClipEdit {
            start_ms: 100,
            end_ms: 2000,
            ..Default::default()
        };
        assert_eq!(e.length_ms(1000), 900);
    }
}
