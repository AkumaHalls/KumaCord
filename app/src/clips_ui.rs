//! The clips gallery: the local folder, drawn like Discord's Clips page.
//!
//! The local clips gallery entry opens this view in the center from the sidebar's bottom
//! card (above the "você" panel, outside the room list). Everything comes from
//! `vox_client_core::clips::Library` through the backend (`Cmd::ClipsList` and the mutations),
//! so the UI thread never walks the folder: it shows what the last scan answered, keeps the
//! thumbnails in a texture cache and sends the edits (favorite, title, delete) back. Opening a
//! card hands the file to the player/editor (`clips_player.rs`) when the build decodes MP4 itself,
//! and to the system player otherwise.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke,
    Vec2,
};
use tokio::sync::mpsc::UnboundedSender;
use vox_capture::clips::ClipMethod;
use vox_client_core::clips::LibraryEntry;

use crate::backend::Cmd;
use crate::settings::ClipsSettings;
use crate::theme::{self, ph, space, stroke};
use crate::ui_kit::{self, Kind};

/// What the backend answers about the folder (`Ev::Clips`).
#[derive(Debug)]
pub enum ClipsEv {
    /// A fresh scan of `dir` (the gallery was opened, or the folder changed).
    Listed {
        dir: PathBuf,
        entries: Vec<LibraryEntry>,
        total: u64,
    },
    /// The folder after a favorite / rename / delete.
    Updated {
        dir: PathBuf,
        entries: Vec<LibraryEntry>,
        total: u64,
    },
    /// The automatic cleanup removed `removed` clips.
    Pruned { removed: usize },
    /// The folder moved (the settings' "Alterar pasta").
    Moved { to: PathBuf },
    /// The folder could not be moved; the old one is still in use.
    MoveFailed(String),
    /// The folder could not be read or written.
    Failed(String),
}

/// The four tabs of the gallery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Auto,
    Manual,
    Favorites,
}

impl Filter {
    pub const ALL: [Filter; 4] = [Filter::All, Filter::Auto, Filter::Manual, Filter::Favorites];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "Todos",
            Filter::Auto => "Automáticos",
            Filter::Manual => "Manuais",
            Filter::Favorites => "Favoritos",
        }
    }

    fn matches(self, e: &LibraryEntry) -> bool {
        match self {
            Filter::All => true,
            Filter::Auto => e.meta.method == ClipMethod::Auto,
            Filter::Manual => e.meta.method == ClipMethod::Manual,
            Filter::Favorites => e.meta.favorite,
        }
    }
}

/// The order of the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    Largest,
    Longest,
}

impl Sort {
    pub const ALL: [Sort; 4] = [Sort::Newest, Sort::Oldest, Sort::Largest, Sort::Longest];

    pub fn label(self) -> &'static str {
        match self {
            Sort::Newest => "Mais recentes",
            Sort::Oldest => "Mais antigos",
            Sort::Largest => "Maiores",
            Sort::Longest => "Mais longos",
        }
    }

    fn cmp(self, a: &LibraryEntry, b: &LibraryEntry) -> std::cmp::Ordering {
        match self {
            Sort::Newest => b.meta.created_at_ms.cmp(&a.meta.created_at_ms),
            Sort::Oldest => a.meta.created_at_ms.cmp(&b.meta.created_at_ms),
            Sort::Largest => b.size.cmp(&a.size),
            Sort::Longest => b.length_ms().cmp(&a.length_ms()),
        }
        .then_with(|| b.path.cmp(&a.path))
    }
}

/// The share sheet open on the gallery (one clip at a time).
struct ShareSheet {
    path: PathBuf,
    title: String,
    length_ms: u64,
    size: u64,
    thumb: Option<egui::TextureHandle>,
    query: String,
    picked: Option<crate::chat_images::Target>,
    caption: String,
    token: u64,
    /// What the upload is doing ("Enviando..."), while the buttons wait.
    sending: Option<String>,
    error: Option<String>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// One row of the share sheet's target list: a channel or a direct message.
#[derive(Debug, Clone)]
pub struct ShareTargetRow {
    pub target: crate::chat_images::Target,
    pub label: String,
    pub detail: String,
    pub dm: bool,
}

/// The gallery's state (`App::clips_lib`).
#[derive(Default)]
pub struct ClipsLibraryUi {
    entries: Vec<LibraryEntry>,
    total: u64,
    dir: Option<PathBuf>,
    loading: bool,
    failed: Option<String>,
    filter: Filter,
    sort: Sort,
    query: String,
    selected: BTreeSet<PathBuf>,
    /// The last card clicked without Shift: the anchor of a range selection.
    anchor: Option<PathBuf>,
    /// The rename dialog: the clip and the text being typed (kept across frames).
    renaming: Option<(PathBuf, String)>,
    /// The delete confirmation: what would go.
    deleting: Option<Vec<PathBuf>>,
    /// A scan was asked for and has not left yet (opening the page, "Atualizar").
    want_scan: bool,
    /// Decoded thumbnails, keyed by clip path (`None`: no thumbnail beside the file).
    textures: HashMap<PathBuf, Option<egui::TextureHandle>>,
    /// The clip a card asked to open in the player (`take_open`).
    opened: Option<PathBuf>,
    /// "Compartilhar clipe": the sheet, while it is open.
    share: Option<ShareSheet>,
    /// The onboarding panel changed a persisted setting (the caller saves it).
    settings_dirty: bool,
    /// The header's gear: the caller opens Settings → Clipes.
    settings_asked: bool,
    /// The automatic clips the last session saved (the recap banner, until dismissed).
    recap: Option<u32>,
}

impl ClipsLibraryUi {
    pub fn entries(&self) -> &[LibraryEntry] {
        &self.entries
    }

    pub fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// The scan is running (the first paint of the gallery shows the spinner).
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// The onboarding (or an empty-state action) changed the settings: the caller saves them.
    pub fn take_settings_changed(&mut self) -> bool {
        std::mem::take(&mut self.settings_dirty)
    }

    /// The header's gear asked for Settings → Clipes.
    pub fn take_settings(&mut self) -> bool {
        std::mem::take(&mut self.settings_asked)
    }

    /// The session ended with `count` automatic clips: the gallery owes the recap banner.
    pub fn show_recap(&mut self, count: u32) {
        self.recap = Some(count);
    }

    /// The test's window on the recap (`None`: no banner).
    pub fn recap(&self) -> Option<u32> {
        self.recap
    }

    /// Puts the recap banner away (the X, "Ver clipes" after the filter was set, the autotest).
    pub fn clear_recap(&mut self) {
        self.recap = None;
    }

    /// The first-run panel's buttons: turn the feature on or say "now now". Both stop the panel
    /// from coming back (`prompted`).
    pub fn welcome_action(&mut self, settings: &mut ClipsSettings, activate: bool) {
        settings.prompted = true;
        if activate {
            settings.enabled = true;
        }
        self.settings_dirty = true;
        if activate {
            self.request_scan();
        }
    }

    /// Reads the folder again on the next tick.
    pub fn request_scan(&mut self) {
        self.want_scan = true;
    }

