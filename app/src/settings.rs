//! `%APPDATA%\AkumaLabs\settings.json`. The server password is only stored when the user ticks
//! "Lembrar senha", and then only encrypted with Windows DPAPI (current user) or, on macOS, kept in
//! the login Keychain (settings.json holds only a reference, see `keychain`). The saved server
//! list (v0.9.1) is `servers.json` next to it (see `servers.rs`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use vox_client_core::{GateConfig, NoiseLevel, UserAudio, VoiceFxConfig};

use crate::alerts::AlertSettings;

/// Go Live quality presets. The bitrates come from `docs/quality-bench.md` (hard synthetic
/// motion through the real hardware encoders): past these the quality gain per Mbps flattens out.
/// The host's upload carries one copy per viewer (the SFU forwards, it doesn't transcode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Preset {
    P720p30,
    #[default]
    P1080p30,
    P1080p60,
    /// "Máxima": 1080p60 with more bits, for fast games / 3D on a good connection.
    Max1080p60,
}

impl Preset {
    pub const ALL: [Preset; 4] = [Preset::P720p30, Preset::P1080p30, Preset::P1080p60, Preset::Max1080p60];

    pub fn label(self) -> &'static str {
        match self {
            Preset::P720p30 => "720p 30 fps",
            Preset::P1080p30 => "1080p 30 fps",
            Preset::P1080p60 => "1080p 60 fps",
            Preset::Max1080p60 => "Máxima (1080p 60 fps)",
        }
    }

    /// (width, height, fps)
    pub fn dims(self) -> (u32, u32, u32) {
        match self {
            Preset::P720p30 => (1280, 720, 30),
            Preset::P1080p30 => (1920, 1080, 30),
            Preset::P1080p60 | Preset::Max1080p60 => (1920, 1080, 60),
        }
    }

    /// Video bitrate cap (bps).
    pub fn bitrate(self) -> u64 {
        match self {
            Preset::P720p30 => 4_000_000,
            Preset::P1080p30 => 8_000_000,
            Preset::P1080p60 => 12_000_000,
            Preset::Max1080p60 => 16_000_000,
        }
    }
}

/// Webcam quality ("Qualidade da câmera"), all at 30 fps. The bitrate follows the size (about
/// 1.2 Mbps at 720p, see `vox_client_core::golive::camera::camera_bitrate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CameraPreset {
    P360,
    P540,
    #[default]
    P720,
    P1080,
}

impl CameraPreset {
    pub const ALL: [CameraPreset; 4] = [CameraPreset::P360, CameraPreset::P540, CameraPreset::P720, CameraPreset::P1080];

    pub fn label(self) -> &'static str {
        match self {
            CameraPreset::P360 => "360p (economiza internet)",
            CameraPreset::P540 => "540p",
            CameraPreset::P720 => "720p (recomendado)",
            CameraPreset::P1080 => "1080p",
        }
    }

    pub fn to_core(self) -> vox_client_core::golive::camera::CameraQuality {
        use vox_client_core::golive::camera::CameraQuality as Q;
        match self {
            CameraPreset::P360 => Q::P360,
            CameraPreset::P540 => Q::P540,
            CameraPreset::P720 => Q::P720,
            CameraPreset::P1080 => Q::P1080,
        }
    }
}

/// One person's local listening settings (what *I* hear), in percent. Only non-default entries
/// are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserAudioPref {
    /// Their microphone volume, 0..=200.
    pub volume_pct: u32,
    pub muted: bool,
    /// Their screenshare audio volume, 0..=200.
    pub stream_volume_pct: u32,
    pub stream_muted: bool,
}

impl Default for UserAudioPref {
    fn default() -> Self {
        Self { volume_pct: 100, muted: false, stream_volume_pct: 100, stream_muted: false }
    }
}

impl UserAudioPref {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn to_core(self) -> UserAudio {
        UserAudio {
            volume: self.volume_pct.min(200) as f32 / 100.0,
            muted: self.muted,
            stream_volume: self.stream_volume_pct.min(200) as f32 / 100.0,
            stream_muted: self.stream_muted,
        }
    }
}

/// "Resolução" of the clip: the rolling capture's canvas (the recorder downscales to fit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClipResolution {
    P720,
    #[default]
    P1080,
}

impl ClipResolution {
    pub const ALL: [ClipResolution; 2] = [ClipResolution::P720, ClipResolution::P1080];

    pub fn label(self) -> &'static str {
        match self {
            ClipResolution::P720 => "720p",
            ClipResolution::P1080 => "1080p",
        }
    }

    /// The largest frame the recorder keeps, keeping the source's aspect.
    pub fn size(self) -> (u32, u32) {
        match self {
            ClipResolution::P720 => (1280, 720),
            ClipResolution::P1080 => (1920, 1080),
        }
    }

    /// The bitrate the "Qualidade" percentage scales (30 fps).
    fn base_bitrate(self) -> u32 {
        match self {
            ClipResolution::P720 => 3_500_000,
            ClipResolution::P1080 => 6_000_000,
        }
    }
}

/// "Auto-exclusão": old clips leave the folder on their own. Favorites and shared clips are
/// never touched (the library enforces that, not this block).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoDeleteSettings {
    pub enabled: bool,
    /// 7 / 14 / 30 days.
    pub days: u32,
    /// Only clips the automatic detector saved.
    pub auto_only: bool,
}

impl Default for AutoDeleteSettings {
    fn default() -> Self {
        Self { enabled: false, days: 30, auto_only: false }
    }
}

impl AutoDeleteSettings {
    pub const DAYS: [u32; 3] = [7, 14, 30];

    /// The library's cleanup policy (`None`: the switch is off).
    pub fn policy(&self) -> Option<vox_client_core::clips::PrunePolicy> {
        self.enabled.then(|| vox_client_core::clips::PrunePolicy {
            max_age_days: Some(self.days.clamp(1, 365)),
            max_total_bytes: None,
            scope: if self.auto_only {
                vox_client_core::clips::PruneScope::Automatic
            } else {
                vox_client_core::clips::PruneScope::All
            },
        })
    }
}

/// `Alt+<key>` is the clips keybind (Discord's default); push-to-talk needs the bare key, so a
/// clip key equal to the push-to-talk key (bare or Alt+key) would fight it in the same hook.
pub fn clip_hotkey_conflicts(binds: &[crate::keybinds::Keybind], vk: u32) -> bool {
    vk != 0
        && binds.iter().any(|k| {
            k.action.is_ptt() && k.key.is_set() && k.key.vk == vk && (k.key.mods == 0 || k.key.mods == crate::keybinds::MOD_ALT)
        })
}

