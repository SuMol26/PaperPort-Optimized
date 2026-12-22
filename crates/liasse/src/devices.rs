//! Numériser et imprimer : volets, assistant et travail en arrière-plan.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, bail};
use egui::{RichText, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, vec2};
use egui_phosphor::regular as ph;
use chrono::Datelike;
use image::{DynamicImage, RgbImage, RgbaImage};
use liasse_core::retouch::{self, Op};
use liasse_core::{compose, naming};
use liasse_core::engine::{Engine, ThumbKey};
use liasse_core::library::{self, Change, History, Kind, NewFile, Stamp, name_of};
use liasse_core::pages::{self, Info};
use liasse_devices::{Color, Paper, ScannedPage, Scanner, Source, print, scan, shell};

use crate::app::{App, Done, Post};
use crate::command::Command;
use crate::dialog::{Dialog, Outcome};
use crate::settings::{ChosenScanner, Finish, Pane, Settings};
use crate::theme;
use crate::widgets::paint_document;

/// Nouvelles des appareils, envoyées par les fils qui leur parlent.
pub enum News {
    Scanners(Result<Vec<Scanner>, String>),
    /// Page numérisée, déjà en PDF, et son aperçu.
    Page { pdf: Vec<u8>, preview: RgbaImage, blank: bool },
    /// Nom et dossier tirés du texte de la première page.
    /// Toujours envoyé, même si rien n'a été reconnu.
    Named { name: Option<String>, folder: Option<PathBuf> },
    /// Bouton du scanner relié à Liasse.
    Linked(Result<(), String>),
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
/// Page numérisée : un PDF d'une page.
#[derive(Clone, Debug, PartialEq)]
struct Sheet {
    pdf: Vec<u8>,
    blank: bool,
}

pub struct Capture {
    pages: Arc<Vec<Sheet>>,
    preview: Option<TextureHandle>,
    running: bool,
    cancel: Arc<AtomicBool>,
    name: String,
    folder: PathBuf,
    /// Ranger dans un dossier d'après le nom, à partir de `folder`.
    by_name: bool,
    /// Dossiers et documents déjà présents autour de `folder`.
    folders: Vec<PathBuf>,
    neighbours: Vec<String>,
    error: Option<String>,
    /// `error` vient du scanner, pas de l'enregistrement.
    scan_failed: bool,
    /// Pages avant la dernière série : les rectos, quand on numérise l'autre face.
    before: usize,
    backs: bool,
    batches: usize,
    pub saving: bool,
    /// « Abandonner » demande confirmation.
    leaving: bool,
    /// Nom donné d'office : remplacé par celui que propose le texte, sauf si la personne l'a changé.
    automatic: String,
    /// Nom tiré du texte.
    proposed: Option<String>,
    /// Dossier reconnu au contenu.
    suggested: Option<PathBuf>,
    /// Le texte de la première page est attendu.
    reading: bool,
    finish: Finish,
    /// Notes du dossier, à donner au document.
    notes: Option<Info>,
}

impl Capture {
    fn new(folder: PathBuf, settings: &Settings) -> Self {
        let (name, finish) = (settings.scan_name.now(), settings.finish);
        // Ses sous-dossiers, puis les dossiers voisins, mais rien hors de ceux qu'on affiche.
        let mut folders = library::list_folders(&folder);
        if let Some(parent) = folder.parent().filter(|_| !settings.root_paths().contains(&folder)) {
            folders.extend(library::list_folders(parent));
        }
        let items = library::list_items(&folder).unwrap_or_default();
        let neighbours = items.iter().filter_map(|item| Some(item.path.file_stem()?.to_string_lossy().into_owned())).collect();
        Self {
            pages: Arc::default(),
            preview: None,
            running: false,
            cancel: Arc::default(),
            automatic: name.clone(),
            name,
            proposed: None,
            suggested: None,
            reading: false,
            finish,
            folder,
            by_name: settings.scan_by_name,
            folders,
            neighbours,
            error: None,
            scan_failed: false,
            before: 0,
            backs: false,
            batches: 0,
            saving: false,
            leaving: false,
            notes: None,
        }
    }

