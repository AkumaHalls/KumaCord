//! The v1.0 visual system, "a sala à noite" (docs/PLANO-v1.0.md): colour tokens, spacing, corner
//! radii and strokes, the fonts and the icon font, and [`apply`], which installs all of it in egui
//! once at startup. Nothing here runs per frame except the tiny font-id helpers (no allocation:
//! the named font families are built once and cloned, which only bumps a reference count).
//!
//! Fonts (all SIL Open Font License 1.1, texts in `app/assets/fonts/OFL-*.txt`, listed in
//! THIRD-PARTY-NOTICES.md). google/fonts only publishes variable fonts of these families, so the
//! static weights embedded here were instanced from them with fontTools' `varLib.instancer`
//! (fontTools 4.62.1; no other change):
//! - `AtkinsonHyperlegibleNext-Regular.ttf` (wght=400) and `AtkinsonHyperlegibleNext-SemiBold.ttf`
//!   (wght=600), from
//!   <https://raw.githubusercontent.com/google/fonts/47d54ca1ebb14fd864695f1d39dc734f39017c33/ofl/atkinsonhyperlegiblenext/AtkinsonHyperlegibleNext%5Bwght%5D.ttf>
//!   (source SHA-256 5a455d1cfa099b601ab70751bb9673e8fe1854dc4500c80e1a220d0d75e31745;
//!   instances 026d442ddce0692b42a702111eea11a6e9dd72fc4d222c5a2c31892f0e5147a1 and
//!   3376de4ae875ac030f3cbe9b285fa0f470c7f9cfe4ca35c7fef8742f878ad7bf).
//! - `BricolageGrotesque-SemiBold.ttf` (wght=600, wdth=100, opsz=18), from
//!   <https://raw.githubusercontent.com/google/fonts/47d54ca1ebb14fd864695f1d39dc734f39017c33/ofl/bricolagegrotesque/BricolageGrotesque%5Bopsz%2Cwdth%2Cwght%5D.ttf>
//!   (source SHA-256 413e7357809ddd12fd80a96a8a396de0e401638d4acd3cb3e37532f0472ac682;
//!   instance d1aa5676e1f688b742130a5a43b684f178aa527f3d299d850d43721c2a83f23f).
//!
//! Icons: Phosphor (MIT), regular weight, from the `egui-phosphor` crate, subset at compile time
//! to the icons named in [`ph`] (a few KB instead of the full ~480 KB font).
//!
//! egui's own fonts stay as fallbacks after ours: Ubuntu-Light (symbols such as ✓ ▶ ●), the two
//! emoji fonts (reactions, messages, the soundboard) and Hack (monospace).

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{LazyLock, RwLock};

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------- colours

// v1.5: the palette is a runtime value, not a set of compile-time constants — "Aparência" can
// switch between the dark room and Discord's light theme without a restart. Only the tokens that
// differ between the two themes are functions (`theme::GIZ()`); the accents that are the same in
// both (`ABAJUR`, `AO_VIVO`, `ONLINE`, ...) stay constants, so the many places that keep a colour
// in a `const` item (presence colours, role badges, the live tag) keep working unchanged.
//
// Dark (the v1.1.1 "mirror" of the installed client): rail #1E1F22, panel #2B2D31, chat #313338,
// raised #4E5058, strong text #F2F3F5, body #DBDEE1, muted #949BA4, divider #3F4147.
//
// Light (Discord's own light theme): rail #E3E5E8, panel #F2F3F5, chat/raised dialogs #FFFFFF,
// interactive #E3E5E8, strong text #060607, body #313338, muted #5C5E66, divider #D4D7DC. The
// accents keep their hue; only the "ink" tokens used as text move (the brighter green/red are
// still there for dots, and the *_TINTA tokens are the darker text versions for light pills).
//
// Every text combination the app draws is pinned by `the_colours_that_carry_text_are_readable_
// in_both_themes` at WCAG AA (4.5:1); the graphical ones (dots, knobs) at 3:1.

/// Which palette `theme::*` returns. Stored in `settings.json` as `"dark"` / `"light"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[repr(u8)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Dark,
    Light,
}

/// The tokens that change with the theme. The names are the public token names (the generated
/// functions below read the active table), so a table reads like the UI it paints.
#[derive(Clone, Copy)]
#[allow(non_snake_case)]
struct Palette {
    NOITE: Color32,
    PAREDE: Color32,
    CHAT: Color32,
    PAINEL: Color32,
    MOVEL: Color32,
    RISCO: Color32,
    GIZ: Color32,
    NEVOA: Color32,
    NEVOA_CLARA: Color32,
    NAV_SELECIONADO: Color32,
    NAV_HOVER: Color32,
    TEXTO: Color32,
    MOVEL_HOVER: Color32,
    MOVEL_PRESSED: Color32,
    ROW_HOVER: Color32,
    ROW_SELECTED: Color32,
    PERIGO_FUNDO: Color32,
    MENU: Color32,
    CAIXA: Color32,
    CAIXA_HOVER: Color32,
    CAIXA_MENSAGEM: Color32,
    TRILHO: Color32,
    FUNDO: Color32,
    DESLIGADO: Color32,
    LINK: Color32,
    SELECAO: Color32,
    AVISO: Color32,
    CHIP_BG: Color32,
    CHIP_ME_BG: Color32,
    CHIP_ME_TEXT: Color32,
    CHIP_TEXTO: Color32,
    ABAJUR_FUNDO: Color32,
    MENTION_BG: Color32,
    ONLINE_FUNDO: Color32,
    ONLINE_TINTA: Color32,
    AO_VIVO_TINTA: Color32,
    AUSENTE_TEXTO: Color32,
    CARGO_DONO: Color32,
    CARGO_ADMIN: Color32,
    CARGO_MOD: Color32,
    CITACAO_BARRA: Color32,
    CITACAO_TEXTO: Color32,
}

