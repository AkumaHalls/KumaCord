//! The clip player and editor: Discord's Clips player window.
//!
//! The gallery opens a clip here when the build decodes MP4 itself
//! (`vox_capture::clips::media::SUPPORTED`; macOS keeps the system player). The video is decoded
//! on a playback thread ("clips-play"), which owns the `!Send` `ClipFile`, mixes the three audio
//! tracks into the output `Mixer` and sends RGBA frames to the UI. The UI owns the clock shown: it
//! paints the latest frame, the trim handles, the crop and the audio toggles. "Salvar" writes the
//! edit into the MP4's metadata box (the file is not re-encoded); "Salvar como" re-encodes it
//! through the backend.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2,
};
use tokio::sync::mpsc::UnboundedSender;

use vox_capture::clips::media::{crop_size, MediaInfo};
use vox_capture::clips::{ClipCrop, ClipEdit, ClipMeta};
use vox_client_core::audio::Gain;

use crate::backend::Cmd;
use crate::theme::{self, ph, space};
use crate::ui_kit::{self, Kind};

/// The backend's answer about a clip file (`Ev::ClipFile`).
#[derive(Debug)]
pub enum ClipFileEv {
    /// The metadata and the container boxes were read: the player can start.
    Opened {
        path: PathBuf,
        meta: ClipMeta,
        info: MediaInfo,
    },
    /// The edit (trim, crop, tracks, title) is in the metadata box.
    Written {
        path: PathBuf,
        meta: ClipMeta,
    },
    /// "Salvar como" finished.
    Exported {
        dst: PathBuf,
        width: u32,
        height: u32,
        duration_ms: u64,
        bytes: u64,
    },
    /// The file is on the clipboard.
    Copied,
    Failed {
        path: PathBuf,
        message: String,
    },
}

/// The player's state (`App::clips_player`).
#[derive(Default)]
pub struct ClipsPlayerUi {
    open: Option<Player>,
    /// A clip was asked for and the backend has not answered yet.
    loading: Option<PathBuf>,
    /// The player was opened from a message (a received clip): leaving the gallery does not
    /// close it.
    detached: bool,
    /// Bytes of a received clip while it downloads (`got`, `total`; `total` 0 when unknown).
    progress: Option<(u64, u64)>,
    /// The "Cancelar" of the opening dialog was clicked.
    cancel_loading: bool,
    /// How many "Salvar como" exports finished (the autotest waits on it).
    exported: u32,
    /// The last failure the backend answered (the autotest's message).
    last_error: Option<String>,
}

impl ClipsPlayerUi {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The clip on screen, if any (the autotest reads the position).
    pub fn position_ms(&self) -> Option<u64> {
        self.open.as_ref().map(|p| p.pos)
    }

    /// Frames decoded since the window opened (the autotest proves the decoder ran).
    pub fn frames(&self) -> u64 {
        self.open.as_ref().map_or(0, |p| p.frames)
    }

    /// The selection on screen, in ms (the autotest checks a saved edit was applied).
    pub fn trim_ms(&self) -> Option<(u64, u64)> {
        self.open.as_ref().map(|p| (p.start, p.end))
    }

    /// Exports finished so far (the autotest waits for the file).
    pub fn exports(&self) -> u32 {
        self.exported
    }

    /// The last failure the backend answered (the autotest's message).
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Close whatever is open (opening another file, or leaving the gallery).
    pub fn close(&mut self) {
        self.open = None;
        self.loading = None;
        self.progress = None;
        self.detached = false;
    }

    /// The gallery's double click: read the boxes in the backend, then start the engine.
    pub fn request_open(&mut self, path: PathBuf, tx: &UnboundedSender<Cmd>) {
        self.open = None;
        self.last_error = None;
        self.progress = None;
        self.cancel_loading = false;
        self.detached = false;
        self.loading = Some(path.clone());
        let _ = tx.send(Cmd::ClipOpen { path });
    }

    /// A received clip (a card in a message): the player outlives a trip through the chat.
    pub fn open_detached(&mut self, path: PathBuf, tx: &UnboundedSender<Cmd>) {
        self.request_open(path, tx);
        self.detached = true;
    }

    /// A received clip is downloading: the opening dialog (and its "Cancelar") is up from now on.
    pub fn begin_download(&mut self, name: String) {
        self.open = None;
        self.last_error = None;
        self.progress = Some((0, 0));
        self.cancel_loading = false;
        self.detached = true;
        self.loading = Some(PathBuf::from(name));
    }

    /// A download is on screen (the dialog with the bytes).
    pub fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    /// Opened from a message: leaving Clipes must not close it.
    pub fn detached(&self) -> bool {
        self.detached
    }

    /// A received clip is downloading: the opening dialog shows the bytes.
    pub fn set_progress(&mut self, got: u64, total: u64) {
        self.progress = Some((got, total));
    }

