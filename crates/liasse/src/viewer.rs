//! Visionneuse : volet des pages, page zoomable, recherche dans le document, annotations.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};

use egui::{
    Align2, Color32, ColorImage, Context, CursorIcon, FontId, Frame, Key, Margin, Painter,
    Panel, Pos2, Rect, RichText, ScrollArea, Sense, Shape as Paint, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use egui_phosphor::regular as ph;
use liasse_core::annot::{self, Annotation, Edit, Map, Shape, Style};
use liasse_core::engine::{DocInfo, Event, OpenError, PageData, PageKey, Target, ThumbKey};
use liasse_core::forms::{Field, FieldKind, Value};
use liasse_core::geom::{self, PageGeom};
use liasse_core::index::Rules;
use liasse_core::library::{Kind, Stamp, name_of};
use liasse_core::retouch::Op;
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::command::Command;
use crate::dialog::{Dialog, TextTarget};
use crate::settings::PageLayout;
use crate::theme;
use crate::widgets::{fit, menu_item};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Tool {
    #[default]
    Hand,
    Text,
    Highlight,
    Pencil,
    Line,
    Arrow,
    Rectangle,
    TextBox,
    Note,
    Stamp,
    /// Retouche : la zone tracée est gardée, effacée, ou seule à ne pas l'être.
    Crop,
    Erase,
    Keep,
}

impl Tool {
    pub fn from_command(command: Command) -> Option<Self> {
        Some(match command {
            Command::ToolHand => Self::Hand,
            Command::ToolText => Self::Text,
            Command::ToolHighlight => Self::Highlight,
            Command::ToolPencil => Self::Pencil,
            Command::ToolLine => Self::Line,
            Command::ToolArrow => Self::Arrow,
            Command::ToolRectangle => Self::Rectangle,
            Command::ToolTextBox => Self::TextBox,
            Command::ToolNote => Self::Note,
            Command::ToolStamp => Self::Stamp,
            Command::ToolCrop => Self::Crop,
            Command::ToolErase => Self::Erase,
            Command::ToolKeep => Self::Keep,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Zoom {
    Width,
    Height,
    Page,
    /// 1.0 : taille réelle sur un écran à 96 points par pouce.
    Factor(f32),
}

enum State {
    Loading,
    Ready(DocInfo),
    Password { input: String, wrong: bool },
    Failed(String),
}

struct PageView {
    key: PageKey,
    texture: Result<TextureHandle, String>,
    data: Option<PageData>,
}

#[derive(Default)]
struct Find {
    open: bool,
    text: String,
    sent: String,
    rules: Rules,
    sent_rules: Rules,
    focus: bool,
    found: BTreeMap<usize, Vec<geom::Rect>>,
    current: usize,
    done: bool,
    /// Aller au premier résultat dès qu'il arrive.
    jump: bool,
}

/// Geste en cours sur une page. Les points sont en coordonnées affichées, de 0 à 1.
struct Gesture {
    page: usize,
    points: Vec<[f32; 2]>,
    /// Annotation déplacée, s'il y en a une, et le coin tiré pour la redimensionner.
    moving: Option<(usize, Option<[bool; 2]>)>,
}

/// Champ de formulaire en cours de saisie.
struct Typing {
    page: usize,
    index: usize,
    text: String,
    before: String,
    /// Dessiné à cette image : un champ sorti de l'écran est terminé.
    seen: bool,
}

/// Pages en cours de glissement dans le volet.
struct DraggedPages(Vec<usize>);

pub struct Viewer {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub kind: Kind,
    state: State,
    pub zoom: Zoom,
    pub current: usize,
    pub selected: BTreeSet<usize>,
    anchor: usize,
    pages: HashMap<usize, PageView>,
    pub tool: Tool,
    gesture: Option<Gesture>,
    pub selected_annotation: Option<(usize, usize)>,
    /// Annotations posées, à écrire dans le fichier.
    pub edits: Vec<(usize, Edit)>,
    /// Annotations posées, dessinées par l'interface en attendant le nouveau rendu.
    pub pending: Vec<(usize, Annotation)>,
    /// Champs remplis, montrés par l'interface en attendant le nouveau rendu.
    pub filled: Vec<(usize, usize, Value)>,
    typing: Option<Typing>,
    find: Find,
    pub hide_notes: bool,
    /// Les signets à la place des pages, dans le volet.
    pub show_marks: bool,
    /// Changement de page à la molette : quand, et s'il faut arriver en bas.
    turned: f64,
    /// Défilement du bas de la page.
    lowest: f32,
    to_bottom: bool,
    pub closing: bool,
    offset: Vec2,
    goto: Option<usize>,
    set_offset: Option<Vec2>,
    scale: f32,
    scale_since: f64,
    strip_to: Option<usize>,
}

const GAP: f32 = 14.0;
const MARGIN: f32 = 20.0;
const POINTS_TO_UI: f32 = 96.0 / 72.0;
/// Taille d'un pixel d'image, en points : une image à 150 points par pouce.
const PIXEL: f32 = 72.0 / 150.0;
const STAMP_SIZE: [f32; 2] = [130.0, 38.0];

impl Viewer {
    pub fn new(path: PathBuf, stamp: Stamp) -> Self {
        Self {
            kind: Kind::of(&path),
            path,
            stamp,
            state: State::Loading,
            zoom: Zoom::Width,
            current: 0,
            selected: BTreeSet::new(),
            anchor: 0,
            pages: HashMap::new(),
            tool: Tool::Hand,
            gesture: None,
            selected_annotation: None,
            edits: Vec::new(),
            pending: Vec::new(),
            filled: Vec::new(),
            typing: None,
            find: Find::default(),
            hide_notes: false,
            show_marks: false,
            turned: 0.0,
            lowest: 0.0,
            to_bottom: false,
            closing: false,
            offset: Vec2::ZERO,
            goto: None,
            set_offset: None,
            scale: 0.0,
            scale_since: 0.0,
            strip_to: None,
        }
    }

    pub fn ready(&self) -> bool {
        matches!(self.state, State::Ready(_))
    }

    pub fn page_count(&self) -> usize {
        match &self.state {
            State::Ready(doc) => doc.sizes.len(),
            _ => 0,
        }
    }

    /// Pages visées par une commande : la sélection du volet, sinon la page affichée.
    pub fn chosen_pages(&self) -> Vec<usize> {
        if self.selected.is_empty() { vec![self.current] } else { self.selected.iter().copied().collect() }
    }

    pub fn status(&self) -> String {
        let count = self.page_count();
        if count == 0 {
            return name_of(&self.path);
        }
        let mut text = format!(
            "{}   Page {} sur {count}   {:.0} %",
            name_of(&self.path),
            self.current + 1,
            self.scale / POINTS_TO_UI * 100.0
        );
        if self.selected.len() > 1 {
            text += &format!("   {} pages choisies", self.selected.len());
        }
        text
    }

    /// Le fichier a changé : nouveau rendu, même endroit.
    pub fn reload(&mut self, stamp: Stamp, pages_changed: bool) {
        self.stamp = stamp;
        self.selected_annotation = None;
        self.gesture = None;
        if pages_changed {
            self.pages.clear();
            self.pending.clear();
            self.filled.clear();
            self.typing = None;
            self.find.sent.clear();
        }
    }

    /// Page à montrer dès que le document sera lu.
    pub fn start_at(&mut self, page: usize) {
        self.goto = Some(page);
    }

    pub fn go_to_page(&mut self, page: usize) {
        self.goto = Some(page.min(self.page_count().saturating_sub(1)));
        self.selected.clear();
    }

    /// Page suivante ou précédente ; les deux suivantes, quand elles vont par deux.
    pub fn turn(&mut self, forward: bool, layout: PageLayout) {
        let step = if layout == PageLayout::Double { 2 } else { 1 };
        let row = self.current / step;
        let row = if forward { row + 1 } else { row.saturating_sub(1) };
        if row * step < self.page_count() {
            self.go_to_page(row * step);
            self.strip_to = Some(row * step);
        }
    }

    pub fn has_marks(&self) -> bool {
        matches!(&self.state, State::Ready(doc) if !doc.marks.is_empty())
    }

    pub fn zoom_by(&mut self, factor: f32) {
        self.zoom = Zoom::Factor((self.scale / POINTS_TO_UI * factor).clamp(0.05, 16.0));
    }

    pub fn open_find(&mut self) {
        self.find.open = true;
        self.find.focus = true;
    }

    pub fn find_text(&mut self, text: String) {
        if !text.is_empty() {
            self.find.open = true;
            self.find.text = text;
        }
    }

    /// Échap : abandonne d'abord ce qui est en cours. Rend faux s'il n'y avait rien.
    pub fn escape(&mut self) -> bool {
        if self.gesture.take().is_some() || self.selected_annotation.take().is_some() {
            return true;
        }
        if self.tool != Tool::Hand {
            self.tool = Tool::Hand;
            return true;
        }
        std::mem::take(&mut self.find.open)
    }

    pub fn receive(&mut self, ctx: &Context, event: Event) {
        match event {
            Event::Opened { path, stamp, result } if path == self.path && stamp == self.stamp => {
                self.state = match result {
                    Ok(mut doc) => {
                        if self.kind == Kind::Image {
                            for size in &mut doc.sizes {
                                *size = size.map(|v| v * PIXEL);
                            }
                        }
                        self.current = self.current.min(doc.sizes.len().saturating_sub(1));
                        let count = doc.sizes.len();
                        self.selected.retain(|&p| p < count);
                        State::Ready(doc)
                    }
                    Err(OpenError::Password) => {
                        let wrong = matches!(self.state, State::Password { .. });
                        State::Password { input: String::new(), wrong }
                    }
                    Err(OpenError::Other(e)) => State::Failed(e),
                };
            }
            Event::Page { key, image, data } if key.path == self.path && key.stamp == self.stamp => {
                let texture = image.map(|image| {
                    let size = [image.width() as usize, image.height() as usize];
                    let image = if self.kind == Kind::Pdf {
                        // Fond blanc opaque : aucune conversion d'alpha à faire.
                        ColorImage::from_rgba_premultiplied(size, &image)
                    } else {
                        ColorImage::from_rgba_unmultiplied(size, &image)
                    };
                    ctx.load_texture("page", image, TextureOptions::LINEAR)
                });
                if self.edits.is_empty() {
                    self.pending.retain(|(page, _)| *page != key.page);
                    self.filled.retain(|(page, ..)| *page != key.page);
                }
                self.pages.insert(key.page, PageView { key, texture, data });
            }
            Event::Found { path, query, page, rects } if path == self.path && query == self.find.sent => {
                self.find.found.insert(page, rects);
                if std::mem::take(&mut self.find.jump) {
                    self.goto = Some(page);
                    self.find.current = 0;
                }
            }
            Event::FindDone { path, query } if path == self.path && query == self.find.sent => {
                self.find.done = true;
            }
            _ => {}
        }
    }

    pub fn add_text(&mut self, target: TextTarget, text: String, size: f32, color: annot::Color, style: Style) {
        match target {
            TextTarget::Note { page, at } => self.add(page, Shape::Note { at, text }, color, style),
            TextTarget::Box { page, mut rect } => {
                // Le cadre s'allonge vers le bas si le texte n'y tient pas.
                let rotated = self.geom(page).is_some_and(|g| g.rotation % 180 == 90);
                if !rotated {
                    rect.y0 = rect.y0.min(rect.y1 - annot::text_box_height(&text, size, rect.width(), &style));
                }
                self.add(page, Shape::TextBox { rect, text, size }, color, style);
            }
        }
    }

    fn add(&mut self, page: usize, shape: Shape, color: annot::Color, style: Style) {
        self.add_annotation(page, Annotation { shape, color, style });
    }

    pub fn add_annotation(&mut self, page: usize, annotation: Annotation) {
        self.hide_notes = false;
        self.pending.push((page, annotation.clone()));
        self.edits.push((page, Edit::Add(annotation)));
    }

    fn geom(&self, page: usize) -> Option<PageGeom> {
        if self.kind == Kind::Image {
            let State::Ready(doc) = &self.state else { return None };
            let [x1, y1] = *doc.sizes.get(page)?;
            return Some(PageGeom { bounds: geom::Rect { x0: 0.0, y0: 0.0, x1, y1 }, rotation: 0 });
        }
        self.pages.get(&page)?.data.as_ref().map(|d| d.geom)
    }

    /// Dessine tout et rend les pages à calculer, les plus urgentes d'abord.
    pub fn show(&mut self, ui: &mut Ui, app: &mut App) -> Vec<PageKey> {
        let p = theme::palette(ui.ctx());
        let marks = self.show_marks && self.has_marks();
        if self.page_count() > 1 || marks {
            Panel::left("pages")
                .default_size(150.0)
                .size_range(100.0..=340.0)
                .frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(8, 8)))
                .show(ui, |ui| if marks { self.marks(ui) } else { self.strip(ui, app) });
        }
        if self.find.open {
            let frame = Frame::new().fill(p.panel).inner_margin(Margin::symmetric(10, 5));
            Panel::top("recherche-page").frame(frame).show(ui, |ui| self.find_bar(ui, app));
        }
        let mut wanted = Vec::new();
        egui::CentralPanel::default().frame(Frame::new().fill(p.desk)).show(ui, |ui| match &mut self.state {
            State::Ready(_) => wanted = self.canvas(ui, app),
            State::Loading => {
                ui.centered_and_justified(|ui| ui.spinner());
            }
            State::Failed(error) => {
                let error = error.clone();
                message(ui, ph::FILE_X, "Ce document ne s'ouvre pas", &error);
            }
            State::Password { input, wrong } => {
                message(ui, ph::LOCK_KEY, "Document protégé", "Saisissez son mot de passe pour le lire.");
                ui.vertical_centered(|ui| {
                    let edit = ui.add(egui::TextEdit::singleline(input).password(true).desired_width(240.0));
                    edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Mot de passe"));
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if *wrong {
                        ui.colored_label(p.error, "Ce mot de passe n'est pas le bon.");
                    }
                    if ui.button("Ouvrir").clicked() || enter {
                        app.engine.open(self.path.clone(), self.stamp, Some(input.clone()));
                    }
                });
            }
        });
        wanted
    }

    fn marks(&mut self, ui: &mut Ui) {
        let State::Ready(doc) = &self.state else { return };
        ui.label(RichText::new("Signets").strong());
        let row = ui.spacing().interact_size.y;
        // Le dernier signet passé : celui de la page affichée, ou de la partie où elle est.
        let here = doc.marks.iter().filter_map(|m| m.page).filter(|&p| p <= self.current).max();
        let mut goto = None;
        ScrollArea::vertical().id_salt("signets").auto_shrink(false).show_rows(ui, row, doc.marks.len(), |ui, range| {
            for mark in &doc.marks[range] {
                ui.horizontal(|ui| {
                    ui.add_space(mark.depth as f32 * 14.0);
                    let title = if mark.title.trim().is_empty() { "Sans titre" } else { mark.title.trim() };
                    let button = egui::Button::selectable(mark.page.is_some() && mark.page == here, title).truncate();
                    let button = ui.add_enabled(mark.page.is_some(), button);
                    let page = mark.page.map(|p| format!("{title}\nPage {}", p + 1)).unwrap_or_default();
                    if button.on_hover_text(page).clicked() {
                        goto = mark.page;
                    }
                });
            }
        });
        if let Some(page) = goto {
            self.go_to_page(page);
        }
    }

    fn strip(&mut self, ui: &mut Ui, app: &mut App) {
        let p = theme::palette(ui.ctx());
        let State::Ready(doc) = &self.state else { return };
        let count = doc.sizes.len();
        let width = ui.available_width() - 10.0;
        let row = width * 1.15 + 20.0;
        ui.spacing_mut().item_spacing.y = 6.0;
        let mut area = ScrollArea::vertical().id_salt("volet").auto_shrink(false);
        if let Some(page) = self.strip_to.take() {
            let top = page as f32 * (row + 6.0);
            area = area.vertical_scroll_offset((top - (ui.available_height() - row) / 2.0).max(0.0));
        }
        let mut dropped = None;
        area.show_rows(ui, row, count, |ui, range| {
            for page in range {
                let (rect, response) = ui.allocate_exact_size(vec2(width, row), Sense::click_and_drag());
                let selected = self.selected.contains(&page);
                if selected {
                    ui.painter().rect_filled(rect, 5.0, p.accent_soft);
                }
                let key = ThumbKey { path: self.path.clone(), page: page as u32, stamp: self.stamp };
                let State::Ready(doc) = &self.state else { return };
                let area = Rect::from_min_max(rect.min + vec2(8.0, 6.0), rect.max - vec2(8.0, 22.0));
                let sheet = fit(Vec2::from(doc.sizes[page]), area);
                ui.painter().rect_filled(sheet, 1.0, p.raised);
                if let Some(Ok(texture)) = app.thumbs.get(&key).map(|t| t.texture.as_ref()) {
                    paint_texture(ui.painter(), texture, sheet);
                }
                let current = page == self.current;
                let line = if current { Stroke::new(2.0, p.accent) } else { Stroke::new(1.0, p.line) };
                ui.painter().rect_stroke(sheet, 1.0, line, StrokeKind::Outside);
                let color = if current { p.accent } else { p.muted };
                ui.painter().text(
                    rect.center_bottom() - vec2(0.0, 10.0),
                    Align2::CENTER_CENTER,
                    (page + 1).to_string(),
                    FontId::proportional(14.0),
                    color,
                );
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Button, true, selected, format!("Page {}", page + 1))
                });
                if response.clicked() {
                    let modifiers = ui.input(|i| i.modifiers);
                    if modifiers.shift {
                        self.selected = (self.anchor.min(page)..=self.anchor.max(page)).collect();
                    } else if modifiers.command {
                        if self.selected.is_empty() {
                            self.selected.insert(self.current);
                        }
                        if !self.selected.remove(&page) {
                            self.selected.insert(page);
                        }
                        self.anchor = page;
                    } else {
                        self.selected = BTreeSet::from([page]);
                        self.anchor = page;
                        self.goto = Some(page);
                    }
                }
                if response.drag_started() && !self.selected.contains(&page) {
                    self.selected = BTreeSet::from([page]);
                }
                if self.kind == Kind::Pdf {
                    response.dnd_set_drag_payload(DraggedPages(self.selected.iter().copied().collect()));
                    if let (Some(_), Some(at)) = (response.dnd_hover_payload::<DraggedPages>(), ui.ctx().pointer_interact_pos()) {
                        let after = at.y > rect.center().y;
                        let y = if after { rect.bottom() + 3.0 } else { rect.top() - 3.0 };
                        ui.painter().hline(rect.x_range(), y, Stroke::new(3.0, p.accent));
                        if let Some(pages) = response.dnd_release_payload::<DraggedPages>() {
                            dropped = Some((pages.0.clone(), page + after as usize));
                        }
                    }
                }
            }
        });
        if let Some((pages, before)) = dropped {
            // `move_pages` cherche la visionneuse dans l'application : on l'y remet le temps de l'appel.
            self.lend(app, |app| app.move_pages(pages, before));
        }
    }

    fn lend(&mut self, app: &mut App, work: impl FnOnce(&mut App)) {
        let own = std::mem::replace(self, Viewer::new(PathBuf::new(), Stamp::default()));
        app.viewer = Some(own);
        work(app);
        if let Some(own) = app.viewer.take() {
            *self = own;
        }
    }

    fn find_bar(&mut self, ui: &mut Ui, app: &App) {
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.find.text)
                    .hint_text("Rechercher dans ce document")
                    .desired_width(260.0),
            );
            if std::mem::take(&mut self.find.focus) {
                edit.request_focus();
            }
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let back = ui.input(|i| i.modifiers.shift);
            if enter {
                edit.request_focus();
            }
            let total: usize = self.find.found.values().map(Vec::len).sum();
            let previous = ui.add_enabled(total > 0, egui::Button::new(ph::CARET_UP)).on_hover_text("Résultat précédent");
            let next = ui.add_enabled(total > 0, egui::Button::new(ph::CARET_DOWN)).on_hover_text("Résultat suivant");
            if total > 0 {
                let step = if next.clicked() || (enter && !back) {
                    1
                } else if previous.clicked() || (enter && back) {
                    total - 1
                } else {
                    0
                };
                if step > 0 {
                    self.find.current = (self.find.current + step) % total;
                    self.goto = self.hit(self.find.current).map(|(page, _)| page);
                }
                ui.label(format!("{} sur {total}{}", self.find.current + 1, if self.find.done { "" } else { "…" }));
            } else if !self.find.sent.is_empty() && self.find.done {
                ui.label("Aucun résultat");
            }
            ui.toggle_value(&mut self.find.rules.case, "Aa").on_hover_text("Respecter les majuscules");
            ui.toggle_value(&mut self.find.rules.whole, "Mot entier");
            if ui.button(ph::X).on_hover_text("Fermer").clicked() {
                self.find.open = false;
            }
        });
        if (self.find.text != self.find.sent || self.find.rules != self.find.sent_rules) && self.ready() {
            self.find.sent_rules = self.find.rules;
            self.find.sent = self.find.text.clone();
            self.find.found.clear();
            self.find.done = false;
            self.find.jump = true;
            self.find.current = 0;
            app.engine.find(self.path.clone(), self.stamp, self.find.sent.clone(), self.find.rules, self.current, self.page_count());
        }
    }

    fn hit(&self, index: usize) -> Option<(usize, geom::Rect)> {
        self.find.found.iter().flat_map(|(&page, rects)| rects.iter().map(move |r| (page, *r))).nth(index)
    }

    fn canvas(&mut self, ui: &mut Ui, app: &mut App) -> Vec<PageKey> {
        let State::Ready(doc) = &self.state else { return Vec::new() };
        let sizes: Vec<Vec2> = doc.sizes.iter().map(|&s| Vec2::from(s)).collect();
        let view = ui.available_size();
        let now = ui.input(|i| i.time);
        let layout = app.settings.page_layout;
        if layout == PageLayout::Single {
            self.turn_by_wheel(ui, now);
            self.current = self.goto.unwrap_or(self.current).min(sizes.len() - 1);
        }
        // Les pages vont par rangées : d'une ou de deux, et une seule rangée en page seule.
        let step = if layout == PageLayout::Double { 2 } else { 1 };
        let rows: Vec<Range<usize>> = match layout {
            PageLayout::Single => std::iter::once(self.current..self.current + 1).collect(),
            _ => (0..sizes.len()).step_by(step).map(|first| first..(first + step).min(sizes.len())).collect(),
        };
        let row_of = |page: usize| if layout == PageLayout::Single { 0 } else { page / step };
        let between = (step - 1) as f32 * GAP;
        let wide = |row: &Range<usize>| sizes[row.clone()].iter().map(|s| s.x).sum::<f32>();
        let tall = |row: &Range<usize>| sizes[row.clone()].iter().map(|s| s.y).fold(1.0, f32::max);
        let widest = rows.iter().map(wide).fold(1.0, f32::max);
        let shown = &rows[row_of(self.current)];

        let pinch = ui.input(|i| i.zoom_delta());
        let hovered = ui.rect_contains_pointer(ui.max_rect());
        let mut focus = view / 2.0;
        if hovered && pinch != 1.0 && self.scale > 0.0 {
            self.zoom_by(pinch);
            if let Some(at) = ui.ctx().pointer_interact_pos() {
                focus = at - ui.max_rect().min;
            }
        }
        let scale = match self.zoom {
            Zoom::Width => (view.x - 2.0 * MARGIN - 10.0 - between) / widest,
            Zoom::Height => (view.y - 2.0 * GAP) / tall(shown),
            Zoom::Page => {
                ((view.x - 2.0 * MARGIN - between) / wide(shown)).min((view.y - 2.0 * GAP) / tall(shown))
            }
            Zoom::Factor(f) => f * POINTS_TO_UI,
        }
        .max(0.02);

        let mut tops = Vec::with_capacity(rows.len());
        let mut y = GAP;
        if layout == PageLayout::Single {
            y = y.max((view.y - tall(shown) * scale) / 2.0);
        }
        for row in &rows {
            tops.push(y);
            y += tall(row) * scale + GAP;
        }
        let content = vec2((widest * scale + between + 2.0 * MARGIN).max(view.x), y);

        if self.scale != scale {
            if self.scale > 0.0 && self.goto.is_none() {
                // Garde sous le pointeur ce qui s'y trouvait.
                let ratio = scale / self.scale;
                let gaps = (row_of(self.current) as f32 + 1.0) * GAP;
                let y = (self.offset.y + focus.y - gaps) * ratio + gaps - focus.y;
                let x = (self.offset.x + focus.x) * ratio - focus.x;
                self.set_offset = Some(vec2(x, y));
            }
            self.scale = scale;
            self.scale_since = now;
        }
        if let Some(page) = self.goto.take() {
            let page = page.min(sizes.len() - 1);
            let mut top = tops[row_of(page)] - GAP;
            if std::mem::take(&mut self.to_bottom) {
                top = content.y;
            }
            if let Some((_, rect)) = self.find.open.then(|| self.hit(self.find.current)).flatten().filter(|h| h.0 == page) {
                let y = tops[row_of(page)] + rect.y0 * sizes[page].y * scale;
                if y - top > view.y * 0.7 {
                    top = y - view.y * 0.35;
                }
            }
            self.set_offset = Some(vec2(self.offset.x, top));
            self.current = page;
            // Le volet et le numéro de page sont dessinés avant la page.
            ui.ctx().request_repaint();
        }

        let mut area = ScrollArea::both().id_salt("toile").auto_shrink(false);
        if let Some(offset) = self.set_offset.take() {
            area = area.scroll_offset(offset.max(Vec2::ZERO).min((content - view).max(Vec2::ZERO)));
        }
        let mut wanted = Vec::new();
        let output = area.show_viewport(ui, |ui, viewport| {
            ui.set_min_size(content);
            let origin = ui.min_rect().min;
            let first = tops.partition_point(|&t| t < viewport.top()).saturating_sub(1);
            let last = tops.partition_point(|&t| t < viewport.bottom()).max(first + 1);
            // La page affichée est celle qui occupe le milieu de la fenêtre.
            let middle = viewport.top() + viewport.height() * 0.4;
            let row = &rows[tops.partition_point(|&t| t < middle).saturating_sub(1)];
            if !row.contains(&self.current) && self.set_offset.is_none() {
                self.current = row.start;
                self.strip_to = Some(row.start);
                ui.ctx().request_repaint();
            }
            let limit = ui.input(|i| i.max_texture_side).min(6000) as f32;
            let settled = now - self.scale_since > 0.12 || self.pages.is_empty();
            if !settled {
                ui.ctx().request_repaint_after_secs(0.13);
            }
            let mut places = Vec::new();
            for (row, &top) in rows[first..last].iter().zip(&tops[first..last]) {
                let mut x = (content.x - wide(row) * scale - (row.len() - 1) as f32 * GAP) / 2.0;
                for page in row.clone() {
                    places.push((page, vec2(x, top)));
                    x += sizes[page].x * scale + GAP;
                }
            }
            for (page, at) in places {
                let size = sizes[page] * scale;
                let rect = Rect::from_min_size(origin + at, size);
                let pixels = size * ui.ctx().pixels_per_point();
                let shrink = (limit / pixels.x.max(pixels.y)).min(1.0);
                let width = (pixels.x * shrink).round().max(1.0) as u32;
                let key = PageKey { path: self.path.clone(), stamp: self.stamp, page, width, notes: !self.hide_notes };
                self.page(ui, app, page, rect, scale);
                if settled && self.pages.get(&page).is_none_or(|v| v.key != key) {
                    wanted.push(key);
                }
            }
            // Prépare la page suivante quand il n'y a plus rien d'urgent.
            let (first, last) = (rows[first].start, rows[last - 1].end);
            if wanted.is_empty() && last < sizes.len() && settled {
                let pixels = sizes[last] * scale * ui.ctx().pixels_per_point();
                let shrink = (limit / pixels.x.max(pixels.y)).min(1.0);
                let width = (pixels.x * shrink).round().max(1.0) as u32;
                let key = PageKey { path: self.path.clone(), stamp: self.stamp, page: last, width, notes: !self.hide_notes };
                if self.pages.get(&last).is_none_or(|v| v.key != key) {
                    wanted.push(key);
                }
            }
            let near = first.saturating_sub(2)..last + 2;
            self.pages.retain(|page, _| near.contains(page));
        });
        match &mut self.typing {
            Some(typing) if !typing.seen => self.end_typing(),
            Some(typing) => typing.seen = false,
            None => {}
        }
        self.offset = output.state.clamped_offset();
        self.lowest = (output.content_size.y - output.inner_rect.height()).max(0.0);
        wanted
    }

    /// En page seule, la molette passe à la page suivante une fois arrivée au bout.
    fn turn_by_wheel(&mut self, ui: &Ui, now: f64) {
        let wheel = ui.input(|i| if i.modifiers.command { 0.0 } else { i.smooth_scroll_delta().y });
        // Un cran de molette s'étale sur plusieurs images, et ne tourne qu'une page.
        if wheel == 0.0 || now - self.turned < 0.4 || self.goto.is_some() || !ui.rect_contains_pointer(ui.max_rect()) {
            return;
        }
        let next = if wheel < 0.0 { self.current + 1 } else { self.current.wrapping_sub(1) };
        let end = if wheel < 0.0 { self.offset.y >= self.lowest - 1.0 } else { self.offset.y <= 1.0 };
        if next >= self.page_count() {
            return;
        }
        if end {
            self.to_bottom = wheel > 0.0;
            self.goto = Some(next);
            self.strip_to = Some(next);
        }
        self.turned = now;
    }

    fn page(&mut self, ui: &mut Ui, app: &mut App, page: usize, rect: Rect, scale: f32) {
        let p = theme::palette(ui.ctx());
        let painter = ui.painter().clone();
        painter.rect_filled(rect, 0.0, Color32::WHITE);
        match self.pages.get(&page).map(|v| &v.texture) {
            Some(Ok(texture)) => paint_texture(&painter, texture, rect),
            Some(Err(error)) => {
                painter.text(rect.center(), Align2::CENTER_CENTER, error, FontId::proportional(14.0), p.error);
            }
            None => {
                // La vignette, floue mais immédiate, en attendant le rendu.
                let key = ThumbKey { path: self.path.clone(), page: page as u32, stamp: self.stamp };
                if let Some(Ok(texture)) = app.thumbs.get(&key).map(|t| t.texture.as_ref()) {
                    paint_texture(&painter, texture, rect);
                }
            }
        }
        painter.rect_stroke(rect, 0.0, Stroke::new(1.0, p.line), StrokeKind::Outside);

        let on_page = |r: geom::Rect| {
            Rect::from_min_max(
                rect.lerp_inside(vec2(r.x0, r.y0)),
                rect.lerp_inside(vec2(r.x1, r.y1)),
            )
        };
        if self.find.open {
            let active = self.hit(self.find.current).filter(|h| h.0 == page).map(|h| h.1);
            for &hit in self.find.found.get(&page).into_iter().flatten() {
                let color = if active == Some(hit) {
                    Color32::from_rgba_unmultiplied(0xF0, 0x8A, 0x00, 120)
                } else {
                    Color32::from_rgba_unmultiplied(0xFF, 0xD5, 0x00, 90)
                };
                painter.rect_filled(on_page(hit).expand(1.5), 2.0, color);
            }
        }
        if let Some(geom) = self.geom(page) {
            for (_, annotation) in self.pending.iter().filter(|(n, _)| *n == page) {
                paint_annotation(&painter, annotation, &geom, rect, scale);
            }
            self.annotate(ui, app, page, rect, scale, geom);
            if self.tool == Tool::Hand {
                self.fields(ui, page, rect, scale, geom);
            }
        } else {
            let response = ui.interact(rect, ui.scope_id().with(("page", page)), Sense::drag());
            self.pan(ui, &response);
        }
    }

    fn fill(&mut self, page: usize, index: usize, value: Value) {
        self.filled.retain(|(p, i, _)| (*p, *i) != (page, index));
        self.filled.push((page, index, value.clone()));
        self.edits.push((page, Edit::Fill { index, value }));
    }

    /// Garde ce qui a été écrit dans le champ en cours.
    pub fn end_typing(&mut self) {
        if let Some(typing) = self.typing.take().filter(|t| t.text != t.before) {
            self.fill(typing.page, typing.index, Value::Text(typing.text));
        }
    }

    /// Champs d'un formulaire : teintés, et remplis sur place.
    fn fields(&mut self, ui: &mut Ui, page: usize, rect: Rect, scale: f32, geom: PageGeom) {
        let State::Ready(doc) = &self.state else { return };
        let fields: Vec<Field> = doc.fields.iter().filter(|f| f.page == page && !f.locked).cloned().collect();
        let ink = Color32::from_rgb(0x10, 0x20, 0x60);
        for mut field in fields {
            let r = geom.rect_to_view(field.rect);
            let area = Rect::from_min_max(rect.lerp_inside(vec2(r.x0, r.y0)), rect.lerp_inside(vec2(r.x1, r.y1)));
            let id = ui.scope_id().with(("champ", page, field.index));
            let waiting = self.filled.iter().find(|(p, i, _)| (*p, *i) == (page, field.index)).map(|(.., v)| v.clone());
            match &waiting {
                Some(Value::Text(text)) => field.value.clone_from(text),
                Some(Value::On(on)) => field.on = *on,
                None => {}
            }
            let lines = matches!(field.kind, FieldKind::Text { lines: true, .. });
            let size = if lines { 12.0 * scale } else { (area.height() * 0.62).min(16.0 * scale) }.max(8.0);

            if let Some(typing) = self.typing.as_mut().filter(|t| (t.page, t.index) == (page, field.index)) {
                typing.seen = true;
                let edit = if lines { egui::TextEdit::multiline(&mut typing.text) } else { egui::TextEdit::singleline(&mut typing.text) };
                let (max, secret) = match field.kind {
                    FieldKind::Text { max, secret, .. } => (max, secret),
                    _ => (None, false),
                };
                let edit = edit
                    .id(id)
                    .font(FontId::proportional(size))
                    .text_color(Color32::BLACK)
                    .background_color(Color32::WHITE)
                    .margin(Margin::symmetric(3, 0))
                    .align(if lines { Align2::LEFT_TOP } else { Align2::LEFT_CENTER })
                    .password(secret)
                    .char_limit(max.unwrap_or(usize::MAX));
                let edit = ui.put(area, edit);
                edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, &field.label));
                if edit.lost_focus() {
                    if ui.input(|i| i.key_pressed(Key::Escape)) {
                        self.typing = None;
                    }
                    self.end_typing();
                }
                continue;
            }

            let response = ui.interact(area, id, Sense::click());
            let role = match field.kind {
                FieldKind::Text { .. } => egui::Role::TextInput,
                FieldKind::Check => egui::Role::CheckBox,
                FieldKind::Radio => egui::Role::RadioButton,
                FieldKind::List { .. } => egui::Role::ComboBox,
            };
            response.widget_info(|| egui::WidgetInfo::labeled(role, true, &field.label));
            let tint = Color32::from_rgba_unmultiplied(0x4A, 0x90, 0xE2, if response.hovered() { 70 } else { 38 });
            match &waiting {
                Some(Value::Text(text)) => {
                    ui.painter().rect_filled(area.shrink(1.0), 0.0, Color32::WHITE);
                    let at = if lines { area.left_top() + vec2(3.0, 1.0) } else { area.left_center() + vec2(3.0, 0.0) };
                    let align = if lines { Align2::LEFT_TOP } else { Align2::LEFT_CENTER };
                    ui.painter().with_clip_rect(area).text(at, align, text, FontId::proportional(size), ink);
                }
                Some(Value::On(on)) => {
                    ui.painter().rect_filled(area.shrink(1.0), 0.0, Color32::WHITE);
                    if *on {
                        let sign = if field.kind == FieldKind::Radio { "●" } else { ph::CHECK };
                        ui.painter().text(area.center(), Align2::CENTER_CENTER, sign, FontId::proportional(area.height() * 0.8), ink);
                    }
                }
                None => {}
            }
            ui.painter().rect_filled(area, 1.0, tint);
            if response.has_focus() {
                ui.painter().rect_stroke(area, 1.0, Stroke::new(2.0, Color32::from_rgb(0x1E, 0x6F, 0xD9)), StrokeKind::Outside);
            }
            let response = response.on_hover_cursor(match field.kind {
                FieldKind::Text { .. } => CursorIcon::Text,
                _ => CursorIcon::PointingHand,
            });
            match &field.kind {
                FieldKind::Text { .. } => {
                    // Le clavier passe d'un champ à l'autre avec la touche Tab.
                    if response.clicked() || response.gained_focus() {
                        response.scroll_to_me(None);
                        response.request_focus();
                        self.end_typing();
                        self.typing = Some(Typing { page, index: field.index, text: field.value.clone(), before: field.value, seen: true });
                    }
                }
                FieldKind::Check if response.clicked() => self.fill(page, field.index, Value::On(!field.on)),
                FieldKind::Radio if response.clicked() && !field.on => self.fill(page, field.index, Value::On(true)),
                FieldKind::List { options, free } => {
                    let mut chosen = None;
                    egui::Popup::menu(&response).show(|ui| {
                        ui.set_min_width(area.width().max(120.0));
                        if *free && ui.button("Écrire autre chose…").clicked() {
                            response.request_focus();
                            self.typing = Some(Typing { page, index: field.index, text: field.value.clone(), before: field.value.clone(), seen: true });
                        }
                        ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                            for [kept, shown] in options {
                                if ui.selectable_label(*kept == field.value || *shown == field.value, shown).clicked() {
                                    chosen = Some(shown.clone());
                                    ui.close();
                                }
                            }
                        });
                    });
                    if let Some(chosen) = chosen {
                        self.fill(page, field.index, Value::Text(chosen));
                    }
                }
                _ => {}
            }
        }
    }

    fn pan(&mut self, ui: &Ui, response: &egui::Response) {
        if response.dragged() {
            self.set_offset = Some(self.offset - response.drag_delta());
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            ui.ctx().request_repaint();
        }
    }

    fn annotate(&mut self, ui: &mut Ui, app: &mut App, page: usize, rect: Rect, scale: f32, geom: PageGeom) {
        let p = theme::palette(ui.ctx());
        let response = ui.interact(rect, ui.scope_id().with(("page", page)), Sense::click_and_drag());
        let to_view = |at: Pos2| {
            let v = (at - rect.min) / rect.size();
            [v.x.clamp(0.0, 1.0), v.y.clamp(0.0, 1.0)]
        };
        let pointer = response.hover_pos().or(response.interact_pointer_pos()).map(to_view);
        let settings = &app.settings;
        let color = settings.annotation_color.map(|c| c as f32 / 255.0);
        let width = settings.line_width;
        let style = settings.annotation_style;
        let editable = self.kind == Kind::Pdf && self.edits.is_empty() && self.pending.is_empty();

        if self.tool == Tool::Hand {
            let existing = self.pages.get(&page).filter(|_| !self.hide_notes).and_then(|v| v.data.as_ref()).map(|d| &d.annotations);
            // La plus récente est au-dessus des autres.
            let under = |v: [f32; 2]| {
                existing?.iter().rev().find(|a| a.rect.contains(geom.to_pdf(v))).map(|a| (a.index, a.contents.clone()))
            };
            let hovered = pointer.and_then(under);
            if let Some((_, contents)) = hovered.as_ref().filter(|(_, c)| !c.is_empty()) {
                response.show_tooltip_text(contents);
            }
            let link = pointer.filter(|_| hovered.is_none()).and_then(|v| {
                let links = &self.pages.get(&page)?.data.as_ref()?.links;
                links.iter().find(|l| l.rect.contains(geom.to_pdf(v))).map(|l| l.target.clone())
            });
            if let Some(target) = &link {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                response.show_tooltip_text(match target {
                    Target::Page(page) => format!("Aller à la page {}", page + 1),
                    Target::Web(address) => format!("Ouvrir {address}"),
                });
            }
            let grabbed = ui.input(|i| i.pointer.press_origin()).map(to_view).and_then(under).map(|(i, _)| i);
            let selected_rect = self.selected_annotation.filter(|(n, _)| *n == page).and_then(|(_, index)| {
                existing?.iter().find(|a| a.index == index).map(|a| geom.rect_to_view(a.rect))
            });
            if response.clicked() {
                self.selected_annotation = hovered.as_ref().map(|(index, _)| (page, *index));
                self.selected.clear();
                match link {
                    Some(Target::Page(page)) => self.go_to_page(page),
                    Some(Target::Web(address)) => app.open_link(&address),
                    None => {}
                }
            }
            // Les coins de l'annotation choisie la redimensionnent. Une note garde sa taille.
            let frame = selected_rect.map(|r| {
                Rect::from_min_max(rect.lerp_inside(vec2(r.x0, r.y0)), rect.lerp_inside(vec2(r.x1, r.y1)))
            });
            let corners = frame.filter(|f| editable && f.size().max_elem() > 24.0 * scale).map(|f| {
                [[false, false], [true, false], [false, true], [true, true]].map(|[right, low]| {
                    let at = pos2(if right { f.right() + 3.0 } else { f.left() - 3.0 }, if low { f.bottom() + 3.0 } else { f.top() - 3.0 });
                    ([right, low], at)
                })
            });
            let corner = |at: Pos2| corners?.into_iter().find(|(_, c)| c.distance(at) < 11.0).map(|(corner, _)| corner);
            if response.double_clicked()
                && let (Some((index, _)), true) = (&hovered, editable)
            {
                app.edit_annotation(self.path.clone(), page, *index);
            }
            if response.drag_started()
                && let (Some(v), true) = (pointer, editable)
            {
                let pulled = ui.input(|i| i.pointer.press_origin()).and_then(corner);
                let chosen = self.selected_annotation.filter(|_| pulled.is_some()).map(|(_, index)| index).or(grabbed);
                if let Some(index) = chosen {
                    self.selected_annotation = Some((page, index));
                    self.gesture = Some(Gesture { page, points: vec![v], moving: Some((index, pulled)) });
                }
            }
            let menu = self.selected_annotation.is_some_and(|(n, _)| n == page) && editable;
            if response.secondary_clicked() {
                self.selected_annotation = hovered.as_ref().map(|(index, _)| (page, *index));
            }
            if menu {
                let mut run = None;
                response.context_menu(|ui| {
                    for command in [Command::EditAnnotation, Command::CopyAnnotation, Command::DeleteAnnotation] {
                        if menu_item(ui, command, true) {
                            run = Some(command);
                        }
                    }
                });
                if let Some(command) = run {
                    let ctx = ui.ctx().clone();
                    self.lend(app, |app| app.execute(&ctx, command));
                    return;
                }
            }
            let mut pulled = None;
            let mut delta = Vec2::ZERO;
            match self.gesture.as_mut().filter(|g| g.page == page) {
                Some(gesture) => {
                    if let Some(v) = pointer {
                        gesture.points.truncate(1);
                        gesture.points.push(v);
                    }
                    if let [from, to] = gesture.points[..] {
                        delta = (Vec2::from(to) - Vec2::from(from)) * rect.size();
                        let moving = gesture.moving;
                        pulled = moving.and_then(|(_, corner)| corner);
                        if response.drag_stopped() {
                            let (a, b) = (geom.to_pdf(from), geom.to_pdf(to));
                            if let Some((index, corner)) = moving {
                                let map = match (corner, frame) {
                                    (Some(corner), Some(frame)) => {
                                        let place = |r: Rect| {
                                            geom.rect_to_pdf(geom::Rect::from_points(to_view(r.min), to_view(r.max)))
                                        };
                                        Map::between(place(frame), place(pull(frame, corner, delta)))
                                    }
                                    _ => Map::shift([b[0] - a[0], b[1] - a[1]]),
                                };
                                self.edits.push((page, Edit::Map { index, map }));
                            }
                            self.gesture = None;
                        }
                    }
                }
                None => self.pan(ui, &response),
            }
            if let Some(frame) = frame {
                let stroke = Stroke::new(1.5, Color32::from_rgb(0x0B, 0x68, 0x7F));
                let frame = match pulled {
                    Some(corner) => pull(frame, corner, delta),
                    None => frame.translate(delta),
                };
                ui.painter().rect_stroke(frame.expand(3.0), 2.0, stroke, StrokeKind::Outside);
                for (_, at) in corners.into_iter().flatten().filter(|_| delta == Vec2::ZERO) {
                    ui.painter().rect(Rect::from_center_size(at, Vec2::splat(11.0)), 2.0, Color32::WHITE, stroke, StrokeKind::Inside);
                }
            }
            if let Some([right, low]) = response.hover_pos().and_then(corner) {
                ui.ctx().set_cursor_icon(if right == low { CursorIcon::ResizeNwSe } else { CursorIcon::ResizeNeSw });
            } else if hovered.is_some() && response.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            } else if response.hovered() && !response.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
            return;
        }

        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }
        // Une note et un tampon se posent d'un clic.
        if let (true, Some(v)) = (response.clicked(), response.interact_pointer_pos().map(to_view)) {
            match self.tool {
                Tool::Note => {
                    let target = TextTarget::Note { page, at: geom.to_pdf(v) };
                    app.dialog = Some(Dialog::AnnotationText { target, text: String::new() });
                }
                Tool::Stamp => {
                    let size = Vec2::from(stamp_size(settings.stamp_picture.as_deref())) * scale / rect.size() / 2.0;
                    let area = geom::Rect { x0: v[0] - size.x, y0: v[1] - size.y, x1: v[0] + size.x, y1: v[1] + size.y };
                    self.add_stamp(app, page, geom.rect_to_pdf(area), color);
                }
                _ => {}
            }
        }
        if response.drag_started()
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        {
            self.gesture = Some(Gesture { page, points: vec![to_view(origin)], moving: None });
        }
        let Some(gesture) = self.gesture.as_mut().filter(|g| g.page == page) else { return };
        if let Some(v) = response.interact_pointer_pos().map(to_view) {
            if self.tool == Tool::Pencil {
                let far = gesture.points.last().is_none_or(|last| {
                    ((Vec2::from(v) - Vec2::from(*last)) * rect.size()).length() > 1.5
                });
                if far {
                    gesture.points.push(v);
                }
            } else {
                gesture.points.truncate(1);
                gesture.points.push(v);
            }
        }
        let points = gesture.points.clone();
        let stopped = response.drag_stopped();
        if stopped {
            self.gesture = None;
        }
        let [from, .., to] = points[..] else { return };
        let area = geom.rect_to_pdf(geom::Rect::from_points(from, to));
        let big = area.width() > 2.0 && area.height() > 2.0;
        let shape = match self.tool {
            Tool::Highlight if big => Shape::Highlight(area),
            Tool::Rectangle if big => Shape::Rectangle { rect: area, width },
            Tool::Pencil => Shape::Ink { strokes: vec![points.iter().map(|&v| geom.to_pdf(v)).collect()], width },
            Tool::Line | Tool::Arrow => Shape::Line {
                from: geom.to_pdf(from),
                to: geom.to_pdf(to),
                width,
                arrow: self.tool == Tool::Arrow,
            },
            Tool::Text | Tool::TextBox | Tool::Stamp | Tool::Crop | Tool::Erase | Tool::Keep if big => {
                let frame = geom.rect_to_view(area);
                let frame = Rect::from_min_max(
                    rect.lerp_inside(vec2(frame.x0, frame.y0)),
                    rect.lerp_inside(vec2(frame.x1, frame.y1)),
                );
                if !stopped {
                    ui.painter().rect(frame, 0.0, p.accent.gamma_multiply(0.12), Stroke::new(1.0, p.accent), StrokeKind::Inside);
                } else if self.tool == Tool::Text {
                    app.engine.text(self.path.clone(), self.stamp, page, Some(geom.rect_to_view(area)));
                } else if let Tool::Crop | Tool::Erase | Tool::Keep = self.tool {
                    let area = geom.rect_to_view(area);
                    let (label, op) = match self.tool {
                        Tool::Crop => ("Recadrer", Op::Crop(area)),
                        Tool::Erase => ("Gommer", Op::EraseInside(area)),
                        _ => ("Effacer autour", Op::EraseOutside(area)),
                    };
                    if self.tool != Tool::Erase {
                        self.tool = Tool::Hand;
                    }
                    app.retouch(vec![self.path.clone()], Some(vec![page]), label, vec![op]);
                } else if self.tool == Tool::Stamp {
                    self.add_stamp(app, page, area, color);
                } else {
                    let target = TextTarget::Box { page, rect: area };
                    app.dialog = Some(Dialog::AnnotationText { target, text: String::new() });
                }
                return;
            }
            _ => return,
        };
        if stopped {
            self.add(page, shape, color, style);
        } else {
            paint_annotation(ui.painter(), &Annotation { shape, color, style }, &geom, rect, scale);
        }
    }

    fn add_stamp(&mut self, app: &mut App, page: usize, rect: geom::Rect, color: annot::Color) {
        let settings = &app.settings;
        let style = Style { opacity: settings.annotation_style.opacity, ..Style::default() };
        if let Some(file) = settings.stamp_picture.clone() {
            return self.add(page, Shape::Picture { rect, file }, color, style);
        }
        let mut text = settings.stamp.trim().to_owned();
        if settings.stamp_date {
            text += &chrono::Local::now().format(" %d/%m/%Y").to_string();
        }
        let text = text.trim().to_owned();
        if text.is_empty() {
            app.toast("Écrivez d'abord le texte du tampon dans le ruban.", true);
        } else {
            self.add(page, Shape::Stamp { rect, text }, color, style);
        }
    }
}

