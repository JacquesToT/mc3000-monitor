//! The Database tab: browse the open cell database and copy programs to the library.

use super::{
    go_button, link, program_rows, search_and_filters, semibold, short_summary, truncated, value_rows, warning_lines, App, FilterEvent, ACCENT, BG, C_TEMP, FIELD, HOVER, MUTED,
    ON_ACCENT, SELECTED, SURFACE, TEXT, WARN,
};
use crate::celldb::{self, DbCell, DbProgram, Index, Msg};
use crate::library::{Library, Origin, Saved};
use crate::protocol::TYPE_NAMES;
use crate::safety;
use eframe::egui::{self, Color32, Pos2, RichText, Vec2};
use std::collections::{HashMap, HashSet};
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
    /// The saved copy was looked for (for the community badge in the program list).
    cache_tried: bool,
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
    /// Programs shown the other way than by default (the first open, the rest closed).
    toggled: HashSet<(String, usize)>,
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
            cache_tried: false,
            selected: None,
            photos: HashMap::new(),
            big: None,
            add: None,
            toggled: HashSet::new(),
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

/// One cell in the list: brand and model on top, size, capacity and programs below.
fn cell_row(ui: &mut egui::Ui, c: &DbCell, selected: bool) -> egui::Response {
    let w = ui.available_width();
    let (rect, r) = ui.allocate_exact_size(Vec2::new(w, 50.0), egui::Sense::click());
    let painter = ui.painter_at(rect);
    let bg = if selected {
        SELECTED
    } else if r.hovered() {
        HOVER
    } else {
        Color32::TRANSPARENT
    };
    painter.rect_filled(rect, 8.0, bg);
    let x = rect.left() + 12.0;
    let name = truncated(ui, &format!("{} {}", c.brand, c.model), egui::FontId::proportional(14.0), TEXT, w - 24.0);
    painter.galley(Pos2::new(x, rect.top() + 9.0), name, TEXT);
    let n = c.programs.len();
    let line = format!("{} · {} mAh · {} program{}", c.size, c.capacity_mah, n, if n == 1 { "" } else { "s" });
    let line = truncated(ui, &line, egui::FontId::proportional(12.0), MUTED, w - 24.0);
    painter.galley(Pos2::new(x, rect.top() + 29.0), line, MUTED);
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

    /// GitHub sign-in, in the top bar (drawn right to left): needed to share, and to edit or
    /// delete your own cells and programs.
    /// `show_name`: "Signed in as …" next to "Sign out" (else only in its tooltip).
    pub(super) fn db_account_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, show_name: bool) {
        match self.share.login.clone() {
            Some(l) => {
                let name = format!("Signed in as {l}");
                if !crate::github::token_from_env() {
                    let r = link(ui, RichText::new("Sign out").size(13.0), MUTED);
                    let r = if show_name { r } else { r.on_hover_text(&name) };
                    if r.clicked() {
                        self.share_sign_out();
                    }
                }
                if show_name || crate::github::token_from_env() {
                    ui.label(RichText::new(name).size(13.0).color(MUTED));
                }
            }
            None => {
                let r = link(ui, RichText::new("Sign in to GitHub…").size(13.0), ACCENT);
                if r.on_hover_text("Needed to share cells, and to edit or delete your own").clicked() {
                    self.share_sign_in_window(ctx);
                }
            }
        }
    }

    /// The width `db_account_ui` takes.
    pub(super) fn db_account_width(&self, ui: &egui::Ui, show_name: bool) -> f32 {
        let tw = |t: &str| ui.fonts(|f| f.layout_no_wrap(t.to_owned(), egui::FontId::proportional(13.0), MUTED).size().x);
        let link_w = |t: &str| tw(t) + 2.0 * ui.spacing().button_padding.x;
        match &self.share.login {
            Some(l) if crate::github::token_from_env() => tw(&format!("Signed in as {l}")),
            Some(l) if show_name => link_w("Sign out") + ui.spacing().item_spacing.x + tw(&format!("Signed in as {l}")),
            Some(_) => link_w("Sign out"),
            None => link_w("Sign in to GitHub…"),
        }
    }

    /// Left side: search, filter buttons and the list of cells.
    pub(super) fn db_list_panel(&mut self, ctx: &egui::Context) {
        let w = if ctx.screen_rect().width() < 1100.0 { 250.0 } else { 290.0 };
        egui::SidePanel::left("dblist")
            .resizable(false)
            .exact_width(w)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(BG).inner_margin(egui::Margin { left: 24, right: 16, top: 16, bottom: 16 }))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Community database").font(semibold(16.0)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Only the sign in a narrow window (the link's padding may overlap the gap).
                        let full = ui.fonts(|f| f.layout_no_wrap("⟲ Refresh".into(), egui::FontId::proportional(14.0), MUTED).size().x) + 4.0;
                        let label = if ui.available_width() >= full { "⟲ Refresh" } else { "⟲" };
                        if self.db.loading {
                            ui.spinner();
                        } else if link(ui, label, MUTED).on_hover_text("Fetch the list again").clicked() {
                            self.db_refresh(ctx);
                        }
                    });
                });
                ui.add_space(6.0);
                let cells: &[DbCell] = self.db.index.as_ref().map_or(&[], |i| &i.cells);
                let mut types: Vec<u8> = cells.iter().map(|c| c.batt_type).collect();
                let mut sizes: Vec<String> = cells.iter().map(|c| c.size.clone()).collect();
                // A filter that is on stays listed, so it can be turned off.
                types.extend(self.db.type_sel);
                sizes.extend(self.db.size_sel.clone());
                types.sort_unstable();
                types.dedup();
                sizes.sort_by_key(|s| celldb::SIZES.iter().position(|x| x == s).unwrap_or(usize::MAX));
                sizes.dedup();
                let groups: Vec<(&str, Vec<(String, bool)>)> = vec![
                    ("Size", sizes.iter().map(|s| (s.clone(), self.db.size_sel.as_deref() == Some(s.as_str()))).collect()),
                    ("Type", types.iter().map(|&t| (TYPE_NAMES[t.min(9) as usize].to_string(), self.db.type_sel == Some(t))).collect()),
                ];
                let mut open = self.app_settings.community_filters_open;
                match search_and_filters(ui, &mut self.db.filter, &["Search brand, model, size", "Search brand, model", "Search cells"], "Clear the search", &mut open, &groups) {
                    Some(FilterEvent::Toggle(0, k)) => {
                        self.db.size_sel = if groups[0].1[k].1 { None } else { Some(sizes[k].clone()) };
                    }
                    Some(FilterEvent::Toggle(_, k)) => {
                        self.db.type_sel = if groups[1].1[k].1 { None } else { Some(types[k]) };
                    }
                    Some(FilterEvent::Clear) => {
                        self.db.size_sel = None;
                        self.db.type_sel = None;
                    }
                    Some(FilterEvent::OpenChanged) => {
                        self.app_settings.community_filters_open = open;
                        self.app_settings.save();
                    }
                    None => {}
                }
                ui.add_space(8.0);

                let words: Vec<String> = self.db.filter.split_whitespace().map(|w| w.to_lowercase()).collect();
                let cells: &[DbCell] = self.db.index.as_ref().map_or(&[], |i| &i.cells);
                let total = cells.len();
                let shown = cells.iter().filter(|c| matches(c, &words, self.db.type_sel, self.db.size_sel.as_deref())).count();
                // Under the list: how many cells, the link to GitHub, and an error.
                egui::TopBottomPanel::bottom("db_bottom").show_separator_line(false).frame(egui::Frame::NONE).show_inside(ui, |ui| {
                    ui.add_space(6.0);
                    if let Some(e) = &self.db.error {
                        ui.add(egui::Label::new(RichText::new(e).size(12.0).color(C_TEMP)).wrap());
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        if let Some(i) = &self.db.index {
                            let mut t = if shown == total { format!("{total} cells") } else { format!("{shown} of {total} cells") };
                            if i.skipped > 0 {
                                t += &format!(" ({} entries could not be read)", i.skipped);
                            }
                            ui.label(RichText::new(format!("{t} · ")).size(12.0).color(MUTED));
                        }
                        ui.spacing_mut().button_padding.x = 0.0;
                        if link(ui, RichText::new("open on GitHub").size(12.0), ACCENT).on_hover_text("Open the community database on GitHub").clicked() {
                            crate::firmware::open_url(&celldb::repo_web());
                        }
                    });
                });

                let mut pick: Option<String> = None;
                egui::ScrollArea::vertical().id_salt("dblistscroll").auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for c in cells {
                        if !matches(c, &words, self.db.type_sel, self.db.size_sel.as_deref()) {
                            continue;
                        }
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
                        ui.vertical_centered(|ui| ui.label(RichText::new(m).color(MUTED)));
                    }
                });
                if pick.is_some() {
                    self.db.selected = pick;
                }
            });
    }

    /// Right side: the chosen cell with photos, details and its programs; the warning stays
    /// in view at the bottom.
    pub(super) fn db_detail(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::TopBottomPanel::bottom("db_warning")
            .show_separator_line(false)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin { top: 10, ..Default::default() }))
            .show_inside(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new("⚠ This community database is filled by users and nobody checks it. Always compare a program with the label on the cell before you charge.")
                            .size(12.0)
                            .color(WARN),
                    )
                    .wrap(),
                );
            });
        let cell = self
            .db
            .selected
            .as_ref()
            .and_then(|s| self.db.index.as_ref().and_then(|i| i.cells.iter().find(|c| &c.slug == s)))
            .cloned();
        let Some(c) = cell else {
            let text = if self.db.loading { "Loading the community database…" } else { "Pick a cell on the left." };
            ui.label(RichText::new(text).color(MUTED));
            if let (Some(e), None) = (&self.db.error, &self.db.index) {
                ui.add_space(6.0);
                ui.colored_label(C_TEMP, e);
                ui.label(RichText::new("The list needs an internet connection the first time.").small().color(MUTED));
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
        let mut toggle: Option<usize> = None;
        egui::ScrollArea::vertical().id_salt("dbdetail").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            // Title and details on the left, the links on the right.
            ui.horizontal_top(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    if link(ui, "Report", MUTED).on_hover_text("Open a new issue on GitHub about this cell (wrong data, bad photo, unsafe program)").clicked() {
                        crate::firmware::open_url(&format!(
                            "{}/issues/new?title=Report%20{}&body=Cell%3A%20{}%0A%0AWhat%20is%20wrong%3F%0A",
                            celldb::repo_web(),
                            c.slug,
                            c.slug
                        ));
                    }
                    if link(ui, "View on GitHub", MUTED).on_hover_text("Open this cell's folder in the community database on GitHub").clicked() {
                        crate::firmware::open_url(&format!("{}/tree/main/cells/{}", celldb::repo_web(), c.slug));
                    }
                    if own(&c.submitted_by) {
                        let others = c.programs.iter().any(|p| !own(&p.by));
                        let del = ui
                            .add_enabled_ui(!others, |ui| link(ui, "Delete", MUTED))
                            .inner
                            .on_hover_text("Take this cell out of the community database (with a pull request)")
                            .on_disabled_hover_text("Programs of others are in this cell, so it cannot be deleted");
                        if del.clicked() {
                            act = Some(Own::DeleteCell);
                        }
                        if link(ui, "Edit", MUTED).on_hover_text("Change the cell's details or photos").clicked() {
                            act = Some(Own::EditCell);
                        }
                    }
                    ui.add_space(16.0);
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.add(egui::Label::new(RichText::new(format!("{} {}", c.brand, c.model)).font(semibold(22.0))).wrap());
                        ui.label(
                            RichText::new(format!(
                                "{} · {} · {} mAh · shared by {}",
                                c.size,
                                TYPE_NAMES[c.batt_type.min(9) as usize],
                                c.capacity_mah,
                                c.submitted_by
                            ))
                            .color(MUTED),
                        );
                        if !c.note.is_empty() {
                            ui.add(egui::Label::new(RichText::new(&c.note).color(MUTED)).wrap());
                        }
                    });
                });
            });
            if !c.photos.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
                    for p in &c.photos {
                        let key = format!("{}/{p}", c.slug);
                        match self.db.photos.get(&key) {
                            Some(Photo::Ready(tex)) => {
                                let s = tex.size_vec2();
                                let size = Vec2::new((s.x * 150.0 / s.y.max(1.0)).min(300.0), 150.0);
                                let img = egui::Image::from_texture(egui::load::SizedTexture::new(tex.id(), size))
                                    .corner_radius(10.0)
                                    .sense(egui::Sense::click());
                                if ui.add(img).on_hover_text("Click for a larger view").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                    self.db.big = Some(key);
                                }
                            }
                            Some(Photo::Failed(e)) => {
                                ui.label(RichText::new(format!("Photo failed: {e}")).small().color(C_TEMP));
                            }
                            _ => {
                                let (r, _) = ui.allocate_exact_size(Vec2::new(200.0, 150.0), egui::Sense::hover());
                                ui.painter().rect_filled(r, 10.0, FIELD);
                                egui::Spinner::new().paint_at(ui, egui::Rect::from_center_size(r.center(), Vec2::splat(20.0)));
                            }
                        }
                    }
                });
            }
            // The programs: the first one open, the others closed until "Show settings".
            for (k, p) in c.programs.iter().enumerate() {
                let open = (k == 0) != self.db.toggled.contains(&(c.slug.clone(), k));
                let in_lib = in_library(&self.lib, &p.program).is_some();
                egui::Frame::NONE
                    .fill(SURFACE)
                    .corner_radius(12.0)
                    .inner_margin(egui::Margin::symmetric(20, if open { 18 } else { 16 }))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 14.0;
                                if c.programs.len() > 1 && link(ui, if open { "Hide settings" } else { "Show settings" }, ACCENT).clicked() {
                                    toggle = Some(k);
                                }
                                if own(&p.by) {
                                    // A cell needs a program: deleting the only one deletes the cell (if it is yours).
                                    let only = c.programs.len() <= 1;
                                    let hint = if only {
                                        "This is the cell's only program, so the whole cell is deleted"
                                    } else {
                                        "Take this program out of the community database (with a pull request)"
                                    };
                                    let del = ui
                                        .add_enabled_ui(!only || own(&c.submitted_by), |ui| link(ui, "Delete", MUTED))
                                        .inner
                                        .on_hover_text(hint)
                                        .on_disabled_hover_text("A cell needs at least one program");
                                    if del.clicked() {
                                        act = Some(Own::DeleteProgram(k));
                                    }
                                    if link(ui, "Edit", MUTED).on_hover_text("Change the name, note or settings").clicked() {
                                        act = Some(Own::EditProgram(k));
                                    }
                                }
                                ui.add_space(12.0);
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 10.0;
                                    ui.label(RichText::new(&p.name).font(semibold(16.0)));
                                    let sub = if open { format!("by {}", p.by) } else { format!("by {} · {}", p.by, short_summary(&p.program)) };
                                    ui.add(egui::Label::new(RichText::new(sub).color(MUTED)).truncate());
                                });
                            });
                        });
                        if !open {
                            return;
                        }
                        if !p.note.is_empty() {
                            ui.add(egui::Label::new(RichText::new(&p.note).color(MUTED)).wrap());
                        }
                        value_rows(ui, &program_rows(&p.program));
                        warning_lines(ui, &safety::check_program(&p.program, None, &self.app_settings.safety));
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                            ui.spacing_mut().button_padding = Vec2::new(20.0, 10.0);
                            let add = if in_lib {
                                egui::Button::new(RichText::new("In your library").color(MUTED)).fill(SELECTED)
                            } else {
                                egui::Button::new(RichText::new("Add to my library").font(semibold(14.0)).color(ON_ACCENT)).fill(ACCENT)
                            };
                            let r = ui
                                .add_enabled(!in_lib, add)
                                .on_hover_text("Copy this program to your library, marked unchecked until you compare it with your cell")
                                .on_disabled_hover_text("A program with exactly these settings is in your library already");
                            if r.clicked() {
                                self.db.add = Some((c.slug.clone(), k, None));
                            }
                            ui.add_space(16.0);
                            ui.label(RichText::new("or put in").color(MUTED));
                            ui.spacing_mut().button_padding = Vec2::new(16.0, 10.0);
                            for s in 0..4 {
                                let b = egui::Button::new(format!("Slot {}", s + 1)).fill(SELECTED);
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
            }
        });
        if let Some(k) = toggle {
            let key = (c.slug.clone(), k);
            if !self.db.toggled.remove(&key) {
                self.db.toggled.insert(key);
            }
        }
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
            ui.label(RichText::new(p.program.summary()));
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
                            .color(MUTED),
                    )
                    .wrap(),
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(go_button(ok.as_str())).clicked() {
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
        let (idx, added) = add_to_library(&mut self.lib, &c, &p);
        // The photos of the cell come along (also to a program that was in the library without any).
        if self.lib.programs.get(idx).map_or(false, |s| s.photos.is_empty()) {
            let photos: Vec<std::path::PathBuf> = c.photos.iter().filter_map(|f| celldb::cached_photo(&c.slug, f)).collect();
            self.lib_photo_add(ctx, idx, photos);
        }
        if added {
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

impl App {
    /// Who shared this program, when it is a community program: it came from the community
    /// database, or the database (as far as it is loaded) holds a program with the same settings.
    /// The saved copy of the database, for the badge in the program list before the Community
    /// tab was opened (no download).
    pub(super) fn db_cached_once(&mut self) {
        if !self.db.cache_tried {
            self.db.cache_tried = true;
            if self.db.index.is_none() {
                self.db.index = celldb::load_cached();
            }
        }
    }

    pub(super) fn community_by(&self, s: &Saved) -> Option<String> {
        if let Some(o) = &s.origin {
            return Some(o.by.clone());
        }
        let idx = self.db.index.as_ref()?;
        idx.cells.iter().flat_map(|c| &c.programs).find(|p| p.program == s.program).map(|p| p.by.clone())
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