/// The dark room. The navy leftovers (FUNDO, CAIXA, CAIXA_HOVER, CHIP_BG, MENTION_BG, DESLIGADO,
/// the row greys) are Discord's own dark values, not the pre-light shipment's.
static DARK: Palette = Palette {
    NOITE: Color32::from_rgb(0x1E, 0x1F, 0x22),
    PAREDE: Color32::from_rgb(0x31, 0x33, 0x38),
    CHAT: Color32::from_rgb(0x31, 0x33, 0x38),
    PAINEL: Color32::from_rgb(0x2B, 0x2D, 0x31),
    MOVEL: Color32::from_rgb(0x4E, 0x50, 0x58),
    RISCO: Color32::from_rgb(0x3F, 0x41, 0x47),
    GIZ: Color32::from_rgb(0xF2, 0xF3, 0xF5),
    NEVOA: Color32::from_rgb(0x94, 0x9B, 0xA4),
    NEVOA_CLARA: Color32::from_rgb(0xB5, 0xBA, 0xC1),
    NAV_SELECIONADO: Color32::from_rgb(0x40, 0x42, 0x49),
    NAV_HOVER: Color32::from_rgb(0x35, 0x37, 0x3C),
    TEXTO: Color32::from_rgb(0xDB, 0xDE, 0xE1),
    MOVEL_HOVER: Color32::from_rgb(0x6D, 0x6F, 0x78),
    MOVEL_PRESSED: Color32::from_rgb(0x3F, 0x41, 0x47),
    ROW_HOVER: Color32::from_rgb(0x3F, 0x41, 0x47),
    ROW_SELECTED: Color32::from_rgb(0x40, 0x42, 0x49),
    PERIGO_FUNDO: Color32::from_rgb(0x47, 0x2B, 0x2F),
    MENU: Color32::from_rgb(0x11, 0x12, 0x14),
    CAIXA: Color32::from_rgb(0x1E, 0x1F, 0x22),
    CAIXA_HOVER: Color32::from_rgb(0x11, 0x12, 0x14),
    CAIXA_MENSAGEM: Color32::from_rgb(0x38, 0x3A, 0x40),
    TRILHO: Color32::from_rgb(0x4E, 0x50, 0x58),
    FUNDO: Color32::from_rgb(0x1E, 0x1F, 0x22),
    DESLIGADO: Color32::from_rgb(0x80, 0x84, 0x8E),
    LINK: Color32::from_rgb(0x7F, 0xB4, 0xE6),
    SELECAO: Color32::from_rgba_premultiplied(62, 71, 78, 115),
    AVISO: Color32::from_rgb(0xF2, 0xF3, 0xF5),
    CHIP_BG: Color32::from_rgb(0x3D, 0x42, 0x70),
    CHIP_ME_BG: Color32::from_rgb(0x3A, 0x42, 0x76),
    CHIP_ME_TEXT: Color32::from_rgb(0xC6, 0xCF, 0xFF),
    CHIP_TEXTO: Color32::from_rgb(0xC9, 0xCD, 0xFB),
    ABAJUR_FUNDO: Color32::from_rgb(0x3A, 0x42, 0x76),
    MENTION_BG: Color32::from_rgb(0x44, 0x3F, 0x36),
    ONLINE_FUNDO: Color32::from_rgb(0x1E, 0x3A, 0x2E),
    ONLINE_TINTA: Color32::from_rgb(0x3D, 0xDC, 0x84),
    AO_VIVO_TINTA: Color32::from_rgb(0xFF, 0x8A, 0x8D),
    AUSENTE_TEXTO: Color32::from_rgb(0xFA, 0xA8, 0x1A),
    CARGO_DONO: Color32::from_rgb(0xC3, 0xA6, 0xF5),
    CARGO_ADMIN: Color32::from_rgb(0xE9, 0x9A, 0xC0),
    CARGO_MOD: Color32::from_rgb(0x62, 0xC6, 0xD0),
    CITACAO_BARRA: Color32::from_rgb(0x4E, 0x50, 0x58),
    CITACAO_TEXTO: Color32::from_rgb(0xE8, 0xEA, 0xED),
};