    /// A received clip could not be downloaded: the dialog closes with a sentence.
    pub fn download_failed(&mut self, message: String) {
        self.loading = None;
        self.progress = None;
        self.detached = false;
        self.last_error = Some(message);
    }

    /// "Cancelar" on the opening dialog (the App flips the download's flag).
    pub fn take_cancel(&mut self) -> bool {
        std::mem::take(&mut self.cancel_loading)
    }

    /// "Compartilhar" was clicked for the open clip (the App opens the sheet).
    pub fn take_share(&mut self) -> Option<PathBuf> {
        let p = self.open.as_mut()?;
        if !std::mem::take(&mut p.share) {
            return None;
        }
        Some(p.path.clone())
    }

    pub fn on_ev(&mut self, ev: ClipFileEv) {
        match ev {
            ClipFileEv::Opened { path, meta, info } => {
                if self.loading.as_deref() != Some(path.as_path()) {
                    return;
                }
                self.loading = None;
                self.open = Some(Player::new(path, meta, info));
            }
            ClipFileEv::Written { path, meta } => {
                if let Some(p) = self.open.as_mut().filter(|p| p.path == path) {
                    p.meta = meta;
                    p.start = p.meta.edit.start_ms.min(p.info.duration_ms);
                    p.end = if p.meta.edit.end_ms == 0 || p.meta.edit.end_ms > p.info.duration_ms {
                        p.info.duration_ms
                    } else {
                        p.meta.edit.end_ms
                    };
                    // The file is the truth: the crop and the audio toggles come back from the box.
                    p.crop = p.meta.edit.crop;
                    p.mic = p.meta.edit.mic_audio;
                    p.voice = p.meta.edit.voice_audio;
                    p.app = p.meta.edit.app_audio;
                    // The engine keeps its own copy of the selection: jump it to the saved start so
                    // the preview plays exactly what was just written.
                    let bits = p.track_bits();
                    if let Some(e) = p.engine.as_ref() {
                        e.send(PlayCmd::Trim {
                            start: p.start,
                            end: p.end,
                        });
                        e.send(PlayCmd::Seek(p.start));
                        e.send(PlayCmd::Tracks(bits));
                    }
                    p.pos = p.start;
                    p.busy = None;
                    p.notice = Some((true, "Edição salva no clipe.".into()));
                }
            }
            ClipFileEv::Exported {
                dst,
                width,
                height,
                duration_ms,
                bytes,
            } => {
                self.exported += 1;
                if let Some(p) = self.open.as_mut() {
                    p.busy = None;
                    p.notice = Some((
                        true,
                        format!(
                            "Salvo em {} ({width}×{height}, {}, {}).",
                            dst.display(),
                            crate::clips_ui::format_length(duration_ms),
                            crate::clips_ui::format_size(bytes)
                        ),
                    ));
                }
            }
            ClipFileEv::Copied => {
                if let Some(p) = self.open.as_mut() {
                    p.notice = Some((true, "Arquivo copiado.".into()));
                }
            }
            ClipFileEv::Failed { path, message } => {
                self.last_error = Some(message.clone());
                if self.loading.as_deref() == Some(path.as_path()) || path.as_os_str().is_empty() {
                    self.loading = None;
                }
                match self.open.as_mut().filter(|p| p.path == path) {
                    Some(p) => {
                        p.busy = None;
                        p.notice = Some((false, message));
                    }
                    None => {
                        if self.loading.is_some() {
                            self.loading = None;
                        }
                        if self.open.is_none() {
                            crate::clips::open_file(&path);
                        }
                    }
                }
            }
        }
    }

    /// Per-frame: take the newest decoded frame from the engine, apply the volume.
    pub fn tick(&mut self, ctx: &egui::Context) {
        let Some(p) = self.open.as_mut() else { return };
        p.tick(ctx);
    }

