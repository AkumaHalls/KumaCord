//! Local clips, the app side: when the rolling capture runs, the global Alt+C, the save request
//! and the toast with the thumbnail.
//!
//! The capture itself lives in the backend (`vox_client_core::clips::ClipsService`): this module
//! only decides when to start and stop it (a detected game, its window, the length from the
//! settings), asks for a save and shows what landed on disk. Everything is local: a clip is a
//! file on this machine until the user shares it.

use std::path::Path;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, RichText, Vec2};
use tokio::sync::mpsc::UnboundedSender;
use vox_capture::{VideoTarget, WindowInfo};
use vox_client_core::clips::events::{Game, GameEventsConfig, IntegrationStatus};
use vox_client_core::clips::{ClipMethod, SavedClip};
use vox_client_core::ClipsConfig;

use crate::backend::Cmd;
use crate::games;
use crate::settings::ClipsSettings;
use crate::theme::{self, ph};
use crate::ui_kit;

/// The key Alt+C (VK_C), the same shortcut Discord uses for a clip (the settings may pick another).
const VK_C: u32 = 0x43;
/// Process scan period: a game opening or closing is noticed within this.
const POLL: Duration = Duration::from_secs(2);
/// How long the "clip saved" toast stays up.
const TOAST_SECS: f32 = 10.0;

/// What the capture service answers to the UI (`Ev::Clip`).
#[derive(Debug)]
pub enum ClipEv {
    /// The rolling capture is running for that game.
    Started { app: String },
    /// The session ended (the game closed, the user turned clips off, the GPU was lost).
    Stopped,
    /// The video capture thread exited on its own (window closed, GPU lost).
    VideoLost,
    /// The game's process tree produced no sound; the rest of the system is being recorded.
    AudioFallback,
    /// A clip landed on disk.
    Saved(SavedClip),
    /// Nothing was recorded (no hardware encoder, GPU lost, window gone).
    StartFailed(String),
    /// The save failed (nothing buffered yet, disk error).
    SaveFailed(String),
}

struct Running {
    app: String,
}

/// One saved clip on its way to the user: thumbnail, title and the two actions.
pub struct ClipToast {
    clip: SavedClip,
    tex: Option<egui::TextureHandle>,
    at: Instant,
}

pub struct ClipsUi {
    running: Option<Running>,
    /// The game the detector saw in the last poll (its name and pid).
    seen: Option<(&'static str, u32)>,
    last_poll: Instant,
    /// A start went to the backend and its answer has not arrived yet.
    starting: bool,
    /// A stop was asked for this session (not sent again until it ends).
    stop_requested: bool,
    hotkey: Option<crate::hotkey::Hotkey>,
    /// The virtual key the installed hotkey was registered with (0: none installed).
    hotkey_vk: u32,
    /// Alt+C belongs to another program: said once, the key is not installed again.
    hotkey_failed: bool,
    toast: Option<ClipToast>,
    /// The last failure, for the autotest (`last_error`).
    last_error: Option<String>,
    /// The "Lembretes" balloon is owed (the capture just started; `take_reminder` returns it).
    reminder: Option<String>,
    /// An automatic clip just landed: the balloon text ("Lembretes" must be on to show it).
    auto_notice: Option<String>,
    /// The automatic clips this session already saved.
    auto_saved: u32,
    /// The ended session's automatic count, still to be shown as the gallery's recap.
    recap: Option<u32>,
    /// The capture started since the last tick (the reminder goes out once per session).
    just_started: bool,
    /// When the "Auto-exclusão" runs again (the first pass is right after the app opens).
    prune_at: Option<Instant>,
    /// The length, tracks and detector switches the running capture already has.
    applied: Option<Applied>,
    /// Every game integration's last install answer (the settings page shows it).
    integrations: Vec<IntegrationStatus>,
    /// The switches those statuses were produced for (an install runs only when they change).
    integrations_cfg: Option<GameEventsConfig>,
    /// When the Arena Breakout log was last checked (the game may run long after the app).
    integrations_check: Instant,
}

/// The parts of [`ClipsConfig`] a running capture can pick up live (changing any of them sends a
/// new config; the rest of the settings waits for the next recording).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Applied {
    length_ms: u64,
    mic: bool,
    voice: bool,
    app: bool,
    fallback: bool,
    auto: bool,
    laugh: bool,
    shout: bool,
    game: GameEventsConfig,
}