    /// La personne a choisi le nom elle-même.
    fn renamed(&self) -> bool {
        self.name != self.automatic && self.proposed.as_ref() != Some(&self.name)
    }

    /// Dossier reconnu au contenu, sinon tiré du nom. Le nom choisi par la personne décide seul.
    fn filed(&self) -> Option<PathBuf> {
        if let Some(folder) = self.suggested.as_ref().filter(|_| !self.renamed()) {
            return Some(folder.clone()).filter(|f| *f != self.folder);
        }
        // Un nom donné d'office ne dit rien du document.
        let named = self.name != self.automatic;
        named.then(|| naming::filing(&self.name, &self.folder, &self.folders, &self.neighbours)).flatten()
    }

    fn target(&self) -> PathBuf {
        self.filed().filter(|_| self.by_name).unwrap_or_else(|| self.folder.clone())
    }

    pub fn write(&self, history: &mut History) -> Result<Vec<PathBuf>> {
        if self.pages.is_empty() {
            return Ok(Vec::new());
        }
        write(history, &documents(&self.pages, self.finish), &self.target(), &self.name, self.notes.as_ref())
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

/// Pages de chaque document à écrire.
fn documents(pages: &[Sheet], finish: Finish) -> Vec<Vec<Vec<u8>>> {
    let blank = |sheet: &Sheet| sheet.blank && (finish.drop_blank || finish.split_on_blank);
    let mut all = vec![Vec::new()];
    for sheet in pages {
        if (blank(sheet) && finish.split_on_blank) || (finish.one_per_file && !blank(sheet)) {
            all.push(Vec::new());
        }
        if !blank(sheet) && let Some(last) = all.last_mut() {
            last.push(sheet.pdf.clone());
        }
    }
    all.retain(|pages| !pages.is_empty());
    if all.is_empty() {
        // Rien que des pages blanches : les garder vaut mieux que tout perdre.
        all.push(pages.iter().map(|sheet| sheet.pdf.clone()).collect());
    }
    all
}

fn write(history: &mut History, documents: &[Vec<Vec<u8>>], folder: &Path, name: &str, notes: Option<&Info>) -> Result<Vec<PathBuf>> {
    let digits = documents.len().to_string().len();
    let mut create = Vec::new();
    for (i, pages) in documents.iter().enumerate() {
        let mut bytes = pages::join(pages)?;
        if let Some(notes) = notes {
            bytes = pages::complete_info(&bytes, notes)?;
        }
        let name = name.trim();
        let stem = if documents.len() == 1 { name.to_owned() } else { format!("{name} - {:0digits$}", i + 1) };
        create.push(NewFile { folder, stem, bytes });
    }
    history.change("Numériser", Change { new_folder: Some(folder), create, ..Default::default() })
}

/// Nettoie une page, et dit si elle est blanche. Son texte y est écrit si on l'a demandé.
fn finished(page: ScannedPage, finish: Finish) -> Result<(Vec<u8>, RgbImage, bool)> {
    let gray = !page.image.color().has_color();
    let bilevel = gray && page.image.to_luma8().iter().all(|&v| v == 0 || v == 255);
    let mut image = page.image.into_rgb8();
    let mut ops = Vec::new();
    if finish.turn > 0 {
        ops.push(Op::Quarter(finish.turn));
    }
    for (wanted, op) in [
        (finish.edges, Op::CleanEdges),
        (finish.straighten, Op::Straighten),
        (finish.holes, Op::FillHoles),
        (finish.specks, Op::Despeckle),
        (finish.enhance, Op::Enhance),
        // Redresser crée des gris : le noir et blanc reste léger.
        (bilevel, Op::BlackAndWhite),
    ] {
        if wanted {
            ops.push(op);
        }
    }
    if ops.len() > usize::from(bilevel) {
        image = ops.into_iter().fold(image, retouch::apply);
    }
    let blank = retouch::is_blank(&image);
    let whole = if gray { DynamicImage::from(image.clone()).into_luma8().into() } else { image.clone().into() };
    let mut pdf = pages::scanned_page(whole, page.resolution)?;
    // Une page que Windows n'a pas su lire reste une simple image.
    if finish.searchable && !blank && let Ok(words) = liasse_devices::read_image(image.clone()) {
        pdf = compose::write_words(pages::load(&pdf)?, &[(0, words)])?;
    }
    Ok((pdf, image, blank))
}

/// Cherche un nom et un dossier dans le texte de la première page.
fn suggest(engine: Arc<Engine>, post: Post, roots: Vec<PathBuf>, image: RgbImage) {
    std::thread::spawn(move || {
        let words = liasse_devices::read_image(image).unwrap_or_default();
        let today = chrono::Local::now().date_naive();
        let today = naming::Day { year: today.year(), month: today.month(), day: today.day() };
        let (found, folder) = engine.recognise(&liasse_core::words::text(&words, None), &roots, today);
        post.device(News::Named { name: found.name(), folder });
    });
}

/// Profils de PaperPort : couleur, résolution, et texte écrit dans le PDF.
const PROFILES: [(&str, Color, u32, bool); 5] = [
    ("Document en noir et blanc", Color::BlackAndWhite, 300, false),
    ("Document en niveaux de gris", Color::Gray, 300, false),
    ("Document en couleur", Color::Color, 300, false),
    ("Photo en couleur", Color::Color, 600, false),
    ("PDF avec texte à chercher", Color::Color, 300, true),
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
        self.quick_failed = false;
        if self.settings.scanner.is_some() {
            self.start_scan(false, false);
        } else {
            self.find_scanners(true);
        }
    }

    /// `vendor` : passer cette fois par la fenêtre du scanner.
    fn start_scan(&mut self, backs: bool, vendor: bool) {
        let (Some(scanner), Some(folder)) = (self.settings.scanner.clone(), self.desktop.folder.clone()) else { return };
        let notes = self.settings.notes_for(&folder).cloned();
        let settings = &self.settings;
        let capture = self.capture.get_or_insert_with(|| Capture { notes, ..Capture::new(folder, settings) });
        capture.finish = settings.finish;
        if capture.running || capture.saving {
            return;
        }
        (capture.running, capture.error, capture.leaving) = (true, None, false);
        (capture.before, capture.backs) = (capture.pages.len(), backs);
        capture.cancel = Arc::default();
        self.dialog = Some(Dialog::Capture);
        let (cancel, post, settings) = (capture.cancel.clone(), self.post.clone(), self.settings.scan);
        let (own_dialog, owner) = (vendor || self.settings.scan_dialog, self.handle);
        let finish = self.settings.finish;
        let (engine, roots) = (self.engine.clone(), self.settings.root_paths());
        capture.reading = self.settings.scan_name.from_content && capture.pages.is_empty();
        let nameless = AtomicBool::new(capture.reading);
        std::thread::spawn(move || {
            let page = |page: ScannedPage| -> Result<()> {
                let (pdf, image, blank) = finished(page, finish)?;
                let preview = DynamicImage::from(image.clone()).thumbnail(420, 420).into_rgba8();
                post.device(News::Page { pdf, preview, blank });
                if !blank && nameless.swap(false, Ordering::Relaxed) {
                    suggest(engine.clone(), post.clone(), roots.clone(), image);
                }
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
                    self.start_scan(false, false);
                } else if next {
                    self.settings.pane = Pane::Scan;
                    self.quick_failed = true;
                    if self.quick {
                        return;
                    }
                    self.toast("Aucun scanner trouvé. Vérifiez qu'il est allumé et ajouté dans Windows.", true);
                }
            }
            News::Named { name, folder } => {
                let Some(capture) = &mut self.capture else { return };
                capture.reading = false;
                if capture.saving {
                    return;
                }
                if let Some(name) = name.filter(|_| capture.name == capture.automatic) {
                    capture.name.clone_from(&name);
                    capture.proposed = Some(name);
                }
                capture.suggested = folder;
                if !capture.running && !self.settings.scan_assistant && capture.error.is_none() {
                    self.save_capture();
                }
            }
            News::Page { pdf, preview, blank } => {
                let Some(capture) = &mut self.capture else { return };
                let size = [preview.width() as usize, preview.height() as usize];
                let preview = egui::ColorImage::from_rgba_unmultiplied(size, &preview);
                capture.preview = Some(self.ctx.load_texture("apercu", preview, TextureOptions::LINEAR));
                Arc::make_mut(&mut capture.pages).push(Sheet { pdf, blank });
            }
            News::Scanned(result) => {
                let Some(capture) = &mut self.capture else { return };
                capture.running = false;
                let arrived = capture.pages.len() > capture.before;
                capture.batches += usize::from(arrived);
                if capture.backs && arrived {
                    capture.interleave();
                }
                capture.scan_failed = result.is_err();
                capture.error = result.err().or(capture.error.take());
                let error = capture.error.is_some();
                if capture.pages.is_empty() && !error {
                    // Arrêté, ou fenêtre du fabricant refermée.
                    self.end_capture();
                } else if !self.settings.scan_assistant && !error {
                    // Le nom et le dossier viennent du texte : l'attendre, sauf si tout est blanc.
                    if !capture.reading || capture.pages.iter().all(|sheet| sheet.blank) {
                        self.save_capture();
                    }
                }
            }
            News::Linked(Ok(())) => self.toast("Le bouton du scanner ouvrira Liasse.", false),
            News::Linked(Err(e)) => self.toast(e, true),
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
        self.capture.get_or_insert_with(|| Capture::new(folder, &self.settings));
        self.dialog = Some(Dialog::Capture);
        self.device_news(News::Page { pdf: page, preview: RgbaImage::new(2, 3), blank: false });
    }

    #[cfg(test)]
    pub fn name_capture(&mut self, name: &str) {
        self.capture.as_mut().unwrap().name = name.to_owned();
    }

    fn save_capture(&mut self) {
        if self.busy.is_some() {
            self.toast("Une opération est en cours. Réessayez dans un instant.", true);
            return;
        }
        let Some(capture) = &mut self.capture else { return };
        capture.saving = true;
        let (pages, folder, name) = (documents(&capture.pages, capture.finish), capture.target(), capture.name.clone());
        let filed = folder != capture.folder;
        let notes = self.settings.notes_for(&folder).cloned().or_else(|| capture.notes.clone());
        self.run("Enregistrement", vec![], move |history| {
            let select = write(history, &pages, &folder, &name, notes.as_ref())?;
            let message = Some(match select.as_slice() {
                [only] if filed => format!("Rangé dans « {} » : {}", name_of(&folder), name_of(only)),
                [only] => format!("Enregistré : {}", name_of(only)),
                _ if filed => format!("{} documents rangés dans « {} ».", select.len(), name_of(&folder)),
                _ => format!("{} documents enregistrés.", select.len()),
            });
            Ok(Done { select, message, ..Default::default() })
        });
    }

    /// L'enregistrement est fini. Raté, les pages restent là pour réessayer.
    pub fn capture_saved(&mut self, result: Result<(), String>) {
        match (result, &mut self.capture) {
            (Ok(()), _) => self.end_capture(),
            (Err(e), Some(capture)) if capture.saving => (capture.saving, capture.scan_failed, capture.error) = (false, false, Some(e)),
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
            let new = ui.add_enabled_ui(!settings.scan_dialog, |ui| scan_settings(ui, settings)).inner;
            if new {
                self.dialog = Some(Dialog::SaveProfile { name: String::new() });
            }
            ui.add_space(8.0);
            egui::CollapsingHeader::new("Après la numérisation").default_open(true).show(ui, |ui| finish_settings(ui, &mut self.settings));
            egui::CollapsingHeader::new("Numériser plus vite").show(ui, |ui| self.quick_scan(ui));
        });
    }

    /// Bouton du scanner et raccourci : numériser sans ouvrir le bureau.
    fn quick_scan(&mut self, ui: &mut Ui) {
        if ui.button("Raccourci sur le bureau de Windows").on_hover_text("Un double clic dessus numérisera aussitôt.").clicked() {
            let made = std::thread::spawn(|| {
                let place = dirs::desktop_dir().context("bureau introuvable")?.join("Numériser.lnk");
                shell::shortcut(&place, &std::env::current_exe()?, crate::SCAN)
            });
            match made.join().unwrap_or_else(|_| bail!("Le raccourci n'a pas pu être créé.")) {
                Ok(()) => self.toast("Raccourci « Numériser » créé sur le bureau de Windows.", false),
                Err(e) => self.toast(format!("{e:#}"), true),
            }
        }
        let scanner = self.settings.scanner.clone();
        if ui.add_enabled(scanner.is_some(), egui::Button::new("Utiliser le bouton du scanner"))
            .on_hover_text("Appuyer sur « Numériser » sur l'appareil ouvrira Liasse. Certains fabricants ne le permettent pas.")
            .clicked()
            && let Some(scanner) = scanner
        {
            let post = self.post.clone();
            std::thread::spawn(move || {
                let work = || -> Result<()> {
                    let command = format!("\"{}\" {}", std::env::current_exe()?.display(), crate::SCAN);
                    scan::link_button(&current_id(&scanner)?, &command)
                };
                post.device(News::Linked(work().map_err(|e| format!("{e:#}"))));
            });
        }
    }

    /// Fenêtre réduite à l'assistant : bouton du scanner, ou raccourci « Numériser ».
    pub fn quick_window(&mut self, ui: &mut Ui) {
        let waiting = self.scanners.searching || self.busy.is_some() || self.capture.is_some();
        ui.vertical_centered(|ui| {
            ui.add_space(30.0);
            if self.scanners.searching {
                ui.heading("Recherche du scanner…");
            } else if !waiting && self.quick_failed {
                ui.heading("Aucun scanner trouvé");
                ui.label("Vérifiez qu'il est allumé et relié au PC.");
                ui.add_space(10.0);
                if ui.button("Réessayer").clicked() {
                    self.scan_now();
                }
            }
        });
        // Tout est enregistré, ou abandonné.
        if !waiting && !self.quick_failed {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    pub fn move_capture(&mut self, folder: PathBuf) {
        if let Some(capture) = &mut self.capture {
            capture.notes = self.settings.notes_for(&folder).cloned();
            // Choisi à la main : le nom ne décide plus.
            (capture.folder, capture.by_name) = (folder, false);
        }
    }

    pub fn capture_assistant(&mut self, ui: &mut Ui) -> Outcome {
        let p = theme::palette(ui.ctx());
        let Some(capture) = &mut self.capture else { return Outcome::Cancel };
        ui.heading("Assistant de capture");
        let count = capture.pages.len();
        // Les boutons doivent tenir à l'écran, même avec de grands textes.
        let height = (ui.ctx().content_rect().height() - 395.0).clamp(60.0, 250.0);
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
        let target = capture.target();
        let new = if target.exists() { "" } else { " (nouveau)" };
        ui.label(RichText::new(format!("Dans le dossier « {} »{new}", name_of(&target))).color(p.muted));
        if let Some(filed) = capture.filed() {
            let reason = if capture.suggested.as_ref() == Some(&filed) && !capture.renamed() { "contenu" } else { "nom" };
            ui.checkbox(&mut capture.by_name, format!("Ranger dans « {} » d'après le {reason}", name_of(&filed)));
        }
        let mut elsewhere = false;
        ui.horizontal_wrapped(|ui| {
            if let Some(folder) = capture.suggested.clone().filter(|folder| *folder != target && *folder != capture.folder) {
                let text = RichText::new(format!("Ranger plutôt dans « {} »", name_of(&folder))).strong();
                if ui.add(egui::Button::new(text).fill(p.accent_soft)).on_hover_text(folder.display().to_string()).clicked() {
                    (capture.folder, capture.suggested, capture.by_name) = (folder, None, false);
                }
            }
            elsewhere = ui.button("Autre dossier…").clicked();
        });
        let blank = capture.pages.iter().filter(|sheet| sheet.blank).count();
        if blank > 0 && capture.finish.drop_blank {
            let text = if blank > 1 { format!("{blank} pages blanches seront retirées.") } else { "Une page blanche sera retirée.".into() };
            ui.horizontal(|ui| {
                ui.label(text);
                if ui.button("Les garder").clicked() {
                    capture.finish.drop_blank = false;
                }
            });
        }
        if elsewhere {
            self.choose_scan_folder();
            return Outcome::Stay;
        }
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
        let (mut vendor, mut copied) = (false, false);
        let refused = capture.scan_failed && capture.error.is_some();
        ui.add_enabled_ui(idle, |ui| {
            let wide = vec2(380.0, 34.0);
            let more = if count == 0 { "Réessayer" } else { "Numériser d'autres pages" };
            if ui.add(egui::Button::new(more).min_size(wide)).clicked() {
                again = Some(false);
            }
            if refused && !self.settings.scan_dialog {
                let own = egui::Button::new("Essayer avec la fenêtre du scanner").min_size(wide);
                if ui.add(own).on_hover_text("Le programme du fabricant fera tous les réglages.").clicked() {
                    (again, vendor) = (Some(false), true);
                }
            }
            let other = egui::Button::new("Numériser l'autre face").min_size(wide);
            if flip && ui.add(other).on_hover_text("Retournez tout le paquet, puis remettez-le dans le chargeur.").clicked() {
                again = Some(true);
            }
            let done = egui::Button::new(RichText::new("Terminé : enregistrer").strong()).min_size(wide).fill(p.accent_soft);
            save = ui.add_enabled(count > 0 && named, done).clicked();
            ui.horizontal(|ui| {
                leave = ui.button("Abandonner").clicked();
                if refused && ui.button("Copier les détails de l'erreur").clicked() {
                    let error = capture.error.as_deref().unwrap_or_default();
                    ui.ctx().copy_text(format!("{error}\n{}", liasse_devices::scan_report()));
                    copied = true;
                }
            });
        });
        if copied {
            self.toast("Détails copiés. Vous pouvez les coller dans un message.", false);
        }
        if let Some(backs) = again {
            self.start_scan(backs, vendor);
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

/// Rend vrai quand la personne veut garder ces réglages sous un nom.
fn scan_settings(ui: &mut Ui, settings: &mut Settings) -> bool {
    let (scan, finish) = (&mut settings.scan, &mut settings.finish);
    let own = settings.profiles.iter().position(|p| (p.scan, p.finish) == (*scan, *finish));
    let fits = |(_, color, resolution, searchable): &(&str, Color, u32, bool)| {
        (*color, *resolution, *searchable) == (scan.color, scan.resolution, finish.searchable)
    };
    let before = own.map(|i| i + PROFILES.len()).or_else(|| PROFILES.iter().position(fits));
    let mut profile = before;
    let names = PROFILES.iter().map(|(name, ..)| *name).chain(settings.profiles.iter().map(|p| p.name.as_str()));
    let all: Vec<_> = names.enumerate().map(|(i, name)| (Some(i), name)).collect();
    choice(ui, "Profil à utiliser", &mut profile, &all, "Personnalisé");
    if profile != before && let Some(i) = profile {
        match i.checked_sub(PROFILES.len()) {
            Some(i) => (*scan, *finish) = (settings.profiles[i].scan, settings.profiles[i].finish),
            None => {
                let (_, color, resolution, searchable) = PROFILES[i];
                (scan.color, scan.resolution, finish.searchable) = (color, resolution, searchable);
            }
        }
    }
    let mut save = false;
    ui.horizontal(|ui| {
        save = ui.button("Garder ce profil…").on_hover_text("Retrouver ces réglages par leur nom.").clicked();
        if let Some(i) = own && ui.button("Supprimer").clicked() {
            settings.profiles.remove(i);
        }
    });
    ui.add_space(4.0);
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
    save
}

fn finish_settings(ui: &mut Ui, settings: &mut Settings) {
    let finish = &mut settings.finish;
    choice(ui, "Tourner", &mut finish.turn, &[(0, "Non"), (1, "Vers la droite"), (2, "Tête en bas"), (3, "Vers la gauche")], "Non");
    for (value, name) in [
        (&mut finish.straighten, "Redresser"),
        (&mut finish.edges, "Effacer les bords noirs"),
        (&mut finish.holes, "Effacer les perforations"),
        (&mut finish.specks, "Effacer les taches"),
        (&mut finish.enhance, "Fond blanc, texte plus noir"),
        (&mut finish.drop_blank, "Retirer les pages blanches"),
        (&mut finish.split_on_blank, "Page blanche : nouveau document"),
        (&mut finish.one_per_file, "Un document par page"),
        (&mut finish.searchable, "Écrire le texte lu dans le PDF"),
    ] {
        ui.checkbox(value, name);
    }
    ui.checkbox(&mut settings.scan_by_name, "Ranger tout seul dans le bon dossier")
        .on_hover_text("D'après le nom ou le contenu. « Adanev 12 25 » ira dans le dossier « Adanev », créé s'il n'existe pas.");
    ui.add_space(6.0);
    let name = &mut settings.scan_name;
    let label = ui.label("Nom automatique");
    ui.add(egui::TextEdit::singleline(&mut name.before).desired_width(f32::INFINITY)).labelled_by(label.id);
    ui.checkbox(&mut name.date, "Ajouter la date");
    ui.checkbox(&mut name.time, "Ajouter l'heure");
    ui.checkbox(&mut name.from_content, "Reconnaître le document d'après son texte");
    ui.weak(format!("Exemple : {}", name.now()));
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

    fn sheet(n: u8) -> Sheet {
        Sheet { pdf: vec![n], blank: n == 0 }
    }

    #[test]
    fn blank_pages_are_dropped_or_separate_documents() {
        let pages = [1, 0, 2, 3].map(sheet);
        let split = |finish| documents(&pages, finish).iter().map(|d| d.concat()).collect::<Vec<_>>();
        let none = Finish::default();
        assert_eq!(split(none), [vec![1, 0, 2, 3]]);
        assert_eq!(split(Finish { drop_blank: true, ..none }), [vec![1, 2, 3]]);
        assert_eq!(split(Finish { split_on_blank: true, ..none }), [vec![1], vec![2, 3]]);
        assert_eq!(split(Finish { one_per_file: true, drop_blank: true, ..none }), [vec![1], vec![2], vec![3]]);
        assert_eq!(documents(&[sheet(0)], Finish { drop_blank: true, ..none }), [[vec![0]]]);
    }

    #[test]
    fn a_tilted_page_is_straightened_and_a_blank_one_recognised() {
        let finish = Finish { turn: 1, ..Finish::default() };
        let page = |image: RgbImage| ScannedPage { image: image.into(), resolution: 100 };
        let (pdf, image, blank) = finished(page(RgbImage::from_pixel(300, 400, image::Rgb([250; 3]))), finish).unwrap();
        assert!(blank && image.dimensions() == (400, 300) && pdf.starts_with(b"%PDF"));
    }

    #[test]
    fn backs_scanned_last_sheet_first_are_put_between_the_fronts() {
        let mut capture = Capture::new(PathBuf::new(), &Settings::default());
        capture.pages = Arc::new([1, 3, 5, 6, 4, 2].map(sheet).to_vec());
        capture.before = 3;
        capture.interleave();
        assert_eq!(*capture.pages, [1, 2, 3, 4, 5, 6].map(sheet));
        assert!(capture.error.is_none());
    }

    #[test]
    fn a_missing_back_leaves_the_pages_as_they_came() {
        let mut capture = Capture::new(PathBuf::new(), &Settings::default());
        capture.pages = Arc::new([1, 3, 2].map(sheet).to_vec());
        capture.before = 2;
        capture.interleave();
        assert_eq!(*capture.pages, [1, 3, 2].map(sheet));
        assert!(capture.error.is_some());
    }
}