    /// Draw the window (and the "opening" spinner before the backend answers).
    pub fn window(&mut self, ctx: &egui::Context, owner: isize, tx: &UnboundedSender<Cmd>) {
        if let Some(path) = self.loading.clone() {
            egui::Window::new("clips_player_loading")
                .id(egui::Id::new("clips_player_loading"))
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .frame(ui_kit::dialog_frame(&ctx.global_style()))
                .show(ctx, |ui| {
                    ui.set_width(320.0);
                    ui.vertical_centered(|ui| {
                        ui.add_space(space::M);
                        ui_kit::beta_tag(ui);
                        ui.add_space(space::XS);
                        ui.spinner();
                        ui.add_space(space::S);
                        ui_kit::hint(ui, "Abrindo o clipe...");
                        ui.add_space(space::S);
                        ui.label(
                            RichText::new(file_name(&path))
                                .font(theme::body(12.0))
                                .color(theme::NEVOA()),
                        );
                        if let Some((got, total)) = self.progress {
                            ui.add_space(space::S);
                            let text = if total > 0 {
                                format!(
                                    "Recebendo {} de {}",
                                    crate::clips_ui::format_size(got),
                                    crate::clips_ui::format_size(total)
                                )
                            } else {
                                format!("Recebendo {}", crate::clips_ui::format_size(got))
                            };
                            ui.label(
                                RichText::new(text)
                                    .font(theme::body(12.0))
                                    .color(theme::NEVOA()),
                            );
                            if total > 0 {
                                let frac = (got as f32 / total as f32).clamp(0.0, 1.0);
                                let w = ui.available_width();
                                let (rect, _) =
                                    ui.allocate_exact_size(Vec2::new(w, 6.0), Sense::hover());
                                ui.painter().rect_filled(rect, 3.0, theme::MOVEL());
                                let mut done = rect;
                                done.set_width(rect.width() * frac);
                                ui.painter().rect_filled(done, 3.0, theme::ABAJUR);
                            }
                        }
                        ui.add_space(space::M);
                        if self.progress.is_some()
                            && ui_kit::button(ui, Kind::Secondary, None, "Cancelar").clicked()
                        {
                            self.cancel_loading = true;
                            self.loading = None;
                            self.progress = None;
                        }
                        ui.add_space(space::M);
                    });
                    if self.progress.is_some() {
                        ctx.request_repaint_after(Duration::from_millis(120));
                    }
                });
            return;
        }
        let Some(p) = self.open.as_mut() else { return };
        let mut close = false;
        egui::Window::new("clips_player")
            .id(egui::Id::new("clips_player"))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(ui_kit::dialog_frame(&ctx.global_style()))
            .show(ctx, |ui| {
                ui.set_width(W);
                ui.spacing_mut().item_spacing.y = 0.0;
                p.header(ui, &mut close);
                ui.add_space(space::S);
                p.video(ui);
                ui.add_space(space::S);
                p.timeline(ui);
                ui.add_space(space::S);
                p.controls(ui);
                ui.add_space(space::M);
                if let Some((ok, text)) = p.notice.clone() {
                    ui_kit::result_text(ui, ok, &text);
                    ui.add_space(space::S);
                }
                p.footer(ui, owner, tx);
                ui.add_space(space::XS);
            });
        if close
            || (ctx.input(|i| i.key_pressed(egui::Key::Escape))
                && ctx.memory(|m| m.focused().is_none()))
        {
            self.open = None;
        }
    }
}

/// The player's width; the video's height follows its aspect inside it.
const W: f32 = 880.0;
const VIDEO_H: f32 = 452.0;
/// The widest preview texture the player uploads (the video pane is 880 px wide).
const PREVIEW_MAX_W: usize = 1280;
/// How much audio the playback thread keeps queued ahead of the clock. 300 ms absorbs a video
/// decode stall (a 1080p frame is ~12-25 ms; a mid-GOP seek more) without the mixer running dry;
/// it stays under the mixer's per-source cap (`MAX_SAMPLES` = 600 ms) so `push` never drops.
const AUDIO_LEAD_MS: u64 = 300;
/// The shortest selection the trim handles allow.
const MIN_TRIM_MS: u64 = 500;

struct Player {
    path: PathBuf,
    meta: ClipMeta,
    info: MediaInfo,
    title: String,
    start: u64,
    end: u64,
    crop: ClipCrop,
    mic: bool,
    voice: bool,
    app: bool,
    pos: u64,
    playing: bool,
    volume: f32,
    tex: Option<egui::TextureHandle>,
    tex_size: [usize; 2],
    frames: u64,
    drag: Option<Drag>,
    /// Set while the backend saves or exports (the buttons wait).
    busy: Option<String>,
    notice: Option<(bool, String)>,
    engine: Option<Engine>,
    /// "Compartilhar" was clicked: the gallery's sheet opens (`ClipsPlayerUi::take_share`).
    share: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drag {
    Start,
    End,
    Seek,
}

impl Player {
    fn new(path: PathBuf, meta: ClipMeta, info: MediaInfo) -> Self {
        let duration = info.duration_ms.max(1);
        let start = meta.edit.start_ms.min(duration.saturating_sub(MIN_TRIM_MS));
        let end = if meta.edit.end_ms == 0 || meta.edit.end_ms > duration {
            duration
        } else {
            meta.edit.end_ms.max(start + MIN_TRIM_MS).min(duration)
        };
        let edit = &meta.edit;
        let (crop, mic, voice, app) = (edit.crop, edit.mic_audio, edit.voice_audio, edit.app_audio);
        let mut p = Self {
            title: meta.title.clone().unwrap_or_default(),
            path,
            meta,
            info,
            start,
            end,
            crop,
            mic,
            voice,
            app,
            pos: start,
            playing: false,
            volume: 1.0,
            tex: None,
            tex_size: [0, 0],
            frames: 0,
            drag: None,
            busy: None,
            notice: None,
            engine: None,
            share: false,
        };
        p.start_engine();
        p
    }

