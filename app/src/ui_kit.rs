//! The small components of the v1.0 design ([`crate::theme`]): buttons, sidebar rows, section
//! headers, pills and the "ao vivo" tag, avatars with the speaking ring, text fields, video-card,
//! popup and notice frames. Each is a plain function that paints with the theme's tokens; none
//! keeps state or allocates per frame beyond the text it lays out (egui caches the layouts).
//!
//! [`gallery`] shows every component (`--autotest kit`, for screenshots).

use eframe::egui::{self, Align2, Color32, CornerRadius, Frame, Margin, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, WidgetType};

use crate::app::notify::{self, DrawnRow, PILL_H};
use crate::theme::{self, ph, radius, size, space, stroke};

// ---------------------------------------------------------------- buttons

/// What a button does, which decides its colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The one main action of a place (lamp fill, dark text).
    Primary,
    /// Everything else ([`theme::MOVEL`] fill).
    Secondary,
    /// No fill until hovered (toolbars, icon buttons).
    Ghost,
    /// Leaving / deleting ([`theme::AO_VIVO`] fill).
    Danger,
}

/// Button heights: compact (26), normal (32), the call dock (40).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Small,
    Normal,
    Large,
}

impl Size {
    fn height(self) -> f32 {
        match self {
            Size::Small => 26.0,
            Size::Normal => 32.0,
            Size::Large => 40.0,
        }
    }

    fn icon(self) -> f32 {
        match self {
            Size::Small => 15.0,
            Size::Normal => size::ICON,
            Size::Large => 19.0,
        }
    }
}

/// Fill and text colour of a button of `kind` (`hovered` / `pressed`).
pub fn button_colors(kind: Kind, hovered: bool, pressed: bool) -> (Color32, Color32) {
    let pick = |idle, hover, down| if pressed { down } else if hovered { hover } else { idle };
    match kind {
        Kind::Primary => (pick(theme::ABAJUR, theme::ABAJUR_HOVER, theme::ABAJUR_PRESSED), theme::ABAJUR_TINTA),
        Kind::Secondary => (pick(theme::MOVEL(), theme::MOVEL_HOVER(), theme::MOVEL_PRESSED()), theme::GIZ()),
        Kind::Ghost => (pick(Color32::TRANSPARENT, theme::MOVEL(), theme::MOVEL_PRESSED()), if hovered || pressed { theme::GIZ() } else { theme::NEVOA() }),
        // Discord's destructive ladder (see `theme::DANGER_IDLE`): white on the old idle red
        // measured 3.77:1 — a fail for text. Each step below the idle is darker, so hover and
        // pressed only gain contrast. `AO_VIVO` stays for icons, dots and outlines, where 3:1 is enough.
        Kind::Danger => (pick(theme::DANGER_IDLE, theme::AO_VIVO_PRESSED, theme::PERIGO_FUNDO()), Color32::WHITE),
    }
}

/// A button of the normal height: an optional Phosphor icon (`ph::...`) and a label (may be empty
/// for an icon-only button).
pub fn button(ui: &mut Ui, kind: Kind, icon: Option<&str>, text: &str) -> Response {
    button_sized(ui, kind, Size::Normal, icon, text)
}

/// [`button`] of any [`Size`].
pub fn button_sized(ui: &mut Ui, kind: Kind, sz: Size, icon: Option<&str>, text: &str) -> Response {
    let h = sz.height();
    let painter = ui.painter();
    let label = (!text.is_empty()).then(|| painter.layout_no_wrap(text.to_owned(), theme::semibold(size::BUTTON), Color32::PLACEHOLDER));
    let glyph = icon.map(|i| painter.layout_no_wrap(i.to_owned(), theme::body(sz.icon()), Color32::PLACEHOLDER));
    let gap = if label.is_some() && glyph.is_some() { space::M } else { 0.0 };
    let content = glyph.as_ref().map_or(0.0, |g| g.size().x) + gap + label.as_ref().map_or(0.0, |g| g.size().x);
    let pad = if label.is_some() { space::L } else { 0.0 };
    let w = (content + 2.0 * pad).max(h);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let pressed = resp.is_pointer_button_down_on();
        let (mut fill, mut fg) = button_colors(kind, resp.hovered(), pressed);
        if !ui.is_enabled() {
            // Disabled: every kind goes quiet the same way (readable, clearly not clickable).
            fill = if kind == Kind::Ghost { Color32::TRANSPARENT } else { theme::MOVEL_PRESSED() };
            fg = theme::NEVOA().gamma_multiply(0.7);
        }
        let painter = ui.painter();
        painter.rect_filled(rect, radius::BUTTON, fill);
        if resp.has_focus() {
            painter.rect_stroke(rect, radius::BUTTON, Stroke::new(stroke::FOCUS, theme::GIZ()), StrokeKind::Inside);
        }
        let mut x = rect.center().x - content / 2.0;
        if let Some(g) = glyph {
            let pos = Pos2::new(x, rect.center().y - g.size().y / 2.0);
            x += g.size().x + gap;
            painter.galley(pos, g, fg);
        }
        if let Some(g) = label {
            painter.galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, fg);
        }
    }
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), text));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// How an icon button looks besides hover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconState {
    /// Quiet ([`theme::NEVOA`]).
    Normal,
    /// Switched on, shown open ([`theme::GIZ`] on [`theme::MOVEL`]).
    On,
    /// Something is off that is normally on (a muted microphone): [`theme::AO_VIVO`].
    Off,
}

/// A square ghost button with a Phosphor icon (toolbars, the user panel), 30 × 30.
pub fn icon_button(ui: &mut Ui, icon: &str, hover: &str, state: IconState) -> Response {
    let side = 30.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    if ui.is_rect_visible(rect) {
        let pressed = resp.is_pointer_button_down_on();
        let (fill, fg) = button_colors(Kind::Ghost, resp.hovered(), pressed);
        let fill = if state == IconState::On && fill == Color32::TRANSPARENT { theme::MOVEL() } else { fill };
        let fg = match state {
            IconState::Off => theme::AO_VIVO,
            IconState::On => theme::GIZ(),
            IconState::Normal => fg,
        };
        let fg = if ui.is_enabled() { fg } else { fg.gamma_multiply(0.5) };
        let painter = ui.painter();
        // A square button keeps the button's radius, not the row's: 12 points on a 30 × 30
        // glyph would read as a lozenge, and Discord's own icon buttons are `sm`.
        painter.rect_filled(rect, radius::BUTTON, fill);
        if resp.has_focus() {
            painter.rect_stroke(rect, radius::BUTTON, Stroke::new(stroke::FOCUS, theme::GIZ()), StrokeKind::Inside);
        }
        painter.text(rect.center(), Align2::CENTER_CENTER, icon, theme::body(18.0), fg);
    }
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), hover));
    resp.on_hover_text(hover).on_hover_cursor(egui::CursorIcon::PointingHand)
}

// ---------------------------------------------------------------- sidebar rows

/// Height of a sidebar row.
pub const ROW_H: f32 = 30.0;
/// Font of a sidebar row's name.
const ROW_FONT: f32 = 14.0;
/// Font of the counter in a pill.
const PILL_FONT: f32 = 11.0;

