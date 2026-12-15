//! "Recognise a cell with Claude": a window with up to five photos of one cell, which Claude
//! reads together to suggest a program for it.

use super::libphoto::cover_uv;
use super::share::{prepare_photo, thumbnail, PHOTO_EXT};
use super::{dashed_rect, go_button, link, semibold, App, Tab, ACCENT, CHIP_ON, C_TEMP, DASH_ADD, FIELD, MUTED, READY_FG, TEXT, WARN, WRONG_FG};
use crate::claude::{self, CellReading};
use crate::library::{Saved, MAX_PHOTOS};
use crate::protocol::Program;
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

/// A photo tile in the window.
const TILE: Vec2 = Vec2::new(116.0, 87.0);

enum Thumb {
    Loading,
    /// The photo made ready (upright, smaller JPEG) and its thumbnail.
    Ready { tex: egui::TextureHandle, jpeg: Vec<u8> },
    Failed(String),
}

struct Photo {
    id: u64,
    path: PathBuf,
    thumb: Thumb,
}

enum Msg {
    Thumb { id: u64, r: Result<(Vec<u8>, egui::ColorImage), String> },
    Big { id: u64, image: Result<egui::ColorImage, String> },
    Read(Result<CellReading, String>),
}

/// What the window asks for; done after it is drawn.
enum Act {
    SaveKey,
    ForgetKey,
    Choose,
    Remove(usize),
    Show(usize),
    Read,
    Create,
    Close,
}

pub(super) struct Recognise {
    open: bool,
    photos: Vec<Photo>,
    /// The photo shown large, and its texture once loaded.
    big: Option<(u64, Option<egui::TextureHandle>)>,
    busy: bool,
    reading: Option<CellReading>,
    error: Option<String>,
    /// About photos that were not taken (too many, not a photo, while reading).
    note: Option<String>,
    next_id: u64,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for Recognise {
    fn default() -> Self {
        let (tx, rx) = channel();
        Recognise { open: false, photos: Vec::new(), big: None, busy: false, reading: None, error: None, note: None, next_id: 0, tx, rx }
    }
}

/// A chosen photo made ready for the window: upright, smaller, and a thumbnail of it.
fn ready(path: &Path) -> Result<(Vec<u8>, egui::ColorImage), String> {
    let jpeg = prepare_photo(path)?;
    let thumb = thumbnail(&jpeg)?;
    Ok((jpeg, thumb))
}

fn is_photo(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    PHOTO_EXT.contains(&ext.as_str())
}

fn confidence_color(c: &str) -> Color32 {
    match c.trim().to_ascii_lowercase().as_str() {
        "high" => READY_FG,
        "medium" => WARN,
        "low" => WRONG_FG,
        _ => TEXT,
    }
}

/// What Claude read, with the button that makes a program of it.
fn reading_ui(ui: &mut egui::Ui, r: &CellReading, act: &mut Vec<Act>) {
    egui::Frame::NONE.fill(FIELD).corner_radius(10.0).inner_margin(14.0).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        let title = if r.brand_model.trim().is_empty() { "Unknown cell" } else { r.brand_model.trim() };
        ui.label(RichText::new(title).font(semibold(18.0)));
        ui.add_space(6.0);
        let dash = || "—".to_string();
        let rows = [
            ("Type", if r.chemistry.trim().is_empty() { dash() } else { r.chemistry.trim().to_string() }, TEXT),
            ("Capacity", r.capacity_mah.map_or_else(dash, |c| format!("{c} mAh")), TEXT),
            ("Voltage", r.nominal_voltage.map_or_else(dash, |v| format!("{v:.2} V")), TEXT),
            ("Confidence", if r.confidence.trim().is_empty() { dash() } else { r.confidence.trim().to_string() }, confidence_color(&r.confidence)),
        ];
        egui::Grid::new("rec_reading").num_columns(2).spacing([16.0, 6.0]).min_col_width(100.0).show(ui, |ui| {
            for (k, v, c) in rows {
                ui.label(RichText::new(k).color(MUTED));
                ui.label(RichText::new(v).color(c));
                ui.end_row();
            }
        });
        if !r.notes.trim().is_empty() {
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(r.notes.trim()).color(TEXT)).wrap());
        }
        ui.add_space(10.0);
        if ui.add(go_button("Create program for this cell")).on_hover_text("Adds a program with these values to your library, with these photos").clicked() {
            act.push(Act::Create);
        }
    });
}

impl App {
    /// Opens the window (the button in the Programs tab).
    pub(super) fn rec_open(&mut self) {
        self.rec.open = true;
    }

    pub(super) fn rec_is_open(&self) -> bool {
        self.rec.open
    }

