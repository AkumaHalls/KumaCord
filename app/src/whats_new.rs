//! "O que há de novo": a tela que abre uma vez depois de uma atualização.
//!
//! O Discord mostra o changelog da versão num modal com um hero, as notas e um botão de
//! continuar, e guarda a última versão vista para não repetir. É o mesmo contrato aqui,
//! sem rede: o conteúdo desta versão é compilado junto (`app/assets/whats_new.json`) e,
//! se o arquivo estiver quebrado, a tela cai nas notas da release do `CHANGELOG.md`
//! (`Release::fallback`).
//!
//! - Primeira instalação (`last_seen_version` ausente): não mostra nada, só grava a versão.
//! - Atualização de uma versão anterior ao campo (ausente, mas já havia settings): abre uma vez.
//! - Versão igual: não mostra.
//! - Versão diferente: abre uma vez e grava a versão nova no `settings.json`.
//! - "Configurações > Sobre > Ver novidades" reabre quando o usuário quiser.
//!
//! Nenhuma URL ou endereço entra no conteúdo: o asset é estático e o teste
//! `the_asset_carries_no_url_or_ip` varre o JSON por `http://`, `https://` e IPv4.

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Layout, Margin, Rect, RichText, Sense, Stroke, Vec2,
};
use serde::Deserialize;

use crate::theme::{self, ph, space, stroke};
use crate::ui_kit::{self, Kind};

/// Width of the modal. Discord's changelog is a comfortable single column, not a dialog.
const WIDTH: f32 = 620.0;
/// Height of the painted hero at the top.
const HERO_H: f32 = 152.0;
/// The left/right inset of the hero, the body and the footer.
const PAD_X: f32 = 24.0;
/// The icon gutter: a card tile or a note check, then the text column starts at `TEXT_X`.
/// Card titles, card text, the section caption and the notes all share that one left edge.
const TILE: f32 = 38.0;
const GAP: f32 = 12.0;
const TEXT_X: f32 = TILE + GAP;