/// One row of the sidebar: what it shows and how.
#[derive(Debug, Clone, Copy)]
pub struct Row<'a> {
    /// A Phosphor icon (`ph::HASH`, `ph::SPEAKER_HIGH`...).
    pub icon: &'a str,
    /// The name, cut with "…" when it does not fit.
    pub name: &'a str,
    /// How the row is known to the autotests and to screen readers (e.g. "# geral").
    pub label: &'a str,
    /// Open in the center (filled with [`theme::ROW_SELECTED`]).
    pub selected: bool,
    /// Has unread messages (strong name).
    pub unread: bool,
    /// The unread counter (0: none).
    pub count: u32,
    /// Unread mentions (an "@" before the counter).
    pub mentions: u32,
    pub hover: Option<&'a str>,
    /// 2026-11-11: an EXPLICIT id for the row, so its clicks never depend on how many widgets were
    /// allocated before it in the same frame. Without it egui mints the id from an automatic
    /// counter, and that counter moves whenever a DM arrives or somebody joins/leaves a voice room
    /// above the row: the press then lands on one id and the release on another, and egui swallows
    /// the click without a trace. `None` keeps the automatic id — fine only for rows in a list
    /// whose length never changes (a settings page list, a mockup).
    pub id: Option<egui::Id>,
}

/// The counter pill's width for `unread`.
fn count_width(ui: &Ui, unread: u32) -> f32 {
    notify::pill_width(ui.painter().layout_no_wrap(notify::count_text(unread), theme::semibold(PILL_FONT), Color32::PLACEHOLDER).size().x)
}

/// A clickable sidebar row: icon, the name (truncated), and the counter with the "@" right-aligned
/// in their own space (`notify::row_layout`, so a badge never covers the name).
pub fn sidebar_row(ui: &mut Ui, row: Row<'_>) -> (Response, DrawnRow) {
    sidebar_row_sense(ui, row, Sense::click())
}

/// The same row, but it can also be dragged: the sidebar's reorder by drag & drop (v1.2)
/// grabs channels and categories with it.
pub fn sidebar_row_drag(ui: &mut Ui, row: Row<'_>) -> (Response, DrawnRow) {
    sidebar_row_sense(ui, row, Sense::click_and_drag())
}

fn sidebar_row_sense(ui: &mut Ui, row: Row<'_>, sense: Sense) -> (Response, DrawnRow) {
    let size = Vec2::new(ui.available_width(), ROW_H);
    let (rect, resp) = match row.id {
        // An explicit id (see [`Row::id`]): the same rect egui would have allocated, but the
        // interaction is keyed on a stable id instead of the frame's widget counter.
        Some(id) => {
            let rect = Rect::from_min_size(ui.cursor().min, size);
            let resp = ui.interact(rect, id, sense);
            ui.advance_cursor_after_rect(rect);
            (rect, resp)
        }
        None => ui.allocate_exact_size(size, sense),
    };
    let count_w = (row.count > 0).then(|| count_width(ui, row.count));
    let icon_x = rect.left() + space::M;
    let layout = notify::row_layout(rect, icon_x + 18.0 + space::M, count_w, row.count > 0 && row.mentions > 0, 0.0);
    let painter = ui.painter_at(rect);
    if row.selected {
        painter.rect_filled(rect, radius::ROW, theme::ROW_SELECTED());
    } else if resp.hovered() || resp.is_pointer_button_down_on() {
        painter.rect_filled(rect, radius::ROW, theme::ROW_HOVER());
    }
    // Keyboard focus: without it every row here is reachable by Tab and invisible while focused.
    if resp.has_focus() {
        painter.rect_stroke(rect, radius::ROW, Stroke::new(stroke::FOCUS, theme::GIZ()), StrokeKind::Inside);
    }
    let strong = row.selected || row.unread || resp.hovered();
    let color = if strong { theme::GIZ() } else { theme::NEVOA() };
    painter.text(Pos2::new(icon_x, rect.center().y), Align2::LEFT_CENTER, row.icon, theme::body(size::ICON), color);
    let font = if row.unread { theme::semibold(ROW_FONT) } else { theme::body(ROW_FONT) };
    let g = notify::fit_name(&painter, row.name, font, color, layout.name.width());
    let elided = g.elided;
    let text_right = (layout.name.left() + g.size().x).min(layout.name.right());
    if layout.name.width() > 0.0 {
        let pos = Pos2::new(layout.name.left(), rect.center().y - g.size().y / 2.0);
        ui.painter().with_clip_rect(layout.name.intersect(ui.clip_rect())).galley(pos, g, color);
    }
    paint_badges(&painter, &layout, row.count);
    resp.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, row.selected, row.label));
    let resp = match (elided, row.hover) {
        (true, Some(h)) => resp.on_hover_text(format!("{}\n{h}", row.name)),
        (true, None) => resp.on_hover_text(row.name),
        (false, Some(h)) => resp.on_hover_text(h),
        (false, None) => resp,
    };
    // A row is clickable: the pointer says so. Without this the arrow cursor over a channel name
    // reads as "text", which is the presence-menu bug all over again.
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    (resp, DrawnRow { label: row.label.to_string(), layout, text_right, elided, selected: row.selected })
}

/// The counter (chalk pill) and the "@" (lamp pill) of a laid-out row.
pub fn paint_badges(painter: &egui::Painter, l: &notify::RowLayout, unread: u32) {
    if let Some(pill) = l.count {
        painter.rect_filled(pill, PILL_H / 2.0, theme::GIZ());
        painter.text(pill.center(), Align2::CENTER_CENTER, notify::count_text(unread), theme::semibold(PILL_FONT), theme::NOITE());
    }
    if let Some(at) = l.mention {
        painter.rect_filled(at, PILL_H / 2.0, theme::ABAJUR);
        painter.text(at.center(), Align2::CENTER_CENTER, "@", theme::semibold(PILL_FONT), theme::ABAJUR_TINTA);
    }
}

// ---------------------------------------------------------------- slider

/// Discord's slider: an 8 px rounded track — filled in [`theme::ABAJUR`], the rest in
/// [`theme::TRILHO`] — and a 16 px white knob. `value` runs 0.0..=1.0; click or drag to move it.
pub fn slider(ui: &mut Ui, value: &mut f64, width: f32) -> Response {
    let enabled = ui.is_enabled();
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::click_and_drag());
    let rail = Rect::from_center_size(rect.center(), Vec2::new(width, 8.0));
    if enabled && (resp.is_pointer_button_down_on() || resp.clicked()) {
        if let Some(p) = resp.interact_pointer_pos() {
            let t = ((p.x - rail.left()) / rail.width()).clamp(0.0, 1.0);
            if (t - *value as f32).abs() > 1e-4 {
                *value = t as f64;
                resp.mark_changed();
            }
        }
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fade = |c: Color32| if enabled { c } else { c.gamma_multiply(0.45) };
        let t = *value as f32;
        p.rect_filled(rail, CornerRadius::same(4), fade(theme::TRILHO()));
        let mut filled = rail;
        filled.max.x = egui::lerp(rail.left()..=rail.right(), t);
        p.rect_filled(filled, CornerRadius::same(4), fade(theme::ABAJUR));
        let x = egui::lerp((rail.left() + 4.0)..=(rail.right() - 4.0), t);
        p.circle_filled(Pos2::new(x, rail.center().y), 8.0, fade(Color32::WHITE));
    }
    if enabled {
        resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    resp
}

// ---------------------------------------------------------------- headers, pills, tags

/// A section header: sentence case, in the display font, quiet (never ALL CAPS).
pub fn section(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Label::new(RichText::new(text).font(theme::display(size::SECTION)).color(theme::NEVOA())).selectable(false))
}

