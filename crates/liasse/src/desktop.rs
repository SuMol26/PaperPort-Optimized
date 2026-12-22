//! Bureau : arbre des dossiers, vignettes, liste détaillée, résultats de recherche.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use egui::{
    Align2, Color32, FontId, Frame, Key, Margin, Panel, Pos2, Rect, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, pos2, vec2,
};
use egui_phosphor::regular as ph;
use liasse_core::engine::ThumbKey;
use liasse_core::index::Hit;
use liasse_core::library::{Item, Kind, Stamp, name_of, sort_key};

use crate::app::{App, HitSort, Scope};
use crate::command::Command;
use crate::scan::{Listing, Request};
use crate::settings::{Pane, Settings, SortBy, ViewMode};
use crate::theme;
use crate::widgets::{date, file_size, menu_item, paint_document, paint_rank, rounded};

/// Éléments en cours de glissement.
pub struct Dragged(pub Vec<PathBuf>);

#[derive(Default)]
pub struct Desktop {
    pub folder: Option<PathBuf>,
    items: Vec<Item>,
    error: Option<String>,
    loaded: bool,
    /// Éléments choisis, avec leur rang : c'est l'ordre dans lequel ils seront empilés.
    selected: HashMap<PathBuf, usize>,
    anchor: Option<PathBuf>,
    pending: Vec<PathBuf>,
    expanded: HashSet<PathBuf>,
    scroll_to: Option<usize>,
    columns: usize,
    sorted: Option<(SortBy, bool)>,
    /// Rectangle tracé dans le vide : son départ, et ce qui était déjà choisi.
    marquee: Option<(Pos2, Vec<PathBuf>)>,
    /// Dossiers visités avant celui-ci.
    visited: Vec<PathBuf>,
}

impl Desktop {
    pub fn go_to(&mut self, folder: PathBuf) {
        if self.folder.as_ref() != Some(&folder) {
            self.items.clear();
            self.selected.clear();
            self.anchor = None;
            self.loaded = false;
            self.error = None;
            self.visited.extend(self.folder.take());
        }
        self.folder = Some(folder);
    }

    pub fn set_items(&mut self, listing: &Listing, settings: &Settings) {
        self.loaded = true;
        match &listing.items {
            Ok(items) => {
                self.items = items.clone();
                self.error = None;
            }
            Err(e) => {
                self.items.clear();
                self.error = Some(e.clone());
            }
        }
        self.sort(settings);
        let present: HashSet<_> = self.items.iter().map(|i| i.path.clone()).collect();
        self.selected.retain(|p, _| present.contains(p));
        self.renumber();
        if self.pending.iter().any(|p| present.contains(p)) {
            let pending = std::mem::take(&mut self.pending);
            self.selected.clear();
            self.select_more(pending.into_iter().filter(|p| present.contains(p)));
            self.scroll_to = self.items.iter().position(|i| self.selected.contains_key(&i.path));
            self.anchor = self.scroll_to.map(|i| self.items[i].path.clone());
        }
    }

    fn sort(&mut self, settings: &Settings) {
        self.sorted = Some((settings.sort, settings.descending));
        self.items.sort_by_cached_key(|i| sort_key(&i.name));
        match settings.sort {
            SortBy::Name => {}
            SortBy::Date => self.items.sort_by_key(|i| i.stamp.mtime),
            SortBy::Size => self.items.sort_by_key(|i| i.stamp.size),
            SortBy::Kind => self.items.sort_by_key(|i| (i.kind, i.path.extension().map(|e| e.to_ascii_lowercase()))),
        }
        if settings.descending {
            self.items.reverse();
        }
    }

    pub fn can_go_back(&self) -> bool {
        !self.visited.is_empty()
    }

    /// Dossier précédent, retiré de l'historique.
    pub fn go_back(&mut self) -> Option<PathBuf> {
        let folder = self.visited.pop()?;
        // `go_to` l'ajouterait sinon à l'historique.
        self.folder = None;
        Some(folder)
    }

    /// Document voisin de celui-ci dans l'ordre du bureau.
    pub fn neighbour(&self, path: &Path, forward: bool) -> Option<PathBuf> {
        let at = self.items.iter().position(|i| i.path == path)?;
        let viewable = |i: &&Item| i.kind.viewable();
        let found = if forward {
            self.items[at + 1..].iter().find(viewable)
        } else {
            self.items[..at].iter().rev().find(viewable)
        };
        found.map(|i| i.path.clone())
    }

    pub fn select_none(&mut self) {
        self.selected.clear();
    }