/// The compiled-in content of this release.
const ASSET: &str = include_str!("../assets/whats_new.json");
/// The release notes the fallback reads (never fetched, never leaves the machine).
const CHANGELOG: &str = include_str!("../../CHANGELOG.md");

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Release {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub hero: Hero,
    #[serde(default)]
    pub cards: Vec<Card>,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Hero {
    #[serde(default)]
    pub badge: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Card {
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
}

impl Release {
    /// The content for the running version. A broken asset falls back to the release notes.
    /// `notes`, when given (the updater's manifest), win over the changelog section.
    pub fn for_version(version: &str, notes: Option<&str>) -> Self {
        if let Ok(mut release) = serde_json::from_str::<Release>(ASSET) {
            if !release.hero.title.trim().is_empty() && !release.cards.is_empty() {
                release.version = version.to_string();
                if release.notes.is_empty() {
                    release.notes = notes.map(note_lines).unwrap_or_default();
                }
                return release;
            }
        }
        Self::fallback(version, notes)
    }

    /// The screen without the designed content: the release notes, so an update is never a
    /// blank modal. The `CHANGELOG.md` section of this version is the source.
    fn fallback(version: &str, notes: Option<&str>) -> Self {
        let mut lines = notes.map(note_lines).unwrap_or_default();
        if lines.is_empty() {
            lines = changelog_notes(CHANGELOG, version);
        }
        if lines.is_empty() {
            lines.push(format!("Correções e melhorias na versão {version}."));
        }
        Self {
            version: version.to_string(),
            date: None,
            hero: Hero {
                badge: "ATUALIZAÇÃO".into(),
                title: "O que há de novo".into(),
                text: format!("A versão {version} do KumaCord chegou com mudanças."),
            },
            cards: Vec::new(),
            notes: lines,
        }
    }
}

/// The screen's state, one per `App`.
#[derive(Debug, Default)]
pub struct WhatsNewUi {
    pub open: bool,
    /// Opened from "Ver novidades" (nothing was stamped; the startup path already did).
    pub manual: bool,
    release: Release,
}

impl WhatsNewUi {
    /// The boot decision. Returns the state and whether `last_seen_version` must be written:
    /// a first install only records the version; a different one opens the screen once.
    ///
    /// `had_history` separates the two meanings of an absent field: a brand-new install (no
    /// settings file and no saved name) and an upgrade from 1.9.4, which never wrote the field.
    /// The upgrade sees the screen; the first install does not.
    pub fn at_startup(last_seen: Option<&str>, version: &str, had_history: bool) -> (Self, bool) {
        let (open, stamp) = match last_seen {
            None if had_history => (true, true),
            None => (false, true),
            Some(v) if v == version => (false, false),
            Some(_) => (true, true),
        };
        let release = Release::for_version(version, None);
        (
            Self {
                open,
                manual: false,
                release,
            },
            stamp,
        )
    }

    /// "Ver novidades" (or any other manual opening).
    pub fn show(&mut self, version: &str, notes: Option<&str>, manual: bool) {
        self.release = Release::for_version(version, notes);
        self.open = true;
        self.manual = manual;
    }

    pub fn release(&self) -> &Release {
        &self.release
    }

    pub fn has_clips_card(&self) -> bool {
        self.release.cards.iter().any(|c| {
            let haystack = format!("{} {}", c.title, c.text).to_lowercase();
            haystack.contains("clipe") || haystack.contains("clip")
        })
    }
}

/// Draws the modal when it is open. Returns `true` when it was closed this frame.
pub fn show(ctx: &egui::Context, state: &mut WhatsNewUi) -> bool {
    if !state.open {
        return false;
    }
    let release = &state.release;
    let version = release.version.clone();
    let date = release.date.as_deref().and_then(date_pt_br);
    let body_max = (ctx.content_rect().height() - HERO_H - 112.0).max(150.0);
    let mut close = false;
    let frame = egui::Frame::new()
        .fill(theme::PAREDE())
        .stroke(Stroke::new(stroke::HAIRLINE, theme::RISCO()))
        .corner_radius(CornerRadius::same(12))
        .shadow(ctx.global_style().visuals.popup_shadow);
    let modal = egui::Modal::new(egui::Id::new("whats_new_modal"))
        .backdrop_color(Color32::from_black_alpha(176))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(WIDTH);
            hero(ui, release, &mut close);
            egui::Frame::new()
                .inner_margin(Margin {
                    left: PAD_X as i8,
                    right: PAD_X as i8,
                    top: 14,
                    bottom: 4,
                })
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("whats_new_body")
                        .max_height(body_max)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            // Exact vertical rhythm: the gaps below are the whole gap.
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for (i, card) in release.cards.iter().enumerate() {
                                card_row(ui, card);
                                if i + 1 < release.cards.len() {
                                    ui.add_space(14.0);
                                }
                            }
                            if !release.notes.is_empty() {
                                if !release.cards.is_empty() {
                                    ui.add_space(16.0);
                                }
                                ui.horizontal(|ui| {
                                    ui.add_space(TEXT_X);
                                    ui.label(
                                        RichText::new("Também nesta versão")
                                            .font(theme::semibold(12.5))
                                            .color(theme::NEVOA()),
                                    );
                                });
                                ui.add_space(10.0);
                                for (i, note) in release.notes.iter().enumerate() {
                                    note_row(ui, note);
                                    if i + 1 < release.notes.len() {
                                        ui.add_space(6.0);
                                    }
                                }
                            }
                            ui.add_space(2.0);
                        });
                });
            ui.separator();
            egui::Frame::new()
                .inner_margin(Margin {
                    left: PAD_X as i8,
                    right: PAD_X as i8,
                    top: 8,
                    bottom: 14,
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let left = match (&date, version.is_empty()) {
                            (Some(d), false) => format!("Versão {version} · {d}"),
                            (Some(d), true) => d.clone(),
                            (None, false) => format!("Versão {version}"),
                            (None, true) => String::new(),
                        };
                        if !left.is_empty() {
                            ui.label(
                                RichText::new(left)
                                    .font(theme::body(11.5))
                                    .color(theme::NEVOA()),
                            );
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui_kit::button(ui, Kind::Primary, None, "Começar").clicked() {
                                close = true;
                            }
                        });
                    });
                });
        });
    if modal.should_close() {
        close = true;
    }
    if close {
        state.open = false;
        tracing::info!(manual = state.manual, "whats_new: closed");
    }
    close
}