/// A small title (dialog parts, the home screen's list).
pub fn title(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Label::new(RichText::new(text).font(theme::display(size::TITLE)).color(theme::GIZ())).selectable(false))
}

// ---------------------------------------------------------------- switch

/// Discord's toggle: a 40 × 24 pill, the knob on the left when off ([`theme::MOVEL`]) and on the
/// right when on ([`theme::ABAJUR`]), animating between the two. `label` is drawn after the pill
/// (pass "" inside a form row, whose label is already on the left). Clicking the pill or the
/// label toggles it; `changed()` marks the frame it changed.
pub fn switch(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let galley = (!label.is_empty()).then(|| ui.painter().layout_no_wrap(label.to_owned(), theme::body(15.5), theme::TEXTO()));
    let text_w = galley.as_ref().map_or(0.0, |g| g.size().x + 10.0);
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(40.0 + text_w, 24.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let pill = Rect::from_min_size(rect.min, Vec2::new(40.0, 24.0));
        let enabled = ui.is_enabled();
        let fill = if !enabled {
            theme::TRILHO()
        } else if *on {
            theme::ABAJUR
        } else {
            theme::DESLIGADO()
        };
        let fill = if enabled && resp.hovered() { fill.linear_multiply(1.08) } else { fill };
        p.rect_filled(pill, CornerRadius::same(12), fill);
        let x = egui::lerp((pill.left() + 12.0)..=(pill.right() - 12.0), t);
        p.circle_filled(Pos2::new(x, pill.center().y), 8.0, if enabled { Color32::WHITE } else { theme::NEVOA_CLARA() });
        if let Some(g) = galley {
            p.galley(Pos2::new(pill.right() + 10.0, rect.center().y - g.size().y / 2.0), g, theme::TEXTO());
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Size of a pill with `text` (height 17, round ends).
fn pill_galley(ui: &Ui, text: &str, fg: Color32, font: f32) -> (std::sync::Arc<egui::Galley>, Vec2) {
    let g = ui.painter().layout_no_wrap(text.to_owned(), theme::semibold(font), fg);
    let s = Vec2::new((g.size().x + 12.0).max(17.0), 17.0);
    (g, s)
}

/// A rounded pill (a counter, a role, a state).
pub fn pill(ui: &mut Ui, text: &str, fill: Color32, fg: Color32) -> Response {
    let (g, s) = pill_galley(ui, text, fg, PILL_FONT);
    let (rect, resp) = ui.allocate_exact_size(s, Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, radius::PILL, fill);
        ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    }
    resp
}

/// A pill that answers a click (the player's audio toggles and crop tabs): filled when picked and
/// lightly lit under the pointer.
pub fn pill_button(ui: &mut Ui, text: &str, on: bool) -> Response {
    let fg = if on { Color32::WHITE } else { theme::GIZ() };
    let (g, s) = pill_galley(ui, text, fg, PILL_FONT);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(s.x + 10.0, 22.0), Sense::click());
    let fill = if on {
        theme::ABAJUR
    } else if resp.hovered() {
        theme::MOVEL_HOVER()
    } else {
        theme::MOVEL()
    };
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, radius::PILL, fill);
        ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The "ao vivo" tag (white on [`theme::AO_VIVO`], small corners).
pub fn live_tag(ui: &mut Ui) -> Response {
    let (rect, resp) = ui.allocate_exact_size(live_tag_size(ui.painter()), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_live_tag(ui.painter(), rect);
    }
    resp
}

/// The end-to-end lock with a soft pulse: a halo breathes behind the glyph and the ink goes from
/// 78% to full. `pulse` is off for a warning (a sealed conversation whose key is missing is not
/// "protected", so it must not look alive). The pulse asks for the next frame itself at 10 fps,
/// under the repaint watch's threshold.
pub fn pulse_lock(ui: &mut Ui, color: Color32, pulse: bool, hover: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        // "Reduzir animações" (Acessibilidade) zeroes egui's animation time, and a background
        // window has nobody looking: the lock stays readable, but the halo and the extra frames
        // stop. The caller's `pulse` still says whether the lock is "protected" (full ink).
        let animated = pulse && ui.style().animation_time > 0.0 && ui.ctx().input(|i| i.focused);
        let t = ui.input(|i| i.time) as f32;
        let wave = if animated { 0.5 + 0.5 * (t * 2.4).sin() as f32 } else { 0.0 };
        let alpha = |base: f32, span: f32| (base + span * wave).clamp(0.0, 255.0) as u8;
        if animated {
            let halo = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha(20.0, 40.0));
            ui.painter().circle_filled(rect.center(), 7.0 + 2.4 * wave, halo);
        }
        let a = if animated { alpha(198.0, 57.0) } else { 255 };
        let ink = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a);
        let glyph = ui.painter().layout_no_wrap(ph::LOCK_SIMPLE.to_owned(), theme::body(14.0), ink);
        ui.painter().galley(rect.center() - glyph.size() / 2.0, glyph, ink);
        if animated {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, hover));
    resp.on_hover_text(hover)
}

const LIVE_TEXT: &str = "ao vivo";
const LIVE_FONT: f32 = 10.5;

/// The size the "ao vivo" tag takes.
pub fn live_tag_size(painter: &egui::Painter) -> Vec2 {
    let g = painter.layout_no_wrap(LIVE_TEXT.to_owned(), theme::semibold(LIVE_FONT), Color32::WHITE);
    Vec2::new(g.size().x + 10.0, 16.0)
}

/// Paint the "ao vivo" tag in `rect` (see [`live_tag_size`]).
pub fn paint_live_tag(painter: &egui::Painter, rect: Rect) {
    painter.rect_filled(rect, radius::TAG, theme::AO_VIVO);
    painter.text(rect.center(), Align2::CENTER_CENTER, LIVE_TEXT, theme::semibold(LIVE_FONT), Color32::WHITE);
}

// ---------------------------------------------------------------- beta tag

/// Padding [`beta_tag`] reserves around the badge for its halo. It covers the widest glow
/// (`spread` 1 + half of the 12-point blur), so no container clips the bloom at full pulse.
pub const BETA_GLOW: f32 = 7.0;
const BETA_TEXT: &str = "Beta";
const BETA_FONT: f32 = 10.5;
const BETA_H: f32 = 16.0;
/// A shade under [`theme::ABAJUR`]: white ink over this fill stays above 4.5:1 even under the
/// brightest top cap (`BETA_CAP_MIN` + `BETA_CAP_SPAN`).
const BETA_FILL: Color32 = theme::ABAJUR_HOVER;
const BETA_CAP_MIN: f32 = 10.0;
const BETA_CAP_SPAN: f32 = 20.0;

/// The size of the "Beta" tag itself (without its halo).
pub fn beta_tag_size(painter: &egui::Painter) -> Vec2 {
    let g = painter.layout_no_wrap(BETA_TEXT.to_owned(), theme::semibold(BETA_FONT), Color32::WHITE);
    Vec2::new((g.size().x + 14.0).max(32.0), BETA_H)
}

/// The breathing phase (0..=1) of the glowing tag. With reduced motion or in a background
/// window it holds a bright mid-glow and asks for no extra frames; while animated it asks for
/// the next frame at 10 fps, under the repaint watch's threshold.
pub fn beta_wave(ui: &Ui) -> f32 {
    let animated = ui.style().animation_time > 0.0 && ui.ctx().input(|i| i.focused);
    if animated {
        let t = ui.input(|i| i.time) as f32;
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        0.5 + 0.5 * (t * 2.6).sin() as f32
    } else {
        0.55
    }
}