impl Applied {
    fn of(cfg: &ClipsConfig) -> Self {
        Self {
            length_ms: cfg.length_ms,
            mic: cfg.record_mic,
            voice: cfg.record_voice,
            app: cfg.record_app,
            fallback: cfg.audio_fallback,
            auto: cfg.auto_clip,
            laugh: cfg.auto_laugh,
            shout: cfg.auto_shout,
            game: cfg.game_events,
        }
    }
}

impl Default for ClipsUi {
    fn default() -> Self {
        Self {
            running: None,
            seen: None,
            last_poll: Instant::now(),
            starting: false,
            stop_requested: false,
            hotkey: None,
            hotkey_vk: 0,
            hotkey_failed: false,
            toast: None,
            last_error: None,
            reminder: None,
            auto_notice: None,
            auto_saved: 0,
            recap: None,
            just_started: false,
            prune_at: None,
            applied: None,
            integrations: Vec::new(),
            integrations_cfg: None,
            integrations_check: Instant::now(),
        }
    }
}

impl ClipsUi {
    pub fn is_recording(&self) -> bool {
        self.running.is_some()
    }

    /// The game being recorded (the autotest logs it).
    pub fn recording_app(&self) -> Option<&str> {
        self.running.as_ref().map(|r| r.app.as_str())
    }

    /// The last clip written to disk (the toast keeps it for a few seconds).
    pub fn last_saved(&self) -> Option<&SavedClip> {
        self.toast.as_ref().map(|t| &t.clip)
    }

    /// The last error the capture answered (the autotest's failure message).
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// The settings page's status line for one game ("instalado", "jogo não encontrado").
    pub fn integration_status(&self, game: Game) -> Option<&IntegrationStatus> {
        self.integrations.iter().find(|s| s.game == game)
    }

    /// "Reinstalar integrações": the next tick writes the files again (a game installed after
    /// the switch was turned on, or a file the user deleted).
    pub fn reinstall_integrations(&mut self) {
        self.integrations_cfg = None;
    }

    /// The integration files follow the switches; the listeners follow them too. A change of the
    /// folder is not enough to reinstall, only a change of the five booleans.
    fn sync_integrations(&mut self, settings: &ClipsSettings, tx: &UnboundedSender<Cmd>) {
        let cfg = settings.game_events_config();
        if self.integrations_cfg == Some(cfg) {
            self.refresh_arena_status(&cfg);
            return;
        }
        self.integrations_cfg = Some(cfg);
        self.integrations = if cfg.any() {
            crate::game_integrations::sync(&cfg)
        } else {
            Vec::new()
        };
        let _ = tx.send(Cmd::ClipsEvents(cfg));
    }

    /// Arena Breakout has no file to install: its status is "the game wrote its log". The game can
    /// run long after the app, so the answer is checked again every couple of seconds instead of
    /// waiting for a switch to change.
    fn refresh_arena_status(&mut self, cfg: &GameEventsConfig) {
        if !cfg.any() || !cfg.allows(Game::ArenaBreakoutInfinite) {
            return;
        }
        let Some(status) = self
            .integrations
            .iter()
            .find(|s| s.game == Game::ArenaBreakoutInfinite)
        else {
            return;
        };
        if status.installed {
            return;
        }
        if self.integrations_check.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.integrations_check = Instant::now();
        if vox_client_core::clips::events::arena_log_path().is_some_and(|p| p.is_file()) {
            self.integrations = crate::game_integrations::sync(cfg);
        }
    }

    /// The "Lembretes" text the capture start owed (the App shows the Windows balloon).
    pub fn take_reminder(&mut self) -> Option<String> {
        self.reminder.take()
    }

    /// A clip saved by the detector: the balloon that goes out while the game has the focus.
    pub fn take_auto_notice(&mut self) -> Option<String> {
        self.auto_notice.take()
    }

    /// The automatic clips the last session saved (the gallery shows the recap once).
    pub fn take_recap(&mut self) -> Option<u32> {
        self.recap.take()
    }