/// Local clips (Discord's Clips): off until the user accepts the invitation. Everything is
/// recorded, kept and shared from this machine; nothing is uploaded by itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipsSettings {
    pub enabled: bool,
    /// Start the rolling capture when a game is detected and stop it when the game closes.
    pub auto: bool,
    /// How much a clip keeps: 30 s / 1 min / 2 min.
    pub length_ms: u64,
    pub resolution: ClipResolution,
    /// 30 or 60.
    pub fps: u32,
    /// "Qualidade": percentage of the resolution's base bitrate (50..=100).
    pub bitrate_pct: u32,
    pub record_mic: bool,
    pub record_voice: bool,
    pub record_app: bool,
    /// Record the rest of the system when the game's process tree produces no sound.
    pub audio_fallback: bool,
    /// "Clipes automáticos": save a clip when the detector hears a highlight.
    pub autoclip: bool,
    /// Which highlights the detector saves: a laugh, a shout.
    pub auto_laugh: bool,
    pub auto_shout: bool,
    /// In-game events, like Discord's Auto Clips: a kill, an ace, a bomb, a goal. The per-game
    /// switches decide which local integrations run.
    pub game_events: bool,
    pub game_cs2: bool,
    pub game_dota2: bool,
    pub game_league: bool,
    pub game_rocket_league: bool,
    pub game_arena_breakout: bool,
    /// The clips folder (`None`: `<data>/clips`).
    pub dir: Option<String>,
    /// The clip keybind: Alt + this virtual-key code (VK_C, `C`, by default).
    pub hotkey_vk: u32,
    /// The key's name as Windows spells it ("C", "F5"), for the settings and the reminder.
    pub hotkey_name: String,
    /// "Lembretes": a Windows notification when the capture starts.
    pub reminders: bool,
    pub auto_delete: AutoDeleteSettings,
    /// The invitation to turn clips on was already shown (once per installation).
    pub prompted: bool,
}

impl Default for ClipsSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            auto: true,
            length_ms: 30_000,
            resolution: ClipResolution::P1080,
            fps: 30,
            bitrate_pct: 75,
            record_mic: true,
            record_voice: true,
            record_app: true,
            audio_fallback: true,
            autoclip: false,
            auto_laugh: true,
            auto_shout: true,
            game_events: true,
            game_cs2: true,
            game_dota2: true,
            game_league: true,
            game_rocket_league: true,
            game_arena_breakout: true,
            dir: None,
            hotkey_vk: 0x43,
            hotkey_name: "C".into(),
            reminders: true,
            auto_delete: AutoDeleteSettings::default(),
            prompted: false,
        }
    }
}

impl ClipsSettings {
    /// The folder clips are saved to. Created by the recorder on the first save.
    pub fn folder(&self) -> Option<PathBuf> {
        self.dir.clone().map(PathBuf::from).or_else(|| dir().map(|d| d.join("clips")))
    }

    /// "30 s" / "1 min" / "2 min": the settings combo and the reminder.
    pub fn length_label(&self) -> String {
        match self.length_ms {
            0..=45_000 => "30 s".into(),
            45_001..=90_000 => "1 min".into(),
            _ => "2 min".into(),
        }
    }

    /// "Alt+C" (the same spelling the reminder and the empty state use).
    pub fn hotkey_label(&self) -> String {
        if self.hotkey_vk == 0 {
            "Alt+C".into()
        } else if self.hotkey_name.is_empty() {
            format!("Alt+{}", self.hotkey_vk)
        } else {
            format!("Alt+{}", self.hotkey_name)
        }
    }

    /// The settings as the capture service wants them.
    pub fn to_service(&self) -> Option<vox_client_core::ClipsConfig> {
        let mut cfg = vox_client_core::ClipsConfig::new(self.folder()?);
        let (max_w, max_h) = self.resolution.size();
        cfg.length_ms = self.length_ms.clamp(5_000, 300_000);
        cfg.max_width = max_w;
        cfg.max_height = max_h;
        cfg.fps = if self.fps >= 45 { 60 } else { 30 };
        cfg.bitrate_bps = (u64::from(self.resolution.base_bitrate()) * u64::from(self.bitrate_pct.clamp(50, 100)) / 100) as u32;
        cfg.record_mic = self.record_mic;
        cfg.record_voice = self.record_voice;
        cfg.record_app = self.record_app;
        cfg.audio_fallback = self.audio_fallback;
        cfg.auto_clip = self.autoclip;
        cfg.auto_laugh = self.auto_laugh;
        cfg.auto_shout = self.auto_shout;
        cfg.game_events = self.game_events_config();
        Some(cfg)
    }

