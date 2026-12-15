//! The Database tab: browse the open cell database and copy programs to the library.

use super::{card, program_rows, warning_lines, App, ACCENT, C_TEMP, WARN};
use crate::celldb::{self, DbCell, DbProgram, Index, Msg};
use crate::library::{Library, Origin, Saved};
use crate::protocol::TYPE_NAMES;
use crate::safety;
use eframe::egui::{self, Color32, Pos2, RichText, Vec2};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};

enum Photo {
    Loading,
    Ready(egui::TextureHandle),
    Failed(String),
}

pub struct DbState {
    /// The index has been asked for (done once, when the tab is first shown).
    pub(super) opened: bool,
    index: Option<Index>,
    loading: bool,
    error: Option<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    filter: String,
    type_sel: Option<u8>,
    size_sel: Option<String>,
    selected: Option<String>,
    photos: HashMap<String, Photo>,
    /// Photo shown large (key).
    big: Option<String>,
    /// Program waiting for the "add to library" confirmation: (cell slug, program index).
    /// The program (cell slug, index) to add to the library after the question, and the slot
    /// to put it in as well.
    add: Option<(String, usize, Option<usize>)>,
}

impl Default for DbState {
    fn default() -> Self {
        let (tx, rx) = channel();
        DbState {
            opened: false,
            index: None,
            loading: false,
            error: None,
            tx,
            rx,
            filter: String::new(),
            type_sel: None,
            size_sel: None,
            selected: None,
            photos: HashMap::new(),
            big: None,
            add: None,
        }
    }
}

impl DbState {
    /// The cells of the index (empty until it is loaded).
    pub(super) fn cells(&self) -> &[DbCell] {
        self.index.as_ref().map_or(&[], |i| &i.cells)
    }

    pub(super) fn is_loading(&self) -> bool {
        self.loading
    }

    /// A photo that has been loaded, by key `<slug>/<photo path>`.
    pub(super) fn photo_texture(&self, key: &str) -> Option<&egui::TextureHandle> {
        match self.photos.get(key) {
            Some(Photo::Ready(t)) => Some(t),
            _ => None,
        }
    }
}

/// Edit or delete of your own submission, chosen in the detail view.
enum Own {
    EditCell,
    DeleteCell,
    EditProgram(usize),
    DeleteProgram(usize),
}

/// Whether a cell passes the text filter (every word somewhere in its details) and the type and size buttons.
fn matches(c: &DbCell, words: &[String], ty: Option<u8>, size: Option<&str>) -> bool {
    if ty.map_or(false, |t| c.batt_type != t) || size.map_or(false, |s| c.size != s) {
        return false;
    }
    let mut hay = format!(
        "{} {} {} {} {} {}",
        c.brand,
        c.model,
        c.size,
        TYPE_NAMES[c.batt_type.min(9) as usize],
        c.note,
        c.submitted_by
    );
    for p in &c.programs {
        hay.push(' ');
        hay.push_str(&p.name);
    }
    let hay = hay.to_lowercase();
    words.iter().all(|w| hay.contains(w))
}

/// A filter button in the style of the library's.
fn chip(ui: &mut egui::Ui, text: &str, on: bool) -> bool {
    let t = RichText::new(text).small().color(if on { Color32::BLACK } else { Color32::LIGHT_GRAY });
    ui.add(egui::Button::new(t).fill(if on { ACCENT } else { Color32::from_rgb(44, 47, 54) }).corner_radius(9.0)).clicked()
}

/// One cell in the list: brand and model on top, size, capacity and programs below.
fn cell_row(ui: &mut egui::Ui, c: &DbCell, selected: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), egui::Sense::click());
    let painter = ui.painter_at(rect);
    let bg = if selected {
        ACCENT.linear_multiply(0.30)
    } else if r.hovered() {
        Color32::from_rgb(36, 38, 44)
    } else {
        Color32::TRANSPARENT
    };
    painter.rect_filled(rect, 4.0, bg);
    if selected {
        painter.rect_filled(egui::Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height())), 1.5, ACCENT);
    }
    let x = rect.left() + 10.0;
    painter.text(
        Pos2::new(x, rect.top() + 4.0),
        egui::Align2::LEFT_TOP,
        format!("{} {}", c.brand, c.model),
        egui::FontId::proportional(14.0),
        Color32::WHITE,
    );
    let n = c.programs.len();
    painter.text(
        Pos2::new(x, rect.bottom() - 5.0),
        egui::Align2::LEFT_BOTTOM,
        format!("{} · {} mAh · {} program{}", c.size, c.capacity_mah, n, if n == 1 { "" } else { "s" }),
        egui::FontId::monospace(11.0),
        Color32::GRAY,
    );
    r
}