    #[cfg(windows)]
    fn start_engine(&mut self) {
        use std::sync::mpsc;
        use vox_client_core::audio::Mixer;

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (frame_tx, frame_rx) = mpsc::sync_channel(2);
        let gain = Arc::new(Gain::new(1.0, false));
        let path = self.path.clone();
        let fps = self.info.fps.max(1);
        let tracks = self.info.audio_tracks;
        let g = gain.clone();
        let thread = std::thread::Builder::new()
            .name("clips-play".into())
            .spawn(move || {
                run(
                    path,
                    fps,
                    tracks,
                    cmd_rx,
                    frame_tx,
                    g,
                    Arc::new(Mixer::new()),
                )
            });
        match thread {
            Ok(handle) => {
                self.engine = Some(Engine {
                    cmds: cmd_tx,
                    frames: frame_rx,
                    gain,
                    thread: Some(handle),
                });
                self.engine.as_ref().unwrap().send(PlayCmd::Trim {
                    start: self.start,
                    end: self.end,
                });
                self.engine
                    .as_ref()
                    .unwrap()
                    .send(PlayCmd::Tracks(self.track_bits()));
                self.engine
                    .as_ref()
                    .unwrap()
                    .send(PlayCmd::Seek(self.start));
                self.engine.as_ref().unwrap().send(PlayCmd::Play);
                self.playing = true;
            }
            Err(e) => self.notice = Some((false, format!("Não consegui abrir o player: {e}"))),
        }
    }

    #[cfg(not(windows))]
    fn start_engine(&mut self) {
        self.notice = Some((
            false,
            "Reprodução interna indisponível neste sistema.".into(),
        ));
    }