    /// Called every frame: installs the hotkey, watches the detected game and starts or stops the
    /// rolling capture. `settings` is the persisted block (clips off: nothing runs).
    pub fn tick(
        &mut self,
        ctx: &egui::Context,
        settings: &ClipsSettings,
        tx: &UnboundedSender<Cmd>,
    ) {
        self.sync_integrations(settings, tx);
        if !settings.enabled {
            self.seen = None;
            self.hotkey = None;
            self.hotkey_vk = 0;
            self.hotkey_failed = false;
            self.prune_at = None;
            if (self.running.is_some() || self.starting) && !self.stop_requested {
                self.request_stop(tx);
            }
            return;
        }
        self.sync_hotkey(settings, tx);
        // "Auto-exclusão": once when the app opens, then hourly. Favorites and shared clips are
        // protected by the library itself.
        if let Some(policy) = settings.auto_delete.policy() {
            if self.prune_at.is_none_or(|t| t <= Instant::now()) {
                if let Some(dir) = settings.folder() {
                    let _ = tx.send(Cmd::ClipsPrune { dir, policy });
                }
                self.prune_at = Some(Instant::now() + Duration::from_secs(3600));
            }
        } else {
            self.prune_at = None;
        }
        if self.just_started {
            self.just_started = false;
            if settings.reminders {
                self.reminder = Some(format!(
                    "{} salva os últimos {}",
                    settings.hotkey_label(),
                    settings.length_label()
                ));
            }
        }
        if settings.auto {
            if self.last_poll.elapsed() >= POLL {
                self.last_poll = Instant::now();
                self.seen = games::detect_process();
            }
            match self.seen {
                Some((app, pid))
                    if self.running.is_none() && !self.starting && !self.stop_requested =>
                {
                    self.request_start(app, pid, settings, tx);
                }
                None if (self.running.is_some() || self.starting) && !self.stop_requested => {
                    self.request_stop(tx);
                }
                _ => {}
            }
        }
        if self.running.is_some() {
            // Length and the mic/voice/app toggles apply to the running capture (the settings
            // page saves them straight into `settings`).
            if let Some(cfg) = settings.to_service() {
                let key = Applied::of(&cfg);
                if self.applied != Some(key) {
                    self.applied = Some(key);
                    let _ = tx.send(Cmd::ClipConfig(cfg));
                }
            }
            // The toast has its own wake-ups; the recorder itself needs none.
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    /// `Alt+<chave>`: a manual clip of the last `length_ms`. The hotkey works while another app
    /// (the game) has the focus; it follows "clips on" and the key picked in the settings.
    fn sync_hotkey(&mut self, settings: &ClipsSettings, tx: &UnboundedSender<Cmd>) {
        let vk = if settings.hotkey_vk == 0 {
            VK_C
        } else {
            settings.hotkey_vk
        };
        if self.hotkey.is_some() && self.hotkey_vk == vk {
            return;
        }
        if self.hotkey_failed && self.hotkey_vk == vk {
            return;
        }
        // The key changed: the old registration goes away before the new one.
        self.hotkey = None;
        self.hotkey_vk = 0;
        let tx = tx.clone();
        self.hotkey = crate::hotkey::Hotkey::alt(vk, move || {
            let _ = tx.send(Cmd::ClipSave {
                method: ClipMethod::Manual,
                title: None,
            });
        });
        self.hotkey_failed = self.hotkey.is_none();
        self.hotkey_vk = vk;
    }

    fn request_start(
        &mut self,
        app: &str,
        pid: u32,
        settings: &ClipsSettings,
        tx: &UnboundedSender<Cmd>,
    ) {
        let Some(cfg) = settings.to_service() else {
            tracing::warn!("clips: no folder for the clips");
            return;
        };
        self.starting = true;
        self.stop_requested = false;
        self.last_error = None;
        self.auto_saved = 0;
        self.applied = Some(Applied::of(&cfg));
        let _ = tx.send(Cmd::ClipStart {
            cfg,
            target: clip_target(app, pid),
        });
    }

    fn request_stop(&mut self, tx: &UnboundedSender<Cmd>) {
        self.stop_requested = true;
        let _ = tx.send(Cmd::ClipStop);
    }

    /// The session ended: the automatic clips it saved become the gallery's recap (once; the next
    /// session with automatic clips stages a new one).
    fn recap_session(&mut self) {
        if self.auto_saved > 0 {
            self.recap = Some(self.auto_saved);
        }
        self.auto_saved = 0;
    }

    /// An answer from the backend (or an event of the capture service).
    pub fn on_ev(&mut self, ev: ClipEv) -> Option<String> {
        match ev {
            ClipEv::Started { app } => {
                tracing::info!(app = %app, "clips: recording");
                self.running = Some(Running { app });
                self.starting = false;
                self.stop_requested = false;
                self.last_error = None;
                self.auto_saved = 0;
                self.just_started = true;
                None
            }
            ClipEv::Stopped => {
                tracing::info!("clips: recording stopped");
                self.running = None;
                self.starting = false;
                self.stop_requested = false;
                self.applied = None;
                self.recap_session();
                None
            }
            ClipEv::VideoLost => {
                self.running = None;
                self.starting = false;
                self.applied = None;
                self.recap_session();
                Some(format!(
                    "{} A janela do jogo foi fechada: a gravação de clipes parou.",
                    ph::WARNING
                ))
            }
            ClipEv::AudioFallback => {
                tracing::info!("clips: the game produced no audio; recording the system mix");
                None
            }
            ClipEv::Saved(clip) => {
                tracing::info!(path = %clip.path.display(), method = ?clip.meta.method, "clips: saved");
                self.last_error = None;
                if clip.meta.method == ClipMethod::Auto {
                    self.auto_saved += 1;
                    let kind = clip.meta.signals.first().map(|s| s.kind);
                    self.auto_notice = Some(match kind {
                        Some(vox_capture::clips::SignalKind::Laughter) => {
                            "O detector ouviu uma risada e salvou o clipe.".into()
                        }
                        Some(vox_capture::clips::SignalKind::Shouting) => {
                            "O detector ouviu um grito e salvou o clipe.".into()
                        }
                        Some(vox_capture::clips::SignalKind::LoudVoice) => {
                            "O detector ouviu sua voz e salvou o clipe.".into()
                        }
                        Some(k) if k.is_game_event() => {
                            format!("O jogo marcou {} e salvou o clipe.", k.label())
                        }
                        _ => "Um destaque foi salvo.".into(),
                    });
                }
                self.toast = Some(ClipToast {
                    clip,
                    tex: None,
                    at: Instant::now(),
                });
                None
            }
            ClipEv::StartFailed(e) => {
                tracing::warn!(error = %e, "clips: cannot start");
                self.running = None;
                self.starting = false;
                self.applied = None;
                self.last_error = Some(e.clone());
                Some(format!(
                    "{} Clipes: não foi possível gravar ({e}).",
                    ph::WARNING
                ))
            }
            ClipEv::SaveFailed(e) => {
                tracing::warn!(error = %e, "clips: cannot save");
                self.last_error = Some(e.clone());
                Some(format!(
                    "{} Não foi possível salvar o clipe: {e}.",
                    ph::WARNING
                ))
            }
        }
    }

    /// The toast over everything: thumbnail, what was saved and the two actions.
    pub fn toast_ui(&mut self, ctx: &egui::Context) {
        let Some(t) = self.toast.as_mut() else { return };
        let left = TOAST_SECS - t.at.elapsed().as_secs_f32();
        if left <= 0.0 {
            self.toast = None;
            return;
        }
        if t.tex.is_none() {
            if let Some(p) = &t.clip.thumb {
                t.tex = load_thumb(ctx, p);
            }
        }
        let mut close = false;
        let mut open = false;
        let mut reveal = false;
        egui::Area::new(egui::Id::new("clip-toast"))
            .order(egui::Order::Foreground)
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-20.0, -20.0))
            .interactable(true)
            .show(ctx, |ui| {
                ui_kit::notice_frame(ui_kit::Notice::Info)
                    .fill(theme::MOVEL())
                    .shadow(ctx.global_style().visuals.popup_shadow)
                    .show(ui, |ui| {
                        ui.set_max_width(420.0);
                        ui.horizontal(|ui| {
                            if let Some(tex) = &t.tex {
                                let size = Vec2::new(160.0, 90.0);
                                ui.add(
                                    egui::Image::new(egui::load::SizedTexture::new(tex.id(), size))
                                        .corner_radius(6.0),
                                );
                            }
                            ui.vertical(|ui| {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    ui_kit::beta_tag(ui);
                                    ui.label(
                                        RichText::new(format!("{} Clipe salvo", ph::RECORD))
                                            .font(theme::semibold(15.0))
                                            .color(theme::GIZ()),
                                    );
                                });
                                ui.label(
                                    RichText::new(clip_title(&t.clip))
                                        .size(13.0)
                                        .color(theme::NEVOA()),
                                );
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    if ui_kit::button_sized(
                                        ui,
                                        ui_kit::Kind::Primary,
                                        ui_kit::Size::Small,
                                        Some(ph::PLAY),
                                        "Abrir",
                                    )
                                    .clicked()
                                    {
                                        open = true;
                                    }
                                    if ui_kit::button_sized(
                                        ui,
                                        ui_kit::Kind::Secondary,
                                        ui_kit::Size::Small,
                                        Some(ph::FOLDER_OPEN),
                                        "Na pasta",
                                    )
                                    .clicked()
                                    {
                                        reveal = true;
                                    }
                                });
                            });
                            if ui_kit::icon_button(ui, ph::X, "Fechar", ui_kit::IconState::Normal)
                                .clicked()
                            {
                                close = true;
                            }
                        });
                    });
            });
        let path = t.clip.path.clone();
        if close {
            self.toast = None;
            return;
        }
        if open {
            self.toast = None;
            open_file(&path);
            return;
        }
        if reveal {
            self.toast = None;
            reveal_file(&path);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

/// `App · 00:30`, the second line of the toast (the app name and the clip length).
pub fn clip_title(clip: &SavedClip) -> String {
    let secs = clip.meta.duration_ms / 1000;
    let app = if clip.meta.app.is_empty() {
        "Clipe"
    } else {
        clip.meta.app.as_str()
    };
    format!("{app} · {:02}:{:02}", secs / 60, secs % 60)
}

fn load_thumb(ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes)
        .ok()?
        .thumbnail(320, 180)
        .to_rgba8();
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    );
    Some(ctx.load_texture(
        format!("clip-thumb-{}", path.display()),
        color,
        egui::TextureOptions::LINEAR,
    ))
}