/// Paint the glowing "Beta" tag at `rect` (the badge's visual rect; the halo extends beyond it
/// by at most `BETA_GLOW`). "Beta" marks the clips feature as in testing; the blurple halo
/// breathes while motion is on.
pub fn paint_beta_tag(painter: &egui::Painter, rect: Rect, wave: f32) {
    let wave = wave.clamp(0.0, 1.0);
    let corners = CornerRadius::same(theme::radius::TAG);
    // Two blurred rects fake a lit rim like CSS box-shadow glow: a wide soft halo plus a tight
    // bright bloom, both visible over the dark room and Discord's light theme.
    let wide = egui::epaint::Shadow {
        offset: [0, 0],
        blur: (8.0 + 4.0 * wave).round() as u8,
        spread: 1,
        color: Color32::from_rgba_unmultiplied(0x8B, 0x9D, 0xFF, (120.0 + 85.0 * wave).round() as u8),
    };
    painter.add(wide.as_shape(rect, corners));
    let tight = egui::epaint::Shadow {
        offset: [0, 0],
        blur: 3,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0xC7, 0xD2, 0xFF, (200.0 + 55.0 * wave).round() as u8),
    };
    painter.add(tight.as_shape(rect, corners));
    painter.rect_filled(rect, corners, BETA_FILL);
    // A lighter cap on the top half so the badge reads as lit instead of a flat fill.
    let cap = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.center().y));
    painter.rect_filled(
        cap,
        CornerRadius { nw: theme::radius::TAG, ne: theme::radius::TAG, sw: 0, se: 0 },
        Color32::from_white_alpha((BETA_CAP_MIN + BETA_CAP_SPAN * wave).round() as u8),
    );
    painter.rect_stroke(
        rect,
        corners,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, (150.0 + 80.0 * wave).round() as u8)),
        StrokeKind::Inside,
    );
    painter.text(rect.center(), Align2::CENTER_CENTER, BETA_TEXT, theme::semibold(BETA_FONT), Color32::WHITE);
}

/// The glowing "Beta" tag in layout. Its allocated box includes [`BETA_GLOW`] around the badge.
pub fn beta_tag(ui: &mut Ui) -> Response {
    let visual = beta_tag_size(ui.painter());
    let (outer, resp) = ui.allocate_exact_size(visual + Vec2::splat(BETA_GLOW * 2.0), Sense::hover());
    if ui.is_rect_visible(outer) {
        let wave = beta_wave(ui);
        paint_beta_tag(ui.painter(), Rect::from_center_size(outer.center(), visual), wave);
    }
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, "Beta"));
    resp.on_hover_text("Recurso em testes (Beta): a função de clipes pode mudar.")
}

/// The clips feature lockup: the glowing "Beta" tag above the film-strip icon and "Clipes".
pub fn clips_lockup(ui: &mut Ui, icon: f32, title: f32) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        beta_tag(ui);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::XS;
            ui.label(RichText::new(ph::FILM_STRIP).font(theme::body(icon)).color(theme::GIZ()));
            ui.label(RichText::new("Clipes").font(theme::semibold(title)).color(theme::GIZ()));
        });
    });
}

/// A clip dialog's title: the glowing "Beta" tag above [`dialog_title`].
pub fn clips_dialog_title(ui: &mut Ui, text: &str) -> Response {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        beta_tag(ui);
        dialog_title(ui, text)
    })
    .inner
}

// ---------------------------------------------------------------- avatars

/// The lamp ring of whoever speaks, around a round avatar of `radius` at `center`: a 2-point gap in
/// the background colour `bg`, then a 2-point [`theme::ABAJUR`] ring.
pub fn paint_speaking_ring(painter: &egui::Painter, center: Pos2, r: f32, bg: Color32) {
    paint_ring(painter, center, r, bg, theme::ABAJUR);
}

/// A ring like the speaking one in another colour (the ringing window's caller, in chalk: the lamp
/// is only for whoever speaks).
pub fn paint_ring(painter: &egui::Painter, center: Pos2, r: f32, bg: Color32, color: Color32) {
    painter.circle_stroke(center, r + stroke::RING_GAP / 2.0, Stroke::new(stroke::RING_GAP, bg));
    painter.circle_stroke(center, r + stroke::RING_GAP + stroke::SPEAKING / 2.0, Stroke::new(stroke::SPEAKING, color));
}

/// A round avatar with an initial on a colour (no picture), `side` points wide, with the speaking
/// ring when `speaking` (the ring is drawn outside, over `bg`).
pub fn avatar_initial(ui: &mut Ui, side: f32, initial: &str, color: Color32, speaking: bool, bg: Color32) -> Response {
    let outer = side + 2.0 * (stroke::RING_GAP + stroke::SPEAKING);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(outer), Sense::hover());
    if ui.is_rect_visible(rect) {
        let c = rect.center();
        let p = ui.painter();
        p.circle_filled(c, side / 2.0, color);
        p.text(c, Align2::CENTER_CENTER, initial, theme::semibold(side * 0.42), theme::AVATAR_TINTA);
        if speaking {
            paint_speaking_ring(p, c, side / 2.0, bg);
        }
    }
    resp
}

// ---------------------------------------------------------------- fields, frames

/// A one-line text field in the theme's shape (32 high, roomy margins).
pub fn field<'t>(text: &'t mut dyn egui::TextBuffer) -> egui::TextEdit<'t> {
    egui::TextEdit::singleline(text).margin(Margin::symmetric(10, 7)).min_size(Vec2::new(0.0, 32.0))
}

/// The frame of a video card (radius 10, [`theme::MOVEL`]).
pub fn card_frame() -> Frame {
    Frame::new().fill(theme::MOVEL()).corner_radius(radius::CARD)
}

/// Paint a video card's background and, while its person speaks, the 2-point lamp border inside it.
pub fn paint_card(painter: &egui::Painter, rect: Rect, speaking: bool) {
    painter.rect_filled(rect, radius::CARD, theme::MOVEL());
    if speaking {
        paint_card_speaking(painter, rect);
    }
}

/// Only the speaking border of a card (over a video).
pub fn paint_card_speaking(painter: &egui::Painter, rect: Rect) {
    painter.rect_stroke(rect, radius::CARD, Stroke::new(stroke::SPEAKING, theme::ABAJUR), StrokeKind::Inside);
}

/// The name strip at a card's bottom-left: translucent dark, an optional icon, the name and the
/// "ao vivo" tag when `live`. Returns its rectangle.
pub fn paint_card_label(painter: &egui::Painter, card: Rect, icon: Option<(&str, Color32)>, name: &str, live: bool) -> Rect {
    let font = theme::body(12.0);
    let name_g = painter.layout_no_wrap(name.to_owned(), font, theme::GIZ());
    let icon_g = icon.map(|(i, c)| (painter.layout_no_wrap(i.to_owned(), theme::body(14.0), c), c));
    let live_s = if live { live_tag_size(painter) } else { Vec2::ZERO };
    let mut w = 16.0 + name_g.size().x;
    if let Some((g, _)) = &icon_g {
        w += g.size().x + 6.0;
    }
    if live {
        w += live_s.x + 6.0;
    }
    let w = w.min(card.width() - 20.0).max(0.0);
    let strip = Rect::from_min_size(Pos2::new(card.left() + 10.0, card.bottom() - 10.0 - 22.0), Vec2::new(w, 22.0));
    let p = painter.with_clip_rect(strip.intersect(painter.clip_rect()));
    p.rect_filled(strip, radius::ROW, theme::ETIQUETA);
    let mut x = strip.left() + 8.0;
    let cy = strip.center().y;
    if let Some((g, c)) = icon_g {
        let gw = g.size().x;
        p.galley(Pos2::new(x, cy - g.size().y / 2.0), g, c);
        x += gw + 6.0;
    }
    let nw = name_g.size().x;
    p.galley(Pos2::new(x, cy - name_g.size().y / 2.0), name_g, theme::GIZ());
    if live {
        x += nw + 6.0;
        paint_live_tag(&p, Rect::from_min_size(Pos2::new(x, cy - live_s.y / 2.0), live_s));
    }
    strip
}

