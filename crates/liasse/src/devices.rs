//! Numériser et imprimer : volets, assistant et travail en arrière-plan.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, bail};
use egui::{RichText, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, vec2};
use egui_phosphor::regular as ph;
use image::RgbaImage;
use liasse_core::engine::{Engine, ThumbKey};
use liasse_core::library::{Change, History, Kind, NewFile, Stamp, name_of};
use liasse_core::pages::{self, Info};
use liasse_devices::{Color, Paper, ScanSettings, ScannedPage, Scanner, Source, print, scan};

use crate::app::{App, Done, Post};
use crate::command::Command;
use crate::dialog::{Dialog, Outcome};
use crate::settings::{ChosenScanner, Pane};
use crate::theme;
use crate::widgets::paint_document;

/// Nouvelles des appareils, envoyées par les fils qui leur parlent.
pub enum News {
    Scanners(Result<Vec<Scanner>, String>),
    /// Page numérisée, déjà en PDF, et son aperçu.
    Page(Vec<u8>, RgbaImage),
    Scanned(Result<(), String>),
    Printing(String),
    /// Nombre de pages envoyées ; zéro si la personne a renoncé.
    Printed(Result<usize, String>),
}

#[derive(Default)]
pub struct Scanners {
    /// `None` tant qu'on n'a pas cherché.
    found: Option<Vec<Scanner>>,
    searching: bool,
    /// Numériser dès que la recherche aboutit.
    scan_next: bool,
}

/// Numérisation en cours, pas encore enregistrée.
pub struct Capture {
    pages: Arc<Vec<Vec<u8>>>,
    preview: Option<TextureHandle>,
    running: bool,
    cancel: Arc<AtomicBool>,
    name: String,
    folder: PathBuf,
    error: Option<String>,
    /// Pages avant la dernière série : les rectos, quand on numérise l'autre face.
    before: usize,
    backs: bool,
    batches: usize,
    pub saving: bool,
    /// « Abandonner » demande confirmation.
    leaving: bool,
    /// Notes du dossier, à donner au document.
    notes: Option<Info>,
}

impl Capture {
    fn new(folder: PathBuf) -> Self {
        Self {
            pages: Arc::default(),
            preview: None,
            running: false,
            cancel: Arc::default(),
            name: chrono::Local::now().format("Numérisation %Y-%m-%d %Hh%M").to_string(),
            folder,
            error: None,
            before: 0,
            backs: false,
            batches: 0,
            saving: false,
            leaving: false,
            notes: None,
        }
    }

    pub fn write(&self, history: &mut History) -> Result<Vec<PathBuf>> {
        if self.pages.is_empty() {
            return Ok(Vec::new());
        }
        write(history, &self.pages, &self.folder, &self.name, self.notes.as_ref())
    }

    /// Range les versos entre les rectos. Le paquet retourné arrive dernière feuille en tête.
    fn interleave(&mut self) {
        let fronts = self.before;
        if self.pages.len() != fronts * 2 {
            let backs = self.pages.len() - fronts;
            self.error = Some(format!(
                "{fronts} rectos mais {backs} versos : les versos sont restés à la fin."
            ));
            return;
        }
        let pages = Arc::make_mut(&mut self.pages);
        let mut backs = pages.split_off(fronts);
        backs.reverse();
        *pages = std::mem::take(pages).into_iter().zip(backs).flat_map(|(front, back)| [front, back]).collect();
    }
}

fn write(history: &mut History, pages: &[Vec<u8>], folder: &Path, name: &str, notes: Option<&Info>) -> Result<Vec<PathBuf>> {
    let mut bytes = pages::join(pages)?;
    if let Some(notes) = notes {
        bytes = pages::complete_info(&bytes, notes)?;
    }
    let create = vec![NewFile { folder, stem: name.trim().to_owned(), bytes }];
    history.change("Numériser", Change { create, ..Default::default() })
}

/// Profils de PaperPort. Le dernier demande la reconnaissance de texte, pas encore faite.
const PROFILES: [(&str, Color, u32); 4] = [
    ("Document en noir et blanc", Color::BlackAndWhite, 300),
    ("Document en niveaux de gris", Color::Gray, 300),
    ("Document en couleur", Color::Color, 300),
    ("Photo en couleur", Color::Color, 600),
];