/// Discord's light theme, read from its own palette (background-primary #FFFFFF,
/// background-secondary #F2F3F5, background-tertiary #E3E5E8, text #313338/#5C5E66).
static LIGHT: Palette = Palette {
    NOITE: Color32::from_rgb(0xE3, 0xE5, 0xE8),
    PAREDE: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    CHAT: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    PAINEL: Color32::from_rgb(0xF2, 0xF3, 0xF5),
    MOVEL: Color32::from_rgb(0xE3, 0xE5, 0xE8),
    RISCO: Color32::from_rgb(0xD4, 0xD7, 0xDC),
    GIZ: Color32::from_rgb(0x06, 0x06, 0x07),
    NEVOA: Color32::from_rgb(0x5C, 0x5E, 0x66),
    NEVOA_CLARA: Color32::from_rgb(0x4E, 0x50, 0x58),
    NAV_SELECIONADO: Color32::from_rgb(0xD7, 0xD9, 0xDC),
    NAV_HOVER: Color32::from_rgb(0xDD, 0xE0, 0xE4),
    TEXTO: Color32::from_rgb(0x31, 0x33, 0x38),
    MOVEL_HOVER: Color32::from_rgb(0xD7, 0xD9, 0xDC),
    MOVEL_PRESSED: Color32::from_rgb(0xD0, 0xD3, 0xD6),
    ROW_HOVER: Color32::from_rgb(0xEA, 0xEC, 0xEF),
    ROW_SELECTED: Color32::from_rgb(0xE3, 0xE5, 0xE8),
    PERIGO_FUNDO: Color32::from_rgb(0xFD, 0xE8, 0xE9),
    MENU: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    CAIXA: Color32::from_rgb(0xE3, 0xE5, 0xE8),
    CAIXA_HOVER: Color32::from_rgb(0xD7, 0xD9, 0xDC),
    CAIXA_MENSAGEM: Color32::from_rgb(0xEB, 0xED, 0xEF),
    TRILHO: Color32::from_rgb(0xD4, 0xD7, 0xDC),
    FUNDO: Color32::from_rgb(0xE3, 0xE5, 0xE8),
    DESLIGADO: Color32::from_rgb(0x74, 0x77, 0x7F),
    LINK: Color32::from_rgb(0x00, 0x57, 0xB8),
    SELECAO: Color32::from_rgba_premultiplied(54, 60, 77, 77),
    AVISO: Color32::from_rgb(0x06, 0x06, 0x07),
    CHIP_BG: Color32::from_rgb(0xEA, 0xEC, 0xF5),
    CHIP_ME_BG: Color32::from_rgb(0xDE, 0xE4, 0xFA),
    CHIP_ME_TEXT: Color32::from_rgb(0x3C, 0x45, 0xA5),
    CHIP_TEXTO: Color32::from_rgb(0x3C, 0x45, 0xA5),
    ABAJUR_FUNDO: Color32::from_rgb(0xE3, 0xE7, 0xFA),
    MENTION_BG: Color32::from_rgb(0xFD, 0xF7, 0xE7),
    ONLINE_FUNDO: Color32::from_rgb(0xE6, 0xF4, 0xEA),
    ONLINE_TINTA: Color32::from_rgb(0x16, 0x7A, 0x41),
    AO_VIVO_TINTA: Color32::from_rgb(0xC0, 0x35, 0x3A),
    AUSENTE_TEXTO: Color32::from_rgb(0x8A, 0x53, 0x00),
    CARGO_DONO: Color32::from_rgb(0x6B, 0x4F, 0xA8),
    CARGO_ADMIN: Color32::from_rgb(0xA9, 0x3B, 0x67),
    CARGO_MOD: Color32::from_rgb(0x1D, 0x6B, 0x75),
    CITACAO_BARRA: Color32::from_rgb(0xC7, 0xCB, 0xD1),
    CITACAO_TEXTO: Color32::from_rgb(0x31, 0x33, 0x38),
};

/// The active table. A `RwLock<&'static Palette>` reads as a pointer copy; only a theme change
/// takes the write lock, so the per-frame reads stay cheap and lock-free in practice.
static PALETTE: RwLock<&'static Palette> = RwLock::new(&DARK);
static MODE: AtomicU8 = AtomicU8::new(Mode::Dark as u8);

fn palette() -> &'static Palette {
    *PALETTE.read().unwrap_or_else(|e| e.into_inner())
}

/// Switch the palette. The caller rebuilds egui's style (`install`) so its own widgets follow.
pub fn set_mode(mode: Mode) {
    let p: &'static Palette = match mode {
        Mode::Dark => &DARK,
        Mode::Light => &LIGHT,
    };
    *PALETTE.write().unwrap_or_else(|e| e.into_inner()) = p;
    MODE.store(mode as u8, Ordering::Relaxed);
}

/// The active palette.
pub fn mode() -> Mode {
    if MODE.load(Ordering::Relaxed) == Mode::Light as u8 { Mode::Light } else { Mode::Dark }
}

macro_rules! tokens {
    ($($name:ident),+ $(,)?) => {
        $(
            /// The active palette's value for this token.
            #[allow(non_snake_case)]
            #[inline]
            pub fn $name() -> Color32 { palette().$name }
        )+
    };
}

tokens!(
    NOITE, PAREDE, CHAT, PAINEL, MOVEL, RISCO, GIZ, NEVOA, NEVOA_CLARA,
    NAV_SELECIONADO, NAV_HOVER, TEXTO, MOVEL_HOVER, MOVEL_PRESSED, ROW_HOVER,
    ROW_SELECTED, PERIGO_FUNDO, MENU, CAIXA, CAIXA_HOVER, CAIXA_MENSAGEM, TRILHO, FUNDO,
    DESLIGADO, LINK, SELECAO, AVISO, CHIP_BG, CHIP_ME_BG, CHIP_ME_TEXT, CHIP_TEXTO,
    ABAJUR_FUNDO, MENTION_BG, ONLINE_FUNDO, ONLINE_TINTA, AO_VIVO_TINTA,
    AUSENTE_TEXTO, CARGO_DONO, CARGO_ADMIN, CARGO_MOD, CITACAO_BARRA, CITACAO_TEXTO,
);

// Tokens that are the same in both themes.

