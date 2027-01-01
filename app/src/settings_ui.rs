//! Configurações (v1.4): the client's own settings window, full screen — the icon rail with the
//! groups, the page list of the open group and the page itself (a child module of `app`, so it
//! uses the app's private helpers).
//!
//! Groups ([`SettingsGroup`]) and pages ([`SettingsPage`]):
//! - Conta: Minha conta (picture, personal password, claim owner), Perfis (display name, bio,
//!   colour), Privacidade e segurança (local data, sign out), Dispositivos (remembered computers),
//!   Criptografia (end-to-end encryption of messages and calls).
//! - Aplicativo: Aparência (theme, interface scale, launch cinematic), Acessibilidade (reduced
//!   motion, zoom), Idioma, Atalhos (global keyboard shortcuts) and Clipes (recording folder,
//!   quality, hotkey, auto-delete).
//! - Voz: Voz (devices and output volume, the mic test and the input sensitivity, noise
//!   suppression, push-to-talk, the voice changer, alert sounds, the soundboard) and Vídeo (the
//!   camera, hardware acceleration and the encoder, the Go Live defaults, watching streams).
//! - Texto: Texto e imagens (link previews, images, quality, "Jogando X") and Notificações
//!   (Windows notifications, the tray, chat sounds).
//! - Avançado: Configurações avançadas (server, settings and logs folders, version) and Sobre.
//!
//! The window is an egui area that covers the app: the client's rail (`theme::PAINEL`), the page
//! list beside it and the page on `theme::CHAT`. The airspace code cuts the calls' videos where
//! the window covers them.

use std::path::PathBuf;
use std::sync::OnceLock;

use eframe::egui::{self, Align, Align2, Color32, CornerRadius, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, UiBuilder, Vec2};
use vox_client_core::audio::gate::{HOLD_MAX_MS, HOLD_MIN_MS, THRESHOLD_MAX_DB, THRESHOLD_MIN_DB};
use vox_client_core::clips::events::{Game, IntegrationStatus};
use vox_client_core::{GateMode, NoiseLevel};

use super::notify::WinNotify;
use super::{App, MicTestUi, FOCUS_AUDIO_HOVER, NOISE_FALLBACK_TEXT};
use crate::backend::{Cmd, E2eeCmd};
use crate::forms::{self, note, note_colored, row};
use crate::settings::{AutoDeleteSettings, ClipResolution, Preset};
use crate::theme::{self, ph, size, space, stroke};
use crate::ui_kit::{self, IconState, Kind, Size};
use crate::meter;
use crate::settings::clip_hotkey_conflicts;

/// The sections of the settings window, in the order of the client's own list. The icon rail
/// groups them ([`SettingsGroup`]); the second column lists the pages of the open group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsPage {
    #[default]
    Account,
    Profiles,
    Privacy,
    Devices,
    Encryption,
    Appearance,
    Accessibility,
    Language,
    Voice,
    Keybinds,
    Video,
    Chat,
    Notifications,
    Clips,
    Advanced,
    About,
}

/// The groups of the icon rail, as Discord draws them: one icon per area, the pages of the area
/// in the column beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsGroup {
    Account,
    App,
    Voice,
    Text,
    Advanced,
}

impl SettingsGroup {
    const ALL: [SettingsGroup; 5] = [SettingsGroup::Account, SettingsGroup::App, SettingsGroup::Voice, SettingsGroup::Text, SettingsGroup::Advanced];

    fn label(self) -> &'static str {
        match self {
            SettingsGroup::Account => "Conta",
            SettingsGroup::App => "Aplicativo",
            SettingsGroup::Voice => "Voz",
            SettingsGroup::Text => "Texto",
            SettingsGroup::Advanced => "Avançado",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            SettingsGroup::Account => ph::USER,
            SettingsGroup::App => ph::PAINT_BRUSH,
            SettingsGroup::Voice => ph::SPEAKER_HIGH,
            SettingsGroup::Text => ph::CHAT_CENTERED_TEXT,
            SettingsGroup::Advanced => ph::WRENCH,
        }
    }

    fn pages(self) -> &'static [SettingsPage] {
        match self {
            SettingsGroup::Account => &[SettingsPage::Account, SettingsPage::Profiles, SettingsPage::Privacy, SettingsPage::Devices, SettingsPage::Encryption],
            SettingsGroup::App => &[SettingsPage::Appearance, SettingsPage::Accessibility, SettingsPage::Language, SettingsPage::Keybinds, SettingsPage::Clips],
            SettingsGroup::Voice => &[SettingsPage::Voice, SettingsPage::Video],
            SettingsGroup::Text => &[SettingsPage::Chat, SettingsPage::Notifications],
            SettingsGroup::Advanced => &[SettingsPage::Advanced, SettingsPage::About],
        }
    }
}

impl SettingsPage {
    pub const ALL: [SettingsPage; 16] = [
        SettingsPage::Account,
        SettingsPage::Profiles,
        SettingsPage::Privacy,
        SettingsPage::Devices,
        SettingsPage::Encryption,
        SettingsPage::Appearance,
        SettingsPage::Accessibility,
        SettingsPage::Language,
        SettingsPage::Voice,
        SettingsPage::Keybinds,
        SettingsPage::Video,
        SettingsPage::Chat,
        SettingsPage::Notifications,
        SettingsPage::Clips,
        SettingsPage::Advanced,
        SettingsPage::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            SettingsPage::Account => "Minha conta",
            SettingsPage::Profiles => "Perfis",
            SettingsPage::Privacy => "Privacidade e segurança",
            SettingsPage::Devices => "Dispositivos",
            SettingsPage::Encryption => "Criptografia",
            SettingsPage::Appearance => "Aparência",
            SettingsPage::Accessibility => "Acessibilidade",
            SettingsPage::Language => "Idioma",
            SettingsPage::Voice => "Voz",
            SettingsPage::Keybinds => "Atalhos",
            SettingsPage::Video => "Vídeo",
            SettingsPage::Chat => "Texto e imagens",
            SettingsPage::Notifications => "Notificações",
            SettingsPage::Clips => "Clipes",
            SettingsPage::Advanced => "Configurações avançadas",
            SettingsPage::About => "Sobre",
        }
    }

    fn group(self) -> SettingsGroup {
        for g in SettingsGroup::ALL {
            if g.pages().contains(&self) {
                return g;
            }
        }
        SettingsGroup::Account
    }

    /// A plain name for files and logs (the screenshots: `settings-<slug>.png`).
    pub fn slug(self) -> &'static str {
        match self {
            SettingsPage::Account => "conta",
            SettingsPage::Profiles => "perfis",
            SettingsPage::Privacy => "privacidade",
            SettingsPage::Devices => "dispositivos",
            SettingsPage::Encryption => "criptografia",
            SettingsPage::Appearance => "aparencia",
            SettingsPage::Accessibility => "acessibilidade",
            SettingsPage::Language => "idioma",
            SettingsPage::Voice => "voz",
            SettingsPage::Keybinds => "atalhos",
            SettingsPage::Video => "video",
            SettingsPage::Chat => "texto",
            SettingsPage::Notifications => "notificacoes",
            SettingsPage::Clips => "clipes",
            SettingsPage::Advanced => "avancado",
            SettingsPage::About => "sobre",
        }
    }
}

/// Width of the icon rail (the groups).
const RAIL_W: f32 = 72.0;
/// Width of the second column (the pages of the open group).
const NAV_W: f32 = 218.0;
/// Height of the page header (its title, the ESC hint and the ✕).
const HEAD_H: f32 = 64.0;
/// Left and right padding of a page (Discord's 40).
const PAGE_PAD: f32 = 40.0;

/// A settings row with the client's switch on the right ("Cena de abertura", "Reduzir
/// animações"...). `hover` explains the switch. Returns true when it changed.
fn toggle(ui: &mut egui::Ui, label: &str, value: &mut bool, hover: Option<&str>) -> bool {
    let r = row(ui, label, |ui| ui_kit::switch(ui, value, ""));
    if let Some(text) = hover {
        r.clone().on_hover_text(text);
    }
    r.changed()
}

/// A slider with the value as a quiet label before it, the way the client shows a percentage
/// (no boxed value on the track). The response is returned so a caller can also see when the
/// drag ended (`drag_stopped`/`clicked`).
/// The line under a game switch: whether its integration file is in place.
fn integration_status_row(ui: &mut egui::Ui, on: bool, status: Option<&IntegrationStatus>) {
    let (text, color) = if !on {
        ("Desligado".to_string(), theme::NEVOA())
    } else {
        match status {
            Some(s) if s.installed && s.game == Game::League => ("API local do jogo pronta".to_string(), theme::ONLINE),
            Some(s) if s.installed && s.game == Game::ArenaBreakoutInfinite => ("Log do jogo encontrado".to_string(), theme::ONLINE),
            Some(s) if s.installed => ("Integração instalada".to_string(), theme::ONLINE),
            Some(s) if s.path.is_none() => ("Jogo não encontrado neste PC".to_string(), theme::NEVOA_CLARA()),
            Some(s) => (format!("Falhou: {}", s.error.clone().unwrap_or_default()), theme::DANGER_IDLE),
            None => ("—".to_string(), theme::NEVOA()),
        }
    };
    note_colored(ui, text, true, color);
}

fn slider_pct(ui: &mut egui::Ui, value: &mut i32, range: std::ops::RangeInclusive<i32>) -> egui::Response {    let text = format!("{value}%");
    let mut v = *value as f64;
    let r = forms::slider(ui, text, &mut v, *range.start() as f64..=*range.end() as f64, 5.0);
    if r.changed() {
        *value = v.round() as i32;
    }
    r
}

/// This run's logs folder ("Sobre" → "Abrir pasta dos registros"), set once at startup.
static LOG_DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn set_log_dir(dir: PathBuf) {
    let _ = LOG_DIR.set(dir);
}

/// What the page changed this frame (applied after the window is drawn).
#[derive(Default)]
struct Changes {
    /// Something to write to settings.json.
    save: bool,
    /// Push-to-talk changed (re-arms the hook, which also saves).
    ptt: bool,
    gate: bool,
    toggle_test: bool,
    test_alert: bool,
}