const PAPERS: [(Paper, &str); 7] = [
    (Paper::A4, "A4"),
    (Paper::A5, "A5"),
    (Paper::B5, "B5"),
    (Paper::Letter, "Lettre"),
    (Paper::Legal, "Légal"),
    (Paper::Photo, "Photo 10 x 15"),
    (Paper::Whole, "Toute la vitre"),
];

const SOURCES: [(Source, &str); 4] = [
    (Source::Auto, "Automatique"),
    (Source::Glass, "Vitre"),
    (Source::Feeder, "Chargeur"),
    (Source::FeederBothSides, "Chargeur, deux faces"),
];

fn choice<T: Copy + PartialEq>(ui: &mut Ui, label: &str, value: &mut T, all: &[(T, &str)], other: &str) {
    ui.label(label);
    let current = all.iter().find(|(v, _)| v == value).map_or(other, |(_, name)| name);
    let combo = egui::ComboBox::from_id_salt(label).selected_text(current).width(ui.available_width() - 8.0);
    let combo = combo.show_ui(ui, |ui| {
        for (option, name) in all {
            ui.selectable_value(value, *option, *name);
        }
    });
    combo.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, label));
    ui.add_space(4.0);
}

impl App {
    pub fn find_scanners(&mut self, scan_next: bool) {
        self.scanners.scan_next |= scan_next;
        if std::mem::replace(&mut self.scanners.searching, true) {
            return;
        }
        let post = self.post.clone();
        std::thread::spawn(move || {
            post.device(News::Scanners(scan::scanners().map_err(|e| format!("{e:#}"))));
        });
    }

    /// « Numériser maintenant » : avec les derniers réglages, sans rien demander.
    pub fn scan_now(&mut self) {
        if self.settings.scanner.is_some() {
            self.start_scan(false);
        } else {
            self.find_scanners(true);
        }
    }