/// The painted hero: the blurple field, the big film strip, the badge, the title and the text.
fn hero(ui: &mut egui::Ui, release: &Release, close: &mut bool) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, HERO_H), Sense::hover());
    let corners = CornerRadius {
        nw: 12,
        ne: 12,
        sw: 0,
        se: 0,
    };
    ui.painter().rect_filled(rect, corners, theme::ABAJUR);
    // A lighter band on the right, so the art side has a little depth (Discord's gradients).
    let band = Rect::from_min_max(egui::pos2(rect.left() + width * 0.62, rect.top()), rect.max);
    ui.painter()
        .rect_filled(band, corners, Color32::from_white_alpha(14));
    ui.painter().text(
        egui::pos2(rect.right() - 66.0, rect.center().y + 2.0),
        Align2::CENTER_CENTER,
        ph::FILM_STRIP,
        theme::display(136.0),
        Color32::from_white_alpha(30),
    );
    // The close button floats on the art, like a modal's X in the corner. It is interaction only
    // (no allocation): `put` here would rewind the parent's cursor into the hero and the cards
    // would start on top of the title.
    let x_rect = Rect::from_min_size(
        egui::pos2(rect.right() - 40.0, rect.top() + 10.0),
        Vec2::splat(28.0),
    );
    let x = ui.interact(x_rect, ui.id().with("whats_new_close"), Sense::click());
    let ink = if x.hovered() {
        Color32::WHITE
    } else {
        Color32::from_white_alpha(210)
    };
    ui.painter().text(
        x_rect.center(),
        Align2::CENTER_CENTER,
        ph::X,
        theme::body(15.0),
        ink,
    );
    if x.on_hover_text("Fechar (Esc)").clicked() {
        *close = true;
    }
    let inner = rect.shrink2(Vec2::new(PAD_X, 15.0));
    let mut hero_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
    );
    hero_ui.set_width((inner.width() - 108.0).max(220.0));
    hero_ui.spacing_mut().item_spacing.y = 3.0;
    if !release.hero.badge.trim().is_empty() {
        let (badge_rect, _) = hero_ui.allocate_exact_size(Vec2::new(70.0, 18.0), Sense::hover());
        hero_ui.painter().rect_filled(
            badge_rect,
            CornerRadius::same(9),
            Color32::from_white_alpha(38),
        );
        hero_ui.painter().text(
            badge_rect.center(),
            Align2::CENTER_CENTER,
            release.hero.badge.to_uppercase(),
            theme::semibold(9.5),
            Color32::WHITE,
        );
        hero_ui.add_space(7.0);
    }
    hero_ui.label(
        RichText::new(&release.hero.title)
            .font(theme::display(31.0))
            .color(Color32::WHITE),
    );
    hero_ui.add_space(2.0);
    hero_ui.add(
        egui::Label::new(
            RichText::new(&release.hero.text)
                .font(theme::body(13.0))
                .color(Color32::from_white_alpha(226)),
        )
        .wrap(),
    );
}

/// One card of the list: a neutral tile with the icon in the gutter, a title and the
/// explanation in the shared text column.
fn card_row(ui: &mut egui::Ui, card: &Card) {
    let text_w = (ui.available_width() - TEXT_X).max(120.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        let (tile, _) = ui.allocate_exact_size(Vec2::splat(TILE), Sense::hover());
        ui.painter()
            .rect_filled(tile, CornerRadius::same(10), theme::NOITE());
        ui.painter().text(
            tile.center(),
            Align2::CENTER_CENTER,
            icon_of(&card.icon),
            theme::body(19.0),
            theme::GIZ(),
        );
        ui.vertical(|ui| {
            ui.set_width(text_w);
            ui.set_max_width(text_w);
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.add(
                egui::Label::new(
                    RichText::new(&card.title)
                        .font(theme::semibold(14.0))
                        .color(theme::GIZ()),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(&card.text)
                        .font(theme::body(13.0))
                        .color(theme::NEVOA_CLARA()),
                )
                .wrap(),
            );
        });
    });
}

/// One line of "Também nesta versão": the check sits in the icon gutter, the text on the
/// same column as the card copy.
fn note_row(ui: &mut egui::Ui, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        let (slot, _) = ui.allocate_exact_size(Vec2::new(TILE, 17.0), Sense::hover());
        ui.painter().text(
            slot.center(),
            Align2::CENTER_CENTER,
            ph::CHECK,
            theme::body(13.0),
            theme::ABAJUR,
        );
        ui.add(
            egui::Label::new(
                RichText::new(text)
                    .font(theme::body(13.0))
                    .color(theme::TEXTO()),
            )
            .wrap(),
        );
    });
}