impl App {
    /// Ask for the index again (and show the saved copy at once when nothing is loaded yet).
    pub(super) fn db_refresh(&mut self, ctx: &egui::Context) {
        let db = &mut self.db;
        db.opened = true;
        if db.index.is_none() {
            db.index = celldb::load_cached();
        }
        db.loading = true;
        db.error = None;
        db.photos.retain(|_, p| !matches!(p, Photo::Failed(_)));
        celldb::spawn_index(db.tx.clone(), ctx.clone());
    }

    pub(super) fn db_poll(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.db.rx.try_recv() {
            match m {
                Msg::Index(Ok(idx)) => {
                    self.db.loading = false;
                    self.db.error = None;
                    if !self.db.selected.as_ref().map_or(false, |s| idx.cells.iter().any(|c| &c.slug == s)) {
                        self.db.selected = idx.cells.first().map(|c| c.slug.clone());
                    }
                    self.db.index = Some(idx);
                }
                Msg::Index(Err(e)) => {
                    self.db.loading = false;
                    self.db.error = Some(if self.db.index.is_some() {
                        format!("{e}. Showing the list from the last time it was fetched.")
                    } else {
                        e
                    });
                }
                Msg::Photo { key, image } => {
                    let p = match image {
                        Ok(img) => Photo::Ready(ctx.load_texture(&key, img, egui::TextureOptions::LINEAR)),
                        Err(e) => Photo::Failed(e),
                    };
                    self.db.photos.insert(key, p);
                }
            }
        }
    }