    fn start_scan(&mut self, backs: bool) {
        let (Some(scanner), Some(folder)) = (self.settings.scanner.clone(), self.desktop.folder.clone()) else { return };
        let notes = self.settings.notes_for(&folder).cloned();
        let capture = self.capture.get_or_insert_with(|| Capture { notes, ..Capture::new(folder) });
        if capture.running || capture.saving {
            return;
        }
        (capture.running, capture.error, capture.leaving) = (true, None, false);
        (capture.before, capture.backs) = (capture.pages.len(), backs);
        capture.cancel = Arc::default();
        self.dialog = Some(Dialog::Capture);
        let (cancel, post, settings) = (capture.cancel.clone(), self.post.clone(), self.settings.scan);
        let (own_dialog, owner) = (self.settings.scan_dialog, self.handle);
        std::thread::spawn(move || {
            let page = |page: ScannedPage| -> Result<()> {
                let preview = page.image.thumbnail(420, 420).into_rgba8();
                post.device(News::Page(pages::scanned_page(page.image, page.resolution)?, preview));
                Ok(())
            };
            let work = || {
                let id = current_id(&scanner)?;
                if own_dialog { with_dialog(&id, owner, page) } else { scan::scan(&id, settings, &cancel, &mut { page }) }
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                .unwrap_or_else(|_| bail!("La numérisation a échoué."));
            post.device(News::Scanned(result.map_err(|e| format!("{e:#}"))));
        });
    }

    pub fn device_news(&mut self, news: News) {
        match news {
            News::Scanners(result) => {
                self.scanners.searching = false;
                let next = std::mem::take(&mut self.scanners.scan_next);
                let found = result.unwrap_or_else(|e| {
                    self.toast(e, true);
                    Vec::new()
                });
                if self.settings.scanner.is_none()
                    && let Some(first) = found.first()
                {
                    self.settings.scanner = Some(ChosenScanner { id: first.id.clone(), name: first.name.clone() });
                }
                self.scanners.found = Some(found);
                if next && self.settings.scanner.is_some() {
                    self.start_scan(false);
                } else if next {
                    self.settings.pane = Pane::Scan;
                    self.toast("Aucun scanner trouvé. Vérifiez qu'il est allumé et ajouté dans Windows.", true);
                }
            }
            News::Page(page, preview) => {
                let Some(capture) = &mut self.capture else { return };
                let size = [preview.width() as usize, preview.height() as usize];
                let preview = egui::ColorImage::from_rgba_unmultiplied(size, &preview);
                capture.preview = Some(self.ctx.load_texture("apercu", preview, TextureOptions::LINEAR));
                Arc::make_mut(&mut capture.pages).push(page);
            }
            News::Scanned(result) => {
                let Some(capture) = &mut self.capture else { return };
                capture.running = false;
                let arrived = capture.pages.len() > capture.before;
                capture.batches += usize::from(arrived);
                if capture.backs && arrived {
                    capture.interleave();
                }
                capture.error = result.err().or(capture.error.take());
                let error = capture.error.is_some();
                if capture.pages.is_empty() && !error {
                    // Arrêté, ou fenêtre du fabricant refermée.
                    self.end_capture();
                } else if !self.settings.scan_assistant && !error {
                    self.save_capture();
                }
            }
            News::Printing(progress) => self.printing = Some(progress),
            News::Printed(result) => {
                self.printing = None;
                match result {
                    Ok(0) => {}
                    Ok(1) => self.toast("Une page envoyée à l'imprimante.", false),
                    Ok(n) => self.toast(format!("{n} pages envoyées à l'imprimante."), false),
                    Err(e) => self.toast(e, true),
                }
            }
        }
    }

    /// Page arrivée sans scanner.
    #[cfg(test)]
    pub fn receive_page(&mut self, page: Vec<u8>) {
        let folder = self.desktop.folder.clone().unwrap();
        self.capture.get_or_insert_with(|| Capture::new(folder));
        self.dialog = Some(Dialog::Capture);
        self.device_news(News::Page(page, RgbaImage::new(2, 3)));
    }

    fn save_capture(&mut self) {
        if self.busy.is_some() {
            self.toast("Une opération est en cours. Réessayez dans un instant.", true);
            return;
        }
        let Some(capture) = &mut self.capture else { return };
        capture.saving = true;
        let (pages, folder, name) = (capture.pages.clone(), capture.folder.clone(), capture.name.clone());
        let notes = capture.notes.clone();
        self.run("Enregistrement", vec![], move |history| {
            let select = write(history, &pages, &folder, &name, notes.as_ref())?;
            let message = Some(format!("Enregistré : {}", name_of(&select[0])));
            Ok(Done { select, message, ..Default::default() })
        });
    }

    /// L'enregistrement est fini. Raté, les pages restent là pour réessayer.
    pub fn capture_saved(&mut self, result: Result<(), String>) {
        match (result, &mut self.capture) {
            (Ok(()), _) => self.end_capture(),
            (Err(e), Some(capture)) if capture.saving => (capture.saving, capture.error) = (false, Some(e)),
            _ => {}
        }
    }

    fn end_capture(&mut self) {
        self.capture = None;
        self.dialog.take_if(|d| matches!(d, Dialog::Capture));
    }

    /// Réglages de numérisation, à gauche du bureau.
    pub fn scan_pane(&mut self, ui: &mut Ui) {
        let muted = theme::palette(ui.ctx()).muted;
        // Toujours visible, même quand les réglages dépassent la hauteur de la fenêtre.
        egui::Panel::bottom("numeriser").frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 6))).show(ui, |ui| {
            let button = egui::Button::new(RichText::new(format!("{}  Numériser", ph::SCAN)).size(18.0));
            let ready = self.enabled(Command::ScanNow);
            if ui.add_enabled(ready, button.min_size(vec2(ui.available_width(), 44.0))).clicked() {
                self.scan_now();
            }
        });
        ScrollArea::vertical().id_salt("numerisation").auto_shrink(false).show(ui, |ui| {
            ui.heading("Numériser");
            ui.add_space(4.0);
            ui.label("Scanner");
            let chosen = self.settings.scanner.as_ref().map_or("Aucun", |s| &s.name).to_owned();
            let combo = egui::ComboBox::from_id_salt("scanner").selected_text(chosen).truncate();
            combo.width(ui.available_width() - 8.0).show_ui(ui, |ui| {
                for scanner in self.scanners.found.iter().flatten() {
                    let current = self.settings.scanner.as_ref().is_some_and(|s| s.id == scanner.id);
                    if ui.selectable_label(current, &scanner.name).clicked() {
                        self.settings.scanner =
                            Some(ChosenScanner { id: scanner.id.clone(), name: scanner.name.clone() });
                    }
                }
            });
            if self.scanners.searching {
                ui.label(RichText::new("Recherche en cours…").color(muted));
            } else {
                if self.scanners.found.as_ref().is_some_and(Vec::is_empty) {
                    ui.label(RichText::new("Aucun scanner trouvé. Vérifiez qu'il est allumé et ajouté dans Windows.").color(muted));
                }
                if ui.button("Chercher à nouveau").clicked() {
                    self.find_scanners(false);
                }
            }
            ui.add_space(8.0);

            let settings = &mut self.settings;
            ui.checkbox(&mut settings.scan_dialog, "Afficher la boîte de dialogue du scanner");
            ui.checkbox(&mut settings.scan_assistant, "Afficher l'Assistant de capture");
            ui.add_space(8.0);
            // La fenêtre du fabricant a ses propres réglages.
            ui.add_enabled_ui(!settings.scan_dialog, |ui| scan_settings(ui, &mut settings.scan));
        });
    }

    pub fn capture_assistant(&mut self, ui: &mut Ui) -> Outcome {
        let p = theme::palette(ui.ctx());
        let Some(capture) = &mut self.capture else { return Outcome::Cancel };
        ui.heading("Assistant de capture");
        let count = capture.pages.len();
        // Les boutons doivent tenir à l'écran, même avec de grands textes.
        let height = (ui.ctx().content_rect().height() - 360.0).clamp(60.0, 250.0);
        let (area, _) = ui.allocate_exact_size(vec2(380.0, height), Sense::hover());
        ui.painter().rect_filled(area, 4.0, p.desk);
        if let Some(preview) = &capture.preview {
            let sheet = crate::widgets::fit(preview.resolution_vec2(), area.shrink(8.0));
            let uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
            ui.painter().image(preview.id(), sheet, uv, egui::Color32::WHITE);
            ui.painter().rect_stroke(sheet, 0.0, Stroke::new(1.0, p.line), StrokeKind::Outside);
        }
        let text = match (capture.running, count) {
            (true, n) => format!("Numérisation de la page {}…", n + 1),
            (false, 0) => "Aucune page numérisée.".into(),
            (false, 1) => "1 page numérisée.".into(),
            (false, n) => format!("{n} pages numérisées."),
        };
        ui.label(RichText::new(text).size(17.0));
        if let Some(error) = &capture.error {
            ui.colored_label(p.error, error);
        }
        let label = ui.label("Nom du document");
        ui.add(egui::TextEdit::singleline(&mut capture.name).desired_width(f32::INFINITY)).labelled_by(label.id);
        ui.label(RichText::new(format!("Dans le dossier « {} »", name_of(&capture.folder))).color(p.muted));
        ui.add_space(6.0);

        if capture.running {
            let stopping = capture.cancel.load(Ordering::Relaxed);
            let label = if stopping { "Arrêt en cours…" } else { "Arrêter" };
            if ui.add_enabled(!stopping, egui::Button::new(label)).clicked() {
                capture.cancel.store(true, Ordering::Relaxed);
            }
            return Outcome::Stay;
        }
        if capture.leaving {
            ui.label("Les pages numérisées seront perdues.");
            let (discard, keep) =
                ui.horizontal(|ui| (ui.button("Les jeter").clicked(), ui.button("Les garder").clicked())).inner;
            capture.leaving = !keep;
            if discard {
                self.capture = None;
                return Outcome::Cancel;
            }
            return Outcome::Stay;
        }
        // Tout le paquet retourné : seulement après une première série au chargeur.
        let glass = matches!(self.settings.scan.source, Source::Glass | Source::FeederBothSides);
        let flip = count > 0 && capture.batches == 1 && !glass;
        let (idle, named) = (!capture.saving, !capture.name.trim().is_empty());
        let (mut again, mut save, mut leave) = (None, false, false);
        ui.add_enabled_ui(idle, |ui| {
            let wide = vec2(380.0, 34.0);
            let more = if count == 0 { "Réessayer" } else { "Numériser d'autres pages" };
            if ui.add(egui::Button::new(more).min_size(wide)).clicked() {
                again = Some(false);
            }
            let other = egui::Button::new("Numériser l'autre face").min_size(wide);
            if flip && ui.add(other).on_hover_text("Retournez tout le paquet, puis remettez-le dans le chargeur.").clicked() {
                again = Some(true);
            }
            let done = egui::Button::new(RichText::new("Terminé : enregistrer").strong()).min_size(wide).fill(p.accent_soft);
            save = ui.add_enabled(count > 0 && named, done).clicked();
            leave = ui.button("Abandonner").clicked();
        });
        if let Some(backs) = again {
            self.start_scan(backs);
        } else if save {
            self.save_capture();
        } else if leave && count == 0 {
            self.capture = None;
            return Outcome::Cancel;
        } else if leave && let Some(capture) = &mut self.capture {
            capture.leaving = true;
        }
        Outcome::Stay
    }

    /// Toutes les pages du document choisi, à gauche du bureau.
    pub fn pages_pane(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let chosen = self.targets().into_iter().next().filter(|path| Kind::of(path).viewable());
        let Some((path, stamp)) = chosen.and_then(|path| Stamp::of(&path).ok().map(|stamp| (path, stamp))) else {
            ui.label(RichText::new("Choisissez un document pour voir ses pages.").color(p.muted));
            return;
        };
        let count = self.thumbs.get(&ThumbKey { path: path.clone(), page: 0, stamp }).map_or(1, |t| t.pages) as usize;
        ui.label(RichText::new(name_of(&path)).strong());
        let width = ui.available_width() - 12.0;
        let row = width * 1.2 + 22.0;
        let mut open = None;
        ScrollArea::vertical().id_salt(&path).auto_shrink(false).show_rows(ui, row, count, |ui, range| {
            for page in range {
                let (rect, response) = ui.allocate_exact_size(vec2(width, row), Sense::click());
                if response.hovered() {
                    ui.painter().rect_filled(rect, 5.0, p.accent_soft);
                }
                let area = egui::Rect::from_min_max(rect.min + vec2(8.0, 6.0), rect.max - vec2(8.0, 24.0));
                let thumb = self.thumbs.get(&ThumbKey { path: path.clone(), page: page as u32, stamp });
                let texture = thumb.and_then(|t| t.texture.as_ref().ok());
                match texture {
                    Some(texture) => {
                        let sheet = crate::widgets::fit(texture.resolution_vec2(), area);
                        let uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
                        ui.painter().image(texture.id(), sheet, uv, egui::Color32::WHITE);
                        ui.painter().rect_stroke(sheet, 0.0, Stroke::new(1.0, p.line), StrokeKind::Outside);
                    }
                    None => paint_document(ui.painter(), area, None, &path, false),
                }
                let number = (page + 1).to_string();
                let at = rect.center_bottom() - vec2(0.0, 11.0);
                ui.painter().text(at, egui::Align2::CENTER_CENTER, number, egui::FontId::proportional(14.0), p.muted);
                let name = format!("Ouvrir la page {}", page + 1);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                if response.on_hover_text(name.as_str()).clicked() {
                    open = Some(page);
                }
            }
        });
        if let Some(page) = open
            && let Some(viewer) = self.open(path)
        {
            viewer.start_at(page);
        }
    }

    pub fn print(&mut self, paths: Vec<PathBuf>) {
        self.printing = Some("Impression : choix de l'imprimante".into());
        let (engine, post, owner) = (self.engine.clone(), self.post.clone(), self.handle);
        std::thread::spawn(move || {
            let work = std::panic::AssertUnwindSafe(|| print_documents(&engine, &post, owner, &paths));
            let result = std::panic::catch_unwind(work).unwrap_or_else(|_| bail!("L'impression a échoué."));
            post.device(News::Printed(result.map_err(|e| format!("{e:#}"))));
        });
    }
}