/// The blurple: whoever is speaking, the main action and mentions. Nothing else.
pub const ABAJUR: Color32 = Color32::from_rgb(0x58, 0x65, 0xF2);
/// [`ABAJUR`] under the pointer / pressed (Discord's blurple steps).
pub const ABAJUR_HOVER: Color32 = Color32::from_rgb(0x47, 0x52, 0xC4);
pub const ABAJUR_PRESSED: Color32 = Color32::from_rgb(0x3C, 0x45, 0xA5);
/// Text on an [`ABAJUR`] fill: white on blurple.
pub const ABAJUR_TINTA: Color32 = Color32::WHITE;
/// Live, and destructive actions (Discord's red). The text version on a quiet fill in light mode
/// is [`AO_VIVO_TINTA`].
pub const AO_VIVO: Color32 = Color32::from_rgb(0xF2, 0x3F, 0x43);
/// [`AO_VIVO`] under the pointer / pressed.
pub const AO_VIVO_HOVER: Color32 = Color32::from_rgb(0xE1, 0x3C, 0x40);
pub const AO_VIVO_PRESSED: Color32 = Color32::from_rgb(0xC1, 0x30, 0x34);
/// Online / connected (Discord's green).
pub const ONLINE: Color32 = Color32::from_rgb(0x23, 0xA5, 0x59);
/// The ink on a coloured avatar / hub badge. The fills are light in both themes (the user's own
/// colour), so this one does not follow the palette like `NOITE` does.
pub const AVATAR_TINTA: Color32 = Color32::from_rgb(0x1E, 0x1F, 0x22);
/// The translucent strip behind a name on a video card (always over video, never over the UI).
pub const ETIQUETA: Color32 = Color32::from_rgba_premultiplied(11, 17, 23, 204);
/// The idle fill of a destructive button. Discord's own red: white on it is 4.55:1.
pub const DANGER_IDLE: Color32 = Color32::from_rgb(0xDA, 0x37, 0x3C);
// ---------------------------------------------------------------- spacing, radii, strokes

/// Spacing scale (points).
pub mod space {
    pub const XS: f32 = 2.0;
    pub const S: f32 = 4.0;
    pub const M: f32 = 8.0;
    pub const L: f32 = 12.0;
    pub const XL: f32 = 16.0;
    pub const XXL: f32 = 24.0;
}

/// Corner radii. Discord's own scale, read out of the installed client's bundle:
/// `none:0, xs:4, sm:8, md:12, lg:16, xl:24, xxl:32, round` — so a list row is 12
/// (`CHANNEL_ITEM_RADIUS:12`), a checkbox 8 (`CONTROL_CHECKBOX_BORDER_RADIUS:8`) and the
/// chat's input 24 (`CHAT_INPUT_BORDER_RADIUS:24`). Ours was 6 for a row, which read as a
/// near-square block next to theirs.
pub mod radius {
    pub const CARD: u8 = 10;
    pub const POPUP: u8 = 10;
    /// Discord's `sm`: buttons, inputs and the square icon buttons.
    pub const BUTTON: u8 = 4;
    /// A list row (a channel, a member, a DM) and a category header: Discord's `md`.
    pub const ROW: u8 = 12;
    pub const TAG: u8 = 4;
    /// The composer at the foot of the chat: Discord's `CHAT_INPUT_BORDER_RADIUS:24`.
    pub const COMPOSER: u8 = 24;
    /// Fully round at any height a pill can have.
    pub const PILL: u8 = 255;
    pub const PANEL: u8 = 0;
}

/// Stroke widths.
pub mod stroke {
    /// Dividers, outlines of popups and fields.
    pub const HAIRLINE: f32 = 1.0;
    /// The lamp around whoever speaks: the card's border and the avatar's ring.
    pub const SPEAKING: f32 = 2.0;
    /// The gap (in the background colour) between an avatar and its speaking ring.
    pub const RING_GAP: f32 = 2.0;
    /// Keyboard focus. Was 1.5, below the 2px a focus ring needs to be seen at all.
    pub const FOCUS: f32 = 2.0;
}

// ---------------------------------------------------------------- fonts

const ATKINSON_REGULAR: &[u8] = include_bytes!("../assets/fonts/AtkinsonHyperlegibleNext-Regular.ttf");
const ATKINSON_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/AtkinsonHyperlegibleNext-SemiBold.ttf");
const BRICOLAGE_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/BricolageGrotesque-SemiBold.ttf");

/// Names of the font families (and font data keys) we add.
const F_BODY: &str = "atkinson";
const F_SEMIBOLD: &str = "atkinson-semibold";
const F_DISPLAY: &str = "bricolage";
/// Family for semibold UI text (buttons, unread rows, names).
pub const FAMILY_SEMIBOLD: &str = "ui-semibold";
/// Family for titles (server name, rooms, section headers).
pub const FAMILY_DISPLAY: &str = "display";
/// Text style of a small title (Bricolage ~15.5).
pub const STYLE_TITLE: &str = "title";
/// Text style of a section header (Bricolage 13.5).
pub const STYLE_SECTION: &str = "section";

static SEMIBOLD: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name(FAMILY_SEMIBOLD.into()));
static DISPLAY: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name(FAMILY_DISPLAY.into()));

/// Body / UI text (Atkinson Hyperlegible Next Regular).
pub fn body(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Semibold UI text (Atkinson Hyperlegible Next SemiBold).
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, SEMIBOLD.clone())
}

/// Titles (Bricolage Grotesque SemiBold).
pub fn display(size: f32) -> FontId {
    FontId::new(size, DISPLAY.clone())
}

/// Text sizes (points).
pub mod size {
    pub const HEADING: f32 = 19.0;
    pub const TITLE: f32 = 15.5;
    pub const SECTION: f32 = 13.5;
    pub const BODY: f32 = 15.5;
    pub const BUTTON: f32 = 13.0;
    pub const SMALL: f32 = 12.0;
    pub const MONO: f32 = 13.0;
    /// A Phosphor icon next to body text / in a button.
    pub const ICON: f32 = 17.0;
}