/// A popup / menu frame: [`theme::MOVEL`], hairline outline, radius 10 and the only shadow in the app.
pub fn popup_frame(ui_style: &egui::Style) -> Frame {
    Frame::new()
        .fill(theme::MENU())
        .stroke(Stroke::new(stroke::HAIRLINE, theme::NOITE()))
        .corner_radius(8)
        .inner_margin(Margin::same(4))
        .shadow(ui_style.visuals.popup_shadow)
}

/// One row of a menu: icon and text; `danger` rows are red and get a red tint under the pointer.
pub fn menu_row(ui: &mut Ui, icon: &str, text: &str, danger: bool) -> Response {
    menu_row_ex(ui, icon, None, text, danger, false)
}

/// [`menu_row`] with an icon colour of its own (a presence dot) and, for a submenu, a caret on the
/// right (`caret`; kept lit while the submenu is open).
pub fn menu_row_ex(ui: &mut Ui, icon: &str, icon_color: Option<Color32>, text: &str, danger: bool, caret: bool) -> Response {
    let w = ui.available_width().max(160.0);
    let id = ui.next_auto_id();
    let open = caret && egui::containers::menu::MenuState::from_ui(ui, |s, _| s.open_item == Some(egui::containers::menu::SubMenu::id_from_widget_id(id)));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 32.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if resp.hovered() || open {
            p.rect_filled(rect, 4, if danger { theme::PERIGO_FUNDO() } else { theme::MOVEL() });
        }
        let on = ui.is_enabled();
        let fg = if danger { theme::AO_VIVO_TINTA() } else { theme::GIZ() };
        let fg = if on { fg } else { fg.gamma_multiply(0.5) };
        let icon_fg = match icon_color {
            Some(c) => c,
            None if danger => fg,
            None => theme::NEVOA(),
        };
        let icon_fg = if on { icon_fg } else { icon_fg.gamma_multiply(0.5) };
        p.text(Pos2::new(rect.left() + 8.0, rect.center().y), Align2::LEFT_CENTER, icon, theme::body(18.0), icon_fg);
        p.text(Pos2::new(rect.left() + 36.0, rect.center().y), Align2::LEFT_CENTER, text, theme::body(14.0), fg);
        if caret {
            p.text(Pos2::new(rect.right() - 8.0, rect.center().y), Align2::RIGHT_CENTER, ph::CARET_RIGHT, theme::body(14.0), theme::NEVOA());
        }
        if resp.has_focus() {
            p.rect_stroke(rect, radius::TAG, Stroke::new(stroke::FOCUS, theme::GIZ()), StrokeKind::Inside);
        }
    }
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), text));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A menu item that may be off: `why` (the reason, shown on hover) disables it. True when clicked.
pub fn menu_item(ui: &mut Ui, icon: &str, text: &str, danger: bool, why: Option<&str>) -> bool {
    let r = ui.add_enabled_ui(why.is_none(), |ui| menu_row(ui, icon, text, danger)).inner;
    match why {
        Some(w) => {
            r.on_disabled_hover_text(w);
            false
        }
        None => r.clicked(),
    }
}

/// A submenu entry (a caret on the right; the submenu opens beside it on hover or click), off with
/// a reason when `why` is set. `content` draws the submenu's rows.
pub fn menu_sub(ui: &mut Ui, icon: &str, text: &str, why: Option<&str>, content: impl FnOnce(&mut Ui)) {
    match why {
        None => {
            let r = menu_row_ex(ui, icon, None, text, false, true);
            egui::containers::menu::SubMenu::new().show(ui, &r, |ui| {
                ui.set_min_width(180.0);
                content(ui);
            });
        }
        Some(w) => {
            ui.add_enabled_ui(false, |ui| menu_row_ex(ui, icon, None, text, false, true)).inner.on_disabled_hover_text(w);
        }
    }
}

/// A choice in a submenu (a role, a status, an effect): a check in front of the current one.
pub fn menu_choice(ui: &mut Ui, current: bool, text: &str) -> Response {
    menu_row_ex(ui, if current { ph::CHECK } else { "" }, Some(theme::GIZ()), text, false, false)
}

/// The style of the app's menus: egui's menu style, with submenus in the same [`theme::MOVEL`]
/// as [`popup_frame`] (a submenu's frame comes from its parent's `window_fill`).
pub fn menu_style(style: &mut egui::Style) {
    egui::containers::menu::menu_style(style);
    style.visuals.window_fill = theme::MENU();
    style.visuals.window_stroke = Stroke::new(stroke::HAIRLINE, theme::RISCO());
    style.spacing.item_spacing.y = 1.0;
    // egui's own widgets (a checkbox's box, a slider's rail) are filled with [`theme::MOVEL`], the
    // menu's own colour, so they vanished in a menu: a step down to the wall's colour instead.
    for w in [&mut style.visuals.widgets.inactive, &mut style.visuals.widgets.noninteractive] {
        w.bg_fill = theme::MENU();
        w.weak_bg_fill = theme::MENU();
    }
}

/// A small heading inside a menu (a section of the person menu: "Transmissão", "Moderação").
pub fn menu_heading(ui: &mut Ui, text: &str) {
    ui.add_space(space::S);
    ui.add(egui::Label::new(RichText::new(text).font(theme::semibold(12.0)).color(theme::NEVOA())).selectable(false));
    ui.add_space(space::XS);
}

/// A divider between the groups of a menu (a hairline with a little air).
pub fn menu_separator(ui: &mut Ui) {
    ui.add_space(space::XS);
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
    ui.painter().hline(r.x_range().shrink(4.0), r.center().y, Stroke::new(stroke::HAIRLINE, theme::RISCO()));
    ui.add_space(space::XS);
}

/// What a notice is about (its outline colour).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    Info,
    Warning,
    Error,
}

/// The frame of a toast / notice: [`theme::PAREDE`], radius 10, outlined by its kind.
pub fn notice_frame(kind: Notice) -> Frame {
    let (fill, line) = match kind {
        Notice::Info => (theme::PAREDE(), theme::RISCO()),
        Notice::Warning => (theme::PAREDE(), theme::NEVOA()),
        Notice::Error => (theme::PERIGO_FUNDO(), theme::AO_VIVO_TINTA()),
    };
    Frame::new().fill(fill).stroke(Stroke::new(stroke::HAIRLINE, line)).corner_radius(radius::POPUP).inner_margin(Margin::symmetric(14, 10))
}

/// The sidebar's frame (a square [`theme::PAREDE`] panel, no outline).
pub fn side_panel_frame() -> Frame {
    Frame::new().fill(theme::PAREDE()).inner_margin(Margin::symmetric(8, 8)).corner_radius(CornerRadius::same(radius::PANEL))
}

