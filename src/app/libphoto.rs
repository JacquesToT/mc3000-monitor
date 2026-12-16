//! Photos of the cell kept with a library program: shown in the program editor, kept as
//! copies in the app's data folder (the originals are left alone).

use super::share::{prepare_photo, thumbnail, PHOTO_EXT};
use super::{Pick, PickMode, dashed_rect, App, C_TEMP, DASH_ADD, FIELD, MUTED, TEXT};
use crate::library::{self, MAX_PHOTOS};
use eframe::egui::{self, Color32, Pos2, RichText, Stroke, Vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

enum Msg {
    /// A photo read for the editor (a thumbnail) or for the large view; Err: gone or unreadable.
    Loaded { name: String, big: bool, image: Result<egui::ColorImage, String> },
    /// A chosen photo made ready and copied into the photo folder for program `idx` (named `prog`).
    Added { idx: usize, prog: String, place: Place, r: Result<String, String> },
}

/// Where a new photo goes in the program's list.
pub(super) enum Place {
    Last,
    /// In the place of this photo.
    Instead(String),
}

enum Thumb {
    Loading,
    Ready(egui::TextureHandle),
}

pub(super) struct LibPhotos {
    thumbs: HashMap<String, Thumb>,
    /// The photo shown large, and its texture once loaded.
    big: Option<(String, Option<egui::TextureHandle>)>,
    /// Photos being made ready: added ones (they take room) and replacements.
    adding: usize,
    replacing: usize,
    error: Option<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for LibPhotos {
    fn default() -> Self {
        let (tx, rx) = channel();
        LibPhotos { thumbs: HashMap::new(), big: None, adding: 0, replacing: 0, error: None, tx, rx }
    }
}

/// Reads photo `name` from the photo folder: small for the editor, whole for the large view.
fn load(name: &str, big: bool) -> Result<egui::ColorImage, String> {
    if !library::photo_name_ok(name) {
        return Err("not a photo of the app".into());
    }
    let bytes = std::fs::read(library::photo_dir().join(name)).map_err(|e| e.to_string())?;
    if !big {
        return thumbnail(&bytes);
    }
    let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?.to_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
}

/// The part of a picture of `size` that fills a tile of `tile` (cut equally at both sides).
pub(super) fn cover_uv(size: Vec2, tile: Vec2) -> egui::Rect {
    let (pic, room) = (size.x / size.y.max(1.0), tile.x / tile.y);
    if pic > room {
        let w = room / pic;
        egui::Rect::from_min_max(Pos2::new((1.0 - w) / 2.0, 0.0), Pos2::new((1.0 + w) / 2.0, 1.0))
    } else {
        let h = pic / room;
        egui::Rect::from_min_max(Pos2::new(0.0, (1.0 - h) / 2.0), Pos2::new(1.0, (1.0 + h) / 2.0))
    }
}

/// Makes a chosen photo ready (as for the database: upright, at most 1600 px, JPEG without
/// EXIF) and keeps a copy in `dir`.
fn add(path: &Path, dir: &Path) -> Result<String, String> {
    library::store_photo(dir, &prepare_photo(path)?)
}

impl App {
    fn lib_photo_load(&mut self, ctx: &egui::Context, name: &str, big: bool) {
        let (tx, ctx, name) = (self.libphoto.tx.clone(), ctx.clone(), name.to_string());
        std::thread::spawn(move || {
            let image = load(&name, big);
            let _ = tx.send(Msg::Loaded { name, big, image });
            ctx.request_repaint();
        });
    }

    /// Makes `path` ready in a thread and puts it in library program `i` at `place`.
    pub(super) fn lib_photo_spawn(&mut self, ctx: &egui::Context, i: usize, path: PathBuf, place: Place) {
        let Some(prog) = self.lib.programs.get(i).map(|s| s.name.clone()) else { return };
        match place {
            Place::Instead(_) => self.libphoto.replacing += 1,
            _ => self.libphoto.adding += 1,
        }
        self.libphoto.error = None;
        let (tx, ctx) = (self.libphoto.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = add(&path, &library::photo_dir());
            let _ = tx.send(Msg::Added { idx: i, prog, place, r });
            ctx.request_repaint();
        });
    }

    /// Adds photos to the end of library program `i`, in the order given, up to `MAX_PHOTOS`.
    pub(super) fn lib_photo_add(&mut self, ctx: &egui::Context, i: usize, paths: Vec<PathBuf>) {
        let Some(s) = self.lib.programs.get(i) else { return };
        let room = MAX_PHOTOS.saturating_sub(s.photos.len() + self.libphoto.adding);
        let paths: Vec<PathBuf> = paths.into_iter().take(room).collect();
        if paths.is_empty() {
            return;
        }
        let prog = s.name.clone();
        self.libphoto.adding += paths.len();
        self.libphoto.error = None;
        let (tx, ctx) = (self.libphoto.tx.clone(), ctx.clone());
        // One thread for all of them, so they arrive (and are added) in this order.
        std::thread::spawn(move || {
            for path in paths {
                let r = add(&path, &library::photo_dir());
                let _ = tx.send(Msg::Added { idx: i, prog: prog.clone(), place: Place::Last, r });
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn lib_photos_poll(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.libphoto.rx.try_recv() {
            match m {
                Msg::Loaded { name, big: false, image: Ok(img) } => {
                    let tex = ctx.load_texture(format!("lib-{name}"), img, egui::TextureOptions::LINEAR);
                    self.libphoto.thumbs.insert(name, Thumb::Ready(tex));
                }
                Msg::Loaded { name, big: true, image: Ok(img) } => {
                    if let Some((n, t)) = self.libphoto.big.as_mut().filter(|(n, _)| *n == name) {
                        *t = Some(ctx.load_texture(format!("lib-big-{n}"), img, egui::TextureOptions::LINEAR));
                    }
                }
                Msg::Loaded { name, image: Err(_), .. } => {
                    // Gone or unreadable: skip it and forget it, without an error.
                    self.libphoto.thumbs.remove(&name);
                    if self.libphoto.big.as_ref().map_or(false, |(n, _)| *n == name) {
                        self.libphoto.big = None;
                    }
                    self.lib.forget_photo(&library::photo_dir(), &name);
                    self.save_lib(ctx);
                }
                Msg::Added { idx, prog, place, r } => {
                    match place {
                        Place::Instead(_) => self.libphoto.replacing = self.libphoto.replacing.saturating_sub(1),
                        _ => self.libphoto.adding = self.libphoto.adding.saturating_sub(1),
                    }
                    let name = match r {
                        Ok(n) => n,
                        Err(e) => {
                            self.libphoto.error = Some(e);
                            continue;
                        }
                    };
                    // The program may have moved in the meantime; it is found by its name then.
                    let i = if self.lib.programs.get(idx).map_or(false, |s| s.name == prog) {
                        Some(idx)
                    } else {
                        self.lib.programs.iter().position(|s| s.name == prog)
                    };
                    // A replaced photo that was removed meanwhile: the new one is added instead.
                    let dir = library::photo_dir();
                    let replaced = match (&place, i) {
                        (Place::Instead(old), Some(i)) => self.lib.replace_photo(&dir, i, old, &name),
                        _ => false,
                    };
                    if !replaced {
                        match i.and_then(|i| self.lib.programs.get_mut(i)).filter(|s| s.photos.len() < MAX_PHOTOS) {
                            Some(s) => s.photos.push(name),
                            None => {
                                let _ = std::fs::remove_file(dir.join(&name));
                                continue;
                            }
                        }
                    }
                    self.save_lib(ctx);
                }
            }
        }
    }

    /// The "Photos" row of the program editor, for library program `i`: a tile per photo
    /// (Replace and Remove show on it while the pointer is on it, and in its menu) and a
    /// "+ Add" tile.
    pub(super) fn lib_photos_ui(&mut self, ui: &mut egui::Ui, i: usize) {
        let ctx = ui.ctx().clone();
        let Some(photos) = self.lib.programs.get(i).map(|s| s.photos.clone()) else { return };
        for n in &photos {
            if !self.libphoto.thumbs.contains_key(n) {
                self.libphoto.thumbs.insert(n.clone(), Thumb::Loading);
                self.lib_photo_load(&ctx, n, false);
            }
        }
        let (mut remove, mut replace, mut show, mut choose) = (None, None, None, false);
        ui.label(RichText::new("Photos").color(MUTED));
        ui.add_space(4.0);
        const TILE: Vec2 = Vec2::new(96.0, 72.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
            for (k, n) in photos.iter().enumerate() {
                let (rect, r) = ui.allocate_exact_size(TILE, egui::Sense::click());
                match self.libphoto.thumbs.get(n) {
                    Some(Thumb::Ready(tex)) => {
                        egui::Image::from_texture(egui::load::SizedTexture::new(tex.id(), TILE))
                            .uv(cover_uv(tex.size_vec2(), TILE))
                            .corner_radius(8.0)
                            .paint_at(ui, rect);
                    }
                    _ => {
                        ui.painter().rect_filled(rect, 8.0, FIELD);
                        egui::Spinner::new().paint_at(ui, egui::Rect::from_center_size(rect.center(), Vec2::splat(20.0)));
                    }
                }
                if ui.rect_contains_pointer(rect) {
                    // Replace and Remove on a dark strip at the bottom of the tile.
                    let strip = egui::Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 24.0), rect.max);
                    ui.painter().rect_filled(strip, egui::CornerRadius { nw: 0, ne: 0, sw: 8, se: 8 }, Color32::from_black_alpha(190));
                    let mut b = ui.new_child(egui::UiBuilder::new().max_rect(strip).layout(egui::Layout::left_to_right(egui::Align::Center)));
                    b.spacing_mut().item_spacing.x = 0.0;
                    b.spacing_mut().button_padding = Vec2::new(5.0, 2.0);
                    let small = |t: &str| egui::Button::new(RichText::new(t).size(11.5).color(TEXT)).frame(false);
                    if b.add(small("Replace…")).on_hover_text("Choose another photo for this place").clicked() {
                        replace = Some(k);
                    }
                    if b.add(small("Remove")).on_hover_text("Remove this photo from the program").clicked() {
                        remove = Some(k);
                    }
                }
                let r = r.on_hover_text("Click for a larger view").on_hover_cursor(egui::CursorIcon::PointingHand);
                if r.clicked() {
                    show = Some(n.clone());
                }
                r.context_menu(|ui| {
                    if ui.button("Show large").clicked() {
                        show = Some(n.clone());
                        ui.close_menu();
                    }
                    if ui.button("Replace…").clicked() {
                        replace = Some(k);
                        ui.close_menu();
                    }
                    if ui.button("Remove").clicked() {
                        remove = Some(k);
                        ui.close_menu();
                    }
                });
            }
            for _ in 0..self.libphoto.adding {
                let (rect, _) = ui.allocate_exact_size(TILE, egui::Sense::hover());
                ui.painter().rect_filled(rect, 8.0, FIELD);
                egui::Spinner::new().paint_at(ui, egui::Rect::from_center_size(rect.center(), Vec2::splat(20.0)));
            }
            let full = photos.len() + self.libphoto.adding >= MAX_PHOTOS;
            let (rect, r) = ui.allocate_exact_size(TILE, if full { egui::Sense::hover() } else { egui::Sense::click() });
            dashed_rect(ui.painter(), rect.shrink(0.5), 8.0, Stroke::new(1.0_f32, DASH_ADD));
            let c = if full { DASH_ADD } else if r.hovered() { TEXT } else { MUTED };
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "+ Add", egui::FontId::proportional(13.0), c);
            if full {
                r.on_hover_text(format!("At most {MAX_PHOTOS} photos"));
            } else if r
                .on_hover_text("A photo of the cell with its label readable. A copy is kept, made smaller and without location data.")
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                choose = true;
            }
        });
        if self.libphoto.replacing > 0 {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Preparing…").small().color(MUTED));
            });
        }
        if let Some(e) = &self.libphoto.error {
            ui.label(RichText::new(format!("The photo could not be added: {e}")).small().color(C_TEMP));
        }
        if let Some(n) = show {
            self.libphoto.big = Some((n.clone(), None));
            self.lib_photo_load(&ctx, &n, true);
        }
        if let Some(k) = remove {
            let gone = self.lib.programs[i].photos.remove(k);
            self.lib.drop_unused(&library::photo_dir(), &[gone]);
            self.save_lib(&ctx);
        }
        if let Some(old) = replace.and_then(|k| photos.get(k)) {
            let what = Pick::LibReplace { i, name: self.lib.programs[i].name.clone(), old: old.clone() };
            self.pick(&ctx, rfd::AsyncFileDialog::new().add_filter("Photo", &PHOTO_EXT), PickMode::One, what);
        }
        if choose {
            let what = Pick::LibAdd { i, name: self.lib.programs[i].name.clone() };
            self.pick(&ctx, rfd::AsyncFileDialog::new().add_filter("Photo", &PHOTO_EXT), PickMode::Many, what);
        }
    }

    /// Deletes library program `i` and the photo files that no other program uses.
    pub(super) fn lib_delete(&mut self, i: usize) {
        if i < self.lib.programs.len() {
            let gone = self.lib.programs.remove(i);
            self.lib.drop_unused(&library::photo_dir(), &gone.photos);
        }
    }

    /// The large view of a library photo; drawn from `update`.
    pub(super) fn lib_photo_window(&mut self, ctx: &egui::Context) {
        let Some((_, tex)) = &self.libphoto.big else { return };
        let mut open = true;
        egui::Window::new("Photo").id(egui::Id::new("lib_photo")).open(&mut open).collapsible(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| match tex {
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
            self.libphoto.big = None;
        }
    }
}