    /// The five in-game integrations, as the listeners read them.
    pub fn game_events_config(&self) -> vox_client_core::clips::GameEventsConfig {
        vox_client_core::clips::GameEventsConfig {
            enabled: self.enabled && self.game_events,
            cs2: self.game_cs2,
            dota2: self.game_dota2,
            league: self.game_league,
            rocket_league: self.game_rocket_league,
            arena_breakout: self.game_arena_breakout,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub server: String,    pub username: String,
    pub remember_password: bool,
    /// DPAPI-encrypted server password, hex encoded. Only present with `remember_password`.
    pub password_enc: Option<String>,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// Output volume in percent (0..=200).
    pub volume_pct: u32,
    pub preset: Preset,
    pub share_audio: bool,
    /// "Priorizar fluidez": keep the frame rate under congestion (default: drop fps first).
    pub share_smooth: bool,
    /// v1.1.9: the launch cinematic behind the home screen.
    pub intro: bool,
    /// v1.1.9: the cinematic's music (the speaker button over it).
    pub intro_sound: bool,
    pub ptt_enabled: bool,
    pub ptt_vk: u32,
    pub ptt_name: String,
    /// "Atalhos de teclado" (v1.1): mute, deafen, push-to-talk, leave, Go Live, a sound. Older
    /// files have none (their push-to-talk key is adopted from `ptt_vk`); an entry this version
    /// does not understand is skipped, never the whole file.
    #[serde(default, deserialize_with = "crate::keybinds::de_list")]
    pub keybinds: Vec<crate::keybinds::Keybind>,
    /// Input sensitivity ("Sensibilidade de entrada"): automatic or manual voice-activity gate.
    pub input_gate: GateConfig,
    /// "Supressão de ruído": Padrão (WebRTC), IA leve (RNNoise, the default) or IA máxima
    /// (DeepFilterNet3).
    pub noise_suppression: NoiseLevel,
    /// "Modificador de voz": effect and intensity (older files get "Desligado").
    pub voice_fx: VoiceFxConfig,
    /// Local volume / mute per person, keyed by username (identities are per-session ids).
    pub user_audio: BTreeMap<String, UserAudioPref>,
    /// Alert sounds (only I hear them).
    pub alerts: AlertSettings,
    /// "Abrir transmissões em janela separada": watched streams open in their own window
    /// instead of inside the call view.
    pub stream_popout: bool,
    /// "Ouvir só as transmissões fixadas": with several watched streams, only the pinned ones (or
    /// the fullscreen one) play sound. Off by default: every watched stream is heard.
    pub stream_focus_audio: bool,
    /// "Mostrar prévia da minha transmissão" (item 8a): while I am live, my stream tile shows a
    /// small picture of what I share. Off tears the preview tap down completely (no second
    /// video processor, no staging textures). Older files get the default (on).
    pub show_self_preview: bool,
    /// "Prévia da minha transmissão ao passar o mouse" (v1.1): while I am live, a small still
    /// picture of what I share (and the app's name and icon) goes to the server for the hover
    /// cards. Off: nothing is sent, and a picture already there is dropped. Older files get the
    /// default (on, as in Discord).
    pub share_hover_preview: bool,
    /// Camera to use (`vox_capture::CameraInfo::id`); `None` = the first camera.
    pub camera_device: Option<String>,
    /// Its name, to find it again if the id changed (plugged into another USB port).
    pub camera_name: Option<String>,
    pub camera_preset: CameraPreset,
    /// Per camera (by device link, else name): native format, image controls, mirror / rotation /
    /// zoom (v0.6). Only cameras with non-default choices are stored.
    pub camera_profiles: crate::camera_cfg::CameraProfiles,
    /// "Aceleração de hardware" (v0.7): off = the processor encodes the screen share and the
    /// camera. Older files get on.
    pub hw_accel: bool,
    /// "Codificador": a specific encoder (`vox_capture::EncoderCandidate::id`, stable across
    /// reboots); `None` = "Automático (recomendado)".
    pub video_encoder: Option<String>,
    /// "Mostrar prévia de links": cards with title and thumbnail under chat links (the hub
    /// fetches them). Added with item 10, so older settings.json files get the default (on).
    pub show_link_previews: bool,
    /// "Qualidade das imagens enviadas" (chat images): Normal (1920 px), Alta (2560) or Original
    /// (up to 4096). Older files get Normal.
    pub image_quality: vox_client_core::images::Quality,
    /// "Mostrar imagens automaticamente": chat images load by themselves (off: click to load).
    pub auto_show_images: bool,
    /// Item 12: per-device login tokens ("Lembrar este computador"), keyed by
    /// `server|username` (lowercase), each DPAPI-encrypted and hex encoded like the password.
    pub device_tokens: BTreeMap<String, String>,
    /// v1.0.1: the identity (`HealthResponse::server_id`) of the server that issued each login
    /// token above, same keys. A token is sent only to an address that answers with it (see
    /// `backend::Guard`); a token without one (saved before v1.0.1, or by an older hub) gets it
    /// at its next login. Not a secret.
    pub device_token_servers: BTreeMap<String, String>,
    /// Soundboard volume, mute and silenced sounds (added after v0.4.1: older files get the defaults).
    pub soundboard: crate::soundboard::SoundboardSettings,
    /// Profile settings of this computer (idle time before "Ausente"); older files get the defaults.
    pub profile: crate::profile::ProfileSettings,
    /// Windows notifications and the tray ("Notificações"); older files get the defaults.
    pub notify: crate::app::notify::NotifySettings,
    /// Reactions I used last, newest first (the picker's "Recentes"; v0.8).
    pub recent_reactions: Vec<String>,
    /// v1.1: my emoji use history for the picker's "Recentes" — frecency (count + last
    /// use), ranked by `emoji::frecency`. Older files read empty and start fresh.
    pub recent_emoji: Vec<crate::emoji::Use>,
    /// The v1.0 shell's remembered choices (center mode, docked chat width, member list).
    pub layout: crate::layout::LayoutSettings,
    /// "Jogando X" (Discord's "Playing X"): poll the running games and show what I am playing next
    /// to my name (`games.rs`). Off = never poll, nothing is shown. Older files get on.
    pub detect_game: bool,
    /// v1.2: which channel categories are COLLAPSED in the sidebar (Discord's
    /// `CategoryCollapseStore`: the collapse outlives the session). Only the closed ones are
    /// kept — a category nobody ever touched is open, and the list stays short. Older files
    /// read empty and start with everything open.
    pub collapsed_categories: Vec<vox_proto::ChannelId>,
    /// v1.4: interface scale ("Aparência" / "Acessibilidade"), 0.8..=1.5. Applied through
    /// `egui::Context::set_zoom_factor`; older files get 1.0.
    pub ui_scale: f32,
    /// v1.4: "Reduzir animações" — sets egui's animation time to zero.
    pub reduce_motion: bool,
    /// v1.5: "Tema" — the dark room (the default) or Discord's light theme. The palette is read
    /// from `theme` on every frame, so the switch applies without a restart.
    pub theme: crate::theme::Mode,
    /// v1.0.3: quando esta versao de atualizacao foi oferecida pela primeira vez
    /// (version, unix ms). Depois do prazo de carencia (grace_hours do feed, padrao 72h) a
    /// atualizacao vira obrigatoria. Older files get None.
    pub update_first_seen: Option<(String, u64)>,
    /// v1.9.3: versão cuja instalação foi disparada e quando (version, unix ms).
    /// No boot seguinte, se a versão ainda é a antiga, a tentativa falhou e a
    /// carência é devolvida — para a atualização obrigatória não prender o app
    /// num laço de "instalar → falhar → instalar" a cada abertura.
    pub update_attempt: Option<(String, u64)>,
    /// v2.0: the version whose "O que há de novo" was already seen (`whats_new.rs`). Absent on a
    /// first install (the screen does not open; the version is recorded). Older files get None.
    pub last_seen_version: Option<String>,
    /// Local clips (`clips.rs`): off by default, invited when a game is detected.
    pub clips: ClipsSettings,
    /// "Seus servidores salvos" (v0.9.1). Kept in `servers.json` next to this file, not in it: an
    /// older app rewrites settings.json without it (see `servers.rs`). `server`, `username`,
    /// `remember_password` and `password_enc` above mirror its most recently used entry.
    #[serde(skip)]
    pub servers: crate::servers::ServerList,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server: String::new(),
            username: String::new(),
            remember_password: false,
            password_enc: None,
            input_device: None,
            output_device: None,
            volume_pct: 100,
            preset: Preset::default(),
            share_audio: true,
            share_smooth: false,
            share_hover_preview: true,
            intro: true,
            intro_sound: true,
            ptt_enabled: false,
            ptt_vk: 0,
            ptt_name: String::new(),
            keybinds: Vec::new(),
            input_gate: GateConfig::default(),
            noise_suppression: NoiseLevel::default(),
            voice_fx: VoiceFxConfig::default(),
            user_audio: BTreeMap::new(),
            alerts: AlertSettings::default(),
            stream_popout: false,
            stream_focus_audio: false,
            show_self_preview: true,
            camera_device: None,
            camera_name: None,
            camera_preset: CameraPreset::default(),
            camera_profiles: Default::default(),
            hw_accel: true,
            video_encoder: None,
            show_link_previews: true,
            image_quality: Default::default(),
            auto_show_images: true,
            device_tokens: BTreeMap::new(),
            device_token_servers: BTreeMap::new(),
            soundboard: Default::default(),
            profile: Default::default(),
            notify: Default::default(),
            recent_reactions: Vec::new(),
            recent_emoji: Vec::new(),
            layout: Default::default(),
            detect_game: true,
            collapsed_categories: Vec::new(),
            ui_scale: 1.0,
            reduce_motion: false,
            theme: crate::theme::Mode::Dark,
            update_first_seen: None,
            update_attempt: None,
            last_seen_version: None,
            clips: ClipsSettings::default(),
            servers: Default::default(),
        }
    }
}