    /// The clip the player should open now (a card was double-clicked). `None` while nothing was
    /// activated; on builds without the decoder the card keeps opening the system player instead.
    pub fn take_open(&mut self) -> Option<PathBuf> {
        self.opened.take()
    }

    fn open_entry(&mut self, path: &Path) {
        if vox_capture::clips::media::SUPPORTED {
            self.opened = Some(path.to_path_buf());
        } else {
            crate::clips::open_file(path);
        }
    }

    /// "Compartilhar": the sheet for `path` (also opened from the player's footer).
    pub fn open_share(&mut self, ctx: &egui::Context, path: PathBuf) {
        let entry = self.entries.iter().find(|e| e.path == path);
        let title = entry.map_or_else(
            || {
                path.file_stem()
                    .map_or_else(String::new, |n| n.to_string_lossy().to_string())
            },
            |e| e.name(),
        );
        let length_ms = entry.map_or(0, |e| e.length_ms());
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let thumb = entry
            .and_then(|e| e.thumb.clone())
            .and_then(|p| load_thumb(ctx, &p));
        self.share = Some(ShareSheet {
            path,
            title,
            length_ms,
            size,
            thumb,
            query: String::new(),
            picked: None,
            caption: String::new(),
            token: next_share_token(),
            sending: None,
            error: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
    }

    /// An answer to a share upload; `Some((ok, text))` is worth a banner.
    pub fn on_share_ev(&mut self, ev: crate::clips_share::ShareEv) -> Option<(bool, String)> {
        use crate::clips_share::ShareEv;
        let token = match &ev {
            ShareEv::Uploading { token, .. } | ShareEv::Sent { token, .. } => *token,
            _ => return None,
        };
        let sheet = self.share.as_mut()?;
        if sheet.token != token {
            return None;
        }
        match ev {
            ShareEv::Uploading { bytes, .. } => {
                sheet.sending = Some(format!("Enviando {}...", format_size(bytes)));
                None
            }
            ShareEv::Sent { result, .. } => match result {
                Ok(_) => {
                    self.share = None;
                    self.request_scan();
                    Some((true, "Clipe compartilhado.".into()))
                }
                Err(message) => {
                    sheet.sending = None;
                    sheet.error = Some(message.clone());
                    Some((false, message))
                }
            },
            _ => None,
        }
    }

    /// The autotest's handle on one card (the click path itself is the UI's).
    pub fn select_only(&mut self, path: &Path) {
        self.selected.clear();
        self.selected.insert(path.to_path_buf());
        self.anchor = Some(path.to_path_buf());
    }

    /// Called every frame: a folder change or a pending request goes to the backend once.
    pub fn tick(
        &mut self,
        ctx: &egui::Context,
        dir: Option<&Path>,
        active: bool,
        tx: &UnboundedSender<Cmd>,
    ) {
        let Some(dir) = dir else { return };
        if !active {
            return;
        }
        if self.dir.as_deref() != Some(dir) {
            self.want_scan = true;
        }
        if self.want_scan {
            self.want_scan = false;
            self.loading = true;
            let _ = tx.send(Cmd::ClipsList {
                dir: dir.to_path_buf(),
            });
        }
        if self.loading {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
    }

    pub fn on_ev(&mut self, ev: ClipsEv) {
        match ev {
            ClipsEv::Listed {
                dir,
                entries,
                total,
            }
            | ClipsEv::Updated {
                dir,
                entries,
                total,
            } => {
                self.dir = Some(dir);
                self.entries = entries;
                self.total = total;
                self.loading = false;
                self.failed = None;
                let live: BTreeSet<PathBuf> = self.entries.iter().map(|e| e.path.clone()).collect();
                self.textures.retain(|p, _| live.contains(p));
                self.selected.retain(|p| live.contains(p));
                if self.anchor.as_ref().is_some_and(|a| !live.contains(a)) {
                    self.anchor = None;
                }
            }
            ClipsEv::Pruned { removed } => {
                if removed > 0 {
                    tracing::info!(removed, "clips: the automatic cleanup removed old clips");
                    self.request_scan();
                }
            }
            ClipsEv::Moved { to } => {
                self.dir = Some(to);
                self.request_scan();
            }
            ClipsEv::MoveFailed(message) => {
                self.loading = false;
                self.failed = Some(message);
            }
            ClipsEv::Failed(message) => {
                self.loading = false;
                self.failed = Some(message);
            }
        }
    }

    /// The indices of the cards on screen, in the chosen order.
    fn visible(&self) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        let mut out: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| self.filter.matches(e))
            .filter(|(_, e)| {
                query.is_empty()
                    || e.name().to_lowercase().contains(&query)
                    || e.meta.app.to_lowercase().contains(&query)
            })
            .map(|(i, _)| i)
            .collect();
        out.sort_by(|&a, &b| self.sort.cmp(&self.entries[a], &self.entries[b]));
        out
    }

    fn click_select(&mut self, path: &Path, mods: egui::Modifiers) {
        if mods.shift {
            if let Some(anchor) = self.anchor.clone() {
                let order = self.visible();
                let at = |p: &Path| order.iter().position(|&i| self.entries[i].path == p);
                if let (Some(a), Some(b)) = (at(&anchor), at(path)) {
                    self.selected.clear();
                    for &i in &order[a.min(b)..=a.max(b)] {
                        self.selected.insert(self.entries[i].path.clone());
                    }
                    return;
                }
            }
            self.selected.clear();
            self.selected.insert(path.to_path_buf());
            self.anchor = Some(path.to_path_buf());
        } else if mods.command || mods.ctrl {
            if !self.selected.remove(path) {
                self.selected.insert(path.to_path_buf());
            }
            self.anchor = Some(path.to_path_buf());
        } else {
            self.selected.clear();
            self.selected.insert(path.to_path_buf());
            self.anchor = Some(path.to_path_buf());
        }
    }

    fn thumb(&mut self, ctx: &egui::Context, entry: &LibraryEntry) -> Option<egui::TextureHandle> {
        if let Some(tex) = self.textures.get(&entry.path) {
            return tex.clone();
        }
        let tex = entry.thumb.as_deref().and_then(|p| load_thumb(ctx, p));
        self.textures.insert(entry.path.clone(), tex.clone());
        tex
    }

    /// The center: the header, the toolbar, the grid and the selection bar.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        dir: Option<&Path>,
        settings: &mut ClipsSettings,
        tx: &UnboundedSender<Cmd>,
    ) {
        egui::Panel::top("clips_head")
            .resizable(false)
            .exact_size(crate::app::shell::HEADER_H)
            .frame(
                egui::Frame::new()
                    .fill(theme::CHAT())
                    .inner_margin(Margin::symmetric(16, 0)),
            )
            .show(ui, |ui| self.header(ui, dir));
        if !self.selected.is_empty() {
            egui::Panel::bottom("clips_selection")
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(theme::PAINEL())
                        .inner_margin(Margin::symmetric(16, 10)),
                )
                .show(ui, |ui| self.selection_bar(ui, dir, tx));
        }
        egui::CentralPanel::no_frame().show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 24,
                    right: 24,
                    top: 16,
                    bottom: 16,
                })
                .show(ui, |ui| {
                    self.toolbar(ui);
                    ui.add_space(space::L);
                    if let Some(message) = self.failed.clone() {
                        ui_kit::notice_text(ui, ui_kit::Notice::Warning, &message);
                        ui.add_space(space::M);
                    }
                    if self.recap.is_some() {
                        self.recap_banner(ui);
                        ui.add_space(space::M);
                    }
                    self.grid(ui, dir, settings, tx);
                });
        });
        self.shortcuts(ui, dir, tx);
    }

    fn header(&mut self, ui: &mut egui::Ui, dir: Option<&Path>) {
        ui.horizontal_centered(|ui| {
            ui_kit::clips_lockup(ui, 18.0, 15.5);
            if !self.entries.is_empty() {
                ui.add_space(space::M);
                ui.label(
                    RichText::new(format!(
                        "{} · {}",
                        clip_count(self.entries.len()),
                        format_size(self.total)
                    ))
                    .font(theme::body(12.5))
                    .color(theme::NEVOA()),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = space::M;
                if ui_kit::icon_button(
                    ui,
                    ph::GEAR_SIX,
                    "Configurações de clipes",
                    ui_kit::IconState::Normal,
                )
                .clicked()
                {
                    self.settings_asked = true;
                }
                if ui_kit::icon_button(
                    ui,
                    ph::FOLDER_OPEN,
                    "Abrir a pasta dos clipes",
                    ui_kit::IconState::Normal,
                )
                .clicked()
                {
                    if let Some(d) = dir.or(self.dir.as_deref()) {
                        crate::clips::open_folder(d);
                    }
                }
                if ui_kit::icon_button(
                    ui,
                    ph::ARROWS_CLOCKWISE,
                    "Atualizar",
                    ui_kit::IconState::Normal,
                )
                .clicked()
                {
                    self.request_scan();
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::M;
            for filter in Filter::ALL {
                if pill(ui, filter.label(), self.filter == filter).clicked() {
                    self.filter = filter;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = space::M;
                egui::ComboBox::from_id_salt("clips_sort")
                    .width(150.0)
                    .selected_text(self.sort.label())
                    .show_ui(ui, |ui| {
                        for sort in Sort::ALL {
                            ui.selectable_value(&mut self.sort, sort, sort.label());
                        }
                    });
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(ph::MAGNIFYING_GLASS)
                            .font(theme::body(15.0))
                            .color(theme::NEVOA()),
                    );
                    ui.add_sized(
                        [200.0, 32.0],
                        ui_kit::field(&mut self.query)
                            .hint_text("Buscar clipes")
                            .desired_width(200.0),
                    );
                });
            });
        });
    }

    /// "Você salvou N clipes automáticos nesta sessão": the session's recap, with the filter that
    /// shows them and the X that puts it away.
    fn recap_banner(&mut self, ui: &mut egui::Ui) {
        let Some(count) = self.recap() else { return };
        let clips = if count == 1 {
            "1 clipe automático".to_string()
        } else {
            format!("{count} clipes automáticos")
        };
        let mut dismiss = false;
        let mut show = false;
        egui::Frame::new()
            .fill(theme::MOVEL())
            .stroke(Stroke::new(stroke::HAIRLINE, theme::RISCO()))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(ph::SPARKLE).font(theme::body(20.0)).color(theme::ABAJUR));
                    ui.add_space(space::S);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format!("Você salvou {clips} nesta sessão"))
                                .font(theme::semibold(14.0))
                                .color(theme::GIZ()),
                        );
                        ui.label(
                            RichText::new("O detector guardou os melhores momentos; revise e compartilhe o que quiser.")
                                .font(theme::body(12.0))
                                .color(theme::NEVOA()),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = space::S;
                        if ui_kit::icon_button(ui, ph::X, "Fechar o resumo", ui_kit::IconState::Normal).clicked() {
                            dismiss = true;
                        }
                        if ui_kit::button_sized(ui, Kind::Primary, ui_kit::Size::Small, Some(ph::FILM_STRIP), "Ver clipes")
                            .clicked()
                        {
                            show = true;
                        }
                    });
                });
            });
        if show {
            self.filter = Filter::Auto;
            self.recap = None;
        } else if dismiss {
            self.recap = None;
        }
    }

    fn grid(
        &mut self,
        ui: &mut egui::Ui,
        dir: Option<&Path>,
        settings: &mut ClipsSettings,
        tx: &UnboundedSender<Cmd>,
    ) {
        if self.loading && self.entries.is_empty() {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.add_space(space::S);
                ui_kit::hint(ui, "Lendo a pasta de clipes...");
            });
            return;
        }
        if self.entries.is_empty() {
            self.empty_state(ui, settings);
            return;
        }
        let visible = self.visible();
        if visible.is_empty() {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("Nenhum clipe com esse filtro")
                        .font(theme::semibold(16.0))
                        .color(theme::GIZ()),
                );
                ui.add_space(space::S);
                if ui_kit::button(ui, Kind::Secondary, None, "Limpar filtros").clicked() {
                    self.filter = Filter::All;
                    self.query.clear();
                }
            });
            return;
        }
        let gap = 16.0;
        let min_w = 210.0;
        let avail = ui.available_width();
        let cols = (((avail + gap) / (min_w + gap)).floor() as usize).clamp(1, 5);
        let width = ((avail - gap * cols.saturating_sub(1) as f32) / cols as f32).max(120.0);
        let thumb_h = (width * 9.0 / 16.0).round();
        let card_h = thumb_h + 50.0;
        let rows = visible.len().div_ceil(cols);
        // Virtualized: only the rows on screen decode their thumbnails, so 50 clips open at once.
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, card_h + gap, rows, |ui, range| {
                for row in range {
                    let start = row * cols;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for k in 0..cols {
                            let Some(&index) = visible.get(start + k) else {
                                break;
                            };
                            let entry = self.entries[index].clone();
                            self.card(ui, &entry, width, dir, tx);
                        }
                    });
                }
            });
    }

    /// The folder is empty: the first-run invitation (clips off, never asked), or what to do
    /// when the feature is already on but no clip landed yet.
    fn empty_state(&mut self, ui: &mut egui::Ui, settings: &mut ClipsSettings) {
        if !settings.enabled && !settings.prompted {
            self.welcome(ui, settings);
            return;
        }
        let enabled = settings.enabled;
        let hotkey = settings.hotkey_label();
        let length = settings.length_label();
        ui.add_space(42.0);
        ui.vertical_centered(|ui| {
            ui_kit::beta_tag(ui);
            ui.label(RichText::new(ph::FILM_STRIP).font(theme::body(48.0)).color(theme::NEVOA()));
            ui.add_space(space::M);
            ui.label(RichText::new("Nenhum clipe ainda").font(theme::semibold(18.0)).color(theme::GIZ()));
            ui.add_space(space::S);
            let text = if enabled {
                format!("Enquanto você joga, aperte {hotkey} para salvar os últimos {length}.\nOs clipes ficam nesta máquina.")
            } else {
                "Os clipes estão desligados.\nLigue em Configurações > Clipes para começar.".to_string()
            };
            ui.label(RichText::new(text).font(theme::body(13.0)).color(theme::NEVOA()));
            ui.add_space(space::L);
            if enabled {
                if let Some(dir) = self.dir.clone() {
                    if ui_kit::button(ui, Kind::Secondary, Some(ph::FOLDER_OPEN), "Abrir a pasta").clicked() {
                        crate::clips::open_folder(&dir);
                    }
                }
            } else if ui_kit::button(ui, Kind::Primary, Some(ph::FILM_STRIP), "Ativar clipes").clicked() {
                self.welcome_action(settings, true);
            }
        });
    }

    /// Discord's clip education screen: what Clips does, the keybind and "Ativar clipes".
    fn welcome(&mut self, ui: &mut egui::Ui, settings: &mut ClipsSettings) {
        let hotkey = settings.hotkey_label();
        let length = settings.length_label();
        let mut activate = false;
        let mut later = false;
        ui.add_space(36.0);
        ui.vertical_centered(|ui| {
            egui::Frame::new()
                .fill(theme::PAINEL())
                .stroke(Stroke::new(stroke::HAIRLINE, theme::RISCO()))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(28))
                .show(ui, |ui| {
                    ui.set_width(560.0);
                    ui.vertical_centered(|ui| {
                        ui_kit::beta_tag(ui);
                        ui.label(RichText::new(ph::FILM_STRIP).font(theme::body(46.0)).color(theme::ABAJUR));
                        ui.add_space(space::M);
                        ui.label(RichText::new("Salve seus melhores momentos").font(theme::semibold(24.0)).color(theme::GIZ()));
                        ui.add_space(space::S);
                        ui.label(
                            RichText::new("O KumaCord mantém os últimos segundos do seu jogo em memória. Aperte o atalho e o clipe vai para a sua pasta.")
                                .font(theme::body(14.0))
                                .color(theme::NEVOA_CLARA()),
                        );
                    });
                    ui.add_space(space::L);
                    bullet(ui, ph::KEY, &format!("{hotkey} salva os últimos {length}"));
                    bullet(ui, ph::MICROPHONE, "Áudio do jogo, da chamada e do seu microfone, em faixas separadas");
                    bullet(ui, ph::LOCK_SIMPLE, "Tudo fica neste computador; você decide o que compartilhar");
                    ui.add_space(space::L);
                    ui.vertical_centered(|ui| {
                        if ui_kit::button(ui, Kind::Primary, Some(ph::SPARKLE), "Ativar clipes").clicked() {
                            activate = true;
                        }
                        if ui_kit::button_sized(ui, Kind::Ghost, ui_kit::Size::Small, None, "Agora não").clicked() {
                            later = true;
                        }
                        ui.add_space(space::XS);
                        ui_kit::hint(ui, "Dá para mudar tudo em Configurações > Clipes.");
                    });
                });
        });
        if activate || later {
            self.welcome_action(settings, activate);
        }
    }

    fn card(
        &mut self,
        ui: &mut egui::Ui,
        entry: &LibraryEntry,
        width: f32,
        dir: Option<&Path>,
        tx: &UnboundedSender<Cmd>,
    ) {
        let dir = dir.map(Path::to_path_buf).or_else(|| self.dir.clone());
        let thumb_h = (width * 9.0 / 16.0).round();
        let height = thumb_h + 50.0;
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
        let thumb = Rect::from_min_size(rect.min, Vec2::new(width, thumb_h));
        let selected = self.selected.contains(&entry.path);
        let mut open = false;
        let mut reveal = false;
        let mut rename = false;
        let mut delete = false;
        let mut share = false;

        if let Some(tex) = self.thumb(ui.ctx(), entry) {
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), thumb.size()))
                .corner_radius(CornerRadius::same(8))
                .paint_at(ui, thumb);
        } else {
            let painter = ui.painter();
            painter.rect_filled(thumb, CornerRadius::same(8), theme::PAINEL());
            painter.text(
                thumb.center(),
                Align2::CENTER_CENTER,
                ph::FILM_STRIP,
                theme::body(30.0),
                theme::NEVOA(),
            );
        }
        if response.hovered() {
            ui.painter()
                .rect_filled(thumb, CornerRadius::same(8), Color32::from_black_alpha(38));
        }

        // The length, bottom-right of the picture.
        let painter = ui.painter();
        let length = format_length(entry.length_ms());
        let galley = painter.layout_no_wrap(length, theme::semibold(12.0), Color32::WHITE);
        let badge = Rect::from_min_size(
            egui::pos2(
                thumb.right() - galley.size().x - 18.0,
                thumb.bottom() - galley.size().y - 14.0,
            ),
            galley.size() + Vec2::new(12.0, 4.0),
        );
        painter.rect_filled(badge, CornerRadius::same(4), Color32::from_black_alpha(190));
        painter.galley(badge.min + Vec2::new(6.0, 2.0), galley, Color32::WHITE);

        // "AUTO" (or the event's own name), bottom-left: the detector or the game saved this
        // one, not the keybind.
        if entry.meta.method == ClipMethod::Auto {
            let seal = entry
                .meta
                .signals
                .first()
                .map(|s| s.kind.short_label())
                .unwrap_or("Auto");
            let galley =
                painter.layout_no_wrap(seal.to_uppercase(), theme::semibold(10.0), Color32::WHITE);
            let badge = Rect::from_min_size(
                egui::pos2(thumb.left() + 8.0, thumb.bottom() - galley.size().y - 12.0),
                galley.size() + Vec2::new(10.0, 4.0),
            );
            painter.rect_filled(badge, CornerRadius::same(4), theme::ABAJUR);
            painter.galley(badge.min + Vec2::new(5.0, 2.0), galley, Color32::WHITE);
        }

        // The checkbox (hover or selection) and the star (favorite or hover).
        let check_rect = Rect::from_center_size(
            egui::pos2(thumb.left() + 18.0, thumb.top() + 18.0),
            Vec2::splat(24.0),
        );
        let star_rect = Rect::from_center_size(
            egui::pos2(thumb.right() - 18.0, thumb.top() + 18.0),
            Vec2::splat(28.0),
        );
        let check = ui.interact(
            check_rect,
            ui.id().with(("clip_check", &entry.path)),
            Sense::click(),
        );
        let star_on = entry.meta.favorite || response.hovered();
        let star = star_on.then(|| {
            ui.interact(
                star_rect,
                ui.id().with(("clip_star", &entry.path)),
                Sense::click(),
            )
        });

        if response.hovered() || selected {
            let color = if selected {
                theme::ABAJUR
            } else {
                Color32::from_black_alpha(120)
            };
            ui.painter().circle_filled(check_rect.center(), 11.0, color);
            ui.painter()
                .circle_stroke(check_rect.center(), 11.0, Stroke::new(1.0, Color32::WHITE));
            if selected {
                ui.painter().text(
                    check_rect.center(),
                    Align2::CENTER_CENTER,
                    ph::CHECK,
                    theme::body(13.0),
                    Color32::WHITE,
                );
            }
        }
        if star_on {
            let color = if entry.meta.favorite {
                Color32::from_rgb(0xFA, 0xC7, 0x3E)
            } else {
                Color32::WHITE
            };
            ui.painter().text(
                star_rect.center(),
                Align2::CENTER_CENTER,
                ph::STAR,
                theme::body(18.0),
                color,
            );
        }

        // The two lines under the picture: the name and "App · when".
        let text_rect = Rect::from_min_max(
            egui::pos2(rect.left(), thumb.bottom() + 8.0),
            egui::pos2(rect.right(), rect.bottom()),
        );
        let mut text_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(text_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        text_ui.spacing_mut().item_spacing.y = 2.0;
        text_ui.add(
            egui::Label::new(
                RichText::new(entry.name())
                    .font(theme::semibold(14.0))
                    .color(theme::GIZ()),
            )
            .selectable(false)
            .truncate(),
        );
        let app = if entry.meta.app.trim().is_empty() {
            "Clipe"
        } else {
            entry.meta.app.trim()
        };
        text_ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "{app} · {}",
                    relative_time(entry.meta.created_at_ms, now_ms())
                ))
                .font(theme::body(12.0))
                .color(theme::NEVOA()),
            )
            .selectable(false)
            .truncate(),
        );
        if check.clicked() {
            if !self.selected.remove(&entry.path) {
                self.selected.insert(entry.path.clone());
            }
            self.anchor = Some(entry.path.clone());
        } else if star.is_some_and(|s| s.clicked()) {
            if let Some(dir) = &dir {
                let _ = tx.send(Cmd::ClipsFavorite {
                    dir: dir.clone(),
                    path: entry.path.clone(),
                    on: !entry.meta.favorite,
                });
            }
        } else if response.double_clicked() {
            open = true;
        } else if response.clicked() {
            let mods = ui.input(|i| i.modifiers);
            self.click_select(&entry.path, mods);
        }

        response.context_menu(|ui| {
            ui.set_min_width(200.0);
            if ui_kit::menu_row(ui, ph::PLAY, "Abrir", false).clicked() {
                open = true;
                ui.close();
            }
            if ui_kit::menu_row(ui, ph::PAPER_PLANE_RIGHT, "Compartilhar", false).clicked() {
                share = true;
                ui.close();
            }
            let (icon, favorite) = if entry.meta.favorite {
                (ph::STAR, "Remover dos favoritos")
            } else {
                (ph::STAR, "Favoritar")
            };
            if ui_kit::menu_row(ui, icon, favorite, false).clicked() {
                if let Some(dir) = &dir {
                    let _ = tx.send(Cmd::ClipsFavorite {
                        dir: dir.clone(),
                        path: entry.path.clone(),
                        on: !entry.meta.favorite,
                    });
                }
                ui.close();
            }
            if ui_kit::menu_row(ui, ph::PENCIL_SIMPLE, "Renomear", false).clicked() {
                rename = true;
                ui.close();
            }
            if ui_kit::menu_row(ui, ph::FOLDER_OPEN, "Mostrar na pasta", false).clicked() {
                reveal = true;
                ui.close();
            }
            ui.separator();
            if ui_kit::menu_row(ui, ph::TRASH, "Excluir", true).clicked() {
                delete = true;
                ui.close();
            }
        });

        if open {
            self.open_entry(&entry.path);
        }
        if share {
            self.open_share(ui.ctx(), entry.path.clone());
        }
        if reveal {
            crate::clips::reveal_file(&entry.path);
        }
        if rename {
            self.renaming = Some((
                entry.path.clone(),
                entry.meta.title.clone().unwrap_or_default(),
            ));
        }
        if delete {
            self.deleting = Some(vec![entry.path.clone()]);
        }
    }

    fn selection_bar(&mut self, ui: &mut egui::Ui, dir: Option<&Path>, tx: &UnboundedSender<Cmd>) {
        let dir = self.dir.clone().or_else(|| dir.map(Path::to_path_buf));
        let selected: Vec<LibraryEntry> = self
            .entries
            .iter()
            .filter(|e| self.selected.contains(&e.path))
            .cloned()
            .collect();
        let all_favorites = !selected.is_empty() && selected.iter().all(|e| e.meta.favorite);
        let mut favorite = false;
        let mut delete = false;
        let mut share = false;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} selecionado{}",
                    selected.len(),
                    if selected.len() == 1 { "" } else { "s" }
                ))
                .font(theme::semibold(14.0))
                .color(theme::GIZ()),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = space::M;
                if ui_kit::button(ui, Kind::Danger, Some(ph::TRASH), "Excluir").clicked() {
                    delete = true;
                }
                if selected.len() == 1
                    && ui_kit::button(
                        ui,
                        Kind::Primary,
                        Some(ph::PAPER_PLANE_RIGHT),
                        "Compartilhar",
                    )
                    .clicked()
                {
                    share = true;
                }
                let label = if all_favorites {
                    "Remover favorito"
                } else {
                    "Favoritar"
                };
                if ui_kit::button(ui, Kind::Secondary, Some(ph::STAR), label).clicked() {
                    favorite = true;
                }
                if ui_kit::icon_button(ui, ph::X, "Limpar seleção", ui_kit::IconState::Normal)
                    .clicked()
                {
                    self.selected.clear();
                }
            });
        });
        if share {
            if let Some(e) = selected.first() {
                self.open_share(ui.ctx(), e.path.clone());
            }
        }
        if favorite {
            let on = !all_favorites;
            if let Some(dir) = &dir {
                for e in &selected {
                    let _ = tx.send(Cmd::ClipsFavorite {
                        dir: dir.clone(),
                        path: e.path.clone(),
                        on,
                    });
                }
            }
        }
        if delete {
            self.deleting = Some(selected.iter().map(|e| e.path.clone()).collect());
        }
    }

    fn shortcuts(&mut self, ui: &mut egui::Ui, dir: Option<&Path>, tx: &UnboundedSender<Cmd>) {
        if self.renaming.is_some()
            || self.deleting.is_some()
            || ui.ctx().memory(|m| m.focused().is_some())
        {
            return;
        }
        let (escape, delete, rename, enter) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Delete),
                i.key_pressed(egui::Key::F2),
                i.key_pressed(egui::Key::Enter),
            )
        });
        if escape {
            self.selected.clear();
            return;
        }
        if let Some(first) = self.selected.iter().next().cloned() {
            if delete {
                self.deleting = Some(self.selected.iter().cloned().collect());
            } else if rename {
                if let Some(e) = self.entries.iter().find(|e| e.path == first) {
                    self.renaming =
                        Some((e.path.clone(), e.meta.title.clone().unwrap_or_default()));
                }
            } else if enter {
                self.open_entry(&first);
            }
        }
        let _ = (dir, tx);
    }

    /// The dialogs (rename, delete, share), on top of the page.
    pub fn windows(
        &mut self,
        ctx: &egui::Context,
        tx: &UnboundedSender<Cmd>,
        targets: &[ShareTargetRow],
    ) {
        self.rename_window(ctx, tx);
        self.delete_window(ctx, tx);
        self.share_window(ctx, tx, targets);
    }

    /// "Compartilhar clipe": preview, a channel/DM picker, a caption and "Enviar".
    fn share_window(
        &mut self,
        ctx: &egui::Context,
        tx: &UnboundedSender<Cmd>,
        targets: &[ShareTargetRow],
    ) {
        let Some(sheet) = self.share.as_mut() else {
            return;
        };
        let mut close = false;
        let mut send = false;
        let mut changed = false;
        egui::Window::new("Compartilhar clipe")
            .id(egui::Id::new("clips_share"))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(ui_kit::dialog_frame(&ctx.global_style()))
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.horizontal(|ui| {
                    ui_kit::clips_dialog_title(ui, "Compartilhar clipe");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui_kit::icon_button(ui, ph::X, "Fechar", ui_kit::IconState::Normal)
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
                ui.add_space(space::M);
                // The clip itself: the thumbnail, the title and its numbers.
                egui::Frame::new()
                    .fill(theme::CHAT())
                    .corner_radius(CornerRadius::same(theme::radius::CARD))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::new(96.0, 54.0), Sense::hover());
                            match &sheet.thumb {
                                Some(tex) => {
                                    egui::Image::new(egui::load::SizedTexture::new(
                                        tex.id(),
                                        rect.size(),
                                    ))
                                    .corner_radius(CornerRadius::same(6))
                                    .paint_at(ui, rect);
                                }
                                None => {
                                    ui.painter().rect_filled(rect, 6.0, theme::MOVEL());
                                    ui.painter().text(
                                        rect.center(),
                                        Align2::CENTER_CENTER,
                                        ph::PLAY,
                                        theme::body(18.0),
                                        theme::NEVOA(),
                                    );
                                }
                            }
                            ui.add_space(space::S);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(
                                    RichText::new(&sheet.title)
                                        .font(theme::semibold(14.0))
                                        .color(theme::GIZ()),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "{} · {}",
                                        format_length(sheet.length_ms),
                                        format_size(sheet.size)
                                    ))
                                    .font(theme::body(12.0))
                                    .color(theme::NEVOA()),
                                );
                            });
                        });
                    });
                ui.add_space(space::M);
                ui_kit::field_label(ui, "Enviar para");
                let search = ui.add(
                    egui::TextEdit::singleline(&mut sheet.query)
                        .hint_text("Buscar canal ou pessoa")
                        .margin(Vec2::new(10.0, 7.0)),
                );
                changed |= search.changed();
                ui.add_space(space::S);
                egui::Frame::new()
                    .fill(theme::CHAT())
                    .corner_radius(CornerRadius::same(theme::radius::CARD))
                    .inner_margin(Margin::same(4))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("clips_share_targets")
                            .max_height(190.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                let query = sheet.query.trim().to_lowercase();
                                let mut any = false;
                                for row in targets.iter().filter(|r| {
                                    query.is_empty()
                                        || r.label.to_lowercase().contains(&query)
                                        || r.detail.to_lowercase().contains(&query)
                                }) {
                                    any = true;
                                    let picked = sheet.picked == Some(row.target);
                                    let (rect, resp) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), 40.0),
                                        Sense::click(),
                                    );
                                    if ui.is_rect_visible(rect) {
                                        let fill = if picked {
                                            theme::ABAJUR.gamma_multiply(0.55)
                                        } else if resp.hovered() {
                                            theme::MOVEL_HOVER()
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        ui.painter().rect_filled(
                                            rect,
                                            CornerRadius::same(theme::radius::CARD),
                                            fill,
                                        );
                                        let icon = if row.dm { "@" } else { ph::HASH };
                                        let at = rect.left_center() + Vec2::new(14.0, 0.0);
                                        ui.painter().text(
                                            at,
                                            Align2::LEFT_CENTER,
                                            icon,
                                            theme::body(14.0),
                                            theme::NEVOA(),
                                        );
                                        ui.painter().text(
                                            at + Vec2::new(22.0, -8.0),
                                            Align2::LEFT_BOTTOM,
                                            &row.label,
                                            theme::semibold(13.5),
                                            theme::GIZ(),
                                        );
                                        ui.painter().text(
                                            at + Vec2::new(22.0, 9.0),
                                            Align2::LEFT_TOP,
                                            &row.detail,
                                            theme::body(11.5),
                                            theme::NEVOA(),
                                        );
                                        if picked {
                                            ui.painter().text(
                                                rect.right_center() - Vec2::new(14.0, 0.0),
                                                Align2::RIGHT_CENTER,
                                                ph::CHECK,
                                                theme::body(14.0),
                                                theme::ABAJUR,
                                            );
                                        }
                                    }
                                    if resp.clicked() {
                                        sheet.picked = Some(row.target);
                                        changed = true;
                                    }
                                }
                                if !any {
                                    ui.add_space(space::S);
                                    ui_kit::hint(ui, "Nenhum canal ou pessoa com esse nome.");
                                    ui.add_space(space::S);
                                }
                            });
                    });
                ui.add_space(space::M);
                let caption = ui.add(
                    egui::TextEdit::singleline(&mut sheet.caption)
                        .hint_text("Adicione uma mensagem (opcional)")
                        .char_limit(280)
                        .margin(Vec2::new(10.0, 7.0)),
                );
                changed |= caption.changed();
                if let Some(text) = &sheet.error {
                    ui.add_space(space::S);
                    ui_kit::notice_text(ui, ui_kit::Notice::Warning, text);
                }
                ui.add_space(space::M);
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 32.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        if let Some(what) = &sheet.sending {
                            if ui_kit::button(ui, Kind::Secondary, None, "Cancelar envio").clicked()
                            {
                                sheet
                                    .cancel
                                    .store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                            ui.spinner();
                            ui.label(
                                RichText::new(what)
                                    .font(theme::body(12.5))
                                    .color(theme::NEVOA()),
                            );
                            return;
                        }
                        let ready = sheet.picked.is_some();
                        ui.add_enabled_ui(ready, |ui| {
                            if ui_kit::button(
                                ui,
                                Kind::Primary,
                                Some(ph::PAPER_PLANE_RIGHT),
                                "Enviar",
                            )
                            .clicked()
                            {
                                send = true;
                            }
                        });
                        if ui_kit::button(ui, Kind::Secondary, None, "Cancelar").clicked() {
                            close = true;
                        }
                    },
                );
            });
        if changed {
            ctx.request_repaint();
        }
        let closing = close;
        if let Some(sheet) = self.share.as_mut() {
            if send && sheet.sending.is_none() {
                if let Some(target) = sheet.picked {
                    sheet.sending = Some("Enviando...".into());
                    sheet.error = None;
                    let _ = tx.send(Cmd::ClipShare(crate::clips_share::ShareCmd::Upload {
                        token: sheet.token,
                        target,
                        caption: sheet.caption.clone(),
                        path: sheet.path.clone(),
                        cancel: sheet.cancel.clone(),
                    }));
                }
            }
            if sheet.sending.is_some() {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        if closing {
            // Closing while the upload runs cancels it.
            if let Some(sheet) = self.share.as_ref() {
                sheet
                    .cancel
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.share = None;
        }
    }

    fn rename_window(&mut self, ctx: &egui::Context, tx: &UnboundedSender<Cmd>) {
        let Some((path, mut name)) = self.renaming.take() else {
            return;
        };
        let mut save = ctx.input(|i| i.key_pressed(egui::Key::Enter));
        let mut cancel = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        egui::Window::new("Renomear clipe")
            .id(egui::Id::new("clips_rename"))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(ui_kit::dialog_frame(&ctx.global_style()))
            .show(ctx, |ui| {
                ui.set_width(340.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                ui_kit::clips_dialog_title(ui, "Renomear clipe");
                ui.add_space(space::S);
                ui_kit::field_label(ui, "Nome");
                let field = ui.add_sized(
                    [ui.available_width(), 32.0],
                    ui_kit::field(&mut name).hint_text("ex.: Golaço no fim"),
                );
                if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    save = true;
                }
                ui.add_space(space::XL);
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 32.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        if ui_kit::button(ui, Kind::Primary, None, "Salvar").clicked() {
                            save = true;
                        }
                        if ui_kit::button(ui, Kind::Secondary, None, "Cancelar").clicked() {
                            cancel = true;
                        }
                    },
                );
            });
        if save {
            if let Some(dir) = self.dir.clone() {
                let title = (!name.trim().is_empty()).then(|| name.trim().to_string());
                let _ = tx.send(Cmd::ClipsRename { dir, path, title });
            }
        } else if !cancel {
            self.renaming = Some((path, name));
        }
    }

    fn delete_window(&mut self, ctx: &egui::Context, tx: &UnboundedSender<Cmd>) {
        let Some(paths) = self.deleting.clone() else {
            return;
        };
        let count = paths.len();
        let names: Vec<String> = self
            .entries
            .iter()
            .filter(|e| paths.contains(&e.path))
            .map(|e| e.name())
            .take(4)
            .collect();
        let title = if count == 1 {
            "Excluir clipe"
        } else {
            "Excluir clipes"
        };
        let body = if count == 1 {
            "Excluir este clipe? O arquivo sai desta pasta e não dá para desfazer.".to_string()
        } else {
            format!("Excluir {count} clipes? Os arquivos saem desta pasta e não dá para desfazer.")
        };
        let answer = ui_kit::confirm(
            ctx,
            "clips_delete",
            title,
            "Excluir",
            Kind::Danger,
            true,
            |ui| {
                ui_kit::body_text(ui, &body);
                if !names.is_empty() {
                    ui.add_space(space::S);
                    for name in &names {
                        ui.label(
                            RichText::new(name)
                                .font(theme::body(12.5))
                                .color(theme::NEVOA()),
                        );
                    }
                    if count > names.len() {
                        ui.label(
                            RichText::new(format!("e mais {}", count - names.len()))
                                .font(theme::body(12.0))
                                .color(theme::NEVOA()),
                        );
                    }
                }
            },
        );
        match answer {
            Some(true) => {
                if let Some(dir) = self.dir.clone() {
                    let _ = tx.send(Cmd::ClipsDelete {
                        dir,
                        paths: paths.clone(),
                    });
                }
                self.selected.retain(|p| !paths.contains(p));
                self.deleting = None;
            }
            Some(false) => self.deleting = None,
            None => {}
        }
    }
}