fn icon_of(name: &str) -> &'static str {
    match name {
        "film-strip" => ph::FILM_STRIP,
        "scissors" => ph::SCISSORS,
        "sparkle" => ph::SPARKLE,
        "paper-plane-right" => ph::PAPER_PLANE_RIGHT,
        "chat-centered-text" => ph::CHAT_CENTERED_TEXT,
        "star" => ph::STAR,
        "upload" => ph::UPLOAD_SIMPLE,
        "play" => ph::PLAY,
        "gear" => ph::GEAR_SIX,
        _ => ph::SPARKLE,
    }
}

/// "2026-12-13" → "13 de dezembro de 2026".
fn date_pt_br(iso: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "janeiro",
        "fevereiro",
        "março",
        "abril",
        "maio",
        "junho",
        "julho",
        "agosto",
        "setembro",
        "outubro",
        "novembro",
        "dezembro",
    ];
    let mut parts = iso.trim().split('-');
    let year: u32 = parts.next()?.parse().ok()?;
    let month: usize = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || day == 0 || day > 31 {
        return None;
    }
    Some(format!(
        "{day} de {} de {year}",
        MONTHS.get(month.checked_sub(1)?)?
    ))
}

/// The release notes of `version` from `CHANGELOG.md`, as plain lines (headers, code fences,
/// links and URLs out; markdown emphasis stripped).
fn changelog_notes(changelog: &str, version: &str) -> Vec<String> {
    let tag = format!("## [{version}]");
    let mut inside = false;
    let mut out = Vec::new();
    for line in changelog.lines() {
        let text = line.trim();
        if text.starts_with("## [") {
            if inside {
                break;
            }
            inside = text.starts_with(&tag);
            continue;
        }
        if !inside {
            continue;
        }
        if let Some(note) = clean_note(text) {
            out.push(note);
            if out.len() == 14 {
                break;
            }
        }
    }
    out
}

fn note_lines(text: &str) -> Vec<String> {
    text.lines().filter_map(clean_note).take(14).collect()
}

fn clean_note(line: &str) -> Option<String> {
    let text = line.trim().trim_start_matches(['-', '*']).trim();
    if text.is_empty() || text.starts_with('#') || text.starts_with("```") {
        return None;
    }
    let text = text.replace("**", "").replace('`', "");
    if text.contains("http://") || text.contains("https://") {
        return None;
    }
    (!text.is_empty()).then_some(text)
}

impl crate::app::App {
    /// "Ver novidades" (Sobre), or any explicit reopening. The startup path already stamped the
    /// version, so a manual opening never changes the settings.
    pub fn open_whats_new(&mut self, manual: bool) {
        self.whats_new.show(env!("CARGO_PKG_VERSION"), None, manual);
        self.repaint_ctx().request_repaint();
    }

    /// "Começar": the screen is closed and will not open again for this version.
    pub fn close_whats_new(&mut self) {
        self.whats_new.open = false;
    }

    pub fn whats_new_open(&self) -> bool {
        self.whats_new.open
    }

    pub fn whats_new_has_clips_card(&self) -> bool {
        self.whats_new.has_clips_card()
    }