    fn tick(&mut self, ctx: &egui::Context) {
        let mut newest = None;
        let mut failed = None;
        if let Some(engine) = self.engine.as_mut() {
            while let Ok(msg) = engine.frames.try_recv() {
                match msg {
                    EngineMsg::Frame(f) => newest = Some(f),
                    EngineMsg::Failed(message) => failed = Some(message),
                }
            }
            engine.gain.set_level(self.volume);
        }
        if let Some(message) = failed {
            self.notice = Some((false, message));
            self.playing = false;
        }
        if let Some(frame) = newest {
            self.frames += 1;
            self.pos = frame.pts_ms.clamp(self.start, self.end.max(self.start));
            self.upload(ctx, &frame);
        }
        if self.playing {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn upload(&mut self, ctx: &egui::Context, frame: &Frame) {
        let size = [frame.width as usize, frame.height as usize];
        if size[0] == 0 || size[1] == 0 || frame.rgba.len() < size[0] * size[1] * 4 {
            return;
        }
        let color = egui::ColorImage::from_rgba_unmultiplied(size, &frame.rgba);
        match self.tex.as_mut() {
            Some(tex) if self.tex_size == size => tex.set(color, egui::TextureOptions::LINEAR),
            _ => {
                self.tex =
                    Some(ctx.load_texture("clip-preview", color, egui::TextureOptions::LINEAR));
                self.tex_size = size;
            }
        }
    }

    fn track_bits(&self) -> u8 {
        u8::from(self.mic) | (u8::from(self.voice) << 1) | (u8::from(self.app) << 2)
    }

    fn toggle_play(&mut self) {
        self.playing = !self.playing;
        if let Some(e) = &self.engine {
            if self.playing {
                e.send(PlayCmd::Play);
            } else {
                e.send(PlayCmd::Pause);
            }
        }
    }

    fn seek(&mut self, ms: u64) {
        self.pos = ms.clamp(self.start, self.end.max(self.start));
        if let Some(e) = &self.engine {
            e.send(PlayCmd::Seek(self.pos));
        }
    }

    fn set_trim(&mut self, start: u64, end: u64) {
        let duration = self.info.duration_ms.max(1);
        self.start = start.min(duration.saturating_sub(MIN_TRIM_MS));
        self.end = end.clamp(self.start + MIN_TRIM_MS, duration);
        self.pos = self.pos.clamp(self.start, self.end);
        if let Some(e) = &self.engine {
            e.send(PlayCmd::Trim {
                start: self.start,
                end: self.end,
            });
        }
    }

    fn set_tracks(&mut self, mic: bool, voice: bool, app: bool) {
        self.mic = mic;
        self.voice = voice;
        self.app = app;
        if let Some(e) = &self.engine {
            e.send(PlayCmd::Tracks(self.track_bits()));
        }
    }

    fn edit(&self) -> ClipEdit {
        ClipEdit {
            start_ms: self.start,
            end_ms: self.end,
            crop: self.crop,
            app_audio: self.app,
            voice_audio: self.voice,
            mic_audio: self.mic,
        }
    }

    // ----------------------------------------------------------------------------------------
    // Drawing
    // ----------------------------------------------------------------------------------------

    fn header(&mut self, ui: &mut egui::Ui, close: &mut bool) {
        ui.horizontal(|ui| {
            ui_kit::clips_lockup(ui, 18.0, 16.0);
            ui.add_space(space::M);
            let hint = self.meta.display_name();
            ui.add_sized(
                [340.0, 30.0],
                ui_kit::field(&mut self.title).hint_text(&hint),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui_kit::icon_button(ui, ph::X, "Fechar", ui_kit::IconState::Normal).clicked() {
                    *close = true;
                }
            });
        });
    }

    fn video(&mut self, ui: &mut egui::Ui) {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(W, VIDEO_H), Sense::click());
        let painter = ui.painter_at(rect);
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::radius::CARD),
            Color32::BLACK,
        );
        let (cw, ch) = crop_size(self.info.width.max(1), self.info.height.max(1), self.crop);
        let aspect = cw as f32 / ch.max(1) as f32;
        let dest = fit(rect.shrink(1.0), aspect);
        match &self.tex {
            Some(tex) => {
                let u = cw as f32 / self.info.width.max(1) as f32;
                let v = ch as f32 / self.info.height.max(1) as f32;
                let uv = Rect::from_center_size(Pos2::new(0.5, 0.5), Vec2::new(u, v));
                painter.image(tex.id(), dest, uv, Color32::WHITE);
            }
            None => {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Preparando o vídeo...",
                    theme::body(14.0),
                    theme::NEVOA(),
                );
            }
        }
        if !self.playing {
            draw_play_badge(&painter, rect.center());
        }
        if resp.clicked() {
            self.toggle_play();
        }
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click_and_drag());
        let duration = self.info.duration_ms.max(1);
        let x_of = |ms: u64| {
            egui::lerp(
                rect.left()..=rect.right(),
                (ms.min(duration) as f32) / duration as f32,
            )
        };
        let ms_of = |x: f32| {
            let t = ((x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
            (t as f64 * duration as f64).round() as u64
        };
        if resp.drag_started() {
            if let Some(p) = resp.interact_pointer_pos() {
                let ds = (p.x - x_of(self.start)).abs();
                let de = (p.x - x_of(self.end)).abs();
                self.drag = Some(if ds.min(de) <= 12.0 {
                    if ds <= de {
                        Drag::Start
                    } else {
                        Drag::End
                    }
                } else {
                    Drag::Seek
                });
            }
        }
        if let (Some(pointer), Some(drag)) = (resp.interact_pointer_pos(), self.drag) {
            if resp.dragged() || resp.drag_started() {
                let ms = ms_of(pointer.x);
                match drag {
                    Drag::Start => {
                        let end = self.end;
                        self.set_trim(ms, end);
                    }
                    Drag::End => {
                        let start = self.start;
                        self.set_trim(start, ms);
                    }
                    Drag::Seek => self.pos = ms.clamp(self.start, self.end),
                }
            }
        }
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                self.seek(ms_of(p.x));
                self.drag = None;
            }
        }
        if resp.drag_stopped() {
            if self.drag == Some(Drag::Seek) {
                if let Some(p) = resp.interact_pointer_pos() {
                    self.seek(ms_of(p.x));
                }
            }
            self.drag = None;
        }

        let painter = ui.painter_at(rect);
        let rail = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 8.0));
        painter.rect_filled(rail, CornerRadius::same(4), theme::TRILHO());
        let sel = Rect::from_min_max(
            Pos2::new(x_of(self.start), rail.top()),
            Pos2::new(x_of(self.end), rail.bottom()),
        );
        painter.rect_filled(
            sel,
            CornerRadius::same(4),
            theme::ABAJUR.gamma_multiply(0.55),
        );
        let head = x_of(self.pos);
        painter.line_segment(
            [
                Pos2::new(head, rect.top() + 4.0),
                Pos2::new(head, rect.bottom() - 4.0),
            ],
            Stroke::new(2.0, Color32::WHITE),
        );
        for x in [x_of(self.start), x_of(self.end)] {
            let handle =
                Rect::from_center_size(Pos2::new(x, rect.center().y), Vec2::new(6.0, 20.0));
            painter.rect_filled(handle, CornerRadius::same(3), Color32::WHITE);
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::M;
            let (icon, hover) = if self.playing {
                (ph::PAUSE, "Pausar")
            } else {
                (ph::PLAY, "Reproduzir")
            };
            if ui_kit::icon_button(ui, icon, hover, ui_kit::IconState::Normal).clicked() {
                self.toggle_play();
            }
            ui.label(
                RichText::new(format!(
                    "{} / {}",
                    clock(self.pos),
                    clock(self.end.saturating_sub(self.start))
                ))
                .font(theme::body(12.5))
                .color(theme::NEVOA()),
            );
            ui.add_space(space::S);
            ui.label(
                RichText::new(ph::SPEAKER_HIGH)
                    .font(theme::body(15.0))
                    .color(theme::NEVOA()),
            );
            let mut volume = self.volume as f64;
            if ui_kit::slider(ui, &mut volume, 110.0).changed() {
                self.volume = volume as f32;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (mut mic, mut voice, mut app) = (self.mic, self.voice, self.app);
                for (label, icon, on) in [
                    ("App", ph::SPEAKER_SIMPLE_HIGH, &mut app),
                    ("Voz", ph::USERS, &mut voice),
                    ("Mic", ph::MICROPHONE, &mut mic),
                ] {
                    if ui_kit::pill_button(ui, &format!("{icon} {label}"), *on).clicked() {
                        *on = !*on;
                    }
                }
                self.set_tracks(mic, voice, app);
            });
        });
    }

    fn footer(&mut self, ui: &mut egui::Ui, owner: isize, tx: &UnboundedSender<Cmd>) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            let crops = [
                (ClipCrop::Original, "Original"),
                (ClipCrop::Portrait, "9:16"),
                (ClipCrop::Landscape, "16:9"),
            ];
            for (crop, label) in crops {
                if ui_kit::pill_button(ui, label, self.crop == crop).clicked() {
                    self.crop = crop;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = space::M;
                if let Some(what) = self.busy.clone() {
                    ui.spinner();
                    ui.label(
                        RichText::new(what)
                            .font(theme::body(12.5))
                            .color(theme::NEVOA()),
                    );
                    return;
                }
                if ui_kit::button(ui, Kind::Primary, Some(ph::CHECK), "Salvar").clicked() {
                    let title =
                        (!self.title.trim().is_empty()).then(|| self.title.trim().to_string());
                    let _ = tx.send(Cmd::ClipWrite {
                        path: self.path.clone(),
                        title,
                        edit: self.edit(),
                    });
                    self.busy = Some("Salvando...".into());
                }
                if ui_kit::button(
                    ui,
                    Kind::Secondary,
                    Some(ph::DOWNLOAD_SIMPLE),
                    "Salvar como",
                )
                .clicked()
                {
                    let name = format!("{}.mp4", safe_name(&self.meta.display_name()));
                    let filter = ("Vídeo MP4".to_string(), "*.mp4".to_string());
                    match crate::filedlg::save(
                        (owner != 0).then_some(owner),
                        "Salvar clipe como",
                        &name,
                        (&filter.0, &filter.1),
                        "mp4",
                    ) {
                        Ok(Some(dst)) => {
                            let _ = tx.send(Cmd::ClipExport {
                                path: self.path.clone(),
                                dst,
                                start_ms: self.start,
                                end_ms: self.end,
                                crop: self.crop,
                                mic: self.mic,
                                voice: self.voice,
                                app: self.app,
                            });
                            self.busy = Some("Exportando...".into());
                        }
                        Ok(None) => {}
                        Err(e) => self.notice = Some((false, e)),
                    }
                }
                if ui_kit::button(ui, Kind::Secondary, Some(ph::COPY), "Copiar arquivo").clicked() {
                    let _ = tx.send(Cmd::ClipCopy {
                        path: self.path.clone(),
                    });
                    self.notice = Some((true, "Copiando o arquivo...".into()));
                }
                if ui_kit::button(
                    ui,
                    Kind::Secondary,
                    Some(ph::PAPER_PLANE_RIGHT),
                    "Compartilhar",
                )
                .clicked()
                {
                    self.share = true;
                }
            });
        });
    }
}