    pub fn select_all(&mut self) {
        self.selected = self.items.iter().enumerate().map(|(i, item)| (item.path.clone(), i + 1)).collect();
    }

    pub fn select_only(&mut self, path: PathBuf) {
        self.anchor = Some(path.clone());
        self.selected = HashMap::from([(path, 1)]);
    }

    /// Sélectionne ces éléments dès qu'ils apparaîtront dans le dossier.
    pub fn select_later(&mut self, paths: Vec<PathBuf>) {
        self.pending = paths;
    }

    pub fn selected_in_order(&self) -> Vec<PathBuf> {
        let mut ranked: Vec<_> = self.selected.iter().collect();
        ranked.sort_unstable_by_key(|(_, rank)| **rank);
        ranked.into_iter().map(|(path, _)| path.clone()).collect()
    }

    /// Ajoute à la sélection, à la suite de ce qui y est déjà.
    fn select_more(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for path in paths {
            let next = self.selected.len() + 1;
            self.selected.entry(path).or_insert(next);
        }
    }

    /// Referme les trous laissés par les éléments retirés.
    fn renumber(&mut self) {
        for (i, path) in self.selected_in_order().into_iter().enumerate() {
            self.selected.insert(path, i + 1);
        }
    }

    /// Rang à montrer sur un élément, quand il y en a plusieurs.
    fn rank(&self, path: &Path) -> Option<usize> {
        self.selected.get(path).copied().filter(|_| self.selected.len() > 1)
    }

    pub fn status(&self) -> String {
        let count = |n: usize| format!("{n} élément{}", if n > 1 { "s" } else { "" });
        let mut text = count(self.items.len());
        let size: u64 =
            self.items.iter().filter(|i| self.selected.contains_key(&i.path)).map(|i| i.stamp.size).sum();
        if !self.selected.is_empty() && size > 0 {
            text += &format!("   {} choisi{} ({})", self.selected.len(),
                if self.selected.len() > 1 { "s" } else { "" }, file_size(size));
            if self.selected.len() > 1 {
                text += "   « Combiner les objets » les réunit dans l'ordre des numéros. Ctrl + clic pour choisir cet ordre.";
            }
        }
        text
    }

    fn click(&mut self, index: usize, modifiers: egui::Modifiers) {
        let path = self.items[index].path.clone();
        if modifiers.shift {
            let from = self
                .anchor
                .as_ref()
                .and_then(|a| self.items.iter().position(|i| i.path == *a))
                .unwrap_or(index);
            let range = from.min(index)..=from.max(index);
            if !modifiers.command {
                self.selected.clear();
            }
            let paths: Vec<_> = self.items[range].iter().map(|i| i.path.clone()).collect();
            self.select_more(paths);
        } else if modifiers.command {
            if self.selected.remove(&path).is_some() {
                self.renumber();
            } else {
                self.select_more([path.clone()]);
            }
            self.anchor = Some(path);
        } else {
            self.select_only(path);
        }
    }

    /// Suit le rectangle tracé à la souris depuis le vide, et choisit ce qu'il touche.
    fn trace(&mut self, ui: &Ui, background: &egui::Response, origin: Pos2, place: impl Fn(usize) -> Rect) -> Option<Rect> {
        if background.drag_started_by(egui::PointerButton::Primary)
            && let Some(at) = ui.input(|i| i.pointer.press_origin())
        {
            let kept = if ui.input(|i| i.modifiers.command || i.modifiers.shift) { self.selected_in_order() } else { vec![] };
            self.marquee = Some((at - origin.to_vec2(), kept));
        }
        if !background.dragged() {
            self.marquee = None;
        }
        let (start, kept) = self.marquee.clone()?;
        let at = ui.ctx().pointer_interact_pos()?;
        let area = Rect::from_two_pos(start + origin.to_vec2(), at);
        self.selected.clear();
        self.select_more(kept);
        let touched: Vec<_> =
            (0..self.items.len()).filter(|&i| place(i).intersects(area)).map(|i| self.items[i].path.clone()).collect();
        self.select_more(touched);
        // Au bord, la liste défile sous le rectangle.
        let view = ui.clip_rect();
        let beyond = (view.top() + 20.0 - at.y).max(0.0) - (at.y - view.bottom() + 20.0).max(0.0);
        if beyond != 0.0 {
            ui.scroll_with_delta(vec2(0.0, beyond.clamp(-30.0, 30.0)));
            ui.ctx().request_repaint();
        }
        Some(area)
    }