egui_phosphor::subset! {
    /// The Phosphor icons the app uses (regular weight). Only these are embedded.
    pub mod phosphor {
        use regular::{
            // (phase 3a: APERTURE, ARROW_COUNTER_CLOCKWISE, BELL, FOLDER_OPEN, MAGNIFYING_GLASS, SCISSORS,
            // SLIDERS_HORIZONTAL, SUN, UPLOAD_SIMPLE, WAVEFORM for the settings and the secondary windows.)
            APERTURE, ARROW_COUNTER_CLOCKWISE, BELL, FOLDER_OPEN, MAGNIFYING_GLASS, SCISSORS, SLIDERS_HORIZONTAL, SUN, UPLOAD_SIMPLE, WAVEFORM,
            // (phase 3b: CARET_UP, CHECK_CIRCLE, CLIPBOARD_TEXT, PHONE_INCOMING, WARNING_CIRCLE for the server window,
            // the host panel, the ringing window and the notices.)
            CARET_UP, CHECK_CIRCLE, CLIPBOARD_TEXT, PHONE_INCOMING, WARNING_CIRCLE,
            ARROW_BEND_UP_LEFT, ARROW_RIGHT, ARROW_SQUARE_OUT, ARROWS_CLOCKWISE, ARROWS_LEFT_RIGHT, AT, CARET_DOWN,
            CARET_LEFT, CARET_RIGHT, CHAT_CENTERED_TEXT, CHAT_CIRCLE, CHECK, CIRCLE, COPY, CORNERS_IN, CORNERS_OUT, CROWN, DOTS_THREE,
            DOWNLOAD_SIMPLE, ENVELOPE_SIMPLE, EYE, EYE_SLASH, GAVEL, GAME_CONTROLLER, GEAR_SIX, HARD_DRIVES, HASH, HEADPHONES, IMAGE, INFO, LOCK_SIMPLE,
            MAGNIFYING_GLASS_PLUS, MASK_HAPPY, MEDAL, MICROPHONE, MICROPHONE_SLASH, MINUS, MONITOR, MUSIC_NOTES, PAPER_PLANE_RIGHT,
            PENCIL_SIMPLE, PHONE, PHONE_X, PLAY, PLUS, PLUS_CIRCLE, PROHIBIT, PUSH_PIN, RECORD, SCREENCAST, SHIELD,
            SMILEY, SPARKLE, SPEAKER_HIGH, SPEAKER_LOW, SPEAKER_SIMPLE_HIGH, SPEAKER_SLASH, SQUARE_SPLIT_HORIZONTAL,
            SQUARES_FOUR, STOP, TRASH, USER, USERS, USERS_THREE, VIDEO_CAMERA, VIDEO_CAMERA_SLASH, WARNING, WRENCH, X,
            // (clips: the gallery's row, the favorite star on the cards; the player's pause.)
            FILM_STRIP, STAR, PAUSE,
            // (v1.4: the settings navigation: appearance, accessibility, language, devices and the
            // two account actions; v1.1: Atalhos, the keyboard icon of its page.)
            DEVICES, KEY, KEYBOARD, PAINT_BRUSH, PERSON_ARMS_SPREAD, SIGN_OUT, TRANSLATE,
        };
    }
}

/// The Phosphor icon constants (`ph::MICROPHONE`, ...): characters to put in any text.
pub use phosphor::regular as ph;

/// egui's fonts plus ours: Atkinson for UI text (first in `Proportional`, so every plain label
/// uses it), Atkinson SemiBold and Bricolage in their own families, Phosphor as the fallback right
/// after the text font of every family (its codepoints are in the private use area; it also maps
/// a-z to blank ligature parts, so it must never come before a text font).
pub fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(F_BODY.into(), FontData::from_static(ATKINSON_REGULAR).into());
    fonts.font_data.insert(F_SEMIBOLD.into(), FontData::from_static(ATKINSON_SEMIBOLD).into());
    fonts.font_data.insert(F_DISPLAY.into(), FontData::from_static(BRICOLAGE_SEMIBOLD).into());
    // Adds Phosphor second in `Proportional` (after Ubuntu-Light, which we put behind ours below)
    // and its own family.
    ph::add_to_fonts(&mut fonts);
    let icons = ph::FONT_NAME.to_string();
    // egui's defaults after the icon font: Ubuntu-Light, then the emoji fonts.
    let fallbacks: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .map(|v| v.iter().filter(|k| **k != icons).cloned().collect())
        .unwrap_or_default();
    let family = |first: &[&str]| -> Vec<String> {
        let mut v: Vec<String> = first.iter().map(|s| s.to_string()).collect();
        v.push(icons.clone());
        v.extend(fallbacks.iter().cloned());
        v
    };
    fonts.families.insert(FontFamily::Proportional, family(&[F_BODY]));
    fonts.families.insert(FontFamily::Name(FAMILY_SEMIBOLD.into()), family(&[F_SEMIBOLD]));
    // (Bricolage has no ✓ or arrows; Atkinson SemiBold fills in before the generic fallbacks.)
    fonts.families.insert(FontFamily::Name(FAMILY_DISPLAY.into()), family(&[F_DISPLAY, F_SEMIBOLD]));
    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
        mono.insert(mono.len().min(1), icons);
    }
    fonts
}

// ---------------------------------------------------------------- egui style

fn widget(fill: Color32, stroke: Stroke, fg: Color32, r: u8) -> egui::style::WidgetVisuals {
    egui::style::WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: stroke,
        fg_stroke: Stroke::new(1.0, fg),
        corner_radius: CornerRadius::same(r),
        expansion: 0.0,
    }
}