/// What to record for a game: its own visible window (the largest one, so a launcher or a
/// notification of the same process never wins), else the primary monitor.
pub fn clip_target(app: &str, pid: u32) -> vox_client_core::clips::ClipTarget {
    let windows = vox_capture::list_windows().unwrap_or_default();
    let video = pick_window(&windows, pid, window_area)
        .map(|w| VideoTarget::Window(w.hwnd))
        .unwrap_or_else(primary_monitor);
    vox_client_core::clips::ClipTarget {
        video,
        app: app.to_string(),
        pid,
    }
}

/// The visible window of `pid` with the largest area: the game's own canvas over a splash,
/// launcher or overlay owned by the same process.
pub fn pick_window(
    windows: &[WindowInfo],
    pid: u32,
    area: impl Fn(&WindowInfo) -> i64,
) -> Option<WindowInfo> {
    windows
        .iter()
        .filter(|w| w.process_id == pid)
        .max_by_key(|w| area(w))
        .cloned()
}

fn primary_monitor() -> VideoTarget {
    let monitors = vox_capture::list_monitors().unwrap_or_default();
    let index = monitors.iter().position(|m| m.primary).unwrap_or(0);
    VideoTarget::Monitor(index)
}

#[cfg(windows)]
fn window_area(w: &WindowInfo) -> i64 {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let mut r: RECT = unsafe { std::mem::zeroed() };
    // SAFETY: `w.hwnd` is the raw value `list_windows` read from a live top-level window; `r` is a
    // local RECT written by the call.
    let ok = unsafe { GetWindowRect(w.hwnd as *mut core::ffi::c_void, &mut r) };
    if ok == 0 {
        return 0;
    }
    i64::from(r.right - r.left).max(0) * i64::from(r.bottom - r.top).max(0)
}