/// The icon and colour that go with a notice's kind.
pub fn notice_icon(kind: Notice) -> (&'static str, Color32) {
    match kind {
        Notice::Info => (ph::INFO, theme::NEVOA()),
        Notice::Warning => (ph::WARNING, theme::AVISO()),
        Notice::Error => (ph::WARNING_CIRCLE, theme::AO_VIVO),
    }
}

/// A notice's content: its icon, then the text (wrapping).
pub fn notice_text(ui: &mut Ui, kind: Notice, text: &str) {
    let (icon, color) = notice_icon(kind);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::M;
        ui.label(RichText::new(icon).font(theme::body(size::ICON)).color(color));
        ui.add(egui::Label::new(RichText::new(text).color(theme::GIZ())).wrap());
    });
}

// ---------------------------------------------------------------- dialogs and settings pages

/// Width of a confirmation dialog's content.
pub const DIALOG_W: f32 = 380.0;

/// The frame of a dialog: [`theme::PAREDE`], hairline outline, radius 10, roomy margins and the
/// popup shadow (a dialog floats like a popup).
pub fn dialog_frame(style: &egui::Style) -> Frame {
    Frame::new()
        .fill(theme::PAREDE())
        .stroke(Stroke::new(stroke::HAIRLINE, theme::RISCO()))
        .corner_radius(radius::POPUP)
        .inner_margin(Margin::same(20))
        .shadow(style.visuals.popup_shadow)
}

/// A dialog's or a page's title (Bricolage 17, chalk).
pub fn dialog_title(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Label::new(RichText::new(text).font(theme::display(17.0)).color(theme::GIZ())).selectable(false))
}

/// Body text of a dialog or a page (soft chalk, wraps).
pub fn body_text(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(egui::Label::new(RichText::new(text.into()).color(theme::TEXTO())).wrap())
}

/// A quiet explanation under a field or a group (small, [`theme::NEVOA`], wraps).
pub fn hint(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(egui::Label::new(RichText::new(text.into()).font(theme::body(12.5)).color(theme::NEVOA())).wrap())
}

/// A message after an action: green when it worked, red when not.
pub fn result_text(ui: &mut Ui, ok: bool, text: &str) -> Response {
    let (icon, color) = if ok { (ph::CHECK_CIRCLE, theme::ONLINE) } else { (ph::WARNING_CIRCLE, theme::AO_VIVO) };
    ui.add(egui::Label::new(RichText::new(format!("{icon}  {text}")).font(theme::body(13.0)).color(color)).wrap())
}

/// The label above a field (semibold 12.5, [`theme::NEVOA`]).
pub fn field_label(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Label::new(RichText::new(text).font(theme::semibold(12.5)).color(theme::NEVOA())).selectable(false))
}

/// A confirmation dialog in the middle of the window: the title, `body`, then "Cancelar" and the
/// action on the right (`kind`: [`Kind::Danger`] for what cannot be undone). Esc cancels.
/// `Some(true)`: the action; `Some(false)`: cancelled; `None`: still open.
pub fn confirm(ctx: &egui::Context, id: impl std::hash::Hash + std::fmt::Debug, title: &str, yes: &str, kind: Kind, yes_enabled: bool, body: impl FnOnce(&mut Ui)) -> Option<bool> {
    let mut answer = ctx.input(|i| i.key_pressed(egui::Key::Escape)).then_some(false);
    egui::Window::new(title)
        .id(egui::Id::new(("kit_confirm", id)))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(dialog_frame(&ctx.global_style()))
        .show(ctx, |ui| {
            ui.set_width(DIALOG_W);
            ui.spacing_mut().item_spacing.y = 6.0;
            dialog_title(ui, title);
            ui.add_space(space::S);
            body(ui);
            ui.add_space(space::XL);
            // One row high (a bare right-to-left layout would take the window's whole height).
            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), Size::Normal.height()), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled_ui(yes_enabled, |ui| button(ui, kind, None, yes)).inner.clicked() {
                    answer = Some(true);
                }
                if button(ui, Kind::Secondary, None, "Cancelar").clicked() {
                    answer = Some(false);
                }
            });
        });
    answer
}

/// A group of rows on a settings page: [`theme::PAREDE`] on the page's [`theme::NOITE`],
/// hairline outline, radius 10.
pub fn group_frame() -> Frame {
    Frame::new().fill(theme::PAREDE()).stroke(Stroke::new(stroke::HAIRLINE, theme::RISCO())).corner_radius(radius::CARD).inner_margin(Margin::symmetric(14, 12))
}

/// A label / value line inside a [`group_frame`]: the label in [`theme::NEVOA`] in a column of
/// `label_w`, the value drawn by `value`.
pub fn info_row<R>(ui: &mut Ui, label_w: f32, label: &str, value: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::new(label_w, 22.0), Sense::hover());
        ui.painter().text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, label, theme::body(13.0), theme::NEVOA());
        value(ui)
    })
    .inner
}

/// The page list of a settings-like window: a row per page (icon, name), the open one filled.
/// Returns the page clicked.
pub fn nav_list(ui: &mut Ui, pages: &[(&str, &str)], open: usize) -> Option<usize> {
    let mut picked = None;
    for (i, (icon, name)) in pages.iter().enumerate() {
        let (r, _) = sidebar_row(ui, Row { icon, name, label: name, selected: i == open, unread: false, count: 0, mentions: 0, hover: None, id: Some(egui::Id::new(("nav_list_row", i))) });
        if r.clicked() {
            picked = Some(i);
        }
    }
    picked
}

/// Width of the page list of a [`settings_window`].
pub const NAV_W: f32 = 236.0;

/// A settings-like window (the server window...): the desktop client's own layout — the window is
/// the whole app, the page list on the left on [`theme::PAINEL`] and the open page on
/// [`theme::CHAT`], in a vertical scroll, with the close ✕ in its corner. Returns false once the
/// close button (or Esc, when `esc` is true) closed it.
pub fn settings_window(ctx: &egui::Context, id: &str, esc: bool, nav: impl FnOnce(&mut Ui), page: impl FnOnce(&mut Ui)) -> bool {
    let screen = ctx.content_rect();
    let mut open = !(esc && ctx.input(|i| i.key_pressed(egui::Key::Escape)));
    egui::Area::new(egui::Id::new(("kit_settings_window", id))).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        ui.set_min_size(screen.size());
        ui.set_max_size(screen.size());
        ui.painter().rect_filled(screen, CornerRadius::ZERO, theme::CHAT());
        let _ = ui.allocate_rect(screen, Sense::click());
        let nav_rect = Rect::from_min_max(screen.min, Pos2::new(screen.left() + NAV_W, screen.bottom()));
        ui.painter().rect_filled(nav_rect, CornerRadius::ZERO, theme::PAINEL());
        ui.painter().vline(nav_rect.right(), nav_rect.y_range(), Stroke::new(stroke::HAIRLINE, theme::RISCO()));
        let mut nav_ui = ui.new_child(egui::UiBuilder::new().max_rect(nav_rect.shrink2(Vec2::new(12.0, 18.0))).layout(egui::Layout::top_down(egui::Align::Min)));
        nav(&mut nav_ui);
        let page_rect = Rect::from_min_max(Pos2::new(nav_rect.right(), screen.top()), screen.max);
        let close = Rect::from_min_size(Pos2::new(page_rect.right() - 54.0, page_rect.top() + 18.0), Vec2::splat(36.0));
        if ui.put(close, |ui: &mut Ui| icon_button(ui, ph::X, "Fechar", IconState::Normal)).clicked() {
            open = false;
        }
        let inner = Rect::from_min_max(page_rect.min + Vec2::new(40.0, 0.0), page_rect.max - Vec2::new(40.0, 0.0));
        let mut page_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
        egui::ScrollArea::vertical().id_salt((id, "page")).auto_shrink([false, false]).show(&mut page_ui, |ui| {
            ui.set_width(inner.width());
            ui.add_space(28.0);
            // The close button floats over the top-right corner: leave the line free of it.
            ui.add_space(0.0);
            page(ui);
            ui.add_space(space::XXL);
        });
    });
    open
}