    /// Adds chosen or dropped photos (at most `MAX_PHOTOS` in all) and opens the window.
    pub(super) fn rec_add_photos(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        self.rec.open = true;
        if self.rec.busy {
            self.rec.note = Some("Wait until Claude has read the label before you add photos.".into());
            return;
        }
        let (photos, others): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(|p| is_photo(p));
        let room = MAX_PHOTOS.saturating_sub(self.rec.photos.len());
        self.rec.note = if photos.len() > room {
            Some(format!("At most {MAX_PHOTOS} photos: the others were not added."))
        } else if !others.is_empty() {
            Some("Only photos (JPEG, PNG or HEIC) can be added.".into())
        } else {
            None
        };
        for path in photos.into_iter().take(room) {
            let id = self.rec.next_id;
            self.rec.next_id += 1;
            self.rec.photos.push(Photo { id, path: path.clone(), thumb: Thumb::Loading });
            let (tx, ctx) = (self.rec.tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(Msg::Thumb { id, r: ready(&path) });
                ctx.request_repaint();
            });
            // Other photos: what Claude read before is for another set.
            self.rec.reading = None;
            self.rec.error = None;
        }
    }

    pub(super) fn rec_poll(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rec.rx.try_recv() {
            match m {
                Msg::Thumb { id, r } => {
                    if let Some(p) = self.rec.photos.iter_mut().find(|p| p.id == id) {
                        p.thumb = match r {
                            Ok((jpeg, img)) => Thumb::Ready { tex: ctx.load_texture(format!("rec-{id}"), img, egui::TextureOptions::LINEAR), jpeg },
                            Err(e) => Thumb::Failed(e),
                        };
                    }
                }
                Msg::Big { id, image } => {
                    if self.rec.big.as_ref().map_or(false, |(b, _)| *b == id) {
                        self.rec.big = image.ok().map(|img| (id, Some(ctx.load_texture(format!("rec-big-{id}"), img, egui::TextureOptions::LINEAR))));
                    }
                }
                Msg::Read(r) => {
                    self.rec.busy = false;
                    match r {
                        Ok(reading) => {
                            self.rec.reading = Some(reading);
                            self.rec.error = None;
                        }
                        Err(e) => self.rec.error = Some(e),
                    }
                }
            }
        }
    }

    /// Sends all photos to Claude in one request.
    fn rec_read(&mut self, ctx: &egui::Context) {
        let paths: Vec<PathBuf> = self.rec.photos.iter().map(|p| p.path.clone()).collect();
        if paths.is_empty() {
            return;
        }
        let key = self.api_key.clone();
        let model = self.model.trim().to_string();
        self.rec.busy = true;
        self.rec.reading = None;
        self.rec.error = None;
        self.rec.note = None;
        let (tx, ctx) = (self.rec.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Read(claude::read_cell(&paths, &key, &model)));
            ctx.request_repaint();
        });
    }

    /// A library program from what Claude read, with all photos it read (copies, same order).
    fn rec_create(&mut self, ctx: &egui::Context) {
        let Some(r) = self.rec.reading.clone() else { return };
        let prog = r.to_program(&Program::default());
        let base = if r.brand_model.trim().is_empty() { "Cell from photo".to_string() } else { r.brand_model.trim().to_string() };
        let name = self.lib.unique_name(&base);
        self.lib.programs.push(Saved { name, note: r.notes.clone(), program: prog, origin: None, photos: Vec::new() });
        let i = self.lib.programs.len() - 1;
        self.selected = Some(i);
        self.save_lib(ctx);
        let paths: Vec<PathBuf> = self.rec.photos.iter().map(|p| p.path.clone()).collect();
        self.lib_photo_add(ctx, i, paths);
        self.tab = Tab::Programs;
        self.rec.open = false;
        self.rec.big = None;
        self.say(ctx, "Program created – check the values");
    }

    /// The API key (entered once, kept in the Keychain) and the model.
    fn rec_key_ui(&mut self, ui: &mut egui::Ui, act: &mut Vec<Act>) {
        if !self.key_saved {
            ui.add(
                egui::Label::new(
                    RichText::new("Claude reads the label on photos of the cell and suggests a program for it. This needs your own Anthropic API key; it is kept in the macOS Keychain.")
                        .color(MUTED),
                )
                .wrap(),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 190.0).max(200.0);
                ui.add(egui::TextEdit::singleline(&mut self.api_key).password(true).hint_text("sk-ant-…").desired_width(w));
                if ui.add_enabled(!self.api_key.trim().is_empty(), egui::Button::new("Save key in Keychain")).clicked() {
                    act.push(Act::SaveKey);
                }
            });
            return;
        }
        egui::Grid::new("rec_key").num_columns(2).spacing([16.0, 8.0]).min_col_width(100.0).show(ui, |ui| {
            ui.label(RichText::new("API key").color(MUTED));
            ui.horizontal(|ui| {
                ui.label("Saved in the Keychain");
                if link(ui, "Forget key", MUTED).on_hover_text("Remove the key from the Keychain").clicked() {
                    act.push(Act::ForgetKey);
                }
            });
            ui.end_row();
            ui.label(RichText::new("Model").color(MUTED));
            ui.add(egui::TextEdit::singleline(&mut self.model).desired_width(260.0));
            ui.end_row();
        });
    }

    /// The drop zone with the photo tiles and "Add photos…".
    fn rec_photos_ui(&mut self, ui: &mut egui::Ui, act: &mut Vec<Act>) {
        ui.label(RichText::new("Photos").font(semibold(15.0)));
        ui.add(
            egui::Label::new(RichText::new(format!("Up to {MAX_PHOTOS} photos of the same cell. Take them from different sides when the label goes round the cell.")).color(MUTED))
                .wrap(),
        );
        ui.add_space(6.0);
        let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        let empty = self.rec.photos.is_empty();
        let h = if empty { 150.0 } else { TILE.y + 26.0 + 24.0 };
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), egui::Sense::hover());
        if hovering {
            ui.painter().rect_filled(rect, 10.0, CHIP_ON);
        }
        dashed_rect(ui.painter(), rect.shrink(0.5), 10.0, Stroke::new(1.0_f32, if hovering { ACCENT } else { DASH_ADD }));
        let busy = self.rec.busy;
        let mut zone = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(12.0)).layout(egui::Layout::top_down(egui::Align::Center)));
        if empty {
            zone.add_space(22.0);
            zone.label(RichText::new("Drop photos of the cell here").size(16.0).color(TEXT));
            zone.add_space(2.0);
            zone.label(RichText::new("or").color(MUTED));
            zone.add_space(2.0);
            if zone.add_enabled(!busy, egui::Button::new("Add photos…")).clicked() {
                act.push(Act::Choose);
            }
            return;
        }
        zone.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            for (k, p) in self.rec.photos.iter().enumerate() {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let (tile, r) = ui.allocate_exact_size(TILE, egui::Sense::click());
                    match &p.thumb {
                        Thumb::Ready { tex, .. } => {
                            egui::Image::from_texture(egui::load::SizedTexture::new(tex.id(), TILE))
                                .uv(cover_uv(tex.size_vec2(), TILE))
                                .corner_radius(8.0)
                                .paint_at(ui, tile);
                            if r.on_hover_text("Click for a larger view").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                act.push(Act::Show(k));
                            }
                        }
                        Thumb::Loading => {
                            ui.painter().rect_filled(tile, 8.0, FIELD);
                            egui::Spinner::new().paint_at(ui, egui::Rect::from_center_size(tile.center(), Vec2::splat(20.0)));
                        }
                        Thumb::Failed(e) => {
                            ui.painter().rect_filled(tile, 8.0, FIELD);
                            ui.painter().text(tile.center(), egui::Align2::CENTER_CENTER, "Cannot be read", egui::FontId::proportional(13.0), C_TEMP);
                            r.on_hover_text(e.as_str());
                        }
                    }
                    ui.add_enabled_ui(!busy, |ui| {
                        if link(ui, RichText::new("Remove").size(13.0), MUTED).clicked() {
                            act.push(Act::Remove(k));
                        }
                    });
                });
            }
            if self.rec.photos.len() < MAX_PHOTOS {
                let sense = if busy { egui::Sense::hover() } else { egui::Sense::click() };
                let (tile, r) = ui.allocate_exact_size(TILE, sense);
                dashed_rect(ui.painter(), tile.shrink(0.5), 8.0, Stroke::new(1.0_f32, DASH_ADD));
                let c = if busy { DASH_ADD } else if r.hovered() { TEXT } else { MUTED };
                ui.painter().text(tile.center(), egui::Align2::CENTER_CENTER, "+ Add photos…", egui::FontId::proportional(13.0), c);
                if !busy && r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    act.push(Act::Choose);
                }
            }
        });
    }

    /// "Read label", its progress, and why it cannot be used yet.
    fn rec_read_ui(&mut self, ui: &mut egui::Ui, act: &mut Vec<Act>) {
        let photos = &self.rec.photos;
        let loading = photos.iter().any(|p| matches!(p.thumb, Thumb::Loading));
        let failed = photos.iter().any(|p| matches!(p.thumb, Thumb::Failed(_)));
        let why = if !self.key_saved {
            Some("Save your API key first.")
        } else if photos.is_empty() {
            Some("Add a photo of the cell first.")
        } else if failed {
            Some("Remove the photo that cannot be read.")
        } else {
            None
        };
        ui.horizontal(|ui| {
            let can = why.is_none() && !loading && !self.rec.busy;
            if ui.add_enabled(can, go_button("Read label")).clicked() {
                act.push(Act::Read);
            }
            if self.rec.busy {
                ui.spinner();
                let n = photos.len();
                ui.label(if n > 1 { format!("Claude is reading the label on {n} photos…") } else { "Claude is reading the label…".to_string() });
            } else if let Some(w) = why {
                ui.label(RichText::new(w).color(MUTED));
            }
        });
        if let Some(n) = &self.rec.note {
            ui.add(egui::Label::new(RichText::new(n).color(WARN)).wrap());
        }
        if let Some(e) = &self.rec.error {
            ui.add(egui::Label::new(RichText::new(e).color(C_TEMP)).wrap());
        }
    }

    /// The window; drawn from `update` while it is open.
    pub(super) fn rec_window(&mut self, ctx: &egui::Context) {
        if !self.rec.open {
            return;
        }
        let mut open = true;
        let mut act: Vec<Act> = Vec::new();
        let max_h = (ctx.screen_rect().height() - 180.0).max(240.0);
        egui::Window::new("Recognise a cell with Claude")
            .id(egui::Id::new("recognise_window"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(640.0);
                egui::ScrollArea::vertical().id_salt("rec_scroll").max_height(max_h).show(ui, |ui| {
                    self.rec_key_ui(ui, &mut act);
                    ui.add_space(12.0);
                    self.rec_photos_ui(ui, &mut act);
                    ui.add_space(12.0);
                    self.rec_read_ui(ui, &mut act);
                    if let Some(r) = &self.rec.reading {
                        ui.add_space(8.0);
                        reading_ui(ui, r, &mut act);
                    }
                });
                ui.separator();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        act.push(Act::Close);
                    }
                });
            });
        if !open {
            act.push(Act::Close);
        }
        for a in act {
            match a {
                Act::SaveKey => match claude::save_key(&self.api_key) {
                    Ok(_) => self.key_saved = !self.api_key.trim().is_empty(),
                    Err(e) => self.rec.error = Some(format!("The key could not be saved in the Keychain: {e}")),
                },
                Act::ForgetKey => {
                    let _ = claude::save_key("");
                    self.api_key.clear();
                    self.key_saved = false;
                }
                Act::Choose => {
                    if let Some(paths) = rfd::FileDialog::new().add_filter("Photo", &PHOTO_EXT).pick_files() {
                        self.rec_add_photos(ctx, paths);
                    }
                }
                Act::Remove(k) => {
                    if k < self.rec.photos.len() && !self.rec.busy {
                        let gone = self.rec.photos.remove(k);
                        if self.rec.big.as_ref().map_or(false, |(b, _)| *b == gone.id) {
                            self.rec.big = None;
                        }
                        self.rec.reading = None;
                        self.rec.error = None;
                        self.rec.note = None;
                    }
                }
                Act::Show(k) => {
                    if let Some(Photo { id, thumb: Thumb::Ready { jpeg, .. }, .. }) = self.rec.photos.get(k) {
                        let (id, jpeg) = (*id, jpeg.clone());
                        self.rec.big = Some((id, None));
                        let (tx, ctx) = (self.rec.tx.clone(), ctx.clone());
                        std::thread::spawn(move || {
                            let image = image::load_from_memory(&jpeg).map_err(|e| e.to_string()).map(|img| {
                                let img = img.to_rgba8();
                                egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
                            });
                            let _ = tx.send(Msg::Big { id, image });
                            ctx.request_repaint();
                        });
                    }
                }
                Act::Read => self.rec_read(ctx),
                Act::Create => self.rec_create(ctx),
                Act::Close => {
                    self.rec.open = false;
                    self.rec.big = None;
                }
            }
        }
    }

    /// The large view of one of the window's photos.
    pub(super) fn rec_photo_window(&mut self, ctx: &egui::Context) {
        let Some((_, tex)) = &self.rec.big else { return };
        let mut open = true;
        egui::Window::new("Photo").id(egui::Id::new("rec_photo")).open(&mut open).collapsible(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| match tex {
            Some(tex) => {
                let avail = ctx.screen_rect().size() - Vec2::new(80.0, 140.0);
                let s = tex.size_vec2();
                let scale = (avail.x / s.x).min(avail.y / s.y).min(1.5);
                ui.image(egui::load::SizedTexture::new(tex.id(), s * scale));
            }
            None => {
                ui.add_sized(Vec2::new(200.0, 150.0), egui::Spinner::new());
            }
        });
        if !open {
            self.rec.big = None;
        }
    }
}