/// Autotests (`--settings-dir`): settings.json and servers.json live in this folder.
static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Autotests only: keep the settings in `dir` (read at start, written on every change) instead of
/// `%APPDATA%\AkumaLabs`.
pub fn set_dir(dir: PathBuf) {
    let _ = DIR.set(dir);
}

/// The settings live in an autotest's own folder.
pub fn dir_overridden() -> bool {
    DIR.get().is_some()
}

/// The folder settings.json lives in (the autotest's own, `%APPDATA%\AkumaLabs`, or the macOS
/// Application Support one). Siblings like the game-icon cache are written here.
pub fn dir() -> Option<PathBuf> {
    if let Some(d) = DIR.get() {
        return Some(d.clone());
    }
    if let Some(d) = std::env::var_os("APPDATA") {
        return Some(PathBuf::from(d).join("AkumaLabs"));
    }
    // macOS: ~/Library/Application Support/AkumaLabs (there is no %APPDATA%).
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return Some(PathBuf::from(home).join("Library").join("Application Support").join("AkumaLabs"));
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn path() -> Option<PathBuf> {
    if let Some(d) = DIR.get() {
        return Some(d.join("settings.json"));
    }
    if let Some(d) = std::env::var_os("APPDATA") {
        return Some(PathBuf::from(d).join("AkumaLabs").join("settings.json"));
    }
    // macOS: ~/Library/Application Support/AkumaLabs (there is no %APPDATA%).
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return Some(PathBuf::from(home).join("Library").join("Application Support").join("AkumaLabs").join("settings.json"));
    }
    None
}

/// Where settings.json is (the autotest reads the files back).
pub fn file_path() -> Option<PathBuf> {
    path()
}

/// The saved server list (v0.9.1), next to settings.json.
pub fn servers_path(settings: &Path) -> PathBuf {
    settings.with_file_name("servers.json")
}

/// Write through a temporary file, so a crash never leaves half a file.
fn write_atomic(p: &Path, text: &str) -> Result<(), String> {
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, p).map_err(|e| e.to_string())
}

/// The video encoder self-test results (v0.7), next to settings.json.
pub fn encoder_cache_path() -> Option<PathBuf> {
    path().map(|p| p.with_file_name("encoders.json"))
}

impl Settings {
    pub fn load() -> Self {
        let Some(p) = path() else { return Self::default() };
        Self::load_at(&p)
    }

    /// settings.json at `p`, and the saved server list next to it. The single saved server of
    /// v0.9.0 (or of an older app run since) joins the list (`servers.rs`).
    pub fn load_at(p: &Path) -> Self {
        let mut s: Settings = match std::fs::read_to_string(p) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                warn!(error = %e, "settings.json is invalid; using defaults");
                Self::default()
            }),
            Err(_) => Self::default(),
        };
        let list = std::fs::read_to_string(servers_path(p)).ok();
        s.servers = list.as_deref().and_then(crate::servers::ServerList::from_json).unwrap_or_default();
        if list.is_some() && s.servers.servers.is_empty() && s.servers.next_id == 0 {
            warn!("servers.json is invalid; starting a new list");
        }
        if s.merge_legacy_server(crate::app::now_ms()) {
            info!(entries = s.servers.servers.len(), "server list: the saved server of an older version joined the list");
        }
        s
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        self.save_at(&p);
    }

    /// settings.json at `p`, and servers.json next to it.
    pub fn save_at(&self, p: &Path) {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let res = serde_json::to_string_pretty(self).map_err(|e| e.to_string()).and_then(|text| write_atomic(p, &text));
        if let Err(e) = res {
            warn!(error = %e, "cannot save settings");
        }
        if let Err(e) = write_atomic(&servers_path(p), &self.servers.to_json()) {
            warn!(error = %e, "cannot save the server list");
        }
    }

    /// The remembered server password, if any (decrypted).
    pub fn saved_password(&self) -> Option<String> {
        if !self.remember_password {
            return None;
        }
        unprotect(self.password_enc.as_deref()?)
    }

    fn device_key(server: &str, username: &str) -> String {
        format!("{}|{}", server.trim().to_ascii_lowercase(), username.trim().to_ascii_lowercase())
    }

    /// This computer's login token for `username` on `server` (item 12), decrypted.
    pub fn device_token(&self, server: &str, username: &str) -> Option<String> {
        unprotect(self.device_tokens.get(&Self::device_key(server, username))?)
    }

    /// Remember (DPAPI-encrypted) or forget this computer's login token for a name. A new token
    /// starts without a server identity ([`Settings::set_device_token_server`]).
    pub fn set_device_token(&mut self, server: &str, username: &str, token: Option<&str>) {
        let key = Self::device_key(server, username);
        self.device_token_servers.remove(&key);
        match token.and_then(protect) {
            Some(enc) => {
                self.device_tokens.insert(key, enc);
            }
            None => {
                self.device_tokens.remove(&key);
            }
        }
    }

    /// v1.0.1: the identity of the server that issued this computer's login token for `username`
    /// on `server`, when known.
    pub fn device_token_server(&self, server: &str, username: &str) -> Option<String> {
        self.device_token_servers.get(&Self::device_key(server, username)).filter(|id| vox_proto::is_server_id(id)).cloned()
    }

    /// v1.0.1: tie the login token saved for `username` on `server` (if there is one) to a server
    /// identity (`None`: unknown).
    pub fn set_device_token_server(&mut self, server: &str, username: &str, id: Option<&str>) {
        let key = Self::device_key(server, username);
        match id.filter(|id| vox_proto::is_server_id(id) && self.device_tokens.contains_key(&key)) {
            Some(id) => {
                self.device_token_servers.insert(key, id.to_string());
            }
            None => {
                self.device_token_servers.remove(&key);
            }
        }
    }
    /// The video encoder choice for vox-client-core (Settings → Vídeo).
    pub fn encoder_pref(&self) -> vox_client_core::golive::encoders::EncoderPref {
        vox_client_core::golive::encoders::EncoderPref { hardware: self.hw_accel, encoder: self.video_encoder.clone() }
    }

    /// Saved local audio settings of `username` (defaults when none).
    pub fn user_audio(&self, username: &str) -> UserAudioPref {
        self.user_audio.get(username).copied().unwrap_or_default()
    }

    /// Remember `username`'s local audio settings; default values are not stored.
    pub fn set_user_audio(&mut self, username: &str, mut pref: UserAudioPref) {
        pref.volume_pct = pref.volume_pct.min(200);
        pref.stream_volume_pct = pref.stream_volume_pct.min(200);
        if pref.is_default() {
            self.user_audio.remove(username);
        } else {
            self.user_audio.insert(username.to_string(), pref);
        }
    }

}

// ---------------------------------------------------------------- DPAPI