/// The title of a settings page, with an optional quiet line under it.
pub fn page_title(ui: &mut Ui, title: &str, sub: Option<&str>) {
    ui.add(egui::Label::new(RichText::new(title).font(theme::display(size::HEADING)).color(theme::GIZ())).selectable(false));
    if let Some(s) = sub {
        hint(ui, s);
    }
    ui.add_space(space::L);
}

// ---------------------------------------------------------------- gallery

/// Every component on one page (`--autotest kit`): for screenshots and a look at the theme.
pub struct Gallery {
    pub text: String,
    pub selected: usize,
    /// Scroll to the end (the second screenshot).
    pub to_end: bool,
}

impl Default for Gallery {
    fn default() -> Self {
        Self { text: "Mensagem em #geral".into(), selected: 0, to_end: false }
    }
}

/// Show the gallery in `ui`.
pub fn gallery(ui: &mut Ui, g: &mut Gallery) {
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(space::M);
        ui.heading("Componentes da interface 1.0");
        ui.label(RichText::new("A sala à noite: tudo calmo, o abajur só em quem fala, na ação principal e nas menções.").color(theme::NEVOA()));
        ui.add_space(space::XL);
        ui.columns(2, |cols| {
            let ui = &mut cols[0];
            section(ui, "Botões");
            ui.horizontal(|ui| {
                button(ui, Kind::Primary, Some(ph::SCREENCAST), "Transmitir");
                button(ui, Kind::Secondary, Some(ph::VIDEO_CAMERA), "Câmera");
                button(ui, Kind::Ghost, Some(ph::GEAR_SIX), "Configurações");
                button(ui, Kind::Danger, Some(ph::PHONE_X), "Sair");
            });
            ui.horizontal(|ui| {
                button(ui, Kind::Secondary, None, "Cancelar");
                button(ui, Kind::Primary, None, "Salvar");
                ui.add_enabled_ui(false, |ui| button(ui, Kind::Primary, None, "Desativado"));
                button_sized(ui, Kind::Secondary, Size::Small, Some(ph::PLUS), "Pequeno");
            });
            ui.horizontal(|ui| {
                for (icon, kind) in [(ph::MICROPHONE, Kind::Secondary), (ph::VIDEO_CAMERA, Kind::Secondary), (ph::MUSIC_NOTES, Kind::Secondary), (ph::PHONE_X, Kind::Danger)] {
                    button_sized(ui, kind, Size::Large, Some(icon), "");
                }
                button_sized(ui, Kind::Primary, Size::Large, Some(ph::SCREENCAST), "Transmitir");
            });
            ui.horizontal(|ui| {
                icon_button(ui, ph::MICROPHONE, "Mutar", IconState::Normal);
                icon_button(ui, ph::MICROPHONE_SLASH, "Desmutar", IconState::Off);
                icon_button(ui, ph::HEADPHONES, "Ensurdecer", IconState::Normal);
                icon_button(ui, ph::CHAT_CENTERED_TEXT, "Mostrar chat", IconState::On);
                icon_button(ui, ph::CORNERS_OUT, "Tela cheia", IconState::Normal);
                icon_button(ui, ph::GEAR_SIX, "Configurações", IconState::Normal);
            });
            ui.add_space(space::L);
            section(ui, "Pílulas e etiquetas");
            ui.horizontal(|ui| {
                pill(ui, "3", theme::GIZ(), theme::NOITE());
                pill(ui, "@", theme::ABAJUR, theme::ABAJUR_TINTA);
                pill(ui, "99+", theme::GIZ(), theme::NOITE());
                pill(ui, "Moderador", theme::MOVEL(), theme::NEVOA());
                live_tag(ui);
                beta_tag(ui);
                ui.label(RichText::new("@dono").color(theme::ABAJUR).background_color(theme::ABAJUR_FUNDO()));
            });
            ui.add_space(space::L);
            section(ui, "Avatares");
            ui.horizontal(|ui| {
                avatar_initial(ui, 22.0, "M", Color32::from_rgb(0xE7, 0xA6, 0xC1), true, theme::PAREDE());
                avatar_initial(ui, 22.0, "J", Color32::from_rgb(0x9F, 0xD3, 0xC7), false, theme::PAREDE());
                avatar_initial(ui, 32.0, "D", Color32::from_rgb(0xC9, 0xB8, 0xF2), true, theme::PAREDE());
                avatar_initial(ui, 56.0, "B", Color32::from_rgb(0xF2, 0xD2, 0x9B), true, theme::PAREDE());
            });
            ui.add_space(space::L);
            section(ui, "Campos");
            ui.add(field(&mut g.text).desired_width(280.0));
            ui.add(field(&mut String::new()).hint_text("Seu nome").desired_width(280.0));
            let mut on = true;
            switch(ui, &mut on, "Lembrar a senha neste computador");
            let mut v = 0.7;
            ui.horizontal(|ui| {
                ui.label(RichText::new("70%").monospace().color(theme::NEVOA_CLARA()));
                slider(ui, &mut v, 220.0);
            });
            ui.horizontal(|ui| {
                let mut r = 1;
                ui.radio_value(&mut r, 0, "Automático");
                ui.radio_value(&mut r, 1, "Manual");
            });
            ui.add_space(space::L);
            section(ui, "Avisos");
            notice_frame(Notice::Info).show(ui, |ui| {
                ui.label("A transmissão de Tati foi encerrada.");
            });
            ui.add_space(space::S);
            notice_frame(Notice::Warning).show(ui, |ui| {
                ui.label(RichText::new(format!("{} Conexão com o servidor perdida. Tentando reconectar...", ph::WARNING)).color(theme::AVISO()));
            });
            ui.add_space(space::S);
            notice_frame(Notice::Error).show(ui, |ui| {
                ui.label(RichText::new("Não foi possível entrar na sala de voz.").color(theme::GIZ()));
            });
            ui.add_space(space::L);
            section(ui, "Letras");
            ui.label(RichText::new("Título — Bricolage Grotesque 19").heading());
            ui.label(RichText::new("Título pequeno — Bricolage 15,5").font(theme::display(size::TITLE)));
            ui.label("Corpo — Atkinson Hyperlegible Next 14: ação, atenção, coração, pão.");
            ui.label(RichText::new("Pequeno — Atkinson 12, texto secundário").small().color(theme::NEVOA()));
            ui.label(RichText::new("Botão — Atkinson SemiBold 13").font(theme::semibold(size::BUTTON)));
            ui.label(RichText::new("Mono — 0123456789 XXXX-XXXX").monospace());
            ui.label(format!("Ícones: {} {} {} {} {} {} · emoji: 👍 🔥 🎉", ph::MICROPHONE, ph::HEADPHONES, ph::SCREENCAST, ph::HASH, ph::LOCK_SIMPLE, ph::GEAR_SIX));

            let ui = &mut cols[1];
            section(ui, "Lateral");
            side_panel_frame().show(ui, |ui| {
                ui.set_width(248.0);
                ui.label(RichText::new("Turma da Lua").heading());
                ui.label(RichText::new("7 online · 3 na voz").small().color(theme::NEVOA()));
                ui.add_space(space::S);
                section(ui, "Texto");
                let rows: [(&str, &str, &str, bool, u32, u32); 4] = [
                    (ph::HASH, "geral", "# geral", false, 0, 0),
                    (ph::HASH, "jogatina-de-sexta-e-outros-planos", "# jogatina", true, 3, 1),
                    (ph::HASH, "memes", "# memes", false, 0, 0),
                    (ph::LOCK_SIMPLE, "administração", "# administração", false, 0, 0),
                ];
                for (i, (icon, name, label, unread, count, mentions)) in rows.into_iter().enumerate() {
                    let (r, _) = sidebar_row(ui, Row { icon, name, label, selected: g.selected == i, unread, count, mentions, hover: None, id: Some(egui::Id::new(("kit_row", i))) });
                    if r.clicked() {
                        g.selected = i;
                    }
                }
                section(ui, "Voz");
                sidebar_row(ui, Row { icon: ph::SPEAKER_HIGH, name: "Sala principal", label: "Sala principal", selected: false, unread: false, count: 0, mentions: 0, hover: None, id: Some(egui::Id::new(("kit_row", "voz-principal"))) });
                sidebar_row(ui, Row { icon: ph::SPEAKER_HIGH, name: "Sala do foco", label: "Sala do foco", selected: false, unread: false, count: 0, mentions: 0, hover: None, id: Some(egui::Id::new(("kit_row", "voz-foco"))) });
            });
            ui.add_space(space::L);
            section(ui, "Cards de vídeo");
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().min(420.0), 150.0), Sense::hover());
            let half = Rect::from_min_max(rect.min, Pos2::new(rect.center().x - 5.0, rect.max.y));
            let other = Rect::from_min_max(Pos2::new(rect.center().x + 5.0, rect.min.y), rect.max);
            let p = ui.painter();
            paint_card(p, half, true);
            paint_card_label(p, half, Some((ph::MONITOR, theme::GIZ())), "Tati · tela", true);
            paint_card(p, other, false);
            p.circle_filled(other.center() - Vec2::new(0.0, 8.0), 28.0, Color32::from_rgb(0xC9, 0xB8, 0xF2));
            p.text(other.center() - Vec2::new(0.0, 8.0), Align2::CENTER_CENTER, "D", theme::semibold(22.0), theme::AVATAR_TINTA);
            paint_card_label(p, other, Some((ph::MICROPHONE_SLASH, theme::AO_VIVO)), "dono", false);
            ui.add_space(space::XS);
            card_frame().inner_margin(Margin::same(10)).show(ui, |ui| {
                ui.set_width(200.0);
                title(ui, "Card sem vídeo");
                ui.label(RichText::new("moldura de card (raio 10)").small().color(theme::NEVOA()));
            });
            ui.add_space(space::L);
            section(ui, "Menu");
            popup_frame(ui.style()).show(ui, |ui| {
                ui.set_width(230.0);
                menu_row(ui, ph::EYE_SLASH, "Ocultar este card", false);
                menu_row(ui, ph::USERS_THREE, "Ocultar todos sem vídeo", false);
                ui.separator();
                menu_row(ui, ph::USER, "Ver perfil", false);
                menu_row(ui, ph::SPEAKER_SIMPLE_HIGH, "Volume", false);
                menu_row(ui, ph::PROHIBIT, "Bloquear", true);
            });
        });
        ui.add_space(space::XXL);
        if g.to_end {
            ui.scroll_to_cursor(Some(egui::Align::Max));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG relative luminance of an opaque colour (sRGB -> linear, Rec.709 weights).
    fn lum(c: Color32) -> f32 {
        let ch = |v: u8| {
            let s = v as f32 / 255.0;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
    }

    fn ratio(a: Color32, b: Color32) -> f32 {
        let (hi, lo) = if lum(a) > lum(b) { (lum(a), lum(b)) } else { (lum(b), lum(a)) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// The "Beta" tag is white ink over the fill plus a white top cap; at the brightest pulse
    /// (cap alpha `BETA_CAP_MIN + BETA_CAP_SPAN`) it must still be readable.
    #[test]
    fn the_beta_tag_ink_stays_readable_at_full_glow() {
        let a = (BETA_CAP_MIN + BETA_CAP_SPAN) / 255.0;
        let blend = |v: u8| (v as f32 * (1.0 - a) + 255.0 * a).round() as u8;
        let lit = Color32::from_rgb(blend(BETA_FILL.r()), blend(BETA_FILL.g()), blend(BETA_FILL.b()));
        let r = ratio(Color32::WHITE, lit);
        assert!(r >= 4.5, "Beta tag text contrast at full glow: {r:.2}:1");
        let rest = ratio(Color32::WHITE, BETA_FILL);
        assert!(rest >= 4.5, "Beta tag text contrast at rest: {rest:.2}:1");
    }

    /// The halo the widget reserves covers the widest blurred shadow: `spread` + half the blur
    /// of the wide shadow (`Shadow::margin`), so nothing clips it at full pulse.
    #[test]
    fn the_beta_tag_reserves_room_for_its_widest_halo() {
        let widest = egui::epaint::Shadow { offset: [0, 0], blur: 12, spread: 1, color: Color32::WHITE };
        let m = widest.margin();
        assert!(m.left <= BETA_GLOW && m.top <= BETA_GLOW, "halo {} exceeds BETA_GLOW {BETA_GLOW}", m.left);
    }

    /// The tag paints in a headless pass, allocates the badge plus its halo, and asks for the
    /// next pulse frame only while motion is allowed.
    #[test]
    fn the_beta_tag_paints_and_pulses_only_with_motion() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 160.0));
        let run = |animated: bool| {
            ctx.all_styles_mut(|s| s.animation_time = if animated { 0.08 } else { 0.0 });
            // Settle the style/font atlas change in a throwaway pass, so the measured pass only
            // reports what the tag itself asked for.
            let mut warm = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), focused: true, ..Default::default() },
                |ui| {
                    let _ = beta_tag(ui);
                },
            );
            warm.textures_delta.clear();
            let mut wave = -1.0;
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), focused: true, ..Default::default() },
                |ui| {
                    let tag = beta_tag(ui);
                    assert_eq!(tag.rect.size(), beta_tag_size(ui.painter()) + Vec2::splat(BETA_GLOW * 2.0));
                    wave = beta_wave(ui);
                },
            );
            let delay = out.viewport_output.values().map(|v| v.repaint_delay).min();
            out.textures_delta.clear();
            (wave, delay, out.shapes.len())
        };
        let (wave, delay, shapes) = run(true);
        assert!(shapes > 0, "the glowing tag painted nothing");
        assert!(
            delay.is_some_and(|d| d <= std::time::Duration::from_millis(100)),
            "the animated tag did not ask for the next pulse frame: {delay:?}"
        );
        assert!((0.0..=1.0).contains(&wave), "pulse phase out of range: {wave}");
        // With reduced motion the hold stays bright and steady, and no pulse frame is asked.
        let (wave, delay, shapes) = run(false);
        assert!(shapes > 0);
        assert_eq!(wave, 0.55, "reduced motion must hold the glow steady");
        assert!(
            delay.is_none_or(|d| d > std::time::Duration::from_millis(100)),
            "the tag kept pulsing with motion off: {delay:?}"
        );
    }
}