impl App {
    /// Open the settings on `page`.
    pub fn open_settings_at(&mut self, page: SettingsPage) {
        self.settings_ui.page = page;
        self.open_settings();
    }

    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        // "Alterar pasta" ran the native picker on its own thread; its answer lands here first.
        self.poll_clip_folder();
        // "Configurar câmera" opened from here: Settings waits behind it (shown again on close).
        if !self.settings_ui.open || self.settings_ui.cam.window {
            return;
        }
        let mut ch = Changes::default();
        let mut close = false;
        let devices_before = (self.settings.input_device.clone(), self.settings.output_device.clone());
        let screen = ctx.content_rect();
        // v1.4: the client's settings are the whole window, not a floating box: the icon rail,
        // the group's page list and the page itself, on the three greys the client uses.
        egui::Area::new(egui::Id::new("settings_window")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            ui.set_min_size(screen.size());
            ui.set_max_size(screen.size());
            ui.painter().rect_filled(screen, CornerRadius::ZERO, theme::CHAT());
            // The window is on top of the app: swallow the clicks that land on its greys.
            let _ = ui.allocate_rect(screen, Sense::click());
            let full = Rect::from_min_size(screen.min, screen.size());
            self.settings_rail(ui, full);
            self.settings_nav(ui, full);
            let content = Rect::from_min_max(Pos2::new(full.left() + RAIL_W + NAV_W, full.top()), full.max);
            close |= self.settings_page(ui, content, &mut ch);
        });
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if escape && !self.settings_ui.capturing_key && !self.settings_ui.capturing_clip_key && !self.keys.capture_just_ended() && !egui::Popup::is_any_open(ctx) {
            close = true;
        }
        self.apply_settings_changes(ch, devices_before, close);
    }

    /// The folder picker of Clips → "Alterar pasta": its thread finished while the settings may
    /// even be closed. The new folder takes over through the backend, which moves the clips.
    fn poll_clip_folder(&mut self) {
        let Some(rx) = &self.settings_ui.folder_rx else { return };
        let answer = match rx.try_recv() {
            Ok(a) => a,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.settings_ui.folder_rx = None;
                return;
            }
        };
        self.settings_ui.folder_rx = None;
        match answer {
            Ok(Some(to)) => {
                let Some(old) = self.settings.clips.folder() else { return };
                if old == to {
                    return;
                }
                let tx = self.backend.tx.clone();
                let _ = tx.send(Cmd::ClipsMoveFolder { dir: old, to });
            }
            Ok(None) => {}
            Err(e) => self.notice = Some(format!("{} {e}", ph::WARNING)),
        }
    }

    /// The icon rail: the account avatar on top, then one icon per group.
    fn settings_rail(&mut self, ui: &mut egui::Ui, full: Rect) {
        let rail = Rect::from_min_size(full.min, Vec2::new(RAIL_W, full.height()));
        ui.painter().rect_filled(rail, CornerRadius::ZERO, theme::NOITE());
        let mut r = ui.new_child(UiBuilder::new().max_rect(rail).layout(Layout::top_down(Align::Center)));
        r.spacing_mut().item_spacing.y = 6.0;
        r.add_space(14.0);
        let initial = self.me.as_ref().and_then(|u| u.username.chars().next()).map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into());
        let (av, resp) = r.allocate_exact_size(Vec2::splat(40.0), Sense::click());
        r.painter().circle_filled(av.center(), 20.0, theme::ABAJUR);
        r.painter().text(av.center(), Align2::CENTER_CENTER, &initial, theme::semibold(16.0), Color32::WHITE);
        if let Some(me) = &self.me {
            resp.clone().on_hover_text(format!("@{}", me.username));
        }
        if resp.clicked() {
            self.settings_ui.page = SettingsPage::Account;
        }
        r.add_space(10.0);
        let open = self.settings_ui.page.group();
        for g in SettingsGroup::ALL {
            let selected = g == open;
            let (rect, resp) = r.allocate_exact_size(Vec2::new(48.0, 42.0), Sense::click());
            let fill = if selected {
                theme::NAV_SELECIONADO()
            } else if resp.hovered() {
                theme::NAV_HOVER()
            } else {
                Color32::TRANSPARENT
            };
            r.painter().rect_filled(rect, CornerRadius::same(6), fill);
            let color = if selected { theme::GIZ() } else { theme::NEVOA_CLARA() };
            r.painter().text(rect.center(), Align2::CENTER_CENTER, g.icon(), theme::body(21.0), color);
            let resp = resp.on_hover_text(g.label());
            if resp.clicked() {
                self.settings_ui.page = g.pages()[0];
            }
        }
    }

    /// The second column: the open group's name and its pages, Discord's settings list.
    fn settings_nav(&mut self, ui: &mut egui::Ui, full: Rect) {
        let nav = Rect::from_min_max(Pos2::new(full.left() + RAIL_W, full.top()), Pos2::new(full.left() + RAIL_W + NAV_W, full.bottom()));
        ui.painter().rect_filled(nav, CornerRadius::ZERO, theme::PAINEL());
        ui.painter().vline(nav.left(), nav.y_range(), Stroke::new(stroke::HAIRLINE, theme::RISCO()));
        let mut n = ui.new_child(UiBuilder::new().max_rect(nav.shrink2(Vec2::new(12.0, 18.0))).layout(Layout::top_down(Align::Min)));
        n.spacing_mut().item_spacing.y = 2.0;
        let group = self.settings_ui.page.group();
        n.add_space(4.0);
        let _ = n.label(RichText::new(group.label().to_uppercase()).font(theme::semibold(12.0)).color(theme::NEVOA()));
        n.add_space(8.0);
        for p in group.pages() {
            let selected = self.settings_ui.page == *p;
            let clips = *p == SettingsPage::Clips;
            let row_h = if clips { 48.0 } else { 34.0 };
            let (rect, resp) = n.allocate_exact_size(Vec2::new(n.available_width(), row_h), Sense::click());
            let fill = if selected {
                theme::NAV_SELECIONADO()
            } else if resp.hovered() {
                theme::NAV_HOVER()
            } else {
                Color32::TRANSPARENT
            };
            n.painter().rect_filled(rect, CornerRadius::same(4), fill);
            let color = if selected { theme::GIZ() } else { theme::NEVOA_CLARA() };
            if clips {
                // The clips page is in testing: the glowing "Beta" tag sits above its label.
                let tag = Rect::from_min_size(
                    Pos2::new(rect.left() + 10.0, rect.top() + 6.0),
                    ui_kit::beta_tag_size(n.painter()),
                );
                let wave = ui_kit::beta_wave(&n);
                ui_kit::paint_beta_tag(n.painter(), tag, wave);
                n.painter().text(
                    Pos2::new(rect.left() + 10.0, rect.bottom() - 12.0),
                    Align2::LEFT_CENTER,
                    p.title(),
                    theme::body(16.0),
                    color,
                );
            } else {
                n.painter().text(Pos2::new(rect.left() + 10.0, rect.center().y), Align2::LEFT_CENTER, p.title(), theme::body(16.0), color);
            }
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                self.settings_ui.page = *p;
            }
        }
    }

    /// The chosen section: its title, the ESC hint and the ✕ in a fixed header, the page in a
    /// scroll area. Returns true when the ✕ or the ESC hint was clicked.
    fn settings_page(&mut self, ui: &mut egui::Ui, content: Rect, ch: &mut Changes) -> bool {
        let page = self.settings_ui.page;
        let head = Rect::from_min_size(content.min, Vec2::new(content.width(), HEAD_H));
        if page == SettingsPage::Clips {
            // The clips page carries the glowing "Beta" tag above its title.
            let tag = Rect::from_min_size(
                Pos2::new(head.left() + PAGE_PAD, head.top() + 10.0),
                ui_kit::beta_tag_size(ui.painter()),
            );
            let wave = ui_kit::beta_wave(ui);
            ui_kit::paint_beta_tag(ui.painter(), tag, wave);
            ui.painter().text(
                Pos2::new(head.left() + PAGE_PAD, head.top() + 42.0),
                Align2::LEFT_CENTER,
                page.title(),
                theme::semibold(20.0),
                theme::GIZ(),
            );
        } else {
            ui.painter().text(Pos2::new(head.left() + PAGE_PAD, head.center().y), Align2::LEFT_CENTER, page.title(), theme::semibold(20.0), theme::GIZ());
        }
        let mut close = false;
        // The client's ESC hint and the round ✕, in the header's right corner.
        let x_rect = Rect::from_center_size(Pos2::new(head.right() - 36.0, head.center().y), Vec2::splat(36.0));
        let esc_rect = Rect::from_center_size(Pos2::new(x_rect.left() - 28.0, head.center().y), Vec2::new(34.0, 26.0));
        let esc = ui.interact(esc_rect, egui::Id::new("settings_esc"), Sense::click());
        let esc_fill = if esc.hovered() { theme::MOVEL() } else { Color32::TRANSPARENT };
        ui.painter().rect(esc_rect, CornerRadius::same(4), esc_fill, Stroke::new(stroke::HAIRLINE, theme::RISCO()), egui::StrokeKind::Inside);
        ui.painter().text(esc_rect.center(), Align2::CENTER_CENTER, "ESC", theme::semibold(11.0), theme::NEVOA_CLARA());
        if esc.on_hover_text("Fechar (Esc)").clicked() {
            close = true;
        }
        if ui.put(x_rect, |ui: &mut egui::Ui| ui_kit::icon_button(ui, ph::X, "Fechar (Esc)", IconState::Normal)).clicked() {
            close = true;
        }

        let body = Rect::from_min_max(Pos2::new(content.left(), head.bottom()), content.max);
        let mut b = ui.new_child(UiBuilder::new().max_rect(body).layout(Layout::top_down(Align::Min)));
        b.set_clip_rect(body);
        egui::ScrollArea::vertical().id_salt(("settings_page", page.slug())).auto_shrink([false, false]).show(&mut b, |ui| {
            egui::Frame::new().inner_margin(Margin { left: 40, right: 40, top: 24, bottom: 64 }).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().slider_width = forms::SLIDER_W;
                ui.spacing_mut().item_spacing.y = 6.0;
                match page {
                    SettingsPage::Account => self.page_account(ui),
                    SettingsPage::Profiles => self.page_profiles(ui),
                    SettingsPage::Privacy => self.page_privacy(ui, ch),
                    SettingsPage::Devices => self.page_devices(ui, ch),
                    SettingsPage::Encryption => self.page_encryption(ui),
                    SettingsPage::Appearance => self.page_appearance(ui, ch),
                    SettingsPage::Accessibility => self.page_accessibility(ui, ch),
                    SettingsPage::Language => self.page_language(ui),
                    SettingsPage::Voice => self.page_voice(ui, ch),
                    SettingsPage::Keybinds => ch.ptt |= self.page_keybinds(ui),
                    SettingsPage::Video => self.page_video(ui, ch),
                    SettingsPage::Chat => self.page_chat(ui, ch),
                    SettingsPage::Notifications => self.page_notifications(ui, ch),
                    SettingsPage::Clips => self.page_clips(ui, ch),
                    SettingsPage::Advanced => self.page_advanced(ui),
                    SettingsPage::About => self.page_about(ui),
                }
                if std::mem::take(&mut self.settings_ui.scroll_end) {
                    // The screenshots' second half of a long page. A vertical delta only: asking
                    // the cursor into view also nudges the horizontal offset when the content is a
                    // little wider than the viewport, and the capture came out shifted sideways.
                    ui.scroll_with_delta(egui::Vec2::new(0.0, -100_000.0));
                }
                if let Some(dy) = self.settings_ui.scroll_by.take() {
                    // A screenshot of a middle section (the automatic-clips knobs).
                    ui.scroll_with_delta(egui::Vec2::new(0.0, dy));
                }
            });
        });
        close
    }

    /// After the window: the mic test, push-to-talk, saving, closing.
    fn apply_settings_changes(&mut self, ch: Changes, devices_before: (Option<String>, Option<String>), close: bool) {
        let mut save = ch.save;
        let mut ptt_changed = ch.ptt;
        if ch.gate {
            self.apply_gate_config();
            save = true;
        }
        if ch.toggle_test {
            if self.settings_ui.mic_test == MicTestUi::Off {
                self.start_mic_test();
            } else {
                self.stop_mic_test();
            }
        } else if self.settings_ui.mic_test != MicTestUi::Off && devices_before != (self.settings.input_device.clone(), self.settings.output_device.clone()) {
            // A different device was picked while testing: test that one.
            self.backend.send(Cmd::StopMicTest);
            self.start_mic_test();
        }
        if devices_before.0 != self.settings.input_device {
            self.apply_input_device();
        }
        if close {
            self.flush_camera_settings(false);
            self.stop_mic_test();
            self.settings_ui.mic_test_error = None;
            self.settings_ui.open = false;
            if self.settings_ui.capturing_key || self.settings_ui.capturing_clip_key || self.keys.capture.is_some() {
                self.keybinds_settings_closed();
                ptt_changed = true;
            }
        }
        if ch.test_alert {
            self.test_alert();
        }
        if ptt_changed {
            self.ptt_settings_changed();
        } else if save {
            self.save_settings();
        }
    }

    // ------------------------------------------------------------ Conta e perfil

    fn page_account(&mut self, ui: &mut egui::Ui) {
        let mut any = false;
        if self.profile_picture_section(ui) {
            any = true;
            forms::divider(ui);
        }
        if self.roles.supported {
            any = true;
            self.personal_password_section(ui);
        }
        if !any {
            let text = if self.me.is_none() {
                "Entre num servidor para mudar sua foto e sua senha pessoal: eles ficam guardados em cada servidor."
            } else {
                "Este servidor é de uma versão antiga: não tem foto de perfil nem senha pessoal."
            };
            note(ui, text, false);
        }
    }

    /// "Perfis": the name, the bio and the colour people see in this server.
    fn page_profiles(&mut self, ui: &mut egui::Ui) {
        if !self.profile_section(ui) {
            note(
                ui,
                if self.me.is_none() {
                    "Entre num servidor para montar seu perfil: o nome de exibição, a descrição e a cor valem para este servidor."
                } else {
                    "Este servidor é de uma versão antiga: ele não tem perfis (nome de exibição, descrição e cor)."
                },
                false,
            );
        }
    }

    /// "Privacidade e segurança": the local data the app keeps and the way out.
    fn page_privacy(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        forms::group_desc(ui, "Dados neste computador", "O KumaCord não tem telemetria: nada do que você faz aqui é enviado a outro lugar além do seu servidor.");
        row(ui, "Reações recentes", |ui| {
            let n = self.settings.recent_reactions.len();
            ui.label(RichText::new(if n == 0 { "Nenhuma".to_string() } else { format!("{n} guardada{}", if n == 1 { "" } else { "s" }) }).color(theme::NEVOA_CLARA()));
            if ui.add_enabled(n > 0, egui::Button::new("Limpar")).clicked() {
                self.settings.recent_reactions.clear();
                ch.save = true;
            }
        });
        row(ui, "Emojis recentes", |ui| {
            let n = self.settings.recent_emoji.len();
            ui.label(RichText::new(if n == 0 { "Nenhum".to_string() } else { format!("{n} guardado{}", if n == 1 { "" } else { "s" }) }).color(theme::NEVOA_CLARA()));
            if ui.add_enabled(n > 0, egui::Button::new("Limpar")).clicked() {
                self.settings.recent_emoji.clear();
                ch.save = true;
            }
        });
        note(ui, "As conversas, as fotos e os arquivos ficam no servidor de quem hospeda — não neste computador.", false);
        forms::divider(ui);
        forms::group_desc(ui, "Sessão", "Sair volta para a tela de entrada. O computador lembrado continua salvo em Dispositivos.");
        row(ui, "Sair deste computador", |ui| {
            if ui_kit::button(ui, Kind::Danger, Some(ph::SIGN_OUT), "Sair").clicked() {
                self.settings_ui.open = false;
                self.logout();
            }
        });
    }

    /// "Dispositivos": the servers where "Lembrar este computador" is on.
    fn page_devices(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        forms::group_desc(
            ui,
            "Computadores lembrados",
            "Cada servidor em que você marcou \"Lembrar este computador\" guarda um token de entrada criptografado pelo Windows. Esquecer apaga o token daqui.",
        );
        if self.settings.device_tokens.is_empty() {
            note(ui, "Nenhum servidor lembrado. Na tela de entrada, marque \"Lembrar este computador\" ao entrar.", false);
            return;
        }
        let mut forget: Option<String> = None;
        for key in self.settings.device_tokens.keys() {
            let (server, username) = key.split_once('|').unwrap_or((key.as_str(), ""));
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(username).font(theme::semibold(size::BODY)).color(theme::GIZ()));
                    ui.label(RichText::new(server).font(theme::body(size::SMALL)).color(theme::NEVOA()));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::TRASH), "Esquecer").clicked() {
                        forget = Some(key.clone());
                    }
                });
            });
            forms::divider(ui);
        }
        if let Some(key) = forget {
            self.settings.device_tokens.remove(&key);
            self.settings.device_token_servers.remove(&key);
            ch.save = true;
        }
    }

    /// "Criptografia": the end-to-end encryption of the messages and of the calls.
    fn page_encryption(&mut self, ui: &mut egui::Ui) {
        let info = self.e2ee.clone();
        forms::group_desc(
            ui,
            "Mensagens e chamadas",
            "Com a criptografia de ponta a ponta ligada, o texto dos canais e das mensagens diretas, a voz das chamadas e as fotos e os arquivos enviados são selados neste computador: o servidor guarda só o envelope, nunca a chave. A chave é repassada sozinha a cada membro. A voz usa uma chave derivada dela; cada foto ou arquivo usa um nonce próprio, e o servidor não consegue abrir nem gerar a miniatura.",
        );
        if self.me.is_none() {
            note(ui, "Entre num servidor para usar a criptografia: cada servidor tem a sua própria chave.", false);
            return;
        }
        if !info.supported {
            note(ui, "Este servidor é de uma versão antiga, sem o diretório de chaves. A criptografia fica desligada até o servidor ser atualizado.", false);
            return;
        }
        let admin = self.my_role().can_admin() || self.i_allow(vox_proto::perm::ADMINISTRATOR);
        // The quiet green of the "online" pills (the same fill the host panel uses).
        let green_bg = crate::theme::ONLINE_FUNDO();
        row(ui, "Canais do servidor", |ui| {
            if info.enabled {
                ui_kit::pill(ui, "Ligada", green_bg, theme::ONLINE_TINTA());
                if !info.has_key {
                    ui.label(RichText::new("sem a chave neste computador").font(theme::body(size::SMALL)).color(theme::AO_VIVO_TINTA()));
                }
            } else {
                ui_kit::pill(ui, "Desligada", theme::MOVEL(), theme::NEVOA());
            }
        });
        if !info.enabled {
            if admin {
                forms::indented(ui, |ui| {
                    if ui_kit::button(ui, Kind::Primary, Some(ph::LOCK_SIMPLE), "Ligar agora").clicked() {
                        self.e2ee_code = None;
                        self.backend.send(Cmd::E2ee(E2eeCmd::Enable));
                    }
                });
                note(ui, "Liga sozinha assim que um administrador abre o app nesta versão. O botão liga na hora: o servidor cria uma chave nova, as mensagens antigas continuam legíveis para quem já as tinha e só quem receber a chave lê as novas.", false);
            } else {
                note(ui, "Liga sozinha assim que um administrador abre o app nesta versão. Até lá, as mensagens dos canais vão em texto puro (as conversas diretas já vão seladas assim que a chave da outra pessoa chega).", false);
            }
        } else {
            note(ui, if info.has_key {
                "As mensagens novas dos canais são seladas com a chave deste servidor. As mensagens antigas continuam como estão."
            } else {
                "Este servidor está com a criptografia ligada, mas a chave não está neste computador. Sem ela, o texto dos canais aparece bloqueado e a voz não abre."
            }, false);
        }

        forms::divider(ui);
        forms::group_desc(ui, "Chave do servidor", "Uma chave por servidor. Quem tem a chave lê os canais e entra na voz; quem não tem recebe o código de quem tem.");
        row(ui, "Neste computador", |ui| {
            if info.has_key {
                ui_kit::pill(ui, "Presente", green_bg, theme::ONLINE_TINTA());
            } else {
                ui_kit::pill(ui, "Ausente", theme::PERIGO_FUNDO(), theme::AO_VIVO_TINTA());
            }
        });
        if info.enabled && info.has_key {
            row(ui, "Distribuir para os membros", |ui| {
                if ui_kit::button(ui, Kind::Secondary, Some(ph::USERS), "Distribuir").clicked() {
                    self.backend.send(Cmd::E2ee(E2eeCmd::SharePending));
                }
            });
            note(ui, "A chave é entregue sozinha a cada membro que publica a chave pública, a cada 15 segundos, enquanto qualquer pessoa que já a tem estiver com o app aberto. O botão força uma rodada agora.", false);
        }
        if info.has_key {
            row(ui, "Código para membros", |ui| {
                if ui_kit::button(ui, Kind::Secondary, Some(ph::KEY), "Mostrar código").clicked() {
                    self.backend.send(Cmd::E2ee(E2eeCmd::ServerCode));
                }
            });
            note(ui, "Serve para quem não recebeu a chave pelo servidor: a pessoa cola o código em \"Entrar com um código\", abaixo. O código dá acesso a este servidor — passe só para quem deve ler.", false);
            if let Some(code) = self.e2ee_code.clone() {
                forms::indented(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(RichText::new(&code).monospace().size(12.5).color(theme::NEVOA_CLARA())).wrap());
                        ui.horizontal(|ui| {
                            if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::COPY), "Copiar").clicked() {
                                ui.ctx().copy_text(code.clone());
                            }
                            if ui_kit::button_sized(ui, Kind::Ghost, Size::Small, None, "Esconder").clicked() {
                                self.e2ee_code = None;
                            }
                        });
                    });
                });
            }
        }
        if info.enabled && info.has_key && admin {
            row(ui, "Trocar a chave do servidor", |ui| {
                if self.e2ee_confirm_rotate {
                    if ui_kit::button(ui, Kind::Danger, Some(ph::ARROWS_CLOCKWISE), "Sim, trocar").clicked() {
                        self.e2ee_confirm_rotate = false;
                        self.e2ee_code = None;
                        self.backend.send(Cmd::E2ee(E2eeCmd::Rotate));
                    }
                    if ui_kit::button(ui, Kind::Secondary, None, "Cancelar").clicked() {
                        self.e2ee_confirm_rotate = false;
                    }
                } else if ui_kit::button(ui, Kind::Secondary, Some(ph::ARROWS_CLOCKWISE), "Trocar").clicked() {
                    self.e2ee_confirm_rotate = true;
                }
            });
            note(ui, "Cria uma chave nova e descarta os envelopes antigos: quem está no servidor agora recebe a nova sozinho; quem saiu (ou perdeu acesso) deixa de ler as mensagens novas. As mensagens antigas continuam legíveis neste computador. Use depois de remover alguém — ou se a chave pode ter vazado.", false);
        }
        row(ui, "Entrar com um código", |ui| {
            ui.add(ui_kit::field(&mut self.e2ee_import).hint_text("kc1s.…").desired_width(360.0));
            let ready = !self.e2ee_import.trim().is_empty();
            let clicked = ui.add_enabled_ui(ready, |ui| ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::KEY), "Usar")).inner.clicked();
            if clicked {
                let code = std::mem::take(&mut self.e2ee_import);
                self.e2ee_code = None;
                self.backend.send(Cmd::E2ee(E2eeCmd::Import { code }));
            }
        });
        note(ui, "O código é o mesmo para todo mundo neste servidor. Ao usar um, a chave antiga deste computador é trocada pela do código.", false);

        forms::divider(ui);
        forms::group_desc(ui, "Mensagens diretas", "As conversas privadas não usam a chave do servidor: cada dupla deriva uma chave só dos dois computadores. Nem o servidor consegue abrir.");
        row(ui, "Conversas privadas", |ui| {
            if info.dms {
                ui_kit::pill(ui, "Ligadas", green_bg, theme::ONLINE_TINTA());
            } else {
                ui_kit::pill(ui, "Desligadas", theme::MOVEL(), theme::NEVOA());
            }
            let n = info.peers.len();
            if n > 0 {
                ui.label(RichText::new(format!("{n} {} com chave conhecida", if n == 1 { "pessoa" } else { "pessoas" })).font(theme::body(size::SMALL)).color(theme::NEVOA()));
            }
        });
        note(ui, if info.dms {
            "As conversas com quem já abriu esta versão são seladas. Se a chave da outra pessoa ainda não chegou, o app retém a mensagem (e avisa) até ela chegar: a conversa não cai para texto puro. Quem usa uma versão antiga do app não publica chave — peça para atualizar."
        } else {
            "Este servidor ainda não publica as chaves públicas, então as conversas privadas ficam em texto puro."
        }, false);
        if !info.key_conflicts.is_empty() {
            let n = info.key_conflicts.len();
            row(ui, "Chave trocada", |ui| {
                ui_kit::pill(ui, "Atenção", theme::PERIGO_FUNDO(), theme::AVISO());
                ui.label(
                    RichText::new(format!("{n} {} com chave pública diferente da que este computador guardou", if n == 1 { "pessoa" } else { "pessoas" }))
                        .font(theme::body(size::SMALL))
                        .color(theme::NEVOA()),
                );
            });
            note(ui, "A primeira chave que o app viu de alguém fica guardada: se o servidor entregar outra depois, o app não usa, e a conversa com essa pessoa continua retida. Isso costuma ser um app reinstalado — a pessoa pode confirmar a troca por fora. Aceite só se você falou com ela.", true);
            row(ui, "Aceitar a chave nova", |ui| {
                if ui_kit::button(ui, Kind::Secondary, Some(ph::WARNING), "Aceitar").clicked() {
                    self.backend.send(Cmd::E2ee(E2eeCmd::AcceptPeerKeys));
                }
            });
        }

        forms::divider(ui);
        forms::group_desc(ui, "Chamadas", "A voz dos canais usa a chave do servidor e as chamadas privadas usam a chave da conversa. O servidor de mídia encaminha os quadros selados sem os abrir.");
        note(ui, "Sem a chave, o app não entra na voz de um canal criptografado: ele não abre a sala em texto puro.", false);

        if info.has_key {
            forms::divider(ui);
            forms::group_desc(ui, "Este computador", "Remove a chave daqui e o envelope guardado no servidor. As mensagens antigas continuam no servidor, ilegíveis para você sem a chave. A remoção não é desfeita sozinha: só um código novo instala outra chave.");
            if self.e2ee_confirm_forget {
                row(ui, "Remover a chave", |ui| {
                    if ui_kit::button(ui, Kind::Danger, Some(ph::TRASH), "Sim, remover").clicked() {
                        self.e2ee_confirm_forget = false;
                        self.e2ee_code = None;
                        self.backend.send(Cmd::E2ee(E2eeCmd::Forget));
                    }
                    if ui_kit::button(ui, Kind::Secondary, None, "Cancelar").clicked() {
                        self.e2ee_confirm_forget = false;
                    }
                });
            } else {
                row(ui, "Chave neste computador", |ui| {
                    if ui_kit::button(ui, Kind::Secondary, Some(ph::TRASH), "Remover").clicked() {
                        self.e2ee_confirm_forget = true;
                    }
                });
            }
        }
    }

    /// "Aparência": the theme, the interface scale and the launch cinematic.
    fn page_appearance(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        forms::group_desc(ui, "Tema", "Os mesmos cinzas do cliente, no escuro ou no claro. A troca vale na hora, sem reiniciar.");
        ui.horizontal(|ui| {
            // v1.5: the palette is a runtime value, so the chips are the whole setting.
            if forms::chip(ui, self.settings.theme == theme::Mode::Dark, "Escuro").clicked() {
                self.settings.theme = theme::Mode::Dark;
                ch.save = true;
            }
            if forms::chip(ui, self.settings.theme == theme::Mode::Light, "Claro").clicked() {
                self.settings.theme = theme::Mode::Light;
                ch.save = true;
            }
        });
        forms::divider(ui);
        forms::group_desc(ui, "Escala da interface", "Aumenta ou diminui tudo: textos, ícones, espaçamentos e janelas.");
        row(ui, "Tamanho", |ui| {
            if ui_kit::button_sized(ui, Kind::Ghost, Size::Small, None, "Padrão").clicked() {
                self.settings.ui_scale = 1.0;
                ch.save = true;
            }
            let mut pct = (self.settings.ui_scale * 100.0).round() as i32;
            let r = slider_pct(ui, &mut pct, 80..=150);
            if r.changed() {
                self.settings.ui_scale = pct as f32 / 100.0;
            }
            // The zoom is applied only after the button is released (see `App::logic`): applying
            // it mid-drag moves the rail under the pointer and feeds the drag back on itself.
            if r.drag_stopped() || r.clicked() {
                ch.save = true;
            }
        });
        forms::divider(ui);
        forms::group_desc(ui, "Início", "A abertura do app: a cena e a música da primeira tela.");
        ch.save |= toggle(ui, "Cena de abertura", &mut self.settings.intro, Some("Mostrar a cena de abertura"));
        let intro = self.settings.intro;
        ch.save |= ui.add_enabled_ui(intro, |ui| toggle(ui, "Música", &mut self.settings.intro_sound, Some("Tocar a música da abertura"))).inner;
    }

    /// "Acessibilidade": the two knobs the app really honours.
    fn page_accessibility(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        forms::group_desc(ui, "Movimento", "Desliga as transições e os realces animados da interface.");
        ch.save |= toggle(ui, "Reduzir animações", &mut self.settings.reduce_motion, Some("Reduzir animações"));
        note(ui, "Vale para menus, diálogos e trocas de tela. O vídeo e a voz não mudam.", false);
        forms::divider(ui);
        forms::group_desc(ui, "Zoom", "O mesmo tamanho de Aparência: aqui, para quem precisa de tudo maior.");
        row(ui, "Escala", |ui| {
            let mut pct = (self.settings.ui_scale * 100.0).round() as i32;
            let r = slider_pct(ui, &mut pct, 80..=150);
            if r.changed() {
                self.settings.ui_scale = pct as f32 / 100.0;
            }
            // The zoom is applied only after the button is released (see `App::logic`): applying
            // it mid-drag moves the rail under the pointer and feeds the drag back on itself.
            if r.drag_stopped() || r.clicked() {
                ch.save = true;
            }
        });
        note(ui, "Atalho: Ctrl e + / Ctrl e − também mudam o zoom enquanto o app está aberto.", false);
        forms::divider(ui);
        forms::group_desc(ui, "Leitura", "Os textos usam Atkinson Hyperlegible Next, desenhada para leitura com baixa visão.");
        note(ui, "Os contrastes da interface seguem o nível AA do WCAG: os textos e os controles foram medidos um a um.", false);
    }

    /// "Idioma": the app is pt-BR; the page says so instead of pretending to switch.
    fn page_language(&mut self, ui: &mut egui::Ui) {
        forms::group_desc(ui, "Idioma do aplicativo", "O KumaCord é escrito em português do Brasil, com os mesmos nomes do cliente.");
        row(ui, "Idioma", |ui| {
            forms::combo(ui, "language", forms::COMBO_W, "Português (Brasil)", |ui| {
                let _ = ui.selectable_label(true, "Português (Brasil)");
            });
        });
        forms::divider(ui);
        forms::group_desc(ui, "Região", "Datas, horas e números seguem o Windows deste computador.");
        note(ui, "Outros idiomas ainda não estão disponíveis. O servidor e os canais não mudam com esta opção.", false);
    }

    /// "Configurações avançadas": where the files live and what this session is connected to.
    fn page_advanced(&mut self, ui: &mut egui::Ui) {
        forms::group_desc(ui, "Diagnóstico", "Os arquivos desta instalação. Nada aqui sai do computador.");
        row(ui, "Servidor", |ui| {
            // `show_address` is the rule for every screen: the home server by its name, a host
            // name as typed and never a bare IP. The raw setting could carry an old address.
            let shown = if self.settings.server.is_empty() {
                "(nenhum)".to_string()
            } else {
                crate::brand::show_address(&self.settings.server, true)
            };
            ui.add(egui::Label::new(RichText::new(shown).monospace().size(12.5).color(theme::NEVOA_CLARA())).truncate());
        });
        row(ui, "Configurações", |ui| {
            if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::FOLDER_OPEN), "Abrir pasta").clicked() {
                if let Some(dir) = crate::settings::dir() {
                    open_folder(&dir);
                }
            }
        });
        row(ui, "Registros (logs)", |ui| {
            if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::FOLDER_OPEN), "Abrir pasta").clicked() {
                let dir = LOG_DIR.get().cloned().unwrap_or_else(|| vox_log::default_log_dir("app"));
                open_folder(&dir);
            }
        });
        if let Some(dir) = crate::settings::dir() {
            note(ui, format!("settings.json: {}", dir.join("settings.json").display()), false);
        }
        forms::divider(ui);
        forms::group_desc(ui, "Versão", "A versão instalada e o canal de atualização.");
        row(ui, "KumaCord", |ui| {
            ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).color(theme::TEXTO()));
        });
    }

    // ------------------------------------------------------------ Voz

    fn page_voice(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        forms::group(ui, "Dispositivos");
        let default_in = self.settings_ui.default_input.clone();
        let default_out = self.settings_ui.default_output.clone();
        row(ui, "Microfone", |ui| device_combo(ui, "input_device", &mut self.settings.input_device, &self.settings_ui.inputs, default_in.as_deref(), &mut ch.save));
        row(ui, "Alto-falante", |ui| device_combo(ui, "output_device", &mut self.settings.output_device, &self.settings_ui.outputs, default_out.as_deref(), &mut ch.save));
        row(ui, "Volume de saída", |ui| {
            let text = format!("{}%", self.settings.volume_pct);
            let mut v = self.settings.volume_pct as f64;
            if forms::slider(ui, text, &mut v, 0.0..=200.0, 1.0).changed() {
                self.settings.volume_pct = v.round() as u32;
                ch.save = true;
                self.backend.send(Cmd::SetVolume(self.settings.volume_pct));
            }
        });
        note(ui, "O microfone muda na hora, mesmo durante uma chamada. O alto-falante vale na próxima vez que você entrar na voz.", false);
        forms::divider(ui);
        self.input_section(ui, ch);
        forms::divider(ui);
        self.noise_section(ui, ch);
        forms::divider(ui);
        self.ptt_section(ui, ch);
        forms::divider(ui);
        self.voice_fx_section(ui, &mut ch.toggle_test);
        forms::divider(ui);
        self.alert_section(ui, ch);
        forms::divider(ui);
        ch.save |= self.soundboard_settings(ui);
    }

    /// "Testar microfone", the level meter and the input sensitivity.
    fn input_section(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        forms::group(ui, "Teste e sensibilidade");
        let test = self.settings_ui.mic_test.clone();
        row(ui, "Teste", |ui| {
            let (icon, label) = if test == MicTestUi::Off { (ph::MICROPHONE, "Testar microfone") } else { (ph::STOP, "Parar teste") };
            if ui_kit::button(ui, Kind::Secondary, Some(icon), label).on_hover_text("Você se ouve como os outros vão ouvir (use fones para não dar eco). Nada é enviado.").clicked() {
                ch.toggle_test = true;
            }
            match &test {
                MicTestUi::Off => {}
                MicTestUi::Starting => {
                    ui.label(RichText::new("Abrindo o microfone...").color(theme::NEVOA()));
                }
                MicTestUi::On(None) => {
                    ui.label(RichText::new("Fale: você se ouve como os outros vão ouvir.").color(theme::NEVOA()));
                }
                MicTestUi::On(Some(w)) => {
                    ui.label(RichText::new(format!("{} {w}", ph::WARNING)).color(theme::AVISO()));
                }
            }
        });
        if let Some(e) = self.settings_ui.mic_test_error.clone() {
            note_colored(ui, e, false, theme::AO_VIVO_TINTA());
        }
        // The meter shows the test while it runs, else the call's own microphone.
        let source = if test != MicTestUi::Off {
            Some(self.gate_test.clone())
        } else if self.voice.channel.is_some() && !self.voice.no_mic {
            Some(self.gate_voice.clone())
        } else {
            None
        };
        forms::indented(ui, |ui| {
            let w = ui.available_width().clamp(120.0, 380.0);
            meter::level_bar(ui, source.as_deref(), Vec2::new(w, 10.0));
        });
        match (&source, &test) {
            (None, _) => note(ui, "Clique em Testar microfone para ver o nível e se ouvir. Use fones para não dar eco.", false),
            (Some(_), MicTestUi::Off) => note(ui, "Nível do seu microfone na chamada.", false),
            _ => {}
        }
        ui.add_space(space::S);
        let cfg = &mut self.settings.input_gate;
        row(ui, "Sensibilidade de entrada", |ui| {
            ch.gate |= forms::segmented(ui, &mut cfg.mode, &[(GateMode::Auto, "Automático"), (GateMode::Manual, "Manual")]);
        });
        match cfg.mode {
            GateMode::Manual => {
                row(ui, "Limite", |ui| {
                    let text = format!("{:.0} dB", cfg.threshold_db);
                    let mut v = cfg.threshold_db as f64;
                    if forms::slider(ui, text, &mut v, THRESHOLD_MIN_DB as f64..=THRESHOLD_MAX_DB as f64, 1.0).changed() {
                        cfg.threshold_db = v as f32;
                        ch.gate = true;
                    }
                });
                note(ui, "A voz só passa quando o nível (a barra) fica acima do marcador branco.", false);
            }
            GateMode::Auto => {
                let text = match source.as_ref().map(|g| g.threshold_db()) {
                    Some(t) => format!("O limite acompanha o ruído do ambiente (agora {t:.0} dB, o marcador branco)."),
                    None => "O limite acompanha o ruído do ambiente.".to_string(),
                };
                note(ui, text, false);
            }
        }
        row(ui, "Manter aberto após falar", |ui| {
            let text = format!("{} ms", cfg.hold_ms);
            let mut v = cfg.hold_ms as f64;
            if forms::slider(ui, text, &mut v, HOLD_MIN_MS as f64..=HOLD_MAX_MS as f64, 1.0).changed() {
                cfg.hold_ms = v.round() as u32;
                ch.gate = true;
            }
        });
        if self.ptt_active() {
            note(ui, "Com push-to-talk ligado, a tecla decide e a sensibilidade não é usada.", false);
        }
    }

    fn noise_section(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        forms::group(ui, "Supressão de ruído");
        let before = self.settings.noise_suppression;
        let options: Vec<(NoiseLevel, &str)> = NoiseLevel::ALL.iter().map(|l| (*l, l.label())).collect();
        row(ui, "Nível", |ui| forms::segmented(ui, &mut self.settings.noise_suppression, &options));
        let hint = match self.settings.noise_suppression {
            NoiseLevel::Standard => "A supressão do WebRTC: leve, tira chiado e ruído constante.",
            NoiseLevel::AiLight => "IA (RNNoise): tira também teclado, ventilador e barulho de fundo. Usa pouquíssima CPU.",
            NoiseLevel::AiMax => {
                "IA (DeepFilterNet): a mais forte; tira quase todo teclado, ventilador e rua, e abafa um pouco a conversa \
                 de fundo. Usa mais CPU (cerca de 5 a 10% de um núcleo) e soma uns 30 ms de atraso."
            }
        };
        note(ui, hint, false);
        if self.settings_ui.noise_fell_back {
            note_colored(ui, format!("{} {NOISE_FALLBACK_TEXT}", ph::WARNING), false, theme::AVISO());
        }
        if self.settings.noise_suppression != before {
            self.settings_ui.noise_fell_back = false;
            // Applies on the next 10 ms of audio: in the call and in the mic test, no rejoin.
            self.noise.set_level(self.settings.noise_suppression);
            ch.gate = true;
        }
    }

    fn ptt_section(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        forms::group(ui, "Push-to-talk");
        if !crate::platform::global_ptt() {
            // macOS: a key that works in any app needs the Accessibility permission (phase M4).
            row(ui, "Push-to-talk", |ui| {
                ui.disable();
                let mut off = false;
                ui_kit::switch(ui, &mut off, "Usar push-to-talk (tecla global)");
            });
            note(ui, format!("Push-to-talk: {}. Use o botão do microfone ou a detecção de voz.", crate::platform::SOON_MAC_LC), false);
            if self.settings.ptt_enabled {
                // (A file from Windows: without the key the microphone would never open.)
                self.settings.ptt_enabled = false;
                ch.ptt = true;
            }
            return;
        }
        ch.ptt |= toggle(ui, "Push-to-talk", &mut self.settings.ptt_enabled, Some("Usar push-to-talk (tecla global)"));
        let keys = self.ptt_keys_text();
        let mut goto = false;
        row(ui, "Tecla", |ui| {
            ui_kit::pill(ui, &keys, theme::MOVEL(), theme::GIZ());
            goto = ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::KEYBOARD), "Escolher em Atalhos").clicked();
        });
        if goto {
            self.settings_ui.page = SettingsPage::Keybinds;
        }
        if self.settings.ptt_enabled && !crate::keybinds::has_ptt(&self.settings.keybinds) {
            note_colored(ui, "Escolha uma tecla em Atalhos (\"Falar (push-to-talk)\") para o push-to-talk funcionar.", true, theme::AVISO());
        } else {
            note(ui, "Funciona com o KumaCord em segundo plano (no jogo, por exemplo). A tecla fica em Atalhos, com os outros atalhos.", true);
        }
    }

    /// "Sons de alerta": the switch, the volume and the voice / presence ones (the chat ones are
    /// under Notificações).
    fn alert_section(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        forms::group(ui, "Sons de alerta");
        ch.save |= toggle(ui, "Sons de alerta", &mut self.settings.alerts.enabled, Some("Tocar sons de alerta (só você ouve)"));
        ui.add_enabled_ui(self.settings.alerts.enabled, |ui| {
            row(ui, "Volume dos alertas", |ui| {
                if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::PLAY), "Testar").clicked() {
                    ch.test_alert = true;
                }
                let mut pct = self.settings.alerts.volume_pct as i32;
                if slider_pct(ui, &mut pct, 0..=100).changed() {
                    self.settings.alerts.volume_pct = pct.clamp(0, 100) as u32;
                    ch.save = true;
                }
            });
            let a = &mut self.settings.alerts;
            ch.save |= toggle(ui, "Sala de voz", &mut a.room, Some("Alguém entrou ou saiu da sala de voz"));
            ch.save |= toggle(ui, "Transmissões", &mut a.streams, Some("Alguém começou/parou uma transmissão ou entrou na sua"));
            ch.save |= toggle(ui, "Meu microfone", &mut a.own_state, Some("Quando eu mutar ou ensurdecer"));
            ch.save |= toggle(ui, "Presença", &mut a.presence, Some("Alguém ficou online ou offline no servidor"));
        });
        note(ui, "Os sons de mensagens e de chamadas ficam em Notificações.", false);
    }

    // ------------------------------------------------------------ Vídeo

    fn page_video(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        ch.save |= self.camera_section(ui);
        forms::divider(ui);
        ch.save |= self.encoder_section(ui);
        forms::divider(ui);
        forms::group(ui, "Transmitir (Go Live)");
        row(ui, "Qualidade padrão", |ui| {
            forms::combo(ui, "preset", forms::COMBO_W, self.settings.preset.label(), |ui| {
                for p in Preset::ALL {
                    ch.save |= ui.selectable_value(&mut self.settings.preset, p, p.label()).changed();
                }
            });
        });
        note(ui, "Quem assiste recebe até 4, 8, 12 ou 16 Mbps (720p, 1080p, 1080p 60, Máxima). Dá para mudar na hora de transmitir.", false);
        ch.save |= toggle(ui, "Áudio", &mut self.settings.share_audio, Some("Compartilhar o áudio do app por padrão"));
        ch.save |= toggle(
            ui,
            "Prévia própria",
            &mut self.settings.show_self_preview,
            Some("Desligado: sua transmissão não mostra imagem para você (só \"Ao vivo\" e quantas pessoas assistem) e a captura libera a memória da prévia, na RAM e na GPU. Quem assiste não muda."),
        );
        row(ui, "Prévia para os outros", |ui| {
            if ui
                .checkbox(&mut self.settings.share_hover_preview, "Prévia da minha transmissão ao passar o mouse")
                .on_hover_text("Quem passar o mouse sobre a sua transmissão vê uma imagem pequena do que você transmite, atualizada de tempos em tempos, e o nome do app ou jogo. Desligado: nenhuma imagem sai do seu computador e a que estiver no servidor é apagada.")
                .changed()
            {
                self.backend.send(Cmd::StreamPreviewUpload(self.settings.share_hover_preview));
                ch.save = true;
            }
        });
        forms::divider(ui);
        forms::group(ui, "Assistir transmissões");
        if toggle(ui, "Janela", &mut self.settings.stream_popout, Some("Desligado: a transmissão aparece dentro do KumaCord, na chamada.")) {
            vox_client_core::golive::Viewer::set_open_inline(!self.settings.stream_popout);
            ch.save = true;
        }
        ch.save |= toggle(ui, "Som", &mut self.settings.stream_focus_audio, Some(FOCUS_AUDIO_HOVER));
    }

    // ------------------------------------------------------------ Notificações

    fn page_notifications(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        forms::group(ui, "Windows e bandeja");
        row(ui, "Notificações do Windows", |ui| {
            forms::combo(ui, "win_notify", forms::COMBO_W, self.settings.notify.windows.label(), |ui| {
                for m in WinNotify::ALL {
                    ch.save |= ui.selectable_value(&mut self.settings.notify.windows, m, m.label()).changed();
                }
            });
        });
        note(ui, "Com o KumaCord fora de foco, minimizado ou na bandeja: o botão da barra de tarefas pisca, ganha o número de não lidas e o Windows avisa quem escreveu. Clicar no aviso abre a conversa.", false);
        ch.save |= toggle(
            ui,
            "Bandeja",
            &mut self.settings.notify.tray_on_close,
            Some("Ao fechar, minimizar para a bandeja: o KumaCord continua aberto (e a chamada continua) perto do relógio. Clique no ícone para abrir; botão direito e Sair para fechar de verdade."),
        );
        forms::divider(ui);
        forms::group(ui, "Sons de chat");
        if !self.settings.alerts.enabled {
            let go = ui
                .horizontal(|ui| {
                    ui.label(RichText::new("Os sons de alerta estão desligados.").color(theme::AVISO()));
                    ui_kit::button_sized(ui, Kind::Ghost, Size::Small, Some(ph::MICROPHONE), "Ligar em Voz").clicked()
                })
                .inner;
            if go {
                self.settings_ui.page = SettingsPage::Voice;
            }
        }
        ui.add_enabled_ui(self.settings.alerts.enabled, |ui| {
            let a = &mut self.settings.alerts;
            ch.save |= toggle(ui, "Mensagem direta", &mut a.dms, Some("Mensagem direta recebida"));
            ch.save |= toggle(ui, "Outro canal", &mut a.chat, Some("Mensagem nova em outro canal"));
            ch.save |= toggle(ui, "Chamada", &mut a.calls, Some("Chamada recebida (toque)"));
        });
        note(ui, "O volume é o dos sons de alerta (Voz).", false);
    }

    // ------------------------------------------------------------ Chat

    fn page_chat(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        forms::group(ui, "Mensagens");
        ch.save |= toggle(
            ui,
            "Links",
            &mut self.settings.show_link_previews,
            Some("Cartões com título e miniatura embaixo dos links. O servidor busca a página (você não acessa o site)."),
        );
        ch.save |= toggle(ui, "Imagens", &mut self.settings.auto_show_images, Some("Desligado: as imagens do chat só carregam quando você clica nelas."));
        forms::divider(ui);
        forms::group(ui, "Imagens que você envia");
        row(ui, "Qualidade", |ui| {
            let current = self.settings.image_quality;
            forms::combo(ui, "image_quality", forms::COMBO_W, current.label(), |ui| {
                for (q, label) in crate::chat_images::quality_choices() {
                    ch.save |= ui.selectable_value(&mut self.settings.image_quality, q, label).changed();
                }
            });
        });
        note(ui, "As imagens são compactadas no seu PC antes de enviar (sem metadados, sem GPS). Prints com texto ficam nítidos em qualquer opção.", false);
        forms::divider(ui);
        forms::group(ui, "Presença");
        // v1.2: "Jogando X". Only a hub that knows the activity endpoint can be told about it,
        // so on an older one the switch rests and says why.
        let activity_ok = self.chatx.server_features.activity;
        ch.save |= ui
            .add_enabled_ui(activity_ok, |ui| {
                toggle(ui, "Jogo", &mut self.settings.detect_game, Some("O KumaCord olha os programas abertos a cada 5 segundos e mostra \"Jogando X\" para o servidor, como no Discord. Só o nome do jogo é enviado."))
            })
            .inner;
        note(
            ui,
            if activity_ok {
                "A detecção é local: o nome do jogo vai para o servidor, e mais nada. Feche o jogo e a linha desaparece sozinha."
            } else {
                "Este servidor é de uma versão antiga e não aceita \"Jogando X\" (quem hospeda precisa atualizar)."
            },
            false,
        );
    }
    // ------------------------------------------------------------ Clipes

    /// "Clipes": the feature's own page (Discord's App → Clips). Everything the recorder reads
    /// comes from `settings.clips`; the folder and the keybind go through the backend.
    fn page_clips(&mut self, ui: &mut egui::Ui, ch: &mut Changes) {
        let capturing = self.settings_ui.capturing_clip_key;
        forms::group(ui, "Clipes");
        ch.save |= toggle(
            ui,
            "Ativar clipes",
            &mut self.settings.clips.enabled,
            Some("Mantém os últimos segundos do jogo em memória e salva quando você aperta o atalho (ou quando o detector reconhece uma jogada). Tudo fica neste computador."),
        );
        let (status, color) = if !self.settings.clips.enabled {
            ("Desligados".to_string(), theme::NEVOA())
        } else if let Some(app) = self.clips.recording_app() {
            (format!("Gravando {app}"), theme::ONLINE)
        } else if self.settings.clips.auto {
            ("Esperando um jogo".to_string(), theme::NEVOA_CLARA())
        } else {
            ("Prontos para gravar".to_string(), theme::NEVOA_CLARA())
        };
        row(ui, "Agora", |ui| {
            ui.label(RichText::new(status).color(color));
        });
        note(ui, "Os clipes são salvos na sua máquina. Compartilhar é sempre uma escolha sua.", false);

        forms::divider(ui);
        forms::group(ui, "Gravação");
        ch.save |= toggle(
            ui,
            "Iniciar com o jogo",
            &mut self.settings.clips.auto,
            Some("Ligar sozinho quando um jogo abre e desligar quando ele fecha."),
        );
        row(ui, "Comprimento", |ui| {
            let label = self.settings.clips.length_label();
            let length = &mut self.settings.clips.length_ms;
            forms::combo(ui, "clip_length", forms::COMBO_W, &label, |ui| {
                for (ms, label) in [(30_000u64, "30 segundos"), (60_000, "1 minuto"), (120_000, "2 minutos")] {
                    ch.save |= ui.selectable_value(length, ms, label).changed();
                }
            });
        });
        row(ui, "Resolução", |ui| {
            let resolution = &mut self.settings.clips.resolution;
            let current = resolution.label();
            forms::combo(ui, "clip_resolution", forms::COMBO_W, current, |ui| {
                for r in ClipResolution::ALL {
                    ch.save |= ui.selectable_value(resolution, r, r.label()).changed();
                }
            });
        });
        row(ui, "Taxa de quadros", |ui| {
            let label = format!("{} fps", self.settings.clips.fps);
            let fps = &mut self.settings.clips.fps;
            forms::combo(ui, "clip_fps", forms::COMBO_W, &label, |ui| {
                for n in [30u32, 60] {
                    ch.save |= ui.selectable_value(fps, n, format!("{n} fps")).changed();
                }
            });
        });
        row(ui, "Qualidade", |ui| {
            let mut pct = self.settings.clips.bitrate_pct as i32;
            if slider_pct(ui, &mut pct, 50..=100).changed() {
                self.settings.clips.bitrate_pct = pct.clamp(50, 100) as u32;
                ch.save = true;
            }
        });
        note(ui, "Resolução, taxa de quadros e qualidade valem para a próxima gravação; pausar o jogo não é preciso.", false);

        forms::divider(ui);
        forms::group(ui, "Clipes automáticos");
        ch.save |= toggle(
            ui,
            "Salvar sozinho os destaques",
            &mut self.settings.clips.autoclip,
            Some("O detector ouve o microfone e a voz da chamada e salva o clipe quando reconhece um destaque. Até 20 por sessão, um a cada 30 s."),
        );
        if self.settings.clips.autoclip {
            ch.save |= toggle(ui, "Risadas", &mut self.settings.clips.auto_laugh, Some("Uma sequência de gargalhadas vira um clipe."));
            ch.save |= toggle(ui, "Gritos", &mut self.settings.clips.auto_shout, Some("Um grito sustentado vira um clipe."));
            note(ui, "Cada destaque entra na galeria como um clipe Automático, com o momento marcado no arquivo.", false);
        }

        forms::divider(ui);
        forms::group(ui, "Eventos do jogo");
        ch.save |= toggle(
            ui,
            "Salvar eventos do jogo",
            &mut self.settings.clips.game_events,
            Some("Como o Auto Clips do Discord: abates, multikills, ace, bomba e fim de round no CS2; abates no Dota 2; abates e objetivos no League; gols e defesas no Rocket League; abates no Arena Breakout: Infinite. O clipe continua gravando 5 s depois do evento."),
        );
        if self.settings.clips.game_events {
            ch.save |= toggle(
                ui,
                "Counter-Strike 2",
                &mut self.settings.clips.game_cs2,
                Some("Abate, multikill, ace, bomba plantada/defusada e round vencido."),
            );
            let st = self.clips.integration_status(Game::Cs2);
            integration_status_row(ui, self.settings.clips.game_cs2, st);
            ch.save |= toggle(ui, "Dota 2", &mut self.settings.clips.game_dota2, Some("Abates, mortes, assistências e o fim da partida."));
            let st = self.clips.integration_status(Game::Dota2);
            integration_status_row(ui, self.settings.clips.game_dota2, st);
            ch.save |= toggle(ui, "League of Legends", &mut self.settings.clips.game_league, Some("Abates, assistências, ace, dragão/barão e vitória. Usa a API local do próprio jogo."));
            let st = self.clips.integration_status(Game::League);
            integration_status_row(ui, self.settings.clips.game_league, st);
            ch.save |= toggle(ui, "Rocket League", &mut self.settings.clips.game_rocket_league, Some("Gols, assistências, defesas, demolições e fim de partida."));
            let st = self.clips.integration_status(Game::RocketLeague);
            integration_status_row(ui, self.settings.clips.game_rocket_league, st);
            ch.save |= toggle(
                ui,
                "Arena Breakout: Infinite",
                &mut self.settings.clips.game_arena_breakout,
                Some("Abates, multikill e ace lidos do log do próprio jogo (sem API local). Acompanha o arquivo enquanto a raid roda."),
            );
            let st = self.clips.integration_status(Game::ArenaBreakoutInfinite);
            integration_status_row(ui, self.settings.clips.game_arena_breakout, st);
            if ui_kit::button(ui, Kind::Secondary, Some(ph::ARROWS_CLOCKWISE), "Reinstalar integrações").clicked() {
                self.clips.reinstall_integrations();
            }
            note(
                ui,
                "Os mesmos jogos do Auto Clips do Discord, mais o Arena Breakout: Infinite pelo log local. Depois de ligar pela primeira vez, reinicie o jogo para ele ler o arquivo de integração. Em outros jogos, os clipes automáticos por risada e grito continuam valendo.",
                false,
            );
        }

        forms::divider(ui);
        forms::group(ui, "Áudio");
        ch.save |= toggle(ui, "Microfone", &mut self.settings.clips.record_mic, Some("O seu microfone entra numa faixa própria."));
        ch.save |= toggle(ui, "Voz da chamada", &mut self.settings.clips.record_voice, Some("As pessoas da sala de voz entram numa faixa própria."));
        ch.save |= toggle(ui, "Áudio do jogo", &mut self.settings.clips.record_app, Some("O som do jogo entra numa faixa própria."));
        ch.save |= toggle(
            ui,
            "Áudio do sistema quando o jogo fica mudo",
            &mut self.settings.clips.audio_fallback,
            Some("Se o jogo não produzir som, o KumaCord grava o resto do sistema (sem a própria chamada)."),
        );

        forms::divider(ui);
        forms::group(ui, "Arquivos");
        row(ui, "Pasta dos clipes", |ui| {
            let shown = self
                .settings
                .clips
                .folder()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(nenhuma)".into());
            let short = shorten_path(&shown);
            ui.label(RichText::new(short).color(theme::NEVOA_CLARA())).on_hover_text(shown);
            if self.settings_ui.folder_rx.is_some() {
                ui.label(RichText::new("escolhendo...").color(theme::NEVOA()));
            } else if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::FOLDER_OPEN), "Alterar pasta").clicked() {
                let (tx, rx) = std::sync::mpsc::channel();
                self.settings_ui.folder_rx = Some(rx);
                let owner = self.video.parent;
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let r = crate::filedlg::folder(owner, "Escolher a pasta dos clipes");
                    let _ = tx.send(r);
                    ctx.request_repaint();
                });
            }
            if let Some(dir) = self.settings.clips.folder() {
                if ui_kit::button_sized(ui, Kind::Ghost, Size::Small, Some(ph::ARROW_SQUARE_OUT), "Abrir").clicked() {
                    crate::clips::open_folder(&dir);
                }
            }
        });
        note(ui, "A pasta nova recebe as próximas gravações; os clipes que já existem são levados junto.", false);

        forms::divider(ui);
        forms::group(ui, "Atalho");
        row(ui, "Salvar um clipe", |ui| {
            let key = if capturing {
                "pressione uma tecla...".to_string()
            } else {
                self.settings.clips.hotkey_label()
            };
            ui_kit::pill(ui, &key, if capturing { theme::MOVEL_HOVER() } else { theme::MOVEL() }, theme::GIZ());
            if !capturing && ui_kit::button_sized(ui, Kind::Secondary, Size::Small, None, "Alterar").clicked() {
                self.settings_ui.capturing_clip_key = true;
                self.settings_ui.capturing_key = false;
                self.keys.capture = None;
                self.sync_keybinds();
                crate::keybinds::begin_capture();
            }
            if capturing && ui_kit::button_sized(ui, Kind::Secondary, Size::Small, None, "Cancelar").clicked() {
                self.settings_ui.capturing_clip_key = false;
                crate::keybinds::cancel_capture();
                self.sync_keybinds();
            }
        });
        if clip_hotkey_conflicts(&self.settings.keybinds, self.settings.clips.hotkey_vk) {
            note_colored(ui, "Esta tecla é a do push-to-talk. Escolha outra para salvar clipes.", false, theme::AVISO());
        } else {
            note(ui, "Funciona com o jogo na frente (Alt + uma tecla).", false);
        }

        forms::divider(ui);
        forms::group(ui, "Lembretes");
        ch.save |= toggle(
            ui,
            "Avisar quando a gravação começar",
            &mut self.settings.clips.reminders,
            Some("Um aviso do Windows com o atalho e o comprimento, uma vez por sessão de jogo."),
        );

        forms::divider(ui);
        forms::group(ui, "Auto-exclusão");
        let ad = &mut self.settings.clips.auto_delete;
        ch.save |= toggle(
            ui,
            "Excluir clipes antigos",
            &mut ad.enabled,
            Some("Apaga sozinho o que passou do prazo. Favoritos e clipes que você compartilhou nunca são apagados."),
        );
        row(ui, "Apagar depois de", |ui| {
            let label = format!("{} dias", ad.days);
            let days = &mut ad.days;
            forms::combo(ui, "clip_auto_delete", forms::COMBO_W, &label, |ui| {
                for d in AutoDeleteSettings::DAYS {
                    ch.save |= ui.selectable_value(days, d, format!("{d} dias")).changed();
                }
            });
        });
        note(ui, "A limpeza roda ao abrir a galeria e de tempos em tempos.", false);
        ch.save |= toggle(
            ui,
            "Só os clipes automáticos",
            &mut ad.auto_only,
            Some("Os clipes que você salvou com o atalho ficam intocados."),
        );
    }
}