#[cfg(not(windows))]
fn window_area(_w: &WindowInfo) -> i64 {
    0
}

/// Open the clip in the system player. Autotests never open anything.
pub(crate) fn open_file(path: &Path) {
    if vox_client_core::testmode::background() {
        tracing::info!(path = %path.display(), "background test mode: clip not opened");
        return;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |s: &str| {
            s.encode_utf16()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>()
        };
        let (op, target) = (wide("open"), wide(&path.to_string_lossy()));
        // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the call.
        let r = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if r as isize <= 32 {
            tracing::warn!(code = r as isize, "could not open the clip");
        }
    }
    #[cfg(target_os = "macos")]
    crate::platform::open(path.as_os_str());
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = path;
}

/// Show the clip in its folder (Explorer / Finder), selected.
pub(crate) fn reveal_file(path: &Path) {
    if vox_client_core::testmode::background() {
        tracing::info!(path = %path.display(), "background test mode: folder not opened");
        return;
    }
    #[cfg(windows)]
    {
        if let Err(e) = std::process::Command::new("explorer")
            .arg("/select,")
            .arg(path)
            .spawn()
        {
            tracing::warn!(error = %e, "could not reveal the clip");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Err(e) = std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(path)
            .spawn()
        {
            tracing::warn!(error = %e, "could not reveal the clip");
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = path;
}

/// Open the clips folder itself (the gallery's header button). Autotests never open anything.
pub(crate) fn open_folder(path: &Path) {
    if vox_client_core::testmode::background() {
        tracing::info!(path = %path.display(), "background test mode: folder not opened");
        return;
    }
    #[cfg(windows)]
    {
        if let Err(e) = std::process::Command::new("explorer").arg(path).spawn() {
            tracing::warn!(error = %e, "could not open the clips folder");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Err(e) = std::process::Command::new("/usr/bin/open")
            .arg(path)
            .spawn()
        {
            tracing::warn!(error = %e, "could not open the clips folder");
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(hwnd: isize, pid: u32, title: &str) -> WindowInfo {
        WindowInfo {
            hwnd,
            title: title.into(),
            process_id: pid,
            exe_name: "game.exe".into(),
        }
    }

    /// The game's window is the largest one of its own process; a launcher, a splash screen or
    /// another program's window never wins.
    #[test]
    fn the_pick_is_the_largest_window_of_the_game() {
        let windows = vec![
            win(1, 42, "Launcher"),
            win(2, 42, "Game"),
            win(3, 7, "Browser"),
            win(4, 42, "Overlay"),
        ];
        let area = |w: &WindowInfo| match w.hwnd {
            1 => 800 * 600,
            2 => 1920 * 1080,
            3 => 3840 * 2160,
            4 => 320 * 200,
            _ => 0,
        };
        assert_eq!(pick_window(&windows, 42, area).map(|w| w.hwnd), Some(2));
        // No window of that process: nothing to record (the caller falls back to the monitor).
        assert!(pick_window(&windows, 99, area).is_none());
        assert!(pick_window(&[], 42, area).is_none());
    }

    fn saved(app: &str, duration_ms: u64) -> SavedClip {
        let meta = vox_capture::clips::ClipMeta::new(
            app.into(),
            1920,
            1080,
            30,
            duration_ms,
            ClipMethod::Manual,
        );
        SavedClip {
            path: Path::new("C:/clips/a.mp4").to_path_buf(),
            thumb: None,
            meta,
        }
    }

    /// The toast's second line: the game and the length the file really has.
    #[test]
    fn the_toast_names_the_game_and_the_length() {
        assert_eq!(clip_title(&saved("Jogo", 30_000)), "Jogo · 00:30");
        assert_eq!(clip_title(&saved("Jogo", 61_400)), "Jogo · 01:01");
        assert_eq!(clip_title(&saved("", 5_000)), "Clipe · 00:05");
    }

    fn auto_clip(kind: vox_capture::clips::SignalKind) -> SavedClip {
        let mut meta = vox_capture::clips::ClipMeta::new(
            "Jogo".into(),
            1920,
            1080,
            30,
            30_000,
            ClipMethod::Auto,
        );
        meta.signals
            .push(vox_capture::clips::ClipSignal { at_ms: 1_200, kind });
        SavedClip {
            path: Path::new("C:/clips/a.mp4").to_path_buf(),
            thumb: None,
            meta,
        }
    }

    /// Two automatic clips in a session: the recap waits for the session to end, counts both and
    /// is consumed once. The balloon names what the detector heard.
    #[test]
    fn the_automatic_clips_stage_one_recap_per_session() {
        use vox_capture::clips::SignalKind;
        let mut ui = ClipsUi::default();
        let _ = ui.on_ev(ClipEv::Started { app: "Jogo".into() });
        let _ = ui.on_ev(ClipEv::Saved(auto_clip(SignalKind::Laughter)));
        let notice = ui
            .take_auto_notice()
            .expect("an automatic clip owes the balloon");
        assert!(notice.contains("risada"), "{notice}");
        let _ = ui.on_ev(ClipEv::Saved(auto_clip(SignalKind::Shouting)));
        assert!(
            ui.take_recap().is_none(),
            "the recap is not shown mid-session"
        );
        let _ = ui.on_ev(ClipEv::Stopped);
        assert_eq!(ui.take_recap(), Some(2));
        assert!(ui.take_recap().is_none(), "the recap is consumed once");
        assert!(
            ui.take_auto_notice().is_some(),
            "the shout owed its own balloon"
        );
    }

    /// A manual save is the toast alone: no recap, no automatic balloon.
    #[test]
    fn a_manual_clip_leaves_no_recap() {
        let mut ui = ClipsUi::default();
        let _ = ui.on_ev(ClipEv::Started { app: "Jogo".into() });
        let _ = ui.on_ev(ClipEv::Saved(saved("Jogo", 30_000)));
        assert!(ui.take_auto_notice().is_none());
        let _ = ui.on_ev(ClipEv::Stopped);
        assert!(ui.take_recap().is_none());
    }
}