/// Kept from before the rename to AkumaLabs (v1.0.1): the passwords and tokens already saved were
/// encrypted with it, and the migrated settings.json must still decrypt.
#[cfg_attr(not(windows), allow(dead_code))]
const ENTROPY: &[u8] = b"voxhub-settings-v1";

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg_attr(not(windows), allow(dead_code))]
fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(windows)]
pub(crate) fn protect(plain: &str) -> Option<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};
    let input = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: ENTROPY.len() as u32,
        pbData: ENTROPY.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: the blobs point at live buffers for the duration of the call; the output buffer is
    // allocated by DPAPI and released with LocalFree after copying it out.
    unsafe {
        if CryptProtectData(&input, std::ptr::null(), &entropy, std::ptr::null(), std::ptr::null(), 0, &mut out) == 0 {
            return None;
        }
        let hex = to_hex(std::slice::from_raw_parts(out.pbData, out.cbData as usize));
        LocalFree(out.pbData as *mut core::ffi::c_void);
        Some(hex)
    }
}

#[cfg(windows)]
pub(crate) fn unprotect(hex: &str) -> Option<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    let mut bytes = from_hex(hex)?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_mut_ptr(),
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: ENTROPY.len() as u32,
        pbData: ENTROPY.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: as in `protect`.
    unsafe {
        if CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut out,
        ) == 0
        {
            return None;
        }
        let plain = String::from_utf8(std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec()).ok();
        LocalFree(out.pbData as *mut core::ffi::c_void);
        plain
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn protect(_plain: &str) -> Option<String> {
    None
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn unprotect(_hex: &str) -> Option<String> {
    None
}

// ---------------------------------------------------------------- macOS Keychain

/// macOS: the secret goes to the login Keychain; settings.json keeps only an opaque reference.
#[cfg(target_os = "macos")]
pub(crate) fn protect(plain: &str) -> Option<String> {
    keychain::protect(plain)
}

#[cfg(target_os = "macos")]
pub(crate) fn unprotect(reference: &str) -> Option<String> {
    keychain::unprotect(reference)
}

/// Saved passwords and login tokens on macOS (phase M1 of docs/PLANO-macOS.md).
///
/// - Every secret lives in ONE generic-password item of the login Keychain (service `AkumaLabs`,
///   account `secrets`): a small JSON map from random ids to secrets. settings.json and
///   servers.json only hold `kc1:<id>` (32 random hex digits): no plaintext, no ciphertext.
/// - One item, not one per secret: the app is signed ad hoc, so after an update macOS asks once
///   ("Permitir Sempre") instead of once per saved password.
/// - The same secret saved again reuses its id, and [`keychain_gc`] (at startup) drops the ids no
///   file mentions any more, so the item does not grow with every login.
/// - Autotests with their own settings folder use their own account (`secrets-test-<hash>`), so
///   they never touch the real item. Unit tests keep the map in memory only (the real item
///   functions have their own test).
/// - Keychain unavailable (locked, access denied): nothing is saved (`None`), as before M1.
#[cfg(target_os = "macos")]
mod keychain {
    use std::collections::HashMap;
    use std::sync::{Mutex, MutexGuard};

    pub(super) const SERVICE: &str = "AkumaLabs";
    pub(super) const PREFIX: &str = "kc1:";
    /// errSecItemNotFound
    const NOT_FOUND: i32 = -25300;

    /// The map as last read or written (`None`: not read yet).
    static CACHE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

    fn account() -> String {
        match super::DIR.get() {
            Some(d) => {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                d.hash(&mut h);
                format!("secrets-test-{:016x}", h.finish())
            }
            None => "secrets".to_string(),
        }
    }

    /// A reference id: 16 random bytes, hex.
    fn new_id() -> Option<String> {
        use std::io::Read;
        let mut b = [0u8; 16];
        std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).ok()?;
        Some(super::to_hex(&b))
    }

    pub(super) fn is_reference(s: &str) -> bool {
        s.strip_prefix(PREFIX).is_some_and(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))
    }

    /// The item's bytes (`Ok(None)`: there is no item yet).
    pub(super) fn item_get(account: &str) -> Result<Option<Vec<u8>>, String> {
        match security_framework::passwords::get_generic_password(SERVICE, account) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(format!("{e} ({})", e.code())),
        }
    }

    pub(super) fn item_set(account: &str, bytes: &[u8]) -> Result<(), String> {
        security_framework::passwords::set_generic_password(SERVICE, account, bytes).map_err(|e| format!("{e} ({})", e.code()))
    }

    pub(super) fn item_delete(account: &str) -> Result<(), String> {
        match security_framework::passwords::delete_generic_password(SERVICE, account) {
            Err(e) if e.code() != NOT_FOUND => Err(format!("{e} ({})", e.code())),
            _ => Ok(()),
        }
    }

    #[cfg(not(test))]
    fn load() -> Result<HashMap<String, String>, String> {
        Ok(match item_get(&account())? {
            Some(b) => serde_json::from_slice(&b).map_err(|e| format!("damaged item: {e}"))?,
            None => HashMap::new(),
        })
    }

    #[cfg(not(test))]
    fn store(map: &HashMap<String, String>) -> Result<(), String> {
        let a = account();
        if map.is_empty() {
            return item_delete(&a);
        }
        item_set(&a, serde_json::to_string(map).map_err(|e| e.to_string())?.as_bytes())
    }

    // Unit tests never touch the user's Keychain.
    #[cfg(test)]
    fn load() -> Result<HashMap<String, String>, String> {
        Ok(HashMap::new())
    }

    #[cfg(test)]
    fn store(_map: &HashMap<String, String>) -> Result<(), String> {
        Ok(())
    }

    /// The cache, read from the Keychain on first use (`None`: it cannot be read).
    fn cached() -> Option<MutexGuard<'static, Option<HashMap<String, String>>>> {
        let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if cache.is_none() {
            match load() {
                Ok(m) => *cache = Some(m),
                Err(e) => {
                    tracing::warn!(error = %e, "keychain: cannot read the saved secrets");
                    return None;
                }
            }
        }
        Some(cache)
    }

    pub(super) fn protect(plain: &str) -> Option<String> {
        let mut cache = cached()?;
        let map = cache.as_mut()?;
        if let Some(id) = map.iter().find(|(_, v)| v.as_str() == plain).map(|(k, _)| k.clone()) {
            return Some(format!("{PREFIX}{id}"));
        }
        let id = new_id()?;
        map.insert(id.clone(), plain.to_string());
        match store(map) {
            Ok(()) => Some(format!("{PREFIX}{id}")),
            Err(e) => {
                map.remove(&id);
                tracing::warn!(error = %e, "keychain: cannot save a secret");
                None
            }
        }
    }

    pub(super) fn unprotect(reference: &str) -> Option<String> {
        if !is_reference(reference) {
            return None;
        }
        let id = reference[PREFIX.len()..].to_ascii_lowercase();
        cached()?.as_ref()?.get(&id).cloned()
    }

    /// Drop the entries whose reference is not in `text`; returns how many went.
    pub(super) fn keep_referenced(map: &mut HashMap<String, String>, text: &str) -> usize {
        let before = map.len();
        map.retain(|id, _| text.contains(&format!("{PREFIX}{id}")));
        before - map.len()
    }

    /// Forget every secret whose reference does not appear in `text` (the settings files).
    pub(super) fn gc(text: &str) {
        let Some(mut cache) = cached() else { return };
        let Some(map) = cache.as_mut() else { return };
        let dropped = keep_referenced(map, text);
        if dropped == 0 {
            return;
        }
        match store(map) {
            Ok(()) => tracing::info!(dropped, kept = map.len(), "keychain: unused saved secrets removed"),
            Err(e) => tracing::warn!(error = %e, "keychain: cannot clean up"),
        }
    }
}