/// A frame ready for the UI (already downscaled for the texture).
struct Frame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    pts_ms: u64,
}

enum EngineMsg {
    Frame(Frame),
    Failed(String),
}

enum PlayCmd {
    Play,
    Pause,
    Seek(u64),
    Trim { start: u64, end: u64 },
    Tracks(u8),
    Stop,
}

/// The playback thread's handles; dropping it stops the thread (and the output stream).
struct Engine {
    cmds: Sender<PlayCmd>,
    frames: Receiver<EngineMsg>,
    gain: Arc<Gain>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Engine {
    fn send(&self, cmd: PlayCmd) {
        let _ = self.cmds.send(cmd);
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.cmds.send(PlayCmd::Stop);
        // Not joined: the thread may be opening the output device (up to a few seconds). It sees
        // the Stop as soon as it gets to the loop, and then closes the stream on its own.
        self.thread.take();
    }
}

#[cfg(windows)]
fn run(
    path: PathBuf,
    fps: u32,
    audio_tracks: u8,
    cmds: Receiver<PlayCmd>,
    frames: SyncSender<EngineMsg>,
    gain: Arc<Gain>,
    mixer: Arc<vox_client_core::audio::Mixer>,
) {
    use std::sync::atomic::{AtomicBool, AtomicU32};
    use vox_capture::clips::media::{decode_audio, AudioMask, ClipAudio, ClipFile, VideoFrame};
    use vox_client_core::audio::device::{AudioIo, PlaybackConfig};
    use vox_client_core::audio::{SourceCtl, SourceId};

    let t0 = Instant::now();
    let mut file = match ClipFile::open_preview(&path, fps, PREVIEW_MAX_W as u32) {
        Ok(f) => f,
        Err(e) => {
            let _ = frames.try_send(EngineMsg::Failed(format!("Não consegui ler o vídeo: {e}")));
            return;
        }
    };
    let duration = file.info().duration_ms.max(1);
    // The first frame goes to the screen before the audio device is even opened: opening WASAPI on
    // a machine without a playback endpoint can take seconds, and the video must not wait for it.
    let mut shown = u64::MAX;
    if let Ok(Some((frame, pts))) = file.next_frame() {
        shown = pts;
        let _ = frames.try_send(EngineMsg::Frame(preview_frame(frame)));
    }
    tracing::info!(target: "clips-play", "video opened in {} ms", t0.elapsed().as_millis());

    let t1 = Instant::now();
    let io = AudioIo::start(
        None,
        Some(PlaybackConfig {
            device: None,
            mixer: mixer.clone(),
            deafened: Arc::new(AtomicBool::new(false)),
            volume: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            apm: None,
        }),
    );
    tracing::info!(
        target: "clips-play",
        "audio device playback_ok={} in {} ms",
        io.playback_ok,
        t1.elapsed().as_millis()
    );
    let t2 = Instant::now();
    let audio = if io.playback_ok && audio_tracks > 0 {
        decode_audio(&path, audio_tracks).unwrap_or_else(|e| {
            tracing::warn!(target: "clips-play", "audio decode failed: {e}");
            ClipAudio::default()
        })
    } else {
        ClipAudio::default()
    };
    tracing::info!(
        target: "clips-play",
        "audio decoded {} tracks in {} ms",
        audio.tracks.len(),
        t2.elapsed().as_millis()
    );
    let mut source: SourceId = mixer.add_stream_source_with(SourceCtl::new(gain.clone(), None));
    let mut mask = AudioMask::ALL;
    // Headroom divisor for the selection, decided once over the whole range (Trim/Tracks recompute
    // it) so every 10 ms slice plays at the same level and the preview matches the export.
    let mut scale = 1usize;
    let mut start = 0u64;
    let mut end = duration;
    let mut pos = 0u64;
    let mut queued = 0u64;
    let mut playing = false;
    let mut anchor = Instant::now();
    let mut anchor_pos = 0u64;
    let mut pending: Option<(VideoFrame, u64)> = None;
    let mut stats_at = Instant::now();

    let rearm = |mixer: &vox_client_core::audio::Mixer, source: &mut SourceId, gain: &Arc<Gain>| {
        mixer.remove_source(*source);
        *source = mixer.add_stream_source_with(SourceCtl::new(gain.clone(), None));
    };

    'playback: loop {
        let mut stop = false;
        while let Ok(cmd) = cmds.try_recv() {
            match cmd {
                PlayCmd::Play => {
                    if pos >= end || pos < start {
                        pos = start;
                        let _ = file.seek(pos);
                        pending = None;
                        shown = u64::MAX;
                    }
                    playing = true;
                    anchor = Instant::now();
                    anchor_pos = pos;
                    rearm(&mixer, &mut source, &gain);
                    queued = pos;
                }
                PlayCmd::Pause => {
                    playing = false;
                    rearm(&mixer, &mut source, &gain);
                }
                PlayCmd::Seek(ms) => {
                    pos = ms.clamp(start, end);
                    anchor = Instant::now();
                    anchor_pos = pos;
                    if file.seek(pos).is_ok() {
                        pending = None;
                        shown = u64::MAX;
                    }
                    rearm(&mixer, &mut source, &gain);
                    queued = pos;
                }
                PlayCmd::Trim { start: s, end: e } => {
                    start = s.min(duration.saturating_sub(1));
                    end = e.clamp(start + 1, duration);
                    scale = audio.headroom(start, end, mask);
                    if pos < start || pos >= end {
                        pos = start;
                        let _ = file.seek(pos);
                        pending = None;
                        shown = u64::MAX;
                        anchor = Instant::now();
                        anchor_pos = pos;
                        rearm(&mixer, &mut source, &gain);
                        queued = pos;
                    }
                }
                PlayCmd::Tracks(bits) => {
                    mask = AudioMask {
                        mic: bits & 1 != 0,
                        voice: bits & 2 != 0,
                        app: bits & 4 != 0,
                    };
                    scale = audio.headroom(start, end, mask);
                    rearm(&mixer, &mut source, &gain);
                    queued = pos;
                }
                PlayCmd::Stop => stop = true,
            }
        }
        if stop {
            break;
        }
        if playing {
            pos = anchor_pos + anchor.elapsed().as_millis() as u64;
            if pos >= end {
                // Loop the selection, like Discord's editor preview.
                pos = start;
                anchor = Instant::now();
                anchor_pos = pos;
                let _ = file.seek(pos);
                pending = None;
                shown = u64::MAX;
                rearm(&mixer, &mut source, &gain);
                queued = pos;
            }
            while queued < pos + AUDIO_LEAD_MS && queued < end {
                let to = (queued + 10).min(end);
                let pcm = audio.mix_at(queued, to, mask, scale);
                if !pcm.is_empty() {
                    mixer.push(source, &pcm);
                }
                queued = to;
            }
        }

        // Video: the newest frame at or before the clock, keeping one frame of lookahead.
        let mut newest: Option<(VideoFrame, u64)> = None;
        loop {
            let item = match pending.take() {
                Some(x) => Some(x),
                None => match file.next_frame() {
                    Ok(x) => x,
                    Err(e) => {
                        let _ = frames.try_send(EngineMsg::Failed(format!("O vídeo parou: {e}")));
                        break 'playback;
                    }
                },
            };
            let Some((frame, pts)) = item else { break };
            if pts > pos {
                pending = Some((frame, pts));
                break;
            }
            newest = Some((frame, pts));
        }
        if let Some((frame, pts)) = newest {
            if pts != shown {
                shown = pts;
                let _ = frames.try_send(EngineMsg::Frame(preview_frame(frame)));
            }
        }
        if stats_at.elapsed() >= Duration::from_secs(1) {
            stats_at = Instant::now();
            if let Some(st) = mixer.source_stats(source) {
                // Verification: with the softened underrun + the 300 ms lead, `underruns` should
                // stay flat during playback and `overflow_drops` stay 0 (lead < the 600 ms cap).
                tracing::info!(
                    target: "clips-play",
                    queued_ms = st.queued_samples as u64 / 96,
                    underruns = st.underruns,
                    overflow_drops = st.overflow_drops,
                    "clip playback audio"
                );
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Downscale a decoded frame for the texture (the pane never shows more than 1280 px wide).
#[cfg(windows)]
fn preview_frame(mut frame: vox_capture::clips::media::VideoFrame) -> Frame {
    let w = frame.width as usize;
    if w > PREVIEW_MAX_W && frame.rgba.len() >= w * frame.height as usize * 4 {
        let nh = (frame.height as usize * PREVIEW_MAX_W / w).max(1);
        let mut out = vec![0u8; PREVIEW_MAX_W * nh * 4];
        let cols: Vec<usize> = (0..PREVIEW_MAX_W)
            .map(|x| x * w / PREVIEW_MAX_W * 4)
            .collect();
        for y in 0..nh {
            let row = y * frame.height as usize / nh * w * 4;
            let mut d = y * PREVIEW_MAX_W * 4;
            for &sx in &cols {
                let s = row + sx;
                out[d..d + 4].copy_from_slice(&frame.rgba[s..s + 4]);
                d += 4;
            }
        }
        frame.rgba = out;
        frame.width = PREVIEW_MAX_W as u32;
        frame.height = nh as u32;
    }
    Frame {
        width: frame.width,
        height: frame.height,
        rgba: frame.rgba,
        pts_ms: frame.pts_ms,
    }
}

/// The largest rectangle of `aspect` that fits in `area`, centered.
fn fit(area: Rect, aspect: f32) -> Rect {
    let (aw, ah) = (area.width().max(1.0), area.height().max(1.0));
    let (w, h) = if aw / ah > aspect {
        (ah * aspect, ah)
    } else {
        (aw, aw / aspect.max(0.01))
    };
    Rect::from_center_size(area.center(), Vec2::new(w, h))
}

fn draw_play_badge(painter: &egui::Painter, center: Pos2) {
    painter.circle_filled(center, 30.0, Color32::from_black_alpha(150));
    painter.text(
        center + Vec2::new(0.0, 1.0),
        Align2::CENTER_CENTER,
        ph::PLAY,
        theme::body(26.0),
        Color32::WHITE,
    );
}

/// `m:ss` (the timeline's labels).
fn clock(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// A title that can be a file name on Windows.
fn safe_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) { '-' } else { c })
        .collect();
    out = out.trim().trim_matches('.').to_string();
    if out.is_empty() {
        "clipe".into()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_becomes_a_file_name() {
        assert_eq!(safe_name("Golaço: 2 x 1?"), "Golaço- 2 x 1-");
        assert_eq!(safe_name("   "), "clipe");
        assert_eq!(safe_name("..."), "clipe");
        assert_eq!(safe_name("normal"), "normal");
    }

    #[test]
    fn the_video_fits_the_pane() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 400.0));
        let r = fit(area, 16.0 / 9.0);
        assert!((r.height() - 225.0).abs() < 0.01);
        let r = fit(area, 9.0 / 16.0);
        assert!((r.width() - 225.0).abs() < 0.01);
    }

    #[test]
    fn the_tracks_map_to_the_mask() {
        let p = |mic, voice, app| u8::from(mic) | (u8::from(voice) << 1) | (u8::from(app) << 2);
        assert_eq!(p(true, true, true), 7);
        assert_eq!(p(false, true, false), 2);
        assert_eq!(p(false, false, false), 0);
    }
}
