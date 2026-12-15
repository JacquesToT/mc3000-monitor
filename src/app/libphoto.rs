//! Photos of the cell kept with a library program: shown in the program editor, kept as
//! copies in the app's data folder (the originals are left alone).

use super::share::{prepare_photo, thumbnail, PHOTO_EXT};
use super::{App, C_TEMP};
use crate::library::{self, MAX_PHOTOS};
use eframe::egui::{self, Color32, RichText, Vec2};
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
enum Place {
    First,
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
    fn lib_photo_spawn(&mut self, ctx: &egui::Context, i: usize, path: PathBuf, place: Place) {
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

    /// Adds photos to library program `i` (`first`: in front), up to `MAX_PHOTOS`.
    pub(super) fn lib_photo_add(&mut self, ctx: &egui::Context, i: usize, paths: Vec<PathBuf>, first: bool) {
        let Some(s) = self.lib.programs.get(i) else { return };
        let room = MAX_PHOTOS.saturating_sub(s.photos.len() + self.libphoto.adding);
        for path in paths.into_iter().take(room) {
            self.lib_photo_spawn(ctx, i, path, if first { Place::First } else { Place::Last });
        }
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
                            Some(s) if matches!(place, Place::First) => s.photos.insert(0, name),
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

    /// The "Photos" row of the program editor, for library program `i`.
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
        ui.horizontal_top(|ui| {
            // Left, as the editor's labels: the title and the button; right: the photos.
            ui.allocate_ui_with_layout(Vec2::new(150.0, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(150.0);
                ui.label(RichText::new("Photos").color(Color32::LIGHT_GRAY));
                let full = photos.len() + self.libphoto.adding >= MAX_PHOTOS;
                if ui
                    .add_enabled(!full, egui::Button::new("Add photo…"))
                    .on_hover_text("A photo of the cell with its label readable. A copy is kept, made smaller and without location data.")
                    .on_disabled_hover_text(format!("At most {MAX_PHOTOS} photos"))
                    .clicked()
                {
                    choose = true;
                }
                if self.libphoto.adding + self.libphoto.replacing > 0 {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Preparing…").small().color(Color32::GRAY));
                    });
                }
            });
            ui.vertical(|ui| {
                if photos.is_empty() && self.libphoto.adding == 0 {
                    ui.label(RichText::new("None yet").color(Color32::GRAY));
                }
                // Fixed cells, as many on a row as fit (each with its buttons under it).
                const CELL: Vec2 = Vec2::new(88.0, 64.0);
                let gap = ui.spacing().item_spacing.x;
                let per_row = (((ui.available_width() + gap) / (CELL.x + gap)).floor() as usize).max(1);
                for (r, row) in photos.chunks(per_row).enumerate() {
                    ui.horizontal_top(|ui| {
                        for (c, n) in row.iter().enumerate() {
                            let k = r * per_row + c;
                            ui.allocate_ui_with_layout(Vec2::new(CELL.x, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.set_width(CELL.x);
                                match self.libphoto.thumbs.get(n) {
                                    Some(Thumb::Ready(tex)) => {
                                        let s = tex.size_vec2();
                                        let size = s * (CELL.x / s.x.max(1.0)).min(CELL.y / s.y.max(1.0));
                                        let img = egui::Image::from_texture(egui::load::SizedTexture::new(tex.id(), size)).corner_radius(4.0).sense(egui::Sense::click());
                                        if ui.add(img).on_hover_text("Click for a larger view").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                            show = Some(n.clone());
                                        }
                                    }
                                    _ => {
                                        ui.add_sized(CELL, egui::Spinner::new());
                                    }
                                }
                                if ui.small_button("Replace…").on_hover_text("Choose another photo for this place").clicked() {
                                    replace = Some(k);
                                }
                                if ui.small_button("Remove").on_hover_text("Remove this photo from the program").clicked() {
                                    remove = Some(k);
                                }
                            });
                        }
                    });
                    ui.add_space(4.0);
                }
            });
        });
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
            if let Some(path) = rfd::FileDialog::new().add_filter("Photo", &PHOTO_EXT).pick_file() {
                self.lib_photo_spawn(&ctx, i, path, Place::Instead(old.clone()));
            }
        }
        if choose {
            if let Some(paths) = rfd::FileDialog::new().add_filter("Photo", &PHOTO_EXT).pick_files() {
                self.lib_photo_add(&ctx, i, paths, false);
            }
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