/// macOS, at startup: drop the Keychain secrets that neither settings.json nor servers.json
/// mention any more (a password saved again gets a new reference). An unreadable file: nothing is
/// dropped.
#[cfg(target_os = "macos")]
pub fn keychain_gc() {
    let Some(p) = path() else { return };
    let read = |p: &Path| match std::fs::read_to_string(p) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
        Err(_) => None,
    };
    let (Some(a), Some(b)) = (read(&p), read(&servers_path(&p))) else { return };
    keychain::gc(&format!("{a}\n{b}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The clips block of an old settings.json gets Discord's defaults; the quality knobs reach
    /// the capture config; the keybind refuses a PTT key.
    #[test]
    fn clips_defaults_and_the_quality_knobs() {
        let old: Settings = serde_json::from_str(r#"{"server":"h","username":"ana"}"#).unwrap();
        let c = &old.clips;
        assert!(!c.enabled && !c.prompted);
        assert_eq!(c.length_ms, 30_000);
        assert_eq!(c.resolution, ClipResolution::P1080);
        assert_eq!((c.fps, c.bitrate_pct), (30, 75));
        assert!(c.reminders && c.record_mic && c.record_voice && c.record_app && c.audio_fallback);
        assert_eq!(c.hotkey_vk, 0x43);
        assert_eq!(c.hotkey_label(), "Alt+C");
        assert_eq!(c.length_label(), "30 s");
        assert!(!c.auto_delete.enabled);

        let cfg = c.to_service().expect("the default folder resolves");
        assert_eq!((cfg.max_width, cfg.max_height), (1920, 1080));
        assert_eq!(cfg.bitrate_bps, 4_500_000);
        // The automatic detector is off until the user asks for it, and then hears both kinds.
        assert!(!c.autoclip && c.auto_laugh && c.auto_shout);
        assert!(!cfg.auto_clip && cfg.auto_laugh && cfg.auto_shout);

        let mut p720 = c.clone();
        p720.resolution = ClipResolution::P720;
        p720.fps = 60;
        p720.bitrate_pct = 100;
        let cfg = p720.to_service().unwrap();
        assert_eq!((cfg.max_width, cfg.max_height, cfg.fps), (1280, 720, 60));
        assert_eq!(cfg.bitrate_bps, 3_500_000);

        // The cleanup policy only exists while the switch is on, and honors "só os automáticos".
        assert!(c.auto_delete.policy().is_none());
        let ad = AutoDeleteSettings { enabled: true, days: 14, auto_only: true };
        let policy = ad.policy().unwrap();
        assert_eq!(policy.max_age_days, Some(14));
        assert_eq!(policy.scope, vox_client_core::clips::PruneScope::Automatic);

        // Alt+C while push-to-talk owns C (bare or Alt+C): refused.
        use crate::keybinds::{Action, Combo, Keybind, MOD_ALT, MOD_CTRL};
        let ptt = |vk, mods| vec![Keybind { action: Action::PushToTalk, key: Combo::new(vk, mods), key_name: String::new() }];
        assert!(clip_hotkey_conflicts(&ptt(0x43, 0), 0x43));
        assert!(clip_hotkey_conflicts(&ptt(0x43, MOD_ALT), 0x43));
        assert!(!clip_hotkey_conflicts(&ptt(0x43, MOD_CTRL), 0x43));
        assert!(!clip_hotkey_conflicts(&ptt(0x56, 0), 0x43));
        assert!(!clip_hotkey_conflicts(&ptt(0, 0), 0));
        assert!(!clip_hotkey_conflicts(&[], 0x43));
        let mute = vec![Keybind { action: Action::ToggleMute, key: Combo::new(0x43, 0), key_name: String::new() }];
        assert!(!clip_hotkey_conflicts(&mute, 0x43), "another action on the key does not clash with the clip key");
    }

    /// v1.1 shortcuts: an old file (push-to-talk key only) loads with no bindings and its key in
    /// `ptt_vk`; the bindings survive the file; an older app's reader ignores the new field.
    #[test]
    fn shortcuts_load_from_old_files_and_survive_the_file() {
        use crate::keybinds::{Action, Combo, Keybind, MOD_CTRL};
        let old: Settings = serde_json::from_str(r#"{"server":"h","ptt_enabled":true,"ptt_vk":86,"ptt_name":"V"}"#).unwrap();
        assert!(old.keybinds.is_empty());
        assert_eq!(old.ptt_vk, 86);
        let mut s = Settings { ptt_enabled: true, ..Default::default() };
        s.keybinds.push(Keybind { action: Action::ToggleMute, key: Combo::new(0x4D, MOD_CTRL), key_name: "M".into() });
        s.keybinds.push(Keybind { action: Action::PushToTalk, key: Combo::new(0x56, 0), key_name: "V".into() });
        let text = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.keybinds, s.keybinds);
        // What an app without the field sees: the same file, read by a struct that does not know it.
        #[derive(serde::Deserialize)]
        struct OldApp {
            ptt_enabled: bool,
        }
        assert!(serde_json::from_str::<OldApp>(&text).unwrap().ptt_enabled);
        // A broken shortcut list does not cost the rest of the settings.
        let bad: Settings = serde_json::from_str(r#"{"username":"ana","keybinds":[{"action":{"kind":"from_the_future"}}]}"#).unwrap();
        assert_eq!(bad.username, "ana");
        assert!(bad.keybinds.is_empty());
    }

    /// The five in-game integrations are on by default and follow their own switches; the master
    /// "Salvar eventos do jogo" closes all of them.
    #[test]
    fn the_five_game_integrations_follow_their_switches() {
        use vox_client_core::clips::Game;
        let mut on = ClipsSettings {
            enabled: true,
            game_events: true,
            ..ClipsSettings::default()
        };
        assert!(on.game_arena_breakout);
        for game in [
            Game::Cs2,
            Game::Dota2,
            Game::League,
            Game::RocketLeague,
            Game::ArenaBreakoutInfinite,
        ] {
            assert!(on.to_service().unwrap().game_events.allows(game), "{game:?}");
        }
        on.game_arena_breakout = false;
        assert!(!on
            .to_service()
            .unwrap()
            .game_events
            .allows(Game::ArenaBreakoutInfinite));
        on.game_events = false;
        assert!(!on.to_service().unwrap().game_events.any());
    }

    #[test]
    fn the_preview_of_my_own_live_is_on_by_default_and_old_files_get_that() {
        assert!(Settings::default().show_self_preview);
        // A file written before the switch existed.
        let old: Settings = serde_json::from_str(r#"{"server":"h","username":"ana"}"#).unwrap();
        assert!(old.show_self_preview);
        // Off survives the file.
        let off = Settings { show_self_preview: false, ..Default::default() };
        let back: Settings = serde_json::from_str(&serde_json::to_string(&off).unwrap()).unwrap();
        assert!(!back.show_self_preview);
        // The hover previews of my live are on by default too (v1.1).
        assert!(Settings::default().share_hover_preview, "hover previews of my live are on in older files");
        assert!(old.share_hover_preview);
        assert!(!serde_json::from_str::<Settings>(r#"{"share_hover_preview":false}"#).unwrap().share_hover_preview);
    }

    #[test]
    fn the_theme_defaults_to_dark_and_the_light_choice_survives_the_file() {
        // A file written before "Aparência" had the theme chips.
        let old: Settings = serde_json::from_str(r#"{"server":"h","username":"ana"}"#).unwrap();
        assert_eq!(old.theme, crate::theme::Mode::Dark);
        // A dark file reads back as dark, and the light choice survives a round trip.
        let dark: Settings = serde_json::from_str(&serde_json::to_string(&Settings::default()).unwrap()).unwrap();
        assert_eq!(dark.theme, crate::theme::Mode::Dark);
        let light = Settings { theme: crate::theme::Mode::Light, ..Default::default() };
        let json = serde_json::to_string(&light).unwrap();
        assert!(json.contains(r#""theme":"light""#), "{json}");
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.theme, crate::theme::Mode::Light);
    }

    /// macOS: the real Keychain item functions (its own account, removed at the end), and a saved
    /// secret's reference is opaque and reused for the same secret.
    #[cfg(target_os = "macos")]
    #[test]
    fn keychain_item_roundtrip_and_opaque_references() {
        let account = format!("unit-test-{}", std::process::id());
        match keychain::item_set(&account, b"{\"x\":\"y\"}") {
            Ok(()) => {
                assert_eq!(keychain::item_get(&account).unwrap().as_deref(), Some(&b"{\"x\":\"y\"}"[..]));
                keychain::item_set(&account, b"{}").unwrap();
                assert_eq!(keychain::item_get(&account).unwrap().as_deref(), Some(&b"{}"[..]), "replaced in place");
                keychain::item_delete(&account).unwrap();
                assert_eq!(keychain::item_get(&account).unwrap(), None);
                keychain::item_delete(&account).unwrap();
            }
            // A session without a usable login Keychain (e.g. some SSH sessions): nothing to test.
            Err(e) => eprintln!("keychain unavailable here, item test skipped: {e}"),
        }
        let r = protect("senha do Mac").unwrap();
        assert!(keychain::is_reference(&r) && !r.contains("senha"), "{r}");
        assert_eq!(protect("senha do Mac"), Some(r.clone()), "the same secret keeps its reference");
        assert_ne!(protect("outra senha"), Some(r.clone()));
        assert_eq!(unprotect(&r).as_deref(), Some("senha do Mac"));
        assert_eq!(unprotect("kc1:00000000000000000000000000000000"), None);
        assert_eq!(unprotect("01000000d08c9ddf"), None, "a Windows DPAPI value means nothing here");
        // The startup clean-up keeps exactly what the files mention.
        let mut m: std::collections::HashMap<String, String> = [("a".repeat(32), "1".into()), ("b".repeat(32), "2".into())].into_iter().collect();
        let text = format!("{{\"password_enc\":\"kc1:{}\"}}", "a".repeat(32));
        assert_eq!(keychain::keep_referenced(&mut m, &text), 1);
        assert_eq!(m.keys().cloned().collect::<Vec<_>>(), vec!["a".repeat(32)]);
    }

    #[test]
    fn password_roundtrips_and_is_not_plain() {
        let enc = protect("s3nha secreta").expect("dpapi");
        assert!(!enc.contains("s3nha"));
        assert_eq!(unprotect(&enc).as_deref(), Some("s3nha secreta"));
        assert_eq!(unprotect("zz"), None);
    }

    #[test]
    fn settings_roundtrip_through_the_file_without_plaintext_password() {
        let dir = std::env::temp_dir().join(format!("concord-settings-test-{}", std::process::id()));
        // Only this test touches APPDATA.
        std::env::set_var("APPDATA", &dir);
        let s = Settings {
            server: "http://h:7890".into(),
            username: "ana".into(),
            remember_password: true,
            password_enc: protect("segredo-123"),
            ..Default::default()
        };
        s.save();
        let raw = std::fs::read_to_string(dir.join("AkumaLabs").join("settings.json")).unwrap();
        assert!(!raw.contains("segredo-123"));
        let back = Settings::load();
        assert_eq!(back.username, "ana");
        assert_eq!(back.saved_password().as_deref(), Some("segredo-123"));
        // The single saved server became the list's entry, and its file has no plain password.
        assert_eq!(back.servers.servers.len(), 1);
        let list = std::fs::read_to_string(dir.join("AkumaLabs").join("servers.json")).unwrap();
        assert!(!list.contains("segredo-123"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn playing_x_detection_is_on_by_default_and_old_files_get_that() {
        assert!(Settings::default().detect_game);
        // A file written before the switch existed.
        let old: Settings = serde_json::from_str(r#"{"server":"h","username":"ana"}"#).unwrap();
        assert!(old.detect_game);
        // Off survives the file.
        let off = Settings { detect_game: false, ..Default::default() };
        let back: Settings = serde_json::from_str(&serde_json::to_string(&off).unwrap()).unwrap();
        assert!(!back.detect_game);
    }

    #[test]
    fn defaults_when_fields_are_missing() {
        let s: Settings = serde_json::from_str(r#"{"server":"http://x:7890"}"#).unwrap();
        assert_eq!(s.server, "http://x:7890");
        assert_eq!(s.volume_pct, 100);
        assert!(s.share_audio);
        assert!(!s.stream_popout, "streams open inside the app by default");
        let s: Settings = serde_json::from_str(r#"{"stream_popout":true}"#).unwrap();
        assert!(s.stream_popout);
    }
    #[test]
    fn user_audio_is_kept_per_username_and_defaults_are_not_stored() {
        let mut s = Settings::default();
        assert!(s.user_audio("ana").is_default());
        let pref = UserAudioPref { volume_pct: 150, muted: true, stream_volume_pct: 40, stream_muted: false };
        s.set_user_audio("ana", pref);
        s.set_user_audio("bob", UserAudioPref { volume_pct: 30, ..Default::default() });
        assert_eq!(s.user_audio("ana"), pref);
        assert_eq!(s.user_audio("bob").volume_pct, 30);
        assert!(s.user_audio("cat").is_default());
        // Survives a save/load cycle through JSON, keyed by name.
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"ana\""));
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.user_audio("ana"), pref);
        assert_eq!(back.user_audio("bob").volume_pct, 30);
        // Back to defaults removes the entry; huge values are clamped to 200 %.
        s.set_user_audio("ana", UserAudioPref::default());
        assert!(!s.user_audio.contains_key("ana"));
        s.set_user_audio("bob", UserAudioPref { volume_pct: 9000, stream_volume_pct: 201, ..Default::default() });
        assert_eq!((s.user_audio("bob").volume_pct, s.user_audio("bob").stream_volume_pct), (200, 200));
    }

    #[test]
    fn alert_settings_default_on_except_presence_and_roundtrip() {
        let s: Settings = serde_json::from_str(r#"{"server":"x"}"#).unwrap();
        assert_eq!(s.alerts, AlertSettings::default());
        assert!(s.alerts.enabled && s.alerts.room && s.alerts.streams && s.alerts.own_state && !s.alerts.presence);
        let mut s = s;
        s.alerts.volume_pct = 35;
        s.alerts.presence = true;
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!((back.alerts.volume_pct, back.alerts.presence), (35, true));
        let s: Settings = serde_json::from_str(r#"{"alerts":{"enabled":false}}"#).unwrap();
        assert!(!s.alerts.enabled && s.alerts.volume_pct == 60);
    }

    #[test]
    fn old_settings_files_and_partial_entries_load() {
        let s: Settings = serde_json::from_str(r#"{"server":"x"}"#).unwrap();
        assert!(s.user_audio.is_empty());
        let s: Settings = serde_json::from_str(r#"{"user_audio":{"ana":{"muted":true}}}"#).unwrap();
        let a = s.user_audio("ana");
        assert!(a.muted);
        assert_eq!((a.volume_pct, a.stream_volume_pct), (100, 100));
    }

    #[test]
    fn input_gate_defaults_to_automatic_and_roundtrips() {
        use vox_client_core::GateMode;
        let s: Settings = serde_json::from_str(r#"{"server":"x"}"#).unwrap();
        assert_eq!(s.input_gate, GateConfig::default());
        assert_eq!(s.input_gate.mode, GateMode::Auto);
        let mut s = s;
        s.input_gate = GateConfig { mode: GateMode::Manual, threshold_db: -38.0, hold_ms: 500 };
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"manual\""));
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.input_gate, s.input_gate);
        // A hand-edited file with silly values is clamped when applied.
        let s: Settings = serde_json::from_str(r#"{"input_gate":{"mode":"manual","threshold_db":-400.0,"hold_ms":0}}"#).unwrap();
        assert_eq!(s.input_gate.sanitized().threshold_db, vox_client_core::audio::gate::THRESHOLD_MIN_DB);
    }

    #[test]
    fn voice_fx_defaults_to_off_and_roundtrips() {
        use vox_client_core::VoiceEffect;
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.voice_fx, VoiceFxConfig { effect: VoiceEffect::Off, intensity_pct: 50 });
        let s = Settings { voice_fx: VoiceFxConfig { effect: VoiceEffect::Cave, intensity_pct: 80 }, ..Settings::default() };
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""voice_fx":{"effect":"cave","intensity_pct":80}"#), "{json}");
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.voice_fx, s.voice_fx);
        // An effect this version does not know: off.
        let s: Settings = serde_json::from_str(r#"{"voice_fx":{"effect":"vocoder"}}"#).unwrap();
        assert_eq!(s.voice_fx.effect, VoiceEffect::Off);
    }

    #[test]
    fn noise_suppression_defaults_to_ai_light_and_roundtrips() {
        let s: Settings = serde_json::from_str(r#"{"server":"x"}"#).unwrap();
        assert_eq!(s.noise_suppression, NoiseLevel::AiLight);
        let mut s = s;
        s.noise_suppression = NoiseLevel::Standard;
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"noise_suppression\":\"standard\""), "{json}");
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.noise_suppression, NoiseLevel::Standard);
        // IA máxima persists as "ai_max".
        let s: Settings = serde_json::from_str(r#"{"noise_suppression":"ai_max"}"#).unwrap();
        assert_eq!(s.noise_suppression, NoiseLevel::AiMax);
        assert!(serde_json::to_string(&s).unwrap().contains("\"noise_suppression\":\"ai_max\""));
        // A level this version does not know (a newer app's file) falls back to the default.
        let s: Settings = serde_json::from_str(r#"{"noise_suppression":"ai_ultra"}"#).unwrap();
        assert_eq!(s.noise_suppression, NoiseLevel::AiLight);
    }

    #[test]
    fn camera_settings_default_and_roundtrip() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!((s.camera_device.clone(), s.camera_preset), (None, CameraPreset::P720));
        let s = Settings {
            camera_device: Some(r"\\?\usb#vid_046d&pid_082d#{e5323777}\global".into()),
            camera_name: Some("HD Pro Webcam C920".into()),
            camera_preset: CameraPreset::P360,
            ..Default::default()
        };
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.camera_device, s.camera_device);
        assert_eq!(back.camera_name, s.camera_name);
        assert_eq!(back.camera_preset, CameraPreset::P360);
        assert_eq!(CameraPreset::P1080.to_core().dims(), (1920, 1080, 30));
    }

    #[test]
    fn video_encoder_choice_defaults_to_automatic_hardware_and_roundtrips() {
        let s: Settings = serde_json::from_str(r#"{"server":"x"}"#).unwrap();
        assert!(s.hw_accel && s.video_encoder.is_none());
        assert_eq!(s.encoder_pref(), Default::default());
        let s = Settings { hw_accel: false, video_encoder: Some("nvenc:10de:1f99:00001234:0".into()), ..Default::default() };
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(!back.hw_accel);
        assert_eq!(back.encoder_pref().encoder.as_deref(), Some("nvenc:10de:1f99:00001234:0"));
        assert_eq!(encoder_cache_path().map(|p| p.file_name().unwrap().to_owned()), Some("encoders.json".into()));
    }

    #[test]
    fn pref_converts_to_core_gains() {
        let c = UserAudioPref { volume_pct: 200, muted: true, stream_volume_pct: 50, stream_muted: false }.to_core();
        assert_eq!((c.volume, c.muted, c.stream_volume, c.stream_muted), (2.0, true, 0.5, false));
        assert!(UserAudioPref::default().to_core().is_default());
    }

    #[test]
    fn device_tokens_are_per_server_and_name_and_encrypted() {
        let mut s = Settings::default();
        s.set_device_token("http://1.2.3.4:7890", "Ana", Some("tok-ana"));
        s.set_device_token("http://1.2.3.4:7890", "Bia", Some("tok-bia"));
        assert_eq!(s.device_token("HTTP://1.2.3.4:7890 ", "ana").as_deref(), Some("tok-ana"));
        assert_eq!(s.device_token("http://other:7890", "Ana"), None);
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains("tok-ana"), "stored encrypted");
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.device_token("http://1.2.3.4:7890", "Bia").as_deref(), Some("tok-bia"));
        s.set_device_token("http://1.2.3.4:7890", "Ana", None);
        assert_eq!(s.device_token("http://1.2.3.4:7890", "Ana"), None);
        // Settings files from before item 12 load with none.
        let old: Settings = serde_json::from_str(r#"{"server":"x","username":"y"}"#).unwrap();
        assert!(old.device_tokens.is_empty());
    }
}