    /// The fixed notice at the top of the tab.
    pub(super) fn db_banner(&self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("dbwarn")
            .frame(egui::Frame::default().fill(Color32::from_rgb(48, 38, 22)).inner_margin(egui::Margin::symmetric(12, 6)))
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("⚠ This community database is filled by users and nobody checks it. Always compare a program with the label on the cell before you charge.")
                        .color(WARN),
                );
            });
    }

    /// Left side: search, filter buttons and the list of cells.
    pub(super) fn db_list_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("dblist").resizable(false).exact_width(300.0).show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Community database").size(17.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(!self.db.loading, egui::Button::new("⟲ Refresh").min_size(Vec2::new(80.0, 26.0))).clicked() {
                        self.db_refresh(ctx);
                    }
                    if self.db.loading {
                        ui.spinner();
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let clear_w = if self.db.filter.is_empty() { 0.0 } else { 30.0 };
                ui.add(
                    egui::TextEdit::singleline(&mut self.db.filter)
                        .hint_text("Search – e.g. eneloop, 18650")
                        .desired_width(ui.available_width() - clear_w),
                );
                if !self.db.filter.is_empty() && ui.small_button("✕").on_hover_text("Clear the search").clicked() {
                    self.db.filter.clear();
                }
            });
            let cells: &[DbCell] = self.db.index.as_ref().map_or(&[], |i| &i.cells);
            let mut types: Vec<u8> = cells.iter().map(|c| c.batt_type).collect();
            types.sort_unstable();
            types.dedup();
            let mut sizes: Vec<String> = cells.iter().map(|c| c.size.clone()).collect();
            sizes.sort_by_key(|s| celldb::SIZES.iter().position(|x| x == s).unwrap_or(usize::MAX));
            sizes.dedup();
            if types.len() > 1 {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    for t in types {
                        let on = self.db.type_sel == Some(t);
                        if chip(ui, TYPE_NAMES[t.min(9) as usize], on) {
                            self.db.type_sel = if on { None } else { Some(t) };
                        }
                    }
                });
            }
            if sizes.len() > 1 {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    for s in sizes {
                        let on = self.db.size_sel.as_deref() == Some(s.as_str());
                        if chip(ui, &s, on) {
                            self.db.size_sel = if on { None } else { Some(s) };
                        }
                    }
                });
            }
            ui.add_space(4.0);

            let words: Vec<String> = self.db.filter.split_whitespace().map(|w| w.to_lowercase()).collect();
            let mut pick: Option<String> = None;
            let list_h = (ui.available_height() - 66.0).max(120.0);
            egui::Frame::default()
                .fill(Color32::from_rgb(16, 17, 20))
                .stroke(ui.style().visuals.widgets.noninteractive.bg_stroke)
                .corner_radius(6.0)
                .inner_margin(4.0)
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(ui.available_width(), list_h));
                    egui::ScrollArea::vertical().id_salt("dblistscroll").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                        let cells: &[DbCell] = self.db.index.as_ref().map_or(&[], |i| &i.cells);
                        let mut shown = 0;
                        for c in cells {
                            if !matches(c, &words, self.db.type_sel, self.db.size_sel.as_deref()) {
                                continue;
                            }
                            shown += 1;
                            if cell_row(ui, c, self.db.selected.as_deref() == Some(c.slug.as_str())).clicked() {
                                pick = Some(c.slug.clone());
                            }
                        }
                        let msg = if cells.is_empty() {
                            Some(if self.db.loading { "Loading the community database…" } else { "No cells yet" })
                        } else if shown == 0 {
                            Some("No cell matches the search")
                        } else {
                            None
                        };
                        if let Some(m) = msg {
                            ui.add_space(8.0);
                            ui.vertical_centered(|ui| ui.label(RichText::new(m).color(Color32::GRAY)));
                        }
                    });
                });
            if pick.is_some() {
                self.db.selected = pick;
            }
            if let Some(e) = &self.db.error {
                ui.add(egui::Label::new(RichText::new(e).small().color(C_TEMP)).wrap());
            } else if let Some(i) = &self.db.index {
                let mut t = format!("{} cells", i.cells.len());
                if i.skipped > 0 {
                    t += &format!(" ({} entries could not be read)", i.skipped);
                }
                ui.label(RichText::new(t).small().color(Color32::GRAY));
            }
            if ui.small_button("Open the database on GitHub").clicked() {
                crate::firmware::open_url(&celldb::repo_web());
            }
            // GitHub sign-in: needed to share, and to edit or delete your own cells and programs.
            ui.horizontal(|ui| match self.share.login.clone() {
                Some(l) => {
                    ui.label(RichText::new(format!("Signed in as {l}")).small().color(Color32::GRAY));
                    if !crate::github::token_from_env() && ui.small_button("Sign out").clicked() {
                        self.share_sign_out();
                    }
                }
                None => {
                    if ui.small_button("Sign in to GitHub…").on_hover_text("Needed to share cells, and to edit or delete your own").clicked() {
                        self.share_sign_in_window(ctx);
                    }
                }
            });
        });
    }

    /// Right side: the chosen cell with photos, details and its programs.
    pub(super) fn db_detail(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let cell = self
            .db
            .selected
            .as_ref()
            .and_then(|s| self.db.index.as_ref().and_then(|i| i.cells.iter().find(|c| &c.slug == s)))
            .cloned();
        let Some(c) = cell else {
            let text = if self.db.loading { "Loading the community database…" } else { "Pick a cell on the left." };
            ui.label(RichText::new(text).color(Color32::GRAY));
            if let (Some(e), None) = (&self.db.error, &self.db.index) {
                ui.add_space(6.0);
                ui.colored_label(C_TEMP, e);
                ui.label(RichText::new("The list needs an internet connection the first time.").small().color(Color32::GRAY));
            }
            return;
        };
        for p in &c.photos {
            let key = format!("{}/{p}", c.slug);
            if !self.db.photos.contains_key(&key) {
                self.db.photos.insert(key, Photo::Loading);
                celldb::spawn_photo(self.db.tx.clone(), ctx.clone(), c.slug.clone(), p.clone());
            }
        }
        // Your own submissions get Edit and Delete (when signed in).
        let login = self.share.login.clone();
        let own = |by: &str| login.as_deref().map_or(false, |l| by.eq_ignore_ascii_case(l));
        let mut act: Option<Own> = None;
        egui::ScrollArea::vertical().id_salt("dbdetail").auto_shrink([false, false]).show(ui, |ui| {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} {}", c.brand, c.model)).size(20.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Report").on_hover_text("Open a new issue on GitHub about this cell (wrong data, bad photo, unsafe program)").clicked() {
                            crate::firmware::open_url(&format!(
                                "{}/issues/new?title=Report%20{}&body=Cell%3A%20{}%0A%0AWhat%20is%20wrong%3F%0A",
                                celldb::repo_web(),
                                c.slug,
                                c.slug
                            ));
                        }
                        if ui.button("View on GitHub").on_hover_text("Open this cell's folder in the community database on GitHub").clicked() {
                            crate::firmware::open_url(&format!("{}/tree/main/cells/{}", celldb::repo_web(), c.slug));
                        }
                        if own(&c.submitted_by) {
                            let others = c.programs.iter().any(|p| !own(&p.by));
                            let del = ui
                                .add_enabled(!others, egui::Button::new(RichText::new("Delete").color(C_TEMP)))
                                .on_hover_text("Take this cell out of the community database (with a pull request)")
                                .on_disabled_hover_text("Programs of others are in this cell, so it cannot be deleted");
                            if del.clicked() {
                                act = Some(Own::DeleteCell);
                            }
                            if ui.button("Edit").on_hover_text("Change the cell's details or photos").clicked() {
                                act = Some(Own::EditCell);
                            }
                        }
                    });
                });
                ui.label(
                    RichText::new(format!(
                        "{} · {} · {} mAh · shared by {}",
                        c.size,
                        TYPE_NAMES[c.batt_type.min(9) as usize],
                        c.capacity_mah,
                        c.submitted_by
                    ))
                    .color(Color32::LIGHT_GRAY),
                );
                if !c.note.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&c.note).color(Color32::GRAY)).wrap());
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for p in &c.photos {
                        let key = format!("{}/{p}", c.slug);
                        match self.db.photos.get(&key) {
                            Some(Photo::Ready(tex)) => {
                                let s = tex.size_vec2();
                                let size = Vec2::new(s.x * 120.0 / s.y.max(1.0), 120.0);
                                let img = egui::Image::from_texture(egui::load::SizedTexture::new(tex.id(), size))
                                    .corner_radius(4.0)
                                    .sense(egui::Sense::click());
                                if ui.add(img).on_hover_text("Click for a larger view").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                    self.db.big = Some(key);
                                }
                            }
                            Some(Photo::Failed(e)) => {
                                ui.label(RichText::new(format!("Photo failed: {e}")).small().color(C_TEMP));
                            }
                            _ => {
                                ui.add_sized(Vec2::new(120.0, 120.0), egui::Spinner::new());
                            }
                        }
                    }
                });
            });
            ui.add_space(8.0);
            ui.label(RichText::new(format!("Programs ({})", c.programs.len())).size(17.0).strong());
            ui.add_space(4.0);
            for (k, p) in c.programs.iter().enumerate() {
                let in_lib = in_library(&self.lib, &p.program).is_some();
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&p.name).size(15.0).strong());
                        ui.label(RichText::new(format!("by {}", p.by)).color(Color32::GRAY));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if own(&p.by) {
                                // A cell needs a program: deleting the only one deletes the cell (if it is yours).
                                let only = c.programs.len() <= 1;
                                let hint = if only {
                                    "This is the cell's only program, so the whole cell is deleted"
                                } else {
                                    "Take this program out of the community database (with a pull request)"
                                };
                                let del = ui
                                    .add_enabled(!only || own(&c.submitted_by), egui::Button::new(RichText::new("Delete").color(C_TEMP)))
                                    .on_hover_text(hint)
                                    .on_disabled_hover_text("A cell needs at least one program");
                                if del.clicked() {
                                    act = Some(Own::DeleteProgram(k));
                                }
                                if ui.button("Edit").on_hover_text("Change the name, note or settings").clicked() {
                                    act = Some(Own::EditProgram(k));
                                }
                            }
                        });
                    });
                    if !p.note.is_empty() {
                        ui.add(egui::Label::new(RichText::new(&p.note).color(Color32::GRAY)).wrap());
                    }
                    egui::Grid::new(("dbprog", &c.slug, k)).num_columns(2).spacing([16.0, 3.0]).show(ui, |ui| {
                        for (label, value) in program_rows(&p.program) {
                            ui.label(RichText::new(label).color(Color32::LIGHT_GRAY));
                            ui.label(RichText::new(value).monospace());
                            ui.end_row();
                        }
                    });
                    warning_lines(ui, &safety::check_program(&p.program, None, &self.app_settings.safety));
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let add = if in_lib {
                            egui::Button::new(RichText::new("In your library").size(15.0))
                        } else {
                            egui::Button::new(RichText::new("Add to my library").size(15.0).strong().color(Color32::BLACK)).fill(ACCENT)
                        };
                        let r = ui
                            .add_enabled(!in_lib, add.min_size(Vec2::new(170.0, 32.0)))
                            .on_hover_text("Copy this program to your library, marked unchecked until you compare it with your cell")
                            .on_disabled_hover_text("A program with exactly these settings is in your library already");
                        if r.clicked() {
                            self.db.add = Some((c.slug.clone(), k, None));
                        }
                        ui.add_space(16.0);
                        ui.label(RichText::new("Put in a slot:").size(15.0));
                        for s in 0..4 {
                            let b = egui::Button::new(RichText::new(format!("Slot {}", s + 1)).size(15.0)).min_size(Vec2::new(76.0, 32.0));
                            let hint = format!(
                                "Put this program in slot {} (and in your library). It is not sent yet: that happens with Send or Start.",
                                s + 1
                            );
                            if ui.add(b).on_hover_text(hint).clicked() {
                                self.db.add = Some((c.slug.clone(), k, Some(s)));
                            }
                        }
                    });
                });
                ui.add_space(6.0);
            }
        });
        match act {
            Some(Own::EditCell) => self.share_edit_cell(&ctx, &c),
            Some(Own::DeleteCell) => self.share_delete(&ctx, &c, None),
            Some(Own::EditProgram(k)) => self.share_edit_program(&ctx, &c, k),
            Some(Own::DeleteProgram(k)) => self.share_delete(&ctx, &c, Some(k)),
            None => {}
        }
    }

    /// The large photo and the "add to library" question; drawn from `update`.
    pub(super) fn db_windows(&mut self, ctx: &egui::Context) {
        if let Some(key) = self.db.big.clone() {
            let mut open = true;
            if let Some(Photo::Ready(tex)) = self.db.photos.get(&key) {
                let avail = ctx.screen_rect().size() - Vec2::new(80.0, 140.0);
                let s = tex.size_vec2();
                let scale = (avail.x / s.x).min(avail.y / s.y).min(1.5);
                egui::Window::new("Photo").open(&mut open).collapsible(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
                    ui.image(egui::load::SizedTexture::new(tex.id(), s * scale));
                });
            } else {
                open = false;
            }
            if !open {
                self.db.big = None;
            }
        }

        let Some((slug, k, slot)) = self.db.add.clone() else { return };
        let found = self
            .db
            .index
            .as_ref()
            .and_then(|i| i.cells.iter().find(|c| c.slug == slug))
            .and_then(|c| c.programs.get(k).map(|p| (c.clone(), p.clone())));
        let Some((c, p)) = found else {
            self.db.add = None;
            return;
        };
        let (mut go, mut cancel) = (false, false);
        let (title, ok) = match slot {
            Some(s) => (format!("Put in slot {}?", s + 1), format!("Put in slot {}", s + 1)),
            None => ("Add to my library?".to_string(), "Add to my library".to_string()),
        };
        egui::Window::new(title).id(egui::Id::new("db_add")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.label(RichText::new(format!("{} {} – {}", c.brand, c.model, p.name)).strong());
            ui.label(RichText::new(p.program.summary()).monospace());
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "⚠ This program was shared by a user and nobody has checked it. A wrong setting can damage a cell or start a fire. \
                         Compare every value with the label of your cell. It stays marked ‘from community database – unchecked’ until you mark it as checked.",
                    )
                    .size(12.5)
                    .color(WARN),
                )
                .wrap(),
            );
            warning_lines(ui, &safety::check_program(&p.program, None, &self.app_settings.safety));
            if slot.is_some() {
                ui.add(
                    egui::Label::new(
                        RichText::new("It is also added to your library. Nothing is sent to the charger yet: that happens with Send or Start.")
                            .size(12.5)
                            .color(Color32::GRAY),
                    )
                    .wrap(),
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new(ok.as_str()).color(Color32::WHITE)).fill(Color32::from_rgb(40, 150, 80))).clicked() {
                    go = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if go || cancel {
            self.db.add = None;
        }
        if !go {
            return;
        }
        if add_to_library(&mut self.lib, &c, &p).1 {
            self.save_lib(ctx);
            if slot.is_none() {
                self.say(ctx, "Added to the library – marked unchecked until you mark it as checked");
            }
        }
        if let Some(s) = slot {
            if self.put_in_slot(ctx, s, p.program.clone()) {
                self.say(ctx, format!("In slot {} now, not sent yet – compare it with the label on your cell, then press ‘Send’ or ‘Start’", s + 1));
            }
        }
    }
}