/// Cadre dont un coin a été tiré.
fn pull(frame: Rect, [right, low]: [bool; 2], by: Vec2) -> Rect {
    let mut frame = frame;
    let least = 12.0;
    if right { frame.max.x = (frame.max.x + by.x).max(frame.min.x + least) } else { frame.min.x = (frame.min.x + by.x).min(frame.max.x - least) }
    if low { frame.max.y = (frame.max.y + by.y).max(frame.min.y + least) } else { frame.min.y = (frame.min.y + by.y).min(frame.max.y - least) }
    frame
}

/// Taille d'un tampon posé d'un clic : une image garde ses proportions.
fn stamp_size(picture: Option<&Path>) -> [f32; 2] {
    match picture.and_then(|file| image::image_dimensions(file).ok()) {
        Some((w, h)) => {
            let scale = (STAMP_SIZE[0] / w as f32).min(110.0 / h as f32);
            [w as f32 * scale, h as f32 * scale]
        }
        None => STAMP_SIZE,
    }
}

fn paint_texture(painter: &Painter, texture: &TextureHandle, rect: Rect) {
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    painter.image(texture.id(), rect, uv, Color32::WHITE);
}

/// Aperçu d'une annotation avant que PDFium ne la dessine.
fn paint_annotation(painter: &Painter, a: &Annotation, geom: &PageGeom, page: Rect, scale: f32) {
    let [r, g, b] = a.color.map(|c| (c * 255.0).round() as u8);
    let color = Color32::from_rgb(r, g, b).gamma_multiply(a.style.opacity);
    let at = |p: [f32; 2]| {
        let v = geom.to_view(p);
        page.lerp_inside(vec2(v[0], v[1]))
    };
    let area = |r: &geom::Rect| Rect::from_two_pos(at([r.x0, r.y0]), at([r.x1, r.y1]));
    let line = |width: f32| Stroke::new((width * scale).max(1.0), color);
    match &a.shape {
        Shape::Highlight(rect) => {
            painter.rect_filled(area(rect), 0.0, Color32::from_rgba_unmultiplied(r, g, b, 110));
        }
        Shape::Rectangle { rect, width } => {
            painter.rect_stroke(area(rect), 0.0, line(*width), StrokeKind::Inside);
        }
        Shape::Ink { strokes, width } => {
            for stroke in strokes {
                painter.add(Paint::line(stroke.iter().map(|&p| at(p)).collect(), line(*width)));
            }
        }
        Shape::Line { from, to, width, arrow } => {
            painter.line_segment([at(*from), at(*to)], line(*width));
            for (from, to) in [(from, to), (to, from)].into_iter().take(*arrow as usize * (1 + a.style.double as usize)) {
                for end in annot::arrow_head(*from, *to, *width) {
                    painter.line_segment([at(end), at(*to)], line(*width));
                }
            }
        }
        Shape::TextBox { rect, text, size } => {
            let rect = area(rect);
            let ink = if a.style.bare { color } else { Color32::BLACK };
            if !a.style.bare {
                painter.rect(rect, 0.0, Color32::WHITE, line(1.0), StrokeKind::Inside);
            }
            let font = FontId::proportional(size * scale);
            let galley = painter.layout(text.clone(), font, ink, rect.width() - 8.0 * scale);
            painter.galley(rect.min + Vec2::splat(4.0 * scale), galley, ink);
        }
        Shape::Stamp { rect, text } => {
            let rect = area(rect);
            painter.rect_stroke(rect, 0.0, line(2.0), StrokeKind::Inside);
            let font = FontId::proportional(rect.height() * 0.5);
            painter.text(rect.center(), Align2::CENTER_CENTER, text, font, color);
        }
        // Dessinée pour de bon dans un instant.
        Shape::Picture { rect, .. } => {
            painter.rect_stroke(area(rect), 2.0, line(1.0), StrokeKind::Inside);
        }
        Shape::Note { at: p, .. } => {
            painter.rect_filled(Rect::from_center_size(at(*p), Vec2::splat(18.0 * scale)), 1.0, color);
        }
    }
}

fn message(ui: &mut Ui, icon: &str, title: &str, detail: &str) {
    ui.vertical_centered(|ui| {
        let p = theme::palette(ui.ctx());
        ui.add_space(ui.available_height() * 0.25);
        ui.label(RichText::new(icon).size(46.0).color(p.muted));
        ui.label(RichText::new(title).heading());
        ui.label(RichText::new(detail).color(p.muted));
        ui.add_space(8.0);
    });
}