impl App {
    fn page_about(&mut self, ui: &mut egui::Ui) {
        // v1.0.1: the AkumaLabs logo and wordmark, and the signature.
        crate::brand::wordmark(ui, 34.0, 30.0);
        ui.label(RichText::new(format!("Versão {}", env!("CARGO_PKG_VERSION"))).color(theme::TEXTO()));
        note(ui, "Voz, tela e chat para o seu grupo, rodando no PC de um de vocês.", false);
        ui.add_space(space::S);
        crate::brand::signature(ui, 13.0, theme::NEVOA());
        forms::divider(ui);
        forms::group(ui, "Atualizações");
        note(ui, "O app verifica sozinho na inicialização e avisa quando há versão nova. Também dá para conferir agora:", false);
        ui.add_space(space::S);
        let busy = self.update_busy();
        ui.horizontal(|ui| {
            if ui_kit::button(ui, Kind::Secondary, Some(ph::ARROWS_CLOCKWISE), "Verificar atualizações").clicked() {
                self.update_check_start(true);
            }
            if self.update_available_version().is_some() {
                // Pronto para instalar (o instalador já baixou e conferiu) é outro
                // convite: o botão instala, em vez de abrir uma janela que não faz nada.
                let (label, icon) = if self.update_pending() {
                    ("Instalar agora", ph::DOWNLOAD_SIMPLE)
                } else if busy {
                    ("Ver o progresso", ph::ARROWS_CLOCKWISE)
                } else {
                    ("Ver a nova versão", ph::SPARKLE)
                };
                if ui_kit::button(ui, Kind::Primary, Some(icon), label).clicked() {
                    self.update_open_window();
                }
            }
        });
        // O que está acontecendo de fato: baixar 72 MB em segunda plano levava minutos
        // e o Sobre ficava calado sobre isso — parecia que o botão tinha morrido.
        if let Some(state) = self.update_badge_state() {
            match state {
                crate::update::BadgeState::Downloading { done, total, .. } => {
                    let pct = total.map(|t| if t > 0 { done as f64 / t as f64 } else { 0.0 }).unwrap_or(0.0);
                    let text = match total {
                        Some(t) => format!("Baixando a atualiza\u{00e7}\u{00e3}o\u{2026} {:.0}% ({:.1} de {:.1} MB)", pct * 100.0, done as f64 / 1e6, t as f64 / 1e6),
                        None => format!("Baixando a atualiza\u{00e7}\u{00e3}o\u{2026} {:.1} MB", done as f64 / 1e6),
                    };
                    ui.add(egui::ProgressBar::new(pct as f32).text(text));
                }
                crate::update::BadgeState::Verifying(v) => {
                    ui.label(RichText::new(format!("Conferindo a assinatura da v{v}\u{2026}")).size(theme::size::SMALL + 0.5).color(theme::NEVOA()));
                }
                crate::update::BadgeState::Available(v) => {
                    ui.label(RichText::new(format!("Vers\u{00e3}o v{v} encontrada, baixando em segundo plano\u{2026}")).size(theme::size::SMALL + 0.5).color(theme::NEVOA()));
                }
                crate::update::BadgeState::Ready(v) => {
                    ui.label(RichText::new(format!("v{v} baixada e conferida \u{2014} clique em \"Instalar agora\".")).size(theme::size::SMALL + 0.5).color(theme::GIZ()));
                }
            }
        } else if busy {
            ui.label(RichText::new("Verificando…").size(theme::size::SMALL + 0.5).color(theme::NEVOA()));
        }
        if let Some(status) = self.update_status() {
            ui.label(RichText::new(status).size(theme::size::SMALL + 0.5).color(theme::NEVOA()));
        }
        forms::divider(ui);
        forms::group(ui, "Novidades");
        note(ui, "O resumo do que mudou nesta versão. Ele abre sozinho na primeira vez que o app roda depois de uma atualização.", false);
        ui.add_space(space::S);
        if ui_kit::button(ui, Kind::Secondary, Some(ph::SPARKLE), "Ver novidades").clicked() {
            self.open_whats_new(true);
        }
        forms::divider(ui);
        forms::group(ui, "Registros");
        note(ui, "Se algo der errado, os registros (logs) ajudam a achar o problema. Eles ficam só neste computador; nada é enviado.", false);
        ui.add_space(space::S);
        let dir = LOG_DIR.get().cloned().unwrap_or_else(|| vox_log::default_log_dir("app"));
        ui.horizontal(|ui| {
            if ui_kit::button(ui, Kind::Secondary, Some(ph::FOLDER_OPEN), "Abrir pasta dos registros").clicked() {
                open_folder(&dir);
            }
        });
        ui.add(egui::Label::new(RichText::new(dir.display().to_string()).monospace().size(12.0).color(theme::NEVOA())).truncate());
        forms::divider(ui);
        forms::group(ui, "Créditos");
        note(ui, "Letras Atkinson Hyperlegible Next e Bricolage Grotesque (licença OFL), ícones Phosphor (MIT). Os avisos completos estão em THIRD-PARTY-NOTICES.", false);
    }
}