/// The library program with exactly these settings, if there is one.
fn in_library(lib: &Library, p: &crate::protocol::Program) -> Option<usize> {
    lib.programs.iter().position(|s| s.program == *p)
}

/// Puts program `p` of cell `c` in the library (from the community database, unchecked),
/// unless it is in it already. Its place in the library, and whether it was added.
fn add_to_library(lib: &mut Library, c: &DbCell, p: &DbProgram) -> (usize, bool) {
    if let Some(i) = in_library(lib, &p.program) {
        return (i, false);
    }
    let name = lib.unique_name(&format!("{} {} – {}", c.brand, c.model, p.name));
    lib.programs.push(Saved {
        name,
        note: p.note.clone(),
        program: p.program.clone(),
        origin: Some(Origin { cell: c.slug.clone(), by: p.by.clone(), checked: false }),
        photos: Vec::new(),
    });
    (lib.programs.len() - 1, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(brand: &str, size: &str, ty: u8) -> DbCell {
        DbCell {
            slug: "x".into(),
            brand: brand.into(),
            model: "Model".into(),
            size: size.into(),
            batt_type: ty,
            capacity_mah: 2000,
            note: String::new(),
            submitted_by: "someone".into(),
            photos: vec![],
            programs: vec![],
        }
    }

    #[test]
    fn filter_words_type_and_size() {
        let c = cell("Panasonic", "AA", 6);
        let w = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        assert!(matches(&c, &w("panasonic aa"), None, None));
        assert!(!matches(&c, &w("samsung"), None, None));
        assert!(matches(&c, &[], Some(6), Some("AA")));
        assert!(!matches(&c, &[], Some(0), None));
        // The size button is exact: AA does not show AAA.
        assert!(!matches(&cell("X", "AAA", 6), &[], None, Some("AA")));
    }

    #[test]
    fn a_program_is_added_to_the_library_once() {
        let c = cell("Panasonic", "AA", 6);
        let mut prog = crate::protocol::Program::default();
        prog.set_type(6);
        let p = DbProgram { file: "bob--charge.json".into(), by: "bob".into(), name: "Charge".into(), note: "n".into(), program: prog.clone() };
        let mut lib = Library { programs: vec![] };
        assert_eq!(add_to_library(&mut lib, &c, &p), (0, true));
        let s = &lib.programs[0];
        assert_eq!(s.name, "Panasonic Model – Charge");
        assert!(s.unchecked() && s.origin.as_ref().map_or(false, |o| o.cell == "x" && o.by == "bob"));
        // The same settings again (also when they are your own program): no second copy.
        assert_eq!(add_to_library(&mut lib, &c, &p), (0, false));
        lib.programs[0].origin = None;
        assert_eq!(add_to_library(&mut lib, &c, &p), (0, false));
        assert_eq!(lib.programs.len(), 1);
        // Other settings are another program.
        let mut other = p.clone();
        other.program.set_charge_current(1500);
        assert_eq!(in_library(&lib, &other.program), None);
        assert_eq!(add_to_library(&mut lib, &c, &other), (1, true));
        assert_eq!(in_library(&lib, &other.program), Some(1));
    }
}