/// The visuals of the active palette (dark room or Discord light).
pub fn visuals() -> egui::Visuals {
    let mut v = if mode() == Mode::Light { egui::Visuals::light() } else { egui::Visuals::dark() };
    let hair = Stroke::new(stroke::HAIRLINE, RISCO());
    v.widgets.noninteractive = widget(PAREDE(), hair, TEXTO(), radius::BUTTON);
    // egui's own buttons, checkboxes and combo boxes: 8, not the row's 12 — Discord's
    // `CONTROL_CHECKBOX_BORDER_RADIUS` is 8, and a 16-point checkbox with 12-point corners
    // stops being a checkbox and becomes a circle.
    v.widgets.inactive = widget(MOVEL(), Stroke::NONE, GIZ(), radius::BUTTON);
    v.widgets.hovered = widget(MOVEL_HOVER(), Stroke::new(stroke::HAIRLINE, CAIXA_HOVER()), GIZ(), radius::BUTTON);
    v.widgets.active = widget(MOVEL_PRESSED(), hair, GIZ(), radius::BUTTON);
    v.widgets.open = widget(PAREDE(), hair, GIZ(), radius::BUTTON);
    v.widgets.open.weak_bg_fill = MOVEL();
    // A checkbox's or radio's box and a slider's rail use `bg_fill` (buttons and combo boxes use
    // `weak_bg_fill`): a step lighter than the raised colour, so an empty box still reads on the
    // wall-coloured settings pages (MOVEL on PAREDE was about 1.2:1).
    v.widgets.inactive.bg_fill = CAIXA();
    v.widgets.hovered.bg_fill = CAIXA_HOVER();
    v.weak_text_color = Some(NEVOA());
    // Mist at half strength behind selected text, selected buttons and a slider's filled part; their
    // text (and a focused field's outline) in chalk, so the lamp stays for speakers, the main action
    // and mentions.
    v.selection = egui::style::Selection { bg_fill: SELECAO(), stroke: Stroke::new(stroke::HAIRLINE, GIZ()) };
    v.hyperlink_color = LINK();
    v.faint_bg_color = FUNDO();
    v.extreme_bg_color = FUNDO();
    v.text_edit_bg_color = Some(MOVEL());
    v.code_bg_color = PAINEL();
    v.warn_fg_color = AVISO();
    v.error_fg_color = AO_VIVO;
    v.window_corner_radius = CornerRadius::same(radius::POPUP);
    v.menu_corner_radius = CornerRadius::same(radius::POPUP);
    // Shadows only on menus and popups.
    v.window_shadow = Shadow::NONE;
    v.popup_shadow = Shadow { offset: [0, 8], blur: 22, spread: 0, color: Color32::from_black_alpha(120) };
    v.window_fill = PAREDE();
    v.window_stroke = hair;
    v.panel_fill = CHAT();
    v.text_cursor.stroke = Stroke::new(2.0, GIZ());
    // No repaint timer while a text box has focus (an idle app draws nothing).
    v.text_cursor.blink = false;
    v.striped = false;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v.indent_has_left_vline = false;
    v
}

/// The whole egui style: visuals, text styles and spacing.
pub fn style() -> egui::Style {
    let mut s = egui::Style { visuals: visuals(), ..Default::default() };
    s.text_styles = [
        (TextStyle::Small, body(size::SMALL)),
        (TextStyle::Body, body(size::BODY)),
        (TextStyle::Button, semibold(size::BUTTON)),
        (TextStyle::Heading, display(size::HEADING)),
        (TextStyle::Monospace, FontId::monospace(size::MONO)),
        (TextStyle::Name(STYLE_TITLE.into()), display(size::TITLE)),
        (TextStyle::Name(STYLE_SECTION.into()), display(size::SECTION)),
    ]
    .into();
    // Labels are NOT selectable by default. egui ships `selectable_labels: true`, which makes every
    // `Label` that does not say otherwise take text selection and ask for `CursorIcon::Text` on
    // hover - and `PlatformOutput::cursor_icon` is *sticky between frames*, so the I-beam outlives
    // the label that asked for it: the pointer arrives on a widget that sets no cursor (my avatar in
    // the "você" panel, on the way to change presence) still carrying the text cursor. The chat asks
    // for selection back, explicitly, where copying a line matters (`chat_extras::text_part`).
    s.interaction.selectable_labels = false;
    let sp = &mut s.spacing;
    sp.item_spacing = egui::vec2(space::M, 5.0);
    sp.button_padding = egui::vec2(space::M, 3.0);
    sp.interact_size = egui::vec2(40.0, 22.0);
    sp.window_margin = Margin::same(space::L as i8);
    sp.menu_margin = Margin::same(6);
    sp.icon_width = 16.0;
    sp.icon_width_inner = 9.0;
    sp.icon_spacing = 6.0;
    sp.indent = 22.0;
    sp.slider_rail_height = 4.0;
    sp.combo_height = 260.0;
    // Thin, quiet scroll bars: invisible until the pointer is over the area, never taking space.
    sp.scroll = egui::style::ScrollStyle { bar_width: 8.0, floating_width: 3.0, handle_min_length: 24.0, foreground_color: false, ..egui::style::ScrollStyle::floating() };
    s
}

/// Install the fonts and the style of the active palette (once, at startup).
pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    install(ctx);
}