/// Open a folder in Explorer (never in an autotest: it would take the user's foreground).
fn open_folder(dir: &std::path::Path) {
    if vox_client_core::testmode::background() {
        tracing::info!("background test mode: folder not opened");
        return;
    }
    let _ = std::fs::create_dir_all(dir);
    #[cfg(target_os = "macos")]
    crate::platform::open(dir.as_os_str());
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let target: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the call.
        let r = unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
        // ShellExecuteW returns a value > 32 on success.
        if r as isize <= 32 {
            tracing::warn!(code = r as isize, "could not open the logs folder");
        }
    }
}

/// "C:\Users\ana\Vídeos\Clipe muito comprido": the last two components with a leading "…" when
/// the whole thing would not fit the row (the full path stays in the hover text).
fn shorten_path(path: &str) -> String {
    if path.chars().count() <= 38 {
        return path.to_string();
    }
    let parts: Vec<&str> = path.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    match parts.len() {
        0 | 1 => path.to_string(),
        n => format!("…\\{}\\{}", parts[n - 2], parts[n - 1]),
    }
}

/// A device picker: "Padrão do sistema (name)" or one of the devices.
fn device_combo(ui: &mut egui::Ui, salt: &str, value: &mut Option<String>, devices: &[String], default: Option<&str>, changed: &mut bool) {
    let current = match value {
        Some(v) => v.clone(),
        None => format!("Padrão do sistema{}", default.map(|d| format!(" ({d})")).unwrap_or_default()),
    };
    egui::ComboBox::from_id_salt(salt).width(forms::COMBO_W).selected_text(current).show_ui(ui, |ui| {
        if ui.selectable_label(value.is_none(), "Padrão do sistema").clicked() {
            *value = None;
            *changed = true;
        }
        for d in devices {
            if ui.selectable_label(value.as_deref() == Some(d.as_str()), d).clicked() {
                *value = Some(d.clone());
                *changed = true;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clips_folder_line_keeps_the_last_two_components() {
        assert_eq!(shorten_path("C:\\clipes"), "C:\\clipes");
        assert_eq!(shorten_path(""), "");
        let long = "C:\\Users\\Administrator\\Vídeos\\Clipe muito comprido\\jogos-2026";
        assert_eq!(shorten_path(long), "…\\Clipe muito comprido\\jogos-2026");
    }

    #[test]
    fn every_page_has_a_title_and_a_distinct_slug_and_belongs_to_one_group() {
        let mut slugs: Vec<&str> = SettingsPage::ALL.iter().map(|p| p.slug()).collect();
        let mut grouped = Vec::new();
        for p in SettingsPage::ALL {
            assert!(!p.title().is_empty());
            // Sentence case, never ALL CAPS.
            assert_ne!(p.title(), p.title().to_uppercase(), "{p:?}");
            grouped.push(p.group());
        }
        slugs.sort_unstable();
        slugs.dedup();
        assert_eq!(slugs.len(), SettingsPage::ALL.len());
        // Every page is reachable from the icon rail, and every group has at least one page.
        for g in SettingsGroup::ALL {
            assert!(grouped.contains(&g), "{g:?} has no page");
            for p in g.pages() {
                assert_eq!(p.group(), g, "{p:?} is listed outside its group");
            }
        }
        assert_eq!(grouped.len(), SettingsPage::ALL.len());
        assert_eq!(SettingsPage::default(), SettingsPage::Account);
    }
}