    fn keyboard(&mut self, ui: &Ui, columns: usize) -> bool {
        if self.items.is_empty() || ui.ctx().egui_wants_keyboard_input() {
            return false;
        }
        let pressed = |k| ui.input(|i| i.key_pressed(k) && !i.modifiers.command && !i.modifiers.alt);
        let current = self.anchor.as_ref().and_then(|a| self.items.iter().position(|i| i.path == *a));
        let last = self.items.len() - 1;
        let target = match current {
            _ if pressed(Key::Home) => Some(0),
            _ if pressed(Key::End) => Some(last),
            None if [Key::ArrowDown, Key::ArrowRight].into_iter().any(pressed) => Some(0),
            Some(i) if pressed(Key::ArrowRight) => Some((i + 1).min(last)),
            Some(i) if pressed(Key::ArrowLeft) => Some(i.saturating_sub(1)),
            Some(i) if pressed(Key::ArrowDown) => Some((i + columns).min(last)),
            Some(i) if pressed(Key::ArrowUp) => Some(i.checked_sub(columns).unwrap_or(i)),
            _ => None,
        };
        if let Some(target) = target {
            self.select_only(self.items[target].path.clone());
            self.scroll_to = Some(target);
        }
        self.selected.len() == 1 && pressed(Key::Enter)
    }
}