/// A filter tab: rounded, filled when picked.
fn pill(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let font = theme::semibold(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), Color32::PLACEHOLDER);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(galley.size().x + 22.0, 28.0), Sense::click());
    let fill = if selected {
        theme::ABAJUR
    } else if response.hovered() {
        theme::MOVEL_HOVER()
    } else {
        theme::MOVEL()
    };
    let text = if selected {
        Color32::WHITE
    } else {
        theme::GIZ()
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::radius::PILL), fill);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, text);
    response
}

/// One line of the welcome card: an icon in the accent color and the sentence.
fn bullet(ui: &mut egui::Ui, icon: &str, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        ui.label(
            RichText::new(icon)
                .font(theme::body(17.0))
                .color(theme::ABAJUR),
        );
        ui.add_space(space::XS);
        ui.label(
            RichText::new(text)
                .font(theme::body(14.0))
                .color(theme::GIZ()),
        );
    });
}

fn load_thumb(ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes)
        .ok()?
        .thumbnail(400, 225)
        .to_rgba8();
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    );
    Some(ctx.load_texture(
        format!("clip-gallery-{}", path.display()),
        color,
        egui::TextureOptions::LINEAR,
    ))
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A token for one share upload/download (the backend answers carry it back).
pub fn next_share_token() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// `45 s`, `2:05`, `1:02:03`.
pub fn format_length(ms: u64) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        return format!("{secs} s");
    }
    if secs < 3600 {
        return format!("{}:{:02}", secs / 60, secs % 60);
    }
    format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// `8,4 MB` (the gallery's numbers; base 1024 with one decimal from a megabyte up).
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB).replace('.', ",")
    } else if b >= MB {
        format!("{:.1} MB", b / MB).replace('.', ",")
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn clip_count(n: usize) -> String {
    if n == 1 {
        "1 clipe".into()
    } else {
        format!("{n} clipes")
    }
}

/// "agora", "há 5 min", "há 3 h", "ontem" or the date (UTC, like the clip's own clock).
pub fn relative_time(ms: u64, now: u64) -> String {
    let diff = now.saturating_sub(ms);
    let mins = diff / 60_000;
    if diff < 60_000 {
        "agora".into()
    } else if mins < 60 {
        format!("há {mins} min")
    } else if diff < 86_400_000 {
        format!("há {} h", diff / 3_600_000)
    } else if diff < 172_800_000 {
        "ontem".into()
    } else {
        let (y, m, d) = civil(ms);
        format!("{d:02}/{m:02}/{y}")
    }
}

/// The UTC calendar date of a Unix time (`civil_from_days`, Howard Hinnant's algorithm).
pub fn civil(ms: u64) -> (i64, u32, u32) {
    let z = (ms / 86_400_000) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

impl crate::app::App {
    /// The local clips entry: a compact card above the "você" panel and outside the room list.
    /// The glowing "Beta" tag sits above the film-strip icon; the card shows selection and focus.
    pub(super) fn clips_entry(&mut self, ui: &mut egui::Ui) {
        let selected = self.center == crate::app::Center::Clips;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 58.0), Sense::click());
        if ui.is_rect_visible(rect) {
            let fill = if selected {
                theme::ROW_SELECTED()
            } else if resp.hovered() {
                theme::ROW_HOVER()
            } else {
                theme::CHAT()
            };
            let edge = if selected { theme::ABAJUR } else { theme::RISCO() };
            let p = ui.painter_at(rect);
            let r = CornerRadius::same(theme::radius::CARD);
            p.rect_filled(rect, r, fill);
            p.rect_stroke(rect, r, Stroke::new(stroke::HAIRLINE, edge), egui::StrokeKind::Inside);
            if resp.has_focus() {
                p.rect_stroke(rect, r, Stroke::new(stroke::FOCUS, theme::GIZ()), egui::StrokeKind::Inside);
            }
            let icon_x = rect.left() + 27.0;
            let lit = if selected || resp.hovered() { theme::GIZ() } else { theme::NEVOA_CLARA() };
            p.text(
                Pos2::new(icon_x, rect.top() + 37.0),
                Align2::CENTER_CENTER,
                ph::FILM_STRIP,
                theme::body(20.0),
                lit,
            );
            // The tag's visual rect: its halo (at most `BETA_GLOW`) stays inside the card, which
            // is this painter's clipping rect; the badge sits above the film strip.
            let tag = Rect::from_center_size(Pos2::new(icon_x, rect.top() + 16.0), ui_kit::beta_tag_size(&p));
            let wave = ui_kit::beta_wave(ui);
            ui_kit::paint_beta_tag(&p, tag, wave);
            let text_x = rect.left() + 58.0;
            p.text(
                Pos2::new(text_x, rect.center().y - 8.5),
                Align2::LEFT_CENTER,
                "Clipes",
                theme::semibold(14.5),
                theme::GIZ(),
            );
            p.text(
                Pos2::new(text_x, rect.center().y + 9.0),
                Align2::LEFT_CENTER,
                "Neste computador",
                theme::body(11.5),
                theme::NEVOA(),
            );
            let arrow = if selected || resp.hovered() { theme::GIZ() } else { theme::NEVOA() };
            p.text(
                Pos2::new(rect.right() - 13.0, rect.center().y),
                Align2::RIGHT_CENTER,
                ph::CARET_RIGHT,
                theme::body(14.0),
                arrow,
            );
        }
        resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, "Clipes"));
        let resp = resp
            .on_hover_text("Os clipes salvos neste computador (recurso em testes: Beta)")
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() && !selected {
            self.center = crate::app::Center::Clips;
            self.clips_lib.request_scan();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vox_capture::clips::ClipMeta;

    fn entry(
        name: &str,
        app: &str,
        created: u64,
        method: ClipMethod,
        favorite: bool,
        size: u64,
    ) -> LibraryEntry {
        let mut meta = ClipMeta::new(app.into(), 1920, 1080, 30, 30_000, method);
        meta.created_at_ms = created;
        meta.favorite = favorite;
        meta.title = (!name.is_empty()).then(|| name.to_string());
        LibraryEntry {
            path: PathBuf::from(format!("C:/clips/{app}-{created}.mp4")),
            thumb: None,
            meta,
            size,
        }
    }

    fn visible(entries: &[LibraryEntry], filter: Filter, sort: Sort, query: &str) -> Vec<String> {
        let ui = ClipsLibraryUi {
            entries: entries.to_vec(),
            filter,
            sort,
            query: query.into(),
            ..Default::default()
        };
        ui.visible()
            .into_iter()
            .map(|i| entries[i].name())
            .collect()
    }

    /// The tabs: everything, the automatic ones, the manual ones, the favorites.
    #[test]
    fn the_tabs_split_the_folder() {
        let e = vec![
            entry("Auto", "Jogo", 1, ClipMethod::Auto, false, 10),
            entry("", "Jogo", 2, ClipMethod::Manual, false, 10),
            entry("Fav", "Jogo", 3, ClipMethod::Auto, true, 10),
        ];
        assert_eq!(visible(&e, Filter::All, Sort::Newest, "").len(), 3);
        assert_eq!(
            visible(&e, Filter::Auto, Sort::Newest, ""),
            vec!["Fav", "Auto"]
        );
        assert_eq!(visible(&e, Filter::Manual, Sort::Newest, "").len(), 1);
        assert_eq!(
            visible(&e, Filter::Favorites, Sort::Newest, ""),
            vec!["Fav"]
        );
    }

    /// The search looks at the title and at the app, case-insensitively.
    #[test]
    fn the_search_matches_title_and_app() {
        let e = vec![
            entry("Golaço", "Futebol", 1, ClipMethod::Manual, false, 10),
            entry("", "Minecraft", 2, ClipMethod::Manual, false, 10),
        ];
        assert_eq!(
            visible(&e, Filter::All, Sort::Newest, "gola"),
            vec!["Golaço"]
        );
        assert_eq!(visible(&e, Filter::All, Sort::Newest, "MINE").len(), 1);
        assert!(visible(&e, Filter::All, Sort::Newest, "nada").is_empty());
    }

    #[test]
    fn the_orders_put_the_right_clip_first() {
        let e = vec![
            entry("Velho", "Jogo", 1_000, ClipMethod::Manual, false, 50),
            entry("Novo", "Jogo", 9_000, ClipMethod::Manual, false, 10),
        ];
        assert_eq!(visible(&e, Filter::All, Sort::Newest, "")[0], "Novo");
        assert_eq!(visible(&e, Filter::All, Sort::Oldest, "")[0], "Velho");
        assert_eq!(visible(&e, Filter::All, Sort::Largest, "")[0], "Velho");
    }

    #[test]
    fn lengths_and_sizes_read_like_the_cards() {
        assert_eq!(format_length(0), "0 s");
        assert_eq!(format_length(45_000), "45 s");
        assert_eq!(format_length(65_000), "1:05");
        assert_eq!(format_length(3_723_000), "1:02:03");
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(8_800_000), "8,4 MB");
        assert_eq!(format_size(20 * 1024 * 1024 * 1024), "20,0 GB");
        assert_eq!(clip_count(1), "1 clipe");
        assert_eq!(clip_count(3), "3 clipes");
    }

    #[test]
    fn the_dates_are_utc_dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(1_700_000_000_000), (2023, 11, 14));
        assert_eq!(relative_time(1_000, 1_000), "agora");
        assert_eq!(relative_time(0, 300_000), "há 5 min");
        assert_eq!(relative_time(0, 7_200_000), "há 2 h");
        assert_eq!(relative_time(0, 90_000_000), "ontem");
        assert_eq!(relative_time(0, 3 * 86_400_000), "01/01/1970");
    }

    /// A fresh scan drops the cards that left the folder and the textures of the deleted files.
    #[test]
    fn a_scan_cleans_selection_and_textures() {
        let mut ui = ClipsLibraryUi::default();
        let a = entry("A", "Jogo", 1, ClipMethod::Manual, false, 10);
        let b = entry("B", "Jogo", 2, ClipMethod::Manual, false, 10);
        ui.on_ev(ClipsEv::Listed {
            dir: PathBuf::from("C:/clips"),
            entries: vec![a.clone(), b.clone()],
            total: 20,
        });
        ui.select_only(&b.path);
        ui.textures.insert(b.path.clone(), None);
        ui.textures.insert(a.path.clone(), None);
        assert_eq!(ui.entries().len(), 2);
        ui.on_ev(ClipsEv::Updated {
            dir: PathBuf::from("C:/clips"),
            entries: vec![a.clone()],
            total: 10,
        });
        assert_eq!(ui.entries().len(), 1);
        assert!(ui.selected.is_empty());
        assert!(!ui.textures.contains_key(&b.path));
    }
}