/// Rebuild egui's own style for the active palette. Called at startup and after [`set_mode`], so
/// egui's widgets (combo boxes, scroll bars, text edits, tooltips) follow the app's tokens.
pub fn install(ctx: &egui::Context) {
    let theme = if mode() == Mode::Light { egui::Theme::Light } else { egui::Theme::Dark };
    ctx.set_theme(theme);
    ctx.set_style_of(theme, style());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG relative luminance of an opaque `Color32` (sRGB → linear, then the Rec.709 weights).
    fn lum(c: Color32) -> f32 {
        let ch = |v: u8| { let s = v as f32 / 255.0; if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) } };
        0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
    }

    /// WCAG contrast ratio between two opaque colours (1:1 identical, 21:1 black on white).
    fn ratio(a: Color32, b: Color32) -> f32 {
        let (hi, lo) = if lum(a) > lum(b) { (lum(a), lum(b)) } else { (lum(b), lum(a)) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// The pointer must not turn into a text cursor over the app's labels. egui ships
    /// `selectable_labels: true`, which makes every `Label` that does not say otherwise take text
    /// selection and ask for `CursorIcon::Text` on hover — and `PlatformOutput::cursor_icon` is
    /// *sticky between frames*, so the I-beam outlived the label that asked for it and showed up on
    /// the next widget that set no cursor: my avatar in the "você" panel, on the way to change
    /// presence. Where copying a line matters (the chat) selection is asked for back explicitly
    /// (`chat_extras::text_part`).
    ///
    /// Two frames per stage: egui fills a widget's `hovered` flag from the *previous* frame's
    /// interact pass (`Context::register_widget`), so a label only gets the chance to ask for the
    /// text cursor on its second frame under the pointer.
    #[test]
    fn a_label_does_not_take_the_text_cursor_and_it_does_not_outlive_the_label() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 60.0));
        // The pointer sits over the label, the way it does over a channel name in the sidebar.
        let pointer = || egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::PointerMoved(egui::pos2(20.0, 10.0))],
            ..Default::default()
        };
        let icon = |out: &egui::FullOutput| out.platform_output.cursor_icon;

        // Warm-up: the pointer arrives over the label; its hover is decided at the end of this frame.
        let mut out = ctx.run_ui(pointer(), |ui| {
            ui.add(egui::Label::new("um canal qualquer"));
        });
        out.textures_delta.clear();

        // The label is hovered now and must not ask for the text cursor.
        let mut out = ctx.run_ui(pointer(), |ui| {
            ui.add(egui::Label::new("um canal qualquer"));
        });
        out.textures_delta.clear();
        assert_ne!(icon(&out), egui::CursorIcon::Text, "a label took the text cursor");

        // And the next frame, over a widget that sets no cursor of its own (my avatar, a bare
        // `allocate_exact_size`): the I-beam must not have followed the pointer here either.
        let mut out = ctx.run_ui(pointer(), |ui| {
            ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::click());
        });
        out.textures_delta.clear();
        assert_ne!(icon(&out), egui::CursorIcon::Text, "the I-beam outlived the label that asked for it");
    }

    /// The tokens that were carrying unreadable text or an invisible component, pinned so they
    /// cannot drift back. Each line is a combination the app actually draws, in both palettes.
    #[test]
    fn the_colours_that_carry_text_are_readable_in_both_themes() {
        for (name, p) in [("dark", &DARK), ("light", &LIGHT)] {
            // A mention of ME was 2.05:1 — the worst in the app, on the chip that matters most.
            assert!(ratio(p.CHIP_ME_TEXT, p.CHIP_ME_BG) >= 4.5, "{name} mention-of-me chip: {}", ratio(p.CHIP_ME_TEXT, p.CHIP_ME_BG));
            // A mention of somebody else: the chip text is CHIP_TEXTO over CHIP_BG (LINK on the
            // old navy CHIP_BG measured 4.33:1 — under AA once the chip turned Discord's blurple).
            assert!(ratio(p.CHIP_TEXTO, p.CHIP_BG) >= 4.5, "{name} mention chip: {}", ratio(p.CHIP_TEXTO, p.CHIP_BG));
            // Body and secondary text on every surface they are drawn on.
            for bg in [p.NOITE, p.PAREDE, p.RISCO, p.MOVEL, p.ROW_HOVER, p.ROW_SELECTED, p.MENU, p.FUNDO] {
                assert!(ratio(p.TEXTO, bg) >= 4.5, "{name} TEXTO on {bg:?}: {}", ratio(p.TEXTO, bg));
                assert!(ratio(p.GIZ, bg) >= 4.5, "{name} GIZ on {bg:?}: {}", ratio(p.GIZ, bg));
            }
            assert!(ratio(p.NEVOA, p.NOITE) >= 4.5, "{name} NEVOA on NOITE: {}", ratio(p.NEVOA, p.NOITE));
            assert!(ratio(p.NEVOA, p.PAREDE) >= 4.5, "{name} NEVOA on PAREDE: {}", ratio(p.NEVOA, p.PAREDE));
            // The quiet pill texts: each one is drawn over its own quiet fill.
            assert!(ratio(p.ONLINE_TINTA, p.ONLINE_FUNDO) >= 4.5, "{name} online pill: {}", ratio(p.ONLINE_TINTA, p.ONLINE_FUNDO));
            assert!(ratio(p.AO_VIVO_TINTA, p.PERIGO_FUNDO) >= 4.5, "{name} absent pill: {}", ratio(p.AO_VIVO_TINTA, p.PERIGO_FUNDO));
            // The "text" versions of the accents are drawn on the plain surfaces: a connected voice
            // line, an error label and the away status; the staff names on the channel's surface.
            for bg in [p.PAREDE, p.PAINEL] {
                for (name_ink, ink) in [("ONLINE_TINTA", p.ONLINE_TINTA), ("AO_VIVO_TINTA", p.AO_VIVO_TINTA), ("AUSENTE_TEXTO", p.AUSENTE_TEXTO)] {
                    assert!(ratio(ink, bg) >= 4.5, "{name} {name_ink} on {bg:?}: {}", ratio(ink, bg));
                }
            }
            assert!(ratio(p.AUSENTE_TEXTO, p.NOITE) >= 4.5, "{name} AUSENTE_TEXTO on NOITE: {}", ratio(p.AUSENTE_TEXTO, p.NOITE));
            for (name_ink, ink) in [("CARGO_DONO", p.CARGO_DONO), ("CARGO_ADMIN", p.CARGO_ADMIN), ("CARGO_MOD", p.CARGO_MOD)] {
                assert!(ratio(ink, p.PAREDE) >= 4.5, "{name} {name_ink} on PAREDE: {}", ratio(ink, p.PAREDE));
                assert!(ratio(ink, p.NOITE) >= 4.5, "{name} {name_ink} on NOITE: {}", ratio(ink, p.NOITE));
            }
            // v2.1: a quoted line's text is drawn on the chat and on the docked chat's surfaces.
            for bg in [p.CHAT, p.NOITE, p.PAREDE, p.PAINEL] {
                assert!(ratio(p.CITACAO_TEXTO, bg) >= 4.5, "{name} CITACAO_TEXTO on {bg:?}: {}", ratio(p.CITACAO_TEXTO, bg));
            }
        }
    }

    /// A graphical component (a dot, an icon, a focus ring) needs 3:1, not 4.5:1 — but it does need
    /// 3:1. The offline dot used to be 1.81:1 and was effectively invisible.
    /// (The presence colours live in `profile.rs`, next to the dots that use them.)
    #[test]
    fn the_graphical_components_are_visible_in_both_themes() {
        for (name, p) in [("dark", &DARK), ("light", &LIGHT)] {
            for bg in [p.PAREDE, p.NOITE, p.PAINEL] {
                assert!(ratio(p.DESLIGADO, bg) >= 3.0, "{name} offline dot on {bg:?}: {}", ratio(p.DESLIGADO, bg));
            }
            // The custom slider's knob is GIZ on TRILHO.
            assert!(ratio(p.GIZ, p.TRILHO) >= 3.0, "{name} slider knob: {}", ratio(p.GIZ, p.TRILHO));
        }
        assert!(ratio(Color32::WHITE, ABAJUR) >= 4.5, "primary button: {}", ratio(Color32::WHITE, ABAJUR));
        assert!(ratio(Color32::WHITE, DANGER_IDLE) >= 4.5, "danger button: {}", ratio(Color32::WHITE, DANGER_IDLE));
    }

    /// The tokens really follow the mode (the app reads them per frame, not once at startup).
    #[test]
    fn the_tokens_follow_the_mode() {
        set_mode(Mode::Light);
        assert_eq!(CHAT(), LIGHT.CHAT);
        assert_eq!(GIZ(), LIGHT.GIZ);
        set_mode(Mode::Dark);
        assert_eq!(CHAT(), DARK.CHAT);
        assert_eq!(GIZ(), DARK.GIZ);
    }

    #[test]
    fn every_family_starts_with_a_text_font_and_has_the_icons_next() {
        let f = fonts();
        let icons = ph::FONT_NAME.to_string();
        for (family, first) in [
            (FontFamily::Proportional, F_BODY),
            (FontFamily::Name(FAMILY_SEMIBOLD.into()), F_SEMIBOLD),
            (FontFamily::Name(FAMILY_DISPLAY.into()), F_DISPLAY),
        ] {
            let keys = &f.families[&family];
            assert_eq!(keys[0], first, "{family:?}");
            assert!(keys.contains(&icons), "{family:?}");
            // egui's emoji fonts stay as fallbacks (reactions, messages, the soundboard).
            assert!(keys.iter().any(|k| k == "NotoEmoji-Regular") && keys.iter().any(|k| k == "emoji-icon-font"), "{family:?}");
            assert_eq!(keys.iter().filter(|k| **k == icons).count(), 1, "{family:?}");
        }
        assert_eq!(f.families[&FontFamily::Monospace][0], "Hack");
    }

    #[test]
    fn at_most_four_font_files_of_our_own() {
        // Three text fonts and the (subset) icon font; egui's defaults are not ours.
        let ours = [ATKINSON_REGULAR.len(), ATKINSON_SEMIBOLD.len(), BRICOLAGE_SEMIBOLD.len(), ph::FONT.len()];
        assert_eq!(ours.len(), 4);
        println!("font bytes: atkinson {} + {}, bricolage {}, phosphor subset {}", ours[0], ours[1], ours[2], ours[3]);
        assert!(ph::FONT.len() < 64 * 1024, "the icon subset grew to {} bytes", ph::FONT.len());
    }

    #[test]
    fn the_text_styles_are_the_planned_ones() {
        let s = style();
        assert_eq!(s.text_styles[&TextStyle::Body], body(15.5));
        assert_eq!(s.text_styles[&TextStyle::Button], semibold(13.0));
        assert_eq!(s.text_styles[&TextStyle::Heading], display(19.0));
        assert!(s.visuals.window_shadow == Shadow::NONE && s.visuals.popup_shadow != Shadow::NONE);
        assert!(!s.visuals.text_cursor.blink);
    }
}