/// Fait suivre le pointeur par ce qui est glissé.
fn drag(ui: &Ui, response: &egui::Response, paths: Vec<PathBuf>, name: &str) {
    let text = if paths.len() > 1 { format!("{} éléments", paths.len()) } else { name.to_owned() };
    response.dnd_set_drag_payload(Dragged(paths));
    if let Some(at) = ui.ctx().pointer_interact_pos() {
        egui::Area::new(egui::Id::unique("glisse"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .fixed_pos(at + vec2(14.0, 10.0))
            .show(ui.ctx(), |ui| Frame::popup(ui.style()).show(ui, |ui| ui.label(text)));
    }
}

const ITEM_MENU: [&[Command]; 5] = [
    &[Command::Open, Command::OpenExternal, Command::Reveal, Command::SaveAs, Command::Email],
    &[Command::Copy, Command::Cut, Command::CopyTo, Command::MoveTo],
    &[Command::Stack, Command::Unstack, Command::ToPdf, Command::ToWord, Command::ToExcel],
    &[Command::RotateLeft, Command::RotateRight],
    &[Command::Rename, Command::Properties, Command::WindowsProperties, Command::Duplicate, Command::Delete],
];

impl App {
    pub fn show_desktop(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let pane = self.settings.pane;
        if pane != Pane::None {
            let (name, width) = match pane {
                Pane::Scan => ("numerisation", 290.0),
                Pane::Pages => ("pages-choisies", 190.0),
                _ => ("dossiers", 230.0),
            };
            Panel::left(name)
                .default_size(width)
                .size_range(150.0..=460.0)
                .frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(8, 8)))
                .show(ui, |ui| match pane {
                    Pane::Scan => self.scan_pane(ui),
                    Pane::Pages => self.pages_pane(ui),
                    _ => self.folder_tree(ui),
                });
        }
        let desk = Frame::new().fill(p.desk).inner_margin(Margin::same(10));
        egui::CentralPanel::default().frame(desk).show(ui, |ui| {
            if self.desktop.sorted != Some((self.settings.sort, self.settings.descending)) {
                self.desktop.sort(&self.settings);
            }
            if !self.search.text.trim().is_empty() {
                self.search_results(ui);
                return;
            }
            self.breadcrumb(ui);
            if let Some(error) = &self.desktop.error {
                empty(ui, ph::FOLDER_DASHED, "Ce dossier n'est pas accessible", error);
            } else if self.desktop.items.is_empty() {
                if self.desktop.folder.is_none() {
                    empty(ui, ph::FOLDER_OPEN, "Aucun dossier affiché", "Ajoutez un dossier : onglet Outils, « Gestionnaire de dossiers ».");
                } else if self.desktop.loaded {
                    empty(ui, ph::FILES, "Ce dossier est vide", "Déposez ici des PDF ou des images, ou utilisez « Numériser maintenant ».");
                }
            } else {
                match self.settings.view {
                    ViewMode::Thumbnails => self.grid(ui),
                    ViewMode::Details => self.details(ui),
                }
            }
        });
    }

    fn folder_tree(&mut self, ui: &mut Ui) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let roots = self.settings.roots.clone();
            for (i, root) in roots.iter().enumerate() {
                let tint = theme::FOLDERS[root.color as usize % theme::FOLDERS.len()];
                ui.push_id(i, |ui| self.folder_row(ui, &root.path, 0, tint, Some(i)));
            }
        });
    }

    fn folder_row(&mut self, ui: &mut Ui, path: &Path, depth: usize, tint: Color32, root: Option<usize>) {
        let p = theme::palette(ui.ctx());
        let folders = self.listings.get(path).map(|l| l.folders.clone());
        if folders.is_none() && !self.desktop.expanded.contains(path) && depth < 2 {
            // Une seule demande par dossier : la réponse remplit `listings`.
            self.listings.insert(path.into(), Listing { items: Ok(vec![]), folders: vec![], colors: vec![] });
            let _ = self.scanner.requests.send(Request::Children(path.into()));
        }
        let folders = folders.unwrap_or_default();
        let expanded = self.desktop.expanded.contains(path);
        let current = self.desktop.folder.as_deref() == Some(path);

        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 31.0), if root.is_some() { Sense::click() } else { Sense::click_and_drag() });
        let dropping = response.dnd_hover_payload::<Dragged>().is_some();
        if current || dropping || response.hovered() {
            let fill = if current || dropping { p.accent_soft } else { p.raised };
            ui.painter().rect_filled(rect, rounded(4), fill);
        }
        if dropping {
            ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.5, p.accent), StrokeKind::Inside);
        }
        let x = rect.left() + 4.0 + depth as f32 * 14.0;
        let toggle = Rect::from_min_size(pos2(x, rect.top()), vec2(18.0, rect.height()));
        if !folders.is_empty() {
            let caret = if expanded { ph::CARET_DOWN } else { ph::CARET_RIGHT };
            ui.painter().text(toggle.center(), Align2::CENTER_CENTER, caret, FontId::proportional(12.0), p.muted);
            let toggle = ui.interact(toggle, response.id.with("deplier"), Sense::click());
            if toggle.clicked() && !self.desktop.expanded.remove(path) {
                self.desktop.expanded.insert(path.into());
                for child in &folders {
                    let _ = self.scanner.requests.send(Request::Children(child.clone()));
                }
            }
        }
        // Rempli de sa couleur et cerné : les teintes pâles de PaperPort restent visibles.
        let (at, icon) = (pos2(x + 28.0, rect.center().y), if current { ph::FOLDER_OPEN } else { ph::FOLDER });
        let solid = FontId::new(20.0, egui::FontFamily::Name(theme::SOLID.into()));
        ui.painter().text(at, Align2::CENTER_CENTER, icon, solid, tint);
        ui.painter().text(at, Align2::CENTER_CENTER, icon, FontId::proportional(20.0), tint.lerp_to_gamma(p.text, 0.45));
        let name = root.map_or_else(|| name_of(path), |i| self.settings.roots[i].label());
        let width = (rect.right() - x - 44.0).max(10.0);
        let galley = elided(ui, &name, 15.0, p.text, width, 1);
        ui.painter().galley(pos2(x + 42.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Dossier {name}")));

        if response.drag_started() || response.dragged() {
            drag(ui, &response, vec![path.into()], &name);
        }
        if response.clicked() {
            self.go_to(path.into());
        }
        if response.double_clicked() && !folders.is_empty() {
            self.desktop.expanded.insert(path.into());
        }
        if let Some(dragged) = response.dnd_release_payload::<Dragged>() {
            self.move_items(dragged.0.clone(), path.into());
        }
        response.context_menu(|ui| {
            if ui.button("Nouveau dossier").clicked() {
                self.dialog = Some(crate::dialog::Dialog::NewFolder { parent: path.into(), name: String::new() });
                ui.close();
            }
            ui.separator();
            if ui.button("Copier le dossier").clicked() {
                self.copy_files(vec![path.into()], false);
                ui.close();
            }
            if root.is_none() && ui.button("Couper le dossier").clicked() {
                self.copy_files(vec![path.into()], true);
                ui.close();
            }
            if ui.add_enabled(liasse_devices::shell::has_files(), egui::Button::new("Coller dans ce dossier")).clicked() {
                self.paste_files(path.into());
                ui.close();
            }
            if root.is_none() && ui.button("Supprimer le dossier").clicked() {
                self.dialog = Some(crate::dialog::Dialog::DeleteFolder { path: path.into() });
                ui.close();
            }
            ui.separator();
            if ui.button("Notes du dossier").clicked() {
                self.open_notes(path.into());
                ui.close();
            }
            let mut first = self.settings.start_folder.as_deref() == Some(path);
            if ui.checkbox(&mut first, "Ouvrir au lancement").changed() {
                self.settings.start_folder = first.then(|| path.into());
                ui.close();
            }
            if ui.button("Propriétés Windows").clicked() {
                self.windows_properties(path);
                ui.close();
            }
            ui.separator();
            match root {
                Some(index) => {
                    if ui.button("Renommer ici").on_hover_text("Le dossier du disque garde son nom.").clicked() {
                        let name = self.settings.roots[index].label();
                        self.dialog = Some(crate::dialog::Dialog::RenameRoot { path: path.into(), name });
                        ui.close();
                    }
                    ui.horizontal(|ui| {
                        for (i, tint) in theme::FOLDERS.iter().enumerate() {
                            if ui.button(RichText::new(ph::FOLDER).color(*tint)).clicked() {
                                self.settings.roots[index].color = i as u8;
                                ui.close();
                            }
                        }
                    });
                    if ui.button("Ne plus afficher").on_hover_text("Le dossier reste sur le disque.").clicked() {
                        self.remove_root(index);
                        ui.close();
                    }
                }
                None => {
                    if ui.button("Renommer").clicked() {
                        self.dialog = Some(crate::dialog::Dialog::Rename { path: path.into(), name: name_of(path) });
                        ui.close();
                    }
                }
            }
        });
        if expanded {
            let colors = self.listings.get(path).map(|l| l.colors.clone()).unwrap_or_default();
            for (i, child) in folders.iter().enumerate() {
                let own = colors.get(i).copied().flatten().map(|[r, g, b]| Color32::from_rgb(r, g, b));
                self.folder_row(ui, child, depth + 1, own.unwrap_or(tint), None);
            }
        }
    }

    fn folder_label(&self, path: &Path) -> String {
        self.settings.roots.iter().find(|r| r.path == path).map_or_else(|| name_of(path), |r| r.label())
    }

    fn breadcrumb(&mut self, ui: &mut Ui) {
        let Some(folder) = self.desktop.folder.clone() else { return };
        let root = self.settings.roots.iter().map(|r| &r.path).filter(|r| folder.starts_with(r)).max_by_key(|r| r.as_os_str().len()).cloned();
        let mut chain: Vec<PathBuf> = folder
            .ancestors()
            .take_while(|p| root.as_ref().is_some_and(|r| p.starts_with(r)))
            .map(Path::to_path_buf)
            .collect();
        chain.reverse();
        if chain.is_empty() {
            chain.push(folder);
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let last = chain.len() - 1;
            for (i, path) in chain.into_iter().enumerate() {
                if i == last {
                    ui.label(RichText::new(self.folder_label(&path)).heading());
                } else {
                    let button = egui::Button::new(RichText::new(self.folder_label(&path)).heading()).frame_when_inactive(false);
                    if ui.add(button).clicked() {
                        self.go_to(path);
                    }
                    ui.weak(ph::CARET_RIGHT);
                }
            }
        });
        ui.add_space(4.0);
    }

    fn grid(&mut self, ui: &mut Ui) {
        const LABEL: f32 = 46.0;
        const GAP: f32 = 10.0;
        let size = self.settings.thumb_size;
        let cell = vec2(size, size + LABEL);
        let width = ui.available_width() - 12.0;
        let columns = (((width + GAP) / (cell.x + GAP)) as usize).max(1);
        self.desktop.columns = columns;
        let open = self.desktop.keyboard(ui, columns);
        let rows = self.desktop.items.len().div_ceil(columns);
        let mut area = ScrollArea::vertical().id_salt(&self.desktop.folder).auto_shrink(false);
        if let Some(index) = self.desktop.scroll_to.take() {
            // Centre la ligne visée ; egui borne lui-même le défilement.
            let top = (index / columns) as f32 * (cell.y + GAP);
            area = area.vertical_scroll_offset((top - (ui.available_height() - cell.y) / 2.0).max(0.0));
        }
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        let mut last_visible = 0;
        area.show_rows(ui, cell.y, rows, |ui, range| {
            // Coin du premier élément, même quand il est défilé hors de la vue.
            let origin = ui.max_rect().min - vec2(0.0, range.start as f32 * (cell.y + GAP));
            let background = ui.interact(ui.clip_rect(), ui.scope_id().with("fond"), Sense::click_and_drag());
            if background.clicked() {
                self.desktop.select_none();
            }
            let marquee = self.desktop.trace(ui, &background, origin, |index| {
                let at = vec2((index % columns) as f32, (index / columns) as f32) * (cell + vec2(GAP, GAP));
                Rect::from_min_size(origin + at, cell)
            });
            for row in range {
                ui.horizontal(|ui| {
                    for index in row * columns..((row + 1) * columns).min(self.desktop.items.len()) {
                        let (rect, response) = ui.allocate_exact_size(cell, Sense::click_and_drag());
                        self.grid_item(ui, index, rect, &response);
                        last_visible = index;
                    }
                });
            }
            if let Some(marquee) = marquee {
                let p = theme::palette(ui.ctx());
                ui.painter().rect(marquee, 2.0, p.accent.gamma_multiply(0.15), Stroke::new(1.0, p.accent), StrokeKind::Inside);
            }
        });
        // Prépare les deux lignes suivantes pendant qu'on regarde celles-ci.
        for item in self.desktop.items.iter().skip(last_visible + 1).take(columns * 2) {
            self.thumbs.get(&thumb_key(&item.path, item.stamp));
        }
        if open {
            self.execute(&ui.ctx().clone(), Command::Open);
        }
    }

    fn grid_item(&mut self, ui: &mut Ui, index: usize, rect: Rect, response: &egui::Response) {
        let p = theme::palette(ui.ctx());
        let item = self.desktop.items[index].clone();
        let selected = self.desktop.selected.contains_key(&item.path);
        let over = response.dnd_hover_payload::<Dragged>().filter(|d| !d.0.contains(&item.path));
        let can_stack = item.kind.viewable()
            && over.as_ref().is_some_and(|d| d.0.iter().all(|p| Kind::of(p).viewable()));
        if selected || can_stack {
            ui.painter().rect_filled(rect, 6.0, p.accent_soft);
        }
        if selected || response.hovered() || can_stack {
            ui.painter().rect_stroke(rect, 6.0, Stroke::new(1.5, p.accent), StrokeKind::Inside);
        }
        let image = Rect::from_min_max(rect.min + vec2(9.0, 9.0), rect.max - vec2(9.0, 48.0));
        let thumb = self.thumbs.get(&thumb_key(&item.path, item.stamp));
        paint_document(ui.painter(), image, thumb, &item.path, selected);
        if let Some(rank) = self.desktop.rank(&item.path) {
            paint_rank(ui.painter(), rect.min + vec2(21.0, 21.0), 15.0, rank);
        }
        let galley = elided(ui, &item.name, 14.5, p.text, rect.width() - 14.0, 2);
        let at = pos2(rect.center().x - galley.size().x / 2.0, rect.bottom() - 43.0);
        ui.painter().galley(at, galley, p.text);
        if can_stack {
            let text = format!("{}  Empiler", ph::STACK);
            ui.painter().text(image.center(), Align2::CENTER_CENTER, text, FontId::proportional(16.0), p.accent);
        }
        self.item_input(ui, index, &item, response);
    }

    fn item_input(&mut self, ui: &mut Ui, index: usize, item: &Item, response: &egui::Response) {
        response.widget_info(|| {
            let selected = self.desktop.selected.contains_key(&item.path);
            egui::WidgetInfo::selected(egui::Role::Button, true, selected, &item.name)
        });
        if response.clicked() {
            self.desktop.click(index, ui.input(|i| i.modifiers));
        }
        let selected = self.desktop.selected.contains_key(&item.path);
        if (response.secondary_clicked() || response.drag_started()) && !selected {
            self.desktop.select_only(item.path.clone());
        }
        if response.double_clicked() {
            self.open(item.path.clone());
        }
        if response.drag_started() || response.dragged() {
            drag(ui, response, self.desktop.selected_in_order(), &item.name);
        }
        if let Some(dragged) = response.dnd_release_payload::<Dragged>()
            && !dragged.0.contains(&item.path)
            && item.kind.viewable()
            && dragged.0.iter().all(|p| Kind::of(p).viewable())
        {
            let mut paths = vec![item.path.clone()];
            paths.extend(dragged.0.iter().cloned());
            self.stack(paths);
        }
        let mut run = None;
        response.context_menu(|ui| {
            for (i, group) in ITEM_MENU.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                for &command in *group {
                    if menu_item(ui, command, self.enabled(command)) {
                        run = Some(command);
                    }
                }
            }
        });
        if let Some(command) = run {
            self.execute(&ui.ctx().clone(), command);
        }
    }

    fn details(&mut self, ui: &mut Ui) {
        const ROW: f32 = 36.0;
        let p = theme::palette(ui.ctx());
        let width = ui.available_width() - 12.0;
        // Largeurs : nom, type, modification, taille.
        let columns = [(width - 330.0).max(140.0), 80.0, 150.0, 100.0];
        let (header, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
        let mut x = header.left();
        let sorts = [("Nom", SortBy::Name), ("Type", SortBy::Kind), ("Modifié le", SortBy::Date), ("Taille", SortBy::Size)];
        for ((label, sort), w) in sorts.into_iter().zip(columns) {
            let rect = Rect::from_min_size(pos2(x, header.top()), vec2(w, header.height()));
            let response = ui.interact(rect, ui.make_persistent_id(label), Sense::click());
            let active = self.settings.sort == sort;
            let arrow = match (active, self.settings.descending) {
                (false, _) => "",
                (_, false) => ph::CARET_UP,
                (_, true) => ph::CARET_DOWN,
            };
            let color = if active || response.hovered() { p.text } else { p.muted };
            let text = format!("{label}  {arrow}");
            ui.painter().text(rect.left_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER, text, FontId::proportional(14.0), color);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Trier par {label}")));
            if response.clicked() {
                self.settings.descending = active && !self.settings.descending;
                self.settings.sort = sort;
            }
            x += w;
        }
        let open = self.desktop.keyboard(ui, 1);
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut area = ScrollArea::vertical().id_salt("details").auto_shrink(false);
        if let Some(index) = self.desktop.scroll_to.take() {
            area = area.vertical_scroll_offset((index as f32 * ROW - ui.available_height() / 2.0).max(0.0));
        }
        area.show_rows(ui, ROW, self.desktop.items.len(), |ui, range| {
            for index in range {
                let (rect, response) = ui.allocate_exact_size(vec2(width, ROW), Sense::click_and_drag());
                let item = self.desktop.items[index].clone();
                let selected = self.desktop.selected.contains_key(&item.path);
                if selected || response.hovered() {
                    ui.painter().rect_filled(rect, 4.0, if selected { p.accent_soft } else { p.panel });
                }
                let icon = Rect::from_min_size(rect.min + vec2(6.0, 3.0), vec2(28.0, ROW - 6.0));
                let thumb = self.thumbs.get(&thumb_key(&item.path, item.stamp));
                paint_document(ui.painter(), icon, thumb, &item.path, false);
                if let Some(rank) = self.desktop.rank(&item.path) {
                    paint_rank(ui.painter(), icon.center(), 12.0, rank);
                }
                let ext = item.path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
                let mut x = rect.left();
                let cells = [
                    (item.name.clone(), p.text, 42.0),
                    (ext, p.muted, 6.0),
                    (date(item.stamp.mtime), p.muted, 6.0),
                    (file_size(item.stamp.size), p.muted, 6.0),
                ];
                for ((text, color, pad), w) in cells.into_iter().zip(columns) {
                    let galley = elided(ui, &text, 14.5, color, w - pad - 6.0, 1);
                    ui.painter().galley(pos2(x + pad, rect.center().y - galley.size().y / 2.0), galley, color);
                    x += w;
                }
                self.item_input(ui, index, &item, &response);
            }
        });
        if open {
            self.execute(&ui.ctx().clone(), Command::Open);
        }
    }

    fn search_results(&mut self, ui: &mut Ui) {
        const ROW: f32 = 98.0;
        let p = theme::palette(ui.ctx());
        let Some(hits) = &self.search.hits else {
            ui.spinner();
            return;
        };
        let folder = self.desktop.folder.clone();
        let mut hits: Vec<Hit> = hits
            .iter()
            .filter(|h| self.search.scope != Scope::Folder || h.path.parent() == folder.as_deref())
            .cloned()
            .collect();
        if hits.is_empty() {
            empty(ui, ph::MAGNIFYING_GLASS, "Aucun document trouvé",
                "Essayez « Partout », ou un seul mot. Les pages numérisées sans texte ne sont trouvées que par leur nom.");
            return;
        }
        let n = hits.len();
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{n} document{}", if n > 1 { "s" } else { "" })).heading());
            ui.add_space(16.0);
            let label = ui.label("Ranger");
            let name = |s| match s {
                HitSort::Best => "Les plus proches d'abord",
                HitSort::Name => "Par nom",
                HitSort::Folder => "Par dossier",
                HitSort::Newest => "Les plus récents d'abord",
                HitSort::Largest => "Les plus lourds d'abord",
            };
            let list = egui::ComboBox::from_id_salt("ordre").width(200.0).selected_text(name(self.search.sort));
            list.show_ui(ui, |ui| {
                for sort in [HitSort::Best, HitSort::Name, HitSort::Folder, HitSort::Newest, HitSort::Largest] {
                    ui.selectable_value(&mut self.search.sort, sort, name(sort));
                }
            })
            .response
            .labelled_by(label.id);
        });
        match self.search.sort {
            HitSort::Best => {}
            HitSort::Name => hits.sort_by_cached_key(|h| sort_key(&name_of(&h.path))),
            HitSort::Folder => hits.sort_by_cached_key(|h| {
                (h.path.parent().map(Path::to_path_buf), sort_key(&name_of(&h.path)))
            }),
            HitSort::Newest => hits.sort_by_key(|h| std::cmp::Reverse(h.stamp.mtime)),
            HitSort::Largest => hits.sort_by_key(|h| std::cmp::Reverse(h.stamp.size)),
        }
        ui.add_space(4.0);
        ScrollArea::vertical().id_salt("resultats").auto_shrink(false).show_rows(ui, ROW, n, |ui, range| {
            for hit in &hits[range] {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width() - 12.0, ROW), Sense::click());
                let selected = self.desktop.selected.contains_key(&hit.path);
                let fill = if selected { p.accent_soft } else { p.panel };
                ui.painter().rect_filled(rect, 6.0, fill);
                if response.hovered() {
                    ui.painter().rect_stroke(rect, 6.0, Stroke::new(1.0, p.accent), StrokeKind::Inside);
                }
                let image = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(66.0, ROW - 16.0));
                let thumb = self.thumbs.get(&thumb_key(&hit.path, hit.stamp));
                paint_document(ui.painter(), image, thumb, &hit.path, false);
                let left = image.right() + 14.0;
                let width = rect.right() - left - 12.0;
                let name = name_of(&hit.path);
                let galley = elided(ui, &name, 16.0, p.text, width, 1);
                ui.painter().galley(pos2(left, rect.top() + 8.0), galley, p.text);
                let place = hit.path.parent().map(name_of).unwrap_or_default();
                let galley = elided(ui, &place, 13.5, p.muted, width, 1);
                ui.painter().galley(pos2(left, rect.top() + 30.0), galley, p.muted);
                let galley = snippet(ui, &hit.snippet, width, p);
                ui.painter().galley(pos2(left, rect.top() + 50.0), galley, p.text);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Résultat {name}")));
                if response.clicked() {
                    self.desktop.select_only(hit.path.clone());
                }
                if response.double_clicked()
                    && let Some(viewer) = self.open(hit.path.clone()) {
                        viewer.find_text(matched(&hit.snippet));
                    }
            }
        });
        if self.desktop.selected.len() == 1 && ui.input(|i| i.key_pressed(Key::Enter)) && self.dialog.is_none() {
            let path = self.desktop.selected_in_order().remove(0);
            let text = hits.iter().find(|h| h.path == path).map(|h| matched(&h.snippet));
            if let Some(text) = text
                && let Some(viewer) = self.open(path) {
                    viewer.find_text(text);
                }
        }
    }
}