fn scan_settings(ui: &mut Ui, scan: &mut ScanSettings) {
    let current = (scan.color, scan.resolution);
    let mut profile = PROFILES.iter().position(|(_, color, resolution)| (*color, *resolution) == current);
    let all: Vec<_> = PROFILES.iter().enumerate().map(|(i, (name, ..))| (Some(i), *name)).collect();
    choice(ui, "Profil à utiliser", &mut profile, &all, "Personnalisé");
    if let Some((_, color, resolution)) = profile.map(|i| PROFILES[i]) {
        (scan.color, scan.resolution) = (color, resolution);
    }
    let colors = [(Color::BlackAndWhite, "Noir et blanc"), (Color::Gray, "Niveaux de gris"), (Color::Color, "Couleur")];
    choice(ui, "Couleur", &mut scan.color, &colors, "");
    let resolutions = [100, 150, 200, 300, 400, 600, 1200].map(|r| (r, format!("{r} points par pouce")));
    let resolutions: Vec<_> = resolutions.iter().map(|(r, name)| (*r, name.as_str())).collect();
    choice(ui, "Résolution", &mut scan.resolution, &resolutions, "Personnalisée");
    choice(ui, "Source du papier", &mut scan.source, &SOURCES, "");
    choice(ui, "Format du papier", &mut scan.paper, &PAPERS, "");
    for (label, value) in [("Luminosité", &mut scan.brightness), ("Contraste", &mut scan.contrast)] {
        ui.label(label);
        let slider = ui.add(egui::Slider::new(value, -100..=100));
        slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, label));
    }
}