    pub(crate) fn whats_new_window(&mut self, ctx: &egui::Context) {
        // The screen waits for the app itself (the intro and the login come first): it opens on
        // the main screen and stays open until "Começar"/Esc, exactly once per version.
        if self.screen != crate::app::Screen::Main {
            return;
        }
        show(ctx, &mut self.whats_new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The redesigned modal: the hero copy is inset by `PAD_X`; card titles, card text, the
    /// "Também nesta versão" caption and the notes all share one left edge (`PAD_X + TEXT_X`),
    /// every line stays inside the right padding and the whole content (cards, notes and the
    /// footer button) fits the 1060x660 window without scrolling.
    #[test]
    fn the_modal_layout_aligns_the_text_column_and_fits_the_window() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1060.0, 660.0));
        let mut state = WhatsNewUi::default();
        state.show(env!("CARGO_PKG_VERSION"), None, true);
        let mut texts: Vec<(String, Rect)> = Vec::new();
        let mut hero_bg: Option<Rect> = None;
        for pass in 0..6 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    focused: true,
                    time: Some(pass as f64 * 0.5),
                    ..Default::default()
                },
                |ui| {
                    super::show(ui.ctx(), &mut state);
                },
            );
            out.textures_delta.clear();
            if pass == 5 {
                fn walk(
                    shape: &egui::epaint::Shape,
                    out: &mut Vec<(String, Rect)>,
                    hero_bg: &mut Option<Rect>,
                ) {
                    match shape {
                        egui::epaint::Shape::Vec(v) => {
                            for s in v {
                                walk(s, out, hero_bg);
                            }
                        }
                        egui::epaint::Shape::Text(t) => {
                            out.push((
                                t.galley.text().to_owned(),
                                Rect::from_min_size(t.pos, t.galley.rect.size()),
                            ));
                        }
                        egui::epaint::Shape::Rect(r)
                            if r.fill == theme::ABAJUR && r.rect.width() > WIDTH - 10.0 =>
                        {
                            *hero_bg = Some(r.rect);
                        }
                        _ => {}
                    }
                }
                for cs in &out.shapes {
                    walk(&cs.shape, &mut texts, &mut hero_bg);
                }
            }
        }
        let find = |needle: &str| -> Rect {
            texts
                .iter()
                .find(|(t, _)| t == needle)
                .map(|(_, r)| *r)
                .unwrap_or_else(|| panic!("o texto {needle:?} não foi pintado"))
        };
        let left = screen.center().x - WIDTH / 2.0;
        let text_x = left + PAD_X + TEXT_X;
        let right = left + WIDTH - PAD_X;
        assert!(
            state.release.cards.len() >= 4 && !state.release.notes.is_empty(),
            "o asset precisa trazer a release completa"
        );
        for card in &state.release.cards {
            let title = find(&card.title);
            let body = find(&card.text);
            assert!(
                (title.left() - text_x).abs() < 0.5,
                "título do card {:?} em x={} (esperado {text_x})",
                card.title,
                title.left()
            );
            assert!(
                (body.left() - text_x).abs() < 0.5,
                "texto do card {:?} em x={} (esperado {text_x})",
                card.title,
                body.left()
            );
            assert!(
                body.right() <= right + 0.5,
                "texto do card {:?} passa da margem: {}",
                card.title,
                body.right()
            );
        }
        let caption = find("Também nesta versão");
        assert!(
            (caption.left() - text_x).abs() < 0.5,
            "legenda em x={} (esperado {text_x})",
            caption.left()
        );
        for note in &state.release.notes {
            let r = find(note);
            assert!(
                (r.left() - text_x).abs() < 0.5,
                "nota {:?} em x={} (esperado {text_x})",
                note,
                r.left()
            );
            assert!(r.right() <= right + 0.5, "nota {:?} passa da margem: {}", note, r.right());
        }
        let hero = find(&state.release.hero.title);
        assert!(
            (hero.left() - (left + PAD_X)).abs() < 0.5,
            "título do hero em x={}",
            hero.left()
        );
        let hero_rect = hero_bg.expect("fundo do hero não foi pintado");
        assert!(
            (hero_rect.left() - left).abs() < 0.5 && (hero_rect.width() - WIDTH).abs() < 0.5,
            "fundo do hero fora do modal: {hero_rect:?}"
        );
        assert!(
            hero.bottom() <= hero_rect.bottom() - 8.0,
            "título do hero encosta na borda: {hero:?} em {hero_rect:?}"
        );
        let start = find("Começar");
        assert!(start.right() <= right + 0.5, "botão Começar passa da margem: {}", start.right());
        assert!(start.bottom() <= screen.bottom() - 8.0, "botão Começar fora da janela: {:?}", start);
        let last_note = state.release.notes.last().map(|n| find(n)).unwrap();
        assert!(
            last_note.bottom() + 20.0 <= start.top(),
            "as notas encostam no rodapé: {} vs {}",
            last_note.bottom(),
            start.top()
        );
        let hero_text = find(&state.release.hero.text);
        assert!(hero_text.right() <= right + 0.5, "texto do hero passa da margem: {}", hero_text.right());
        assert!(
            hero_text.bottom() <= hero_rect.bottom() - 8.0,
            "texto do hero cortado: base {} vs base do hero {} (título {:?})",
            hero_text.bottom(),
            hero_rect.bottom(),
            hero
        );
        let footer = find(&format!(
            "Versão {} · {}",
            env!("CARGO_PKG_VERSION"),
            date_pt_br(state.release.date.as_deref().unwrap()).unwrap()
        ));
        assert!((footer.left() - (left + PAD_X)).abs() < 0.5, "rodapé em x={}", footer.left());
        assert!(footer.bottom() <= screen.bottom() - 8.0, "rodapé fora da janela: {:?}", footer);
    }

    #[test]
    fn first_install_records_the_version_without_a_screen() {
        let (ui, stamp) = WhatsNewUi::at_startup(None, "2.0.0", false);
        assert!(!ui.open);
        assert!(stamp);
    }

    #[test]
    fn an_upgrade_from_1_9_4_opens_the_screen_even_without_the_field() {
        let (ui, stamp) = WhatsNewUi::at_startup(None, "2.0.0", true);
        assert!(ui.open);
        assert!(stamp);
        assert!(ui.has_clips_card());
    }

    #[test]
    fn the_same_version_does_not_open_or_rewrite() {
        let (ui, stamp) = WhatsNewUi::at_startup(Some("2.0.0"), "2.0.0", true);
        assert!(!ui.open);
        assert!(!stamp);
    }

    #[test]
    fn a_new_version_opens_once_and_stamps() {
        let (ui, stamp) = WhatsNewUi::at_startup(Some("1.9.4"), "2.0.0", true);
        assert!(ui.open);
        assert!(stamp);
        assert_eq!(ui.release.version, "2.0.0");
    }

    #[test]
    fn the_asset_names_the_clips_feature() {
        let release = Release::for_version("2.0.0", None);
        assert!(release.cards.len() >= 4);
        assert!(release.cards.iter().any(|c| {
            format!("{} {}", c.title, c.text)
                .to_lowercase()
                .contains("clipe")
        }));
        assert!(release.hero.title.to_lowercase().contains("cli"));
        assert!(!release.notes.is_empty());
        assert_eq!(release.version, "2.0.0", "the running version always wins over the asset's");
    }

    #[test]
    fn the_asset_version_matches_the_running_build() {
        let asset: Release = serde_json::from_str(ASSET).unwrap();
        assert_eq!(asset.version, env!("CARGO_PKG_VERSION"), "bump whats_new.json together with Cargo.toml");
        assert!(asset.date.is_some());
        assert!(asset.cards.len() >= 4);
    }

    #[test]
    fn the_asset_carries_no_url_or_ip() {
        assert!(!ASSET.contains("http://"), "whats_new.json has a URL");
        assert!(!ASSET.contains("https://"), "whats_new.json has a URL");
        assert!(!has_ipv4(ASSET), "whats_new.json has an IPv4 address");
    }

    fn has_ipv4(text: &str) -> bool {
        text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .any(|token| {
                let parts: Vec<&str> = token.split('.').collect();
                parts.len() == 4 && parts.iter().all(|p| p.parse::<u8>().is_ok())
            })
    }

    #[test]
    fn broken_json_falls_back_to_the_release_notes() {
        let release = Release::fallback("1.9.4", Some("- Nota um\n### Testes\n\n**Nota dois**"));
        assert_eq!(release.hero.badge, "ATUALIZAÇÃO");
        assert!(release.cards.is_empty());
        assert_eq!(release.notes, vec!["Nota um", "Nota dois"]);
    }

    #[test]
    fn the_changelog_section_is_the_last_resort() {
        let changelog = "# Changelog\n\n## [2.0.0] - 2026-12-13\n\n### Clipes\n\n- **Clipes chegaram**: Alt+C salva os últimos 30 s.\n\n## [1.9.4] - 2026-12-03\n\n- Correção antiga.\n";
        let notes = changelog_notes(changelog, "2.0.0");
        assert_eq!(notes, vec!["Clipes chegaram: Alt+C salva os últimos 30 s."]);
        assert!(changelog_notes(changelog, "9.9.9").is_empty());
    }

    #[test]
    fn notes_drop_links_and_keep_the_text() {
        assert_eq!(clean_note("- Baixe em https://exemplo/x"), None);
        assert_eq!(clean_note("## Título"), None);
        assert_eq!(clean_note("- **Sem negrito**"), Some("Sem negrito".into()));
    }

    #[test]
    fn the_date_reads_in_portuguese() {
        assert_eq!(
            date_pt_br("2026-12-13").as_deref(),
            Some("13 de dezembro de 2026")
        );
        assert_eq!(
            date_pt_br("2026-01-01").as_deref(),
            Some("1 de janeiro de 2026")
        );
        assert_eq!(date_pt_br("13/12/2026"), None);
        assert_eq!(date_pt_br("2026-13-13"), None);
    }
}