/// Premier passage trouvé, tel qu'il est écrit dans le document.
fn matched(snippet: &str) -> String {
    snippet
        .split_once('\u{1}')
        .and_then(|(_, rest)| rest.split_once('\u{2}'))
        .map(|(text, _)| text.to_owned())
        .unwrap_or_default()
}

fn snippet(ui: &Ui, text: &str, width: f32, p: &theme::Palette) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping { max_width: width, max_rows: 2, ..Default::default() },
        ..Default::default()
    };
    let clean = text.replace(['\r', '\n'], " ");
    for (i, part) in clean.split(['\u{1}', '\u{2}']).enumerate() {
        let hit = i % 2 == 1;
        job.append(part, 0.0, egui::TextFormat {
            font_id: FontId::proportional(14.0),
            color: if hit { p.text } else { p.muted },
            background: if hit { p.accent_soft } else { Color32::TRANSPARENT },
            ..Default::default()
        });
    }
    ui.painter().layout_job(job)
}

fn elided(ui: &Ui, text: &str, size: f32, color: Color32, width: f32, rows: usize) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), FontId::proportional(size), color, width);
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = rows == 1;
    ui.painter().layout_job(job)
}

fn thumb_key(path: &Path, stamp: Stamp) -> ThumbKey {
    ThumbKey { path: path.into(), page: 0, stamp }
}

fn empty(ui: &mut Ui, icon: &str, title: &str, detail: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.3).max(20.0));
        let p = theme::palette(ui.ctx());
        ui.label(RichText::new(icon).size(46.0).color(p.muted));
        ui.label(RichText::new(title).heading());
        ui.label(RichText::new(detail).color(p.muted));
    });
}