/// Windows peut changer l'identifiant d'un scanner débranché puis rebranché, pas son nom.
fn current_id(wanted: &ChosenScanner) -> Result<String> {
    let found = scan::scanners()?;
    let same = found.iter().find(|s| s.id == wanted.id).or_else(|| found.iter().find(|s| s.name == wanted.name));
    same.map(|s| s.id.clone())
        .with_context(|| format!("« {} » est introuvable. Vérifiez qu'il est allumé et relié au PC.", wanted.name))
}

fn with_dialog(id: &str, owner: isize, page: impl Fn(ScannedPage) -> Result<()>) -> Result<()> {
    let folder = std::env::temp_dir().join(format!("liasse-numerisation-{}", std::process::id()));
    std::fs::create_dir_all(&folder)?;
    let result = scan::scan_with_dialog(id, owner, &folder).and_then(|files| {
        for file in files {
            let bytes = std::fs::read(&file)?;
            let image = image::load_from_memory(&bytes).context("Le scanner a envoyé une image illisible.")?;
            // Sans indication, la page est supposée haute comme une feuille A4.
            let resolution = bmp_resolution(&bytes)
                .unwrap_or_else(|| (image.width().max(image.height()) as f32 / 11.69).round().max(72.0) as u32);
            page(ScannedPage { image, resolution })?;
        }
        Ok(())
    });
    let _ = std::fs::remove_dir_all(&folder);
    result
}

/// Résolution notée dans un fichier BMP, en pixels par mètre.
fn bmp_resolution(bytes: &[u8]) -> Option<u32> {
    let field = bytes.strip_prefix(b"BM")?.get(36..40)?;
    let per_metre = u32::from_le_bytes(field.try_into().ok()?);
    let resolution = (per_metre as f32 * 0.0254).round() as u32;
    (72..=2400).contains(&resolution).then_some(resolution)
}

fn print_documents(engine: &Engine, post: &Post, owner: isize, paths: &[PathBuf]) -> Result<usize> {
    let mut sheets = Vec::new();
    for path in paths {
        let stamp = Stamp::of(path)?;
        for (page, size) in engine.sizes(path, stamp)?.into_iter().enumerate() {
            sheets.push((path, stamp, page, size));
        }
    }
    let Some(mut choice) = print::choose(owner, sheets.len() as u32)? else { return Ok(0) };
    if let Some((first, last)) = choice.range {
        sheets.truncate(last as usize);
        sheets.drain(..(first as usize - 1).min(sheets.len()));
    }
    let title = match paths {
        [only] => name_of(only),
        _ => format!("{} documents", paths.len()),
    };
    let printer = &mut choice.printer;
    printer.start(&title, None)?;
    let count = sheets.len();
    for (i, (path, stamp, page, [width, height])) in sheets.into_iter().enumerate() {
        post.device(News::Printing(format!("Impression : page {} sur {count}", i + 1)));
        let area = printer.area().map(|side| side as f32);
        // Une page en largeur se couche pour remplir la feuille.
        let turned = (width > height) != (area[0] > area[1]);
        let room = if turned { [area[1], area[0]] } else { area };
        let scale = (room[0] / width).min(room[1] / height);
        let image = engine.render(path, stamp, page, (width * scale).round().max(1.0) as u32)?;
        let image = if turned { image::imageops::rotate90(&image) } else { image };
        printer.page(&image)?;
    }
    choice.printer.finish()?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backs_scanned_last_sheet_first_are_put_between_the_fronts() {
        let mut capture = Capture::new(PathBuf::new());
        capture.pages = Arc::new([1, 3, 5, 6, 4, 2].map(|n| vec![n]).to_vec());
        capture.before = 3;
        capture.interleave();
        assert_eq!(*capture.pages, [1, 2, 3, 4, 5, 6].map(|n| vec![n]));
        assert!(capture.error.is_none());
    }

    #[test]
    fn a_missing_back_leaves_the_pages_as_they_came() {
        let mut capture = Capture::new(PathBuf::new());
        capture.pages = Arc::new([1, 3, 2].map(|n| vec![n]).to_vec());
        capture.before = 2;
        capture.interleave();
        assert_eq!(*capture.pages, [1, 3, 2].map(|n| vec![n]));
        assert!(capture.error.is_some());
    }
}
