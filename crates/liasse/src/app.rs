//! État de l'application, exécution des commandes, cadre de la fenêtre.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui::{self, Align, Context, Frame, Key, Layout, Margin, Panel, RichText, Ui};
use egui_phosphor::regular as ph;
use liasse_core::annot;
use liasse_core::engine::{Engine, Event, SearchQuery};
use liasse_core::index::{Hit, Matching};
use liasse_core::library::{self, Change, History, Kind, NewFile, Stamp};
use liasse_core::pages::{self, Info};

use crate::command::{Command, TABS, Tab};
use crate::desktop::Desktop;
use crate::dialog::{Dialog, TextTarget};
use crate::scan::{Listing, Request, Scanner};
use crate::settings::{Root, Settings, ThemeChoice, ViewMode};
use crate::theme;
use crate::viewer::{Tool, Viewer, Zoom};
use crate::widgets::{ThumbStore, quick_button, ribbon_button};

/// Tailles proposées pour toute l'interface.
const SCALES: [f32; 4] = [1.0, 1.15, 1.3, 1.5];

/// Résultat d'une opération sur les fichiers.
#[derive(Default)]
pub struct Done {
    /// Éléments à sélectionner ensuite.
    pub select: Vec<PathBuf>,
    pub message: Option<String>,
    /// Le document ouvert a changé de chemin.
    pub moved: Option<(PathBuf, PathBuf)>,
    /// L'ordre des pages a changé : les rendus gardés ne valent plus rien.
    pub pages_changed: bool,
}

enum Message {
    Done(Result<Done, String>, Option<String>),
    Picked(Picked),
}

/// Réponse d'une fenêtre de choix de fichiers du système.
enum Picked {
    Import(PathBuf, Vec<PathBuf>),
    Root(PathBuf),
    Insert(PathBuf, usize, PathBuf),
}

struct Toast {
    text: String,
    error: bool,
    until: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    Folder,
    #[default]
    Subfolders,
    Everywhere,
}

#[derive(Default)]
pub struct SearchState {
    pub text: String,
    pub scope: Scope,
    pub matching: Matching,
    /// `None` tant qu'aucune réponse n'est arrivée.
    pub hits: Option<Vec<Hit>>,
    sent: Option<SearchQuery>,
    focus: bool,
}

pub struct App {
    pub engine: Arc<Engine>,
    pub settings: Settings,
    saved: Settings,
    data: PathBuf,
    pub scanner: Scanner,
    pub listings: HashMap<PathBuf, Listing>,
    pub thumbs: ThumbStore,
    pub desktop: Desktop,
    pub viewer: Option<Viewer>,
    pub search: SearchState,
    pub dialog: Option<Dialog>,
    pub tab: Tab,
    history: Arc<Mutex<History>>,
    undo_label: Option<String>,
    pub busy: Option<String>,
    inbox: Receiver<Message>,
    outbox: Sender<Message>,
    toasts: Vec<Toast>,
    indexing: usize,
    now: f64,
}

impl App {
    pub fn new(ctx: &Context, data: PathBuf) -> Result<Self> {
        let repaint = ctx.clone();
        let engine = Arc::new(Engine::start(&data, move || repaint.request_repaint())?);
        let repaint = ctx.clone();
        let scanner = Scanner::start(move || repaint.request_repaint());
        let mut settings = Settings::load(&data);
        if settings.roots.is_empty()
            && let Some(documents) = dirs::document_dir()
        {
            let path = documents.join("Liasse");
            if std::fs::create_dir_all(&path).is_ok() {
                settings.roots.push(Root { path, color: 0 });
            }
        }
        let undo = data.join("annulation");
        purge_old_backups(&undo);
        let history = History::new(undo.join(std::process::id().to_string()))?;
        let (outbox, inbox) = unbounded();
        let mut app = Self {
            engine,
            saved: settings.clone(),
            desktop: Desktop::default(),
            settings,
            data,
            scanner,
            listings: HashMap::new(),
            thumbs: ThumbStore::default(),
            viewer: None,
            search: SearchState::default(),
            dialog: None,
            tab: Tab::Desktop,
            history: Arc::new(Mutex::new(history)),
            undo_label: None,
            busy: None,
            inbox,
            outbox,
            toasts: Vec::new(),
            indexing: 0,
            now: 0.0,
        };
        app.apply_theme(ctx);
        ctx.set_zoom_factor(app.settings.interface_scale.clamp(SCALES[0], SCALES[SCALES.len() - 1]));
        if let Some(root) = app.settings.roots.first() {
            app.go_to(root.path.clone());
        }
        app.engine.sync(app.settings.root_paths());
        Ok(app)
    }

    pub fn with_document(mut self, path: Option<OsString>) -> Self {
        if let Some(path) = path.map(PathBuf::from).filter(|p| p.is_file()) {
            self.open(path);
        }
        self
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        let until = self.now + if error { 9.0 } else { 4.0 };
        self.toasts.push(Toast { text: text.into(), error, until });
    }

    pub fn go_to(&mut self, folder: PathBuf) {
        let _ = self.scanner.requests.send(Request::Watch(folder.clone()));
        self.desktop.go_to(folder);
        self.search.text.clear();
    }

    pub fn open(&mut self, path: PathBuf) {
        if !Kind::of(&path).viewable() {
            self.open_external(&path);
            return;
        }
        match Stamp::of(&path) {
            Ok(stamp) => {
                self.engine.open(path.clone(), stamp, None);
                self.viewer = Some(Viewer::new(path, stamp));
                self.tab = Tab::Page;
            }
            Err(e) => self.toast(format!("Impossible d'ouvrir ce document : {e}"), true),
        }
    }

    fn open_external(&mut self, path: &Path) {
        if let Err(e) = open::that_detached(path) {
            self.toast(format!("Aucun programme n'a pu ouvrir ce fichier : {e}"), true);
        }
    }

    /// Lance une opération sur les fichiers hors du fil d'affichage, une seule à la fois.
    pub fn run(
        &mut self,
        label: &str,
        touched: Vec<PathBuf>,
        work: impl FnOnce(&mut History) -> Result<Done> + Send + 'static,
    ) {
        if self.busy.is_some() {
            self.toast("Une opération est déjà en cours.", true);
            return;
        }
        self.busy = Some(label.to_owned());
        let (engine, history, outbox) = (self.engine.clone(), self.history.clone(), self.outbox.clone());
        std::thread::spawn(move || {
            for path in &touched {
                engine.release(path);
            }
            let mut history = history.lock().unwrap_or_else(|e| e.into_inner());
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&mut history)))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("l'opération a échoué")))
                .map_err(|e| format!("{e:#}"));
            let _ = outbox.send(Message::Done(result, history.undo_label().map(str::to_owned)));
        });
    }

    fn pick(&self, choose: impl FnOnce() -> Option<Picked> + Send + 'static) {
        let outbox = self.outbox.clone();
        std::thread::spawn(move || {
            if let Some(picked) = choose() {
                let _ = outbox.send(Message::Picked(picked));
            }
        });
    }

    /// Éléments visés : le document ouvert, sinon la sélection.
    pub fn targets(&self) -> Vec<PathBuf> {
        match &self.viewer {
            Some(viewer) => vec![viewer.path.clone()],
            None => self.desktop.selected_in_order(),
        }
    }

    pub fn enabled(&self, command: Command) -> bool {
        use Command::*;
        let targets = self.targets();
        let kinds: Vec<_> = targets.iter().map(|p| Kind::of(p)).collect();
        let one = targets.len() == 1;
        let one_pdf = one && kinds[0] == Kind::Pdf;
        let viewer = self.viewer.as_ref().filter(|v| v.ready());
        let editable = viewer.is_some_and(|v| v.kind == Kind::Pdf);
        // Des annotations pas encore écrites : le fichier va changer d'un instant à l'autre.
        let settled = self.viewer.as_ref().is_none_or(|v| v.edits.is_empty());
        let pages = viewer.map_or(0, Viewer::page_count);
        match command {
            Import | NewFolder => self.desktop.folder.is_some() && self.viewer.is_none(),
            AddRoot | Refresh | ToggleFolders | ToggleTheme | Enlarge | About => true,
            ViewThumbnails | ViewDetails => self.viewer.is_none(),
            Undo => self.undo_label.is_some() && self.busy.is_none(),
            SelectAll => self.viewer.is_none(),
            Find => true,
            Open => one && self.viewer.is_none(),
            OpenExternal | Reveal => one,
            Rename => settled && one,
            Properties => settled && one_pdf,
            Duplicate | Delete => settled && !targets.is_empty(),
            Stack => targets.len() > 1 && kinds.iter().all(|k| k.viewable()),
            Unstack => settled && one_pdf,
            ToPdf => !kinds.is_empty() && kinds.iter().all(|&k| k == Kind::Image),
            RotateLeft | RotateRight => (settled && editable) || (self.viewer.is_none() && one_pdf),
            Back => self.viewer.is_some(),
            PreviousPage | NextPage | ZoomIn | ZoomOut | FitWidth | FitPage | ActualSize => viewer.is_some(),
            MovePageUp | MovePageDown | DeletePages => settled && editable && pages > 1,
            InsertPages | ExtractPages => settled && editable,
            CopyText => editable,
            ToolHand => viewer.is_some(),
            ToolText | ToolHighlight | ToolPencil | ToolLine | ToolArrow | ToolRectangle | ToolTextBox
            | ToolNote | ToolStamp => editable,
            DeleteAnnotation => viewer.is_some_and(|v| v.selected_annotation.is_some()),
        }
    }

    fn active(&self, command: Command) -> bool {
        match command {
            Command::ViewThumbnails => self.settings.view == ViewMode::Thumbnails,
            Command::ViewDetails => self.settings.view == ViewMode::Details,
            Command::ToggleFolders => self.settings.show_folders,
            _ => self
                .viewer
                .as_ref()
                .is_some_and(|v| Tool::from_command(command) == Some(v.tool)),
        }
    }

    pub fn execute(&mut self, ctx: &Context, command: Command) {
        use Command::*;
        if !self.enabled(command) {
            return;
        }
        let targets = self.targets();
        if let Some(tool) = Tool::from_command(command) {
            if let Some(viewer) = &mut self.viewer {
                viewer.tool = tool;
                viewer.selected_annotation = None;
            }
            return;
        }
        match command {
            Import => {
                let Some(folder) = self.desktop.folder.clone() else { return };
                self.pick(move || {
                    let files = rfd::FileDialog::new().set_title("Importer des documents").pick_files()?;
                    Some(Picked::Import(folder, files))
                });
            }
            NewFolder => {
                if let Some(parent) = self.desktop.folder.clone() {
                    self.dialog = Some(Dialog::NewFolder { parent, name: String::new() });
                }
            }
            AddRoot => self.pick(|| {
                rfd::FileDialog::new().set_title("Ajouter un dossier").pick_folder().map(Picked::Root)
            }),
            Undo => {
                let open: Vec<_> = self.viewer.iter().map(|v| v.path.clone()).collect();
                self.run("Annulation", open, |history| {
                    let label = history.undo()?;
                    Ok(Done {
                        message: label.map(|l| format!("Annulé : {l}")),
                        pages_changed: true,
                        ..Default::default()
                    })
                });
            }
            Refresh => self.refresh(),
            ViewThumbnails => self.settings.view = ViewMode::Thumbnails,
            ViewDetails => self.settings.view = ViewMode::Details,
            ToggleFolders => self.settings.show_folders ^= true,
            ToggleTheme => {
                self.settings.theme = match ctx.theme() {
                    egui::Theme::Light => ThemeChoice::Dark,
                    egui::Theme::Dark => ThemeChoice::Light,
                };
                self.apply_theme(ctx);
            }
            Enlarge => {
                let next = SCALES.into_iter().find(|&s| s > self.settings.interface_scale + 0.01);
                self.settings.interface_scale = next.unwrap_or(SCALES[0]);
                ctx.set_zoom_factor(self.settings.interface_scale);
                self.toasts.retain(|t| t.error);
                self.toast(format!("Taille de l'affichage : {:.0} %", self.settings.interface_scale * 100.0), false);
            }
            About => self.dialog = Some(Dialog::About),
            Open => self.open(targets[0].clone()),
            OpenExternal => self.open_external(&targets[0]),
            Reveal => {
                if let Err(e) = reveal(&targets[0]) {
                    self.toast(format!("Impossible d'ouvrir l'Explorateur : {e}"), true);
                }
            }
            Rename => {
                let path = targets[0].clone();
                let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                self.dialog = Some(Dialog::Rename { path, name });
            }
            Properties => {
                let path = targets[0].clone();
                if let Ok(stamp) = Stamp::of(&path) {
                    self.engine.open(path.clone(), stamp, None);
                    self.dialog = Some(Dialog::Properties { path, info: None });
                }
            }
            Duplicate => self.run("Copie", vec![], move |history| {
                let mut select = Vec::new();
                for path in &targets {
                    let folder = path.parent().unwrap_or(Path::new("."));
                    select.extend(history.import(std::slice::from_ref(path), folder)?);
                }
                Ok(Done { select, ..Default::default() })
            }),
            Delete => {
                if self.viewer.is_some() {
                    self.close_viewer();
                }
                self.delete(targets);
            }
            SelectAll => self.desktop.select_all(),
            Stack => self.stack(targets),
            Unstack => {
                self.close_viewer();
                let path = targets[0].clone();
                self.run("Séparation", targets, move |history| {
                    let parts = pages::unstack(&path)?;
                    if parts.len() < 2 {
                        return Ok(Done {
                            message: Some("Ce document n'a qu'une page.".into()),
                            ..Default::default()
                        });
                    }
                    let folder = path.parent().unwrap_or(Path::new("."));
                    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                    let create = pages::unstacked_names(&stem, parts.len())
                        .into_iter()
                        .zip(parts)
                        .map(|(stem, bytes)| NewFile { folder, stem, bytes })
                        .collect();
                    let discard = std::slice::from_ref(&path);
                    let select = history.change("Séparer", Change { replace: None, create, discard })?;
                    Ok(Done { select, ..Default::default() })
                });
            }
            ToPdf => self.run("Conversion", vec![], move |history| {
                let mut create = Vec::new();
                for path in &targets {
                    create.push(NewFile {
                        folder: path.parent().unwrap_or(Path::new(".")),
                        stem: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                        bytes: pages::image_to_pdf(path)?,
                    });
                }
                let select = history.change("Convertir en PDF", Change { create, ..Default::default() })?;
                Ok(Done { select, message: Some("PDF créé à côté de l'image.".into()), ..Default::default() })
            }),
            RotateLeft | RotateRight => {
                let degrees = if command == RotateLeft { -90 } else { 90 };
                let chosen = self.viewer.as_ref().map(Viewer::chosen_pages);
                self.edit_pages(targets[0].clone(), "Tourner", move |path| {
                    let pages = match chosen {
                        Some(pages) => pages,
                        None => (0..pages::open(path)?.page_iter().count()).collect(),
                    };
                    pages::rotate(path, &pages, degrees)
                });
            }
            Back => self.close_viewer(),
            Find => match &mut self.viewer {
                Some(viewer) => viewer.open_find(),
                None => self.search.focus = true,
            },
            CopyText => {
                if let Some(v) = &self.viewer {
                    self.engine.text(v.path.clone(), v.stamp, v.current, None);
                }
            }
            MovePageUp | MovePageDown => {
                let Some(viewer) = &self.viewer else { return };
                let chosen = viewer.chosen_pages();
                let (first, last) = (chosen[0], chosen[chosen.len() - 1]);
                let before = if command == MovePageUp { first.saturating_sub(1) } else { last + 2 };
                self.move_pages(chosen, before);
            }
            InsertPages => {
                let Some(viewer) = &self.viewer else { return };
                let (path, at) = (viewer.path.clone(), viewer.current + 1);
                self.pick(move || {
                    let file = rfd::FileDialog::new()
                        .set_title("Insérer un document")
                        .add_filter(
                            "PDF et images",
                            &["pdf", "jpg", "jpeg", "png", "tif", "tiff", "bmp", "gif", "webp"],
                        )
                        .pick_file()?;
                    Some(Picked::Insert(path, at, file))
                });
            }
            ExtractPages => {
                let Some(viewer) = &self.viewer else { return };
                let (path, chosen) = (viewer.path.clone(), viewer.chosen_pages());
                self.run("Extraction", vec![], move |history| {
                    let bytes = pages::extract(&path, &chosen)?;
                    let stem = format!("{} - extrait", path.file_stem().unwrap_or_default().to_string_lossy());
                    let folder = path.parent().unwrap_or(Path::new("."));
                    let create = vec![NewFile { folder, stem, bytes }];
                    let select = history.change("Extraire", Change { create, ..Default::default() })?;
                    let message = Some(format!("Créé : {}", library::name_of(&select[0])));
                    Ok(Done { select, message, ..Default::default() })
                });
            }
            DeletePages => {
                let Some(viewer) = &self.viewer else { return };
                let chosen = viewer.chosen_pages();
                self.edit_pages(viewer.path.clone(), "Supprimer des pages", move |path| {
                    pages::delete(path, &chosen)
                });
            }
            DeleteAnnotation => self.delete_annotation(),
            _ => {
                if let Some(viewer) = &mut self.viewer {
                    match command {
                        PreviousPage => viewer.go_to_page(viewer.current.saturating_sub(1)),
                        NextPage => viewer.go_to_page(viewer.current + 1),
                        ZoomIn => viewer.zoom_by(1.25),
                        ZoomOut => viewer.zoom_by(0.8),
                        FitWidth => viewer.zoom = Zoom::Width,
                        FitPage => viewer.zoom = Zoom::Page,
                        ActualSize => viewer.zoom = Zoom::Factor(1.0),
                        _ => {}
                    }
                }
            }
        }
    }

    pub fn move_pages(&mut self, moved: Vec<usize>, before: usize) {
        let Some(viewer) = &mut self.viewer else { return };
        let count = viewer.page_count();
        let order = pages::move_order(count, &moved, before);
        if order.iter().copied().eq(0..count) {
            return;
        }
        // La sélection suit les pages déplacées.
        viewer.selected = (0..count).filter(|&i| moved.contains(&order[i])).collect();
        let path = viewer.path.clone();
        self.edit_pages(path, "Déplacer des pages", move |path| pages::reorder(path, &order));
    }

    fn edit_pages(
        &mut self,
        path: PathBuf,
        label: &'static str,
        work: impl FnOnce(&Path) -> Result<Vec<u8>> + Send + 'static,
    ) {
        self.run(label, vec![path.clone()], move |history| {
            let bytes = work(&path)?;
            history.replace(label, &path, &bytes)?;
            Ok(Done { select: vec![path], pages_changed: true, ..Default::default() })
        });
    }

    pub fn delete(&mut self, paths: Vec<PathBuf>) {
        self.run("Suppression", paths.clone(), move |history| {
            history.delete(&paths)?;
            Ok(Done { message: Some("Mis à la corbeille.".into()), ..Default::default() })
        });
    }

    /// Réunit des documents, dans l'ordre donné. Des pages séparées retrouvent le nom de leur
    /// document ; sinon le premier donne son nom et sa place à la pile.
    pub fn stack(&mut self, paths: Vec<PathBuf>) {
        self.run("Empilage", paths.clone(), move |history| {
            let bytes = pages::stack(&paths)?;
            let first = &paths[0];
            let folder = first.parent().unwrap_or(Path::new("."));
            let stems: Vec<_> =
                paths.iter().map(|p| p.file_stem().unwrap_or_default().to_string_lossy().into_owned()).collect();
            let select = if let Some(name) = pages::original_name(&stems) {
                let create = vec![NewFile { folder, stem: name.to_owned(), bytes }];
                history.change("Empiler", Change { replace: None, create, discard: &paths })?
            } else if Kind::of(first) == Kind::Pdf {
                history.change(
                    "Empiler",
                    Change { replace: Some((first, &bytes)), create: vec![], discard: &paths[1..] },
                )?;
                vec![first.clone()]
            } else {
                let create = vec![NewFile { folder, stem: stems[0].clone(), bytes }];
                history.change("Empiler", Change { replace: None, create, discard: &paths })?
            };
            Ok(Done { select, ..Default::default() })
        });
    }

    pub fn move_items(&mut self, paths: Vec<PathBuf>, folder: PathBuf) {
        self.run("Déplacement", paths.clone(), move |history| {
            let moved = history.move_to(&paths, &folder)?;
            let message = format!("Déplacé vers « {} ».", library::name_of(&folder));
            Ok(Done { message: (!moved.is_empty()).then_some(message), ..Default::default() })
        });
    }

    pub fn import(&mut self, paths: Vec<PathBuf>, folder: PathBuf) {
        let (files, others): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| p.is_file());
        if !others.is_empty() {
            self.toast("Pour un dossier entier, utilisez « Ajouter un dossier ».", true);
        }
        if files.is_empty() {
            return;
        }
        self.run("Importation", vec![], move |history| {
            let select = history.import(&files, &folder)?;
            Ok(Done { select, ..Default::default() })
        });
    }

    pub fn create_folder(&mut self, parent: PathBuf, name: String) {
        self.run("Création", vec![], move |history| {
            history.create_folder(&parent, name.trim())?;
            Ok(Done::default())
        });
    }

    pub fn rename(&mut self, path: PathBuf, name: String) {
        self.run("Renommage", vec![path.clone()], move |history| {
            let target = history.rename(&path, name.trim())?;
            Ok(Done { select: vec![target.clone()], moved: Some((path, target)), ..Default::default() })
        });
    }

    pub fn set_properties(&mut self, path: PathBuf, info: Info) {
        self.run("Enregistrement", vec![path.clone()], move |history| {
            let bytes = pages::set_info(&path, &info)?;
            history.replace("Modifier les propriétés", &path, &bytes)?;
            Ok(Done { select: vec![path], ..Default::default() })
        });
    }

    pub fn add_text_annotation(&mut self, target: TextTarget, text: String) {
        let size = self.settings.text_size;
        let color = self.annotation_color();
        if let Some(viewer) = &mut self.viewer {
            viewer.add_text(target, text, size, color);
        }
    }

    pub fn annotation_color(&self) -> annot::Color {
        self.settings.annotation_color.map(|c| c as f32 / 255.0)
    }

    fn delete_annotation(&mut self) {
        if let Some(viewer) = &mut self.viewer
            && let Some((page, index)) = viewer.selected_annotation.take()
        {
            viewer.edits.push((page, annot::Edit::Delete(index)));
        }
    }

    /// Écrit les annotations posées depuis la dernière écriture, en une fois.
    fn flush_annotations(&mut self) {
        if self.busy.is_some() {
            return;
        }
        let Some(viewer) = &mut self.viewer else { return };
        if viewer.edits.is_empty() || !viewer.ready() {
            return;
        }
        let edits = std::mem::take(&mut viewer.edits);
        let path = viewer.path.clone();
        self.run("Enregistrement", vec![path.clone()], move |history| {
            let bytes = annot::apply(&path, &edits)?;
            history.replace("Annoter", &path, &bytes)?;
            Ok(Done::default())
        });
    }

    pub fn close_viewer(&mut self) {
        if let Some(viewer) = &mut self.viewer
            && !viewer.edits.is_empty()
        {
            // Des annotations restent à écrire : `finish` refermera ensuite.
            viewer.closing = true;
            return;
        }
        if let Some(viewer) = self.viewer.take() {
            self.desktop.select_only(viewer.path);
            self.tab = Tab::Desktop;
        }
    }

    fn refresh(&mut self) {
        let _ = self.scanner.requests.send(Request::Refresh);
        self.engine.sync(self.settings.root_paths());
    }

    fn apply_theme(&self, ctx: &Context) {
        ctx.set_theme(match self.settings.theme {
            ThemeChoice::System => egui::ThemePreference::System,
            ThemeChoice::Light => egui::ThemePreference::Light,
            ThemeChoice::Dark => egui::ThemePreference::Dark,
        });
    }

    pub fn add_root(&mut self, path: PathBuf) {
        if self.settings.roots.iter().any(|r| r.path == path) {
            self.toast("Ce dossier est déjà affiché.", false);
        } else {
            let color = (self.settings.roots.len() % theme::FOLDERS.len()) as u8;
            self.settings.roots.push(Root { path: path.clone(), color });
            self.engine.sync(self.settings.root_paths());
        }
        self.go_to(path);
    }

    fn receive(&mut self, ctx: &Context) {
        while let Some(event) = self.engine.poll() {
            match event {
                Event::Thumb { key, image, pages } => self.thumbs.put(ctx, key, image, pages),
                Event::Indexing { left } => self.indexing = left,
                Event::Search { query, hits } => {
                    if self.search.sent.as_ref().is_some_and(|q| q.text == query) {
                        match hits {
                            Ok(hits) => self.search.hits = Some(hits),
                            Err(e) => {
                                self.search.hits = Some(Vec::new());
                                self.toast(format!("La recherche a échoué : {e}"), true);
                            }
                        }
                    }
                }
                Event::Text { text } => {
                    let text = text.trim().to_owned();
                    if text.is_empty() {
                        self.toast("Aucun texte ici. Cette page est peut-être une image numérisée.", true);
                    } else {
                        self.toast(format!("Texte copié ({} caractères).", text.chars().count()), false);
                        ctx.copy_text(text);
                    }
                }
                other => {
                    if let Event::Opened { path, result, .. } = &other
                        && let Some(Dialog::Properties { path: wanted, info }) = &mut self.dialog
                        && path == wanted
                        && info.is_none()
                    {
                        match result {
                            Ok(doc) => *info = Some(doc.info.clone()),
                            Err(_) => {
                                self.dialog = None;
                                self.toast("Les propriétés de ce document ne sont pas modifiables.", true);
                            }
                        }
                    }
                    if let Some(viewer) = &mut self.viewer {
                        viewer.receive(ctx, other);
                    }
                }
            }
        }
        while let Ok((path, listing)) = self.scanner.listings.try_recv() {
            if self.desktop.folder.as_ref() == Some(&path) {
                let changed = self.listings.get(&path).is_some_and(|old| old != &listing);
                self.desktop.set_items(&listing, &self.settings);
                if changed && self.busy.is_none() {
                    // Fichier ajouté ou modifié par un autre programme.
                    self.engine.sync(self.settings.root_paths());
                }
            }
            self.listings.insert(path, listing);
        }
        while let Ok(message) = self.inbox.try_recv() {
            match message {
                Message::Done(result, undo) => self.finish(result, undo),
                Message::Picked(Picked::Import(folder, files)) => self.import(files, folder),
                Message::Picked(Picked::Root(path)) => self.add_root(path),
                Message::Picked(Picked::Insert(path, at, file)) => {
                    self.edit_pages(path, "Insérer des pages", move |path| pages::insert_file(path, &file, at));
                }
            }
        }
    }

    fn finish(&mut self, result: Result<Done, String>, undo: Option<String>) {
        self.busy = None;
        self.undo_label = undo;
        let mut done = match result {
            Ok(done) => done,
            Err(e) => {
                self.toast(e, true);
                if let Some(viewer) = &mut self.viewer {
                    viewer.pending.clear();
                }
                Done::default()
            }
        };
        if let Some(message) = done.message.take() {
            self.toast(message, false);
        }
        if !done.select.is_empty() {
            self.desktop.select_later(std::mem::take(&mut done.select));
        }
        if let Some((from, to)) = done.moved {
            // Un dossier affiché, ou l'un de ses parents, a pu être renommé.
            if let Some(rest) = self.desktop.folder.as_ref().and_then(|f| f.strip_prefix(&from).ok()) {
                let folder = if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) };
                self.go_to(folder);
            }
            if let Some(viewer) = self.viewer.as_mut().filter(|v| v.path == from) {
                viewer.path = to;
            }
        }
        if let Some(viewer) = &mut self.viewer {
            match Stamp::of(&viewer.path) {
                Ok(stamp) if stamp != viewer.stamp => {
                    viewer.reload(stamp, done.pages_changed);
                    self.engine.open(viewer.path.clone(), stamp, None);
                }
                Ok(_) => {}
                Err(_) => self.viewer = None,
            }
            if self.viewer.as_ref().is_some_and(|v| v.closing && v.edits.is_empty()) {
                self.close_viewer();
            }
        }
        self.refresh();
    }

    fn update_search(&mut self) {
        let text = self.search.text.trim().to_owned();
        if text.is_empty() {
            self.search.hits = None;
            self.search.sent = None;
            return;
        }
        let scope = match (self.search.scope, &self.desktop.folder) {
            (Scope::Everywhere, _) | (_, None) => self.settings.root_paths(),
            (_, Some(folder)) => vec![folder.clone()],
        };
        let query = SearchQuery { text, scope, matching: self.search.matching };
        if self.search.sent.as_ref() != Some(&query) {
            self.search.sent = Some(query.clone());
            self.engine.search(query);
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        if self.dialog.is_some() {
            return;
        }
        let typing = ctx.memory(|m| m.focused().is_some()) && ctx.egui_wants_keyboard_input();
        for (command, shortcut) in Command::with_shortcuts() {
            // Pendant une saisie, seules les commandes qui ne touchent pas au texte répondent.
            if typing && !matches!(command, Command::Find | Command::Refresh | Command::ToggleFolders) {
                continue;
            }
            // Dans la visionneuse, Suppr efface l'annotation choisie, jamais le document.
            let command = match command {
                Command::Delete if self.viewer.is_some() => Command::DeleteAnnotation,
                other => other,
            };
            if self.enabled(command) && ctx.input_mut(|i| i.consume_shortcut(&shortcut)) {
                self.execute(ctx, command);
            }
        }
        if !typing && ctx.input(|i| i.key_pressed(Key::Escape)) {
            match self.viewer.as_mut().map(Viewer::escape) {
                Some(true) => {}
                Some(false) => self.close_viewer(),
                None => self.search.text.clear(),
            }
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        let mut run = None;
        ui.horizontal(|ui| {
            for &command in &self.settings.quick {
                let mut response = quick_button(ui, command, self.enabled(command));
                if command == Command::Undo
                    && let Some(label) = &self.undo_label
                {
                    response = response.on_hover_text(label);
                }
                if response.clicked() {
                    run = Some(command);
                }
            }
            ui.separator();
            for spec in TABS {
                let text = RichText::new(spec.name).size(16.0);
                if ui.selectable_label(self.tab == spec.tab, text).clicked() {
                    self.tab = spec.tab;
                }
            }
            if self.viewer.is_none() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.search_field(ui));
            }
        });
        if let Some(command) = run {
            self.execute(ui.ctx(), command);
        }
    }

    fn search_field(&mut self, ui: &mut Ui) {
        let width = (ui.available_width() - 210.0).clamp(120.0, 320.0);
        // Toujours présent : s'il apparaissait, le champ changerait de place et perdrait la saisie.
        let clear = egui::Button::new(ph::X).frame_when_inactive(false);
        if ui.add_enabled(!self.search.text.is_empty(), clear).on_hover_text("Effacer la recherche").clicked() {
            self.search.text.clear();
        }
        let edit = ui.add(
            egui::TextEdit::singleline(&mut self.search.text)
                .id_salt("recherche")
                .hint_text(format!("{}  Nom, contenu, mots-clés", ph::MAGNIFYING_GLASS))
                .desired_width(width),
        );
        edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Rechercher des documents"));
        if std::mem::take(&mut self.search.focus) {
            edit.request_focus();
        }
        if edit.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.search.text.clear();
        }
        let scope = |s| match s {
            Scope::Folder => "Ce dossier",
            Scope::Subfolders => "Avec sous-dossiers",
            Scope::Everywhere => "Partout",
        };
        let choice = egui::ComboBox::from_id_salt("portee").selected_text(scope(self.search.scope));
        let choice = choice.show_ui(ui, |ui| {
            for value in [Scope::Folder, Scope::Subfolders, Scope::Everywhere] {
                ui.selectable_value(&mut self.search.scope, value, scope(value));
            }
            ui.separator();
            let mut phrase = self.search.matching == Matching::Phrase;
            if ui.checkbox(&mut phrase, "Phrase exacte").changed() {
                self.search.matching = if phrase { Matching::Phrase } else { Matching::Words };
            }
        });
        choice.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Où chercher"));
    }

    fn ribbon(&mut self, ui: &mut Ui) {
        let Some(spec) = TABS.iter().find(|t| t.tab == self.tab) else { return };
        let mut run = None;
        egui::ScrollArea::horizontal().id_salt("ruban").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (i, group) in spec.groups.iter().enumerate() {
                    if i > 0 {
                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);
                    }
                    for &command in *group {
                        let response = ribbon_button(ui, command, self.enabled(command), self.active(command));
                        if response.clicked() {
                            run = Some(command);
                        }
                        response.context_menu(|ui| {
                            let position = self.settings.quick.iter().position(|&c| c == command);
                            let label = match position {
                                Some(_) => "Retirer de l'accès rapide",
                                None => "Ajouter à l'accès rapide",
                            };
                            if ui.button(label).clicked() {
                                match position {
                                    Some(i) => drop(self.settings.quick.remove(i)),
                                    None => self.settings.quick.push(command),
                                }
                                ui.close();
                            }
                        });
                    }
                }
                if self.tab == Tab::Annotation {
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(8.0);
                    self.annotation_options(ui);
                }
            });
        });
        if let Some(command) = run {
            self.execute(ui.ctx(), command);
        }
    }

    fn annotation_options(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.color_edit_button_srgb(&mut self.settings.annotation_color).on_hover_text("Couleur");
        match self.viewer.as_ref().map(|v| v.tool) {
            Some(Tool::Pencil | Tool::Line | Tool::Arrow | Tool::Rectangle) => {
                ui.label("Épaisseur");
                ui.add(egui::DragValue::new(&mut self.settings.line_width).range(0.5..=20.0).speed(0.1).suffix(" pt"));
            }
            Some(Tool::TextBox) => {
                ui.label("Taille");
                ui.add(egui::DragValue::new(&mut self.settings.text_size).range(5.0..=72.0).speed(0.25).suffix(" pt"));
            }
            Some(Tool::Stamp) => {
                ui.label("Texte du tampon");
                ui.add(egui::TextEdit::singleline(&mut self.settings.stamp).desired_width(130.0));
            }
            _ => {}
        }
    }

    fn status(&mut self, ui: &mut Ui) {
        let muted = theme::palette(ui.ctx()).muted;
        ui.horizontal(|ui| {
            let text = match &self.viewer {
                Some(viewer) => viewer.status(),
                None => self.desktop.status(),
            };
            ui.label(RichText::new(text).color(muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.viewer.is_none() && self.settings.view == ViewMode::Thumbnails {
                    ui.spacing_mut().slider_width = 110.0;
                    let size = self.settings.thumb_size as f64;
                    let slider = egui::Slider::new(&mut self.settings.thumb_size, 90.0..=320.0).show_value(false);
                    let slider = ui.add(slider).on_hover_text("Taille des vignettes");
                    slider.widget_info(|| egui::WidgetInfo::slider(true, size, "Taille des vignettes"));
                }
                if let Some(busy) = &self.busy {
                    // Pas d'animation : elle redessinerait la fenêtre sans arrêt.
                    ui.label(RichText::new(format!("{busy} en cours…")).strong());
                } else if self.indexing > 0 {
                    ui.label(RichText::new(format!("Indexation : {} à lire", self.indexing)).color(muted));
                }
            });
        });
    }

    fn show_toasts(&mut self, ctx: &Context) {
        let now = self.now;
        self.toasts.retain(|t| t.until > now);
        let Some(next) = self.toasts.iter().map(|t| t.until - now).reduce(f64::min) else { return };
        ctx.request_repaint_after_secs(next as f32 + 0.05);
        let p = theme::palette(ctx);
        let mut closed = None;
        egui::Area::new(egui::Id::unique("messages"))
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -42.0])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                for (i, toast) in self.toasts.iter().enumerate() {
                    let frame = Frame::popup(ui.style()).fill(if toast.error { p.raised } else { p.text });
                    frame.show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.set_max_width(520.0);
                            let color = if toast.error { p.error } else { p.panel };
                            ui.label(RichText::new(&toast.text).color(color));
                            if toast.error && ui.small_button(ph::X).clicked() {
                                closed = Some(i);
                            }
                        });
                    });
                }
            });
        if let Some(i) = closed {
            self.toasts.remove(i);
        }
    }

    fn dropped_files(&mut self, ctx: &Context) {
        let files: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if files.is_empty() {
            return;
        }
        match (&self.viewer, self.desktop.folder.clone()) {
            (None, Some(folder)) => self.import(files, folder),
            _ => self.toast("Revenez au bureau pour importer des documents.", true),
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.now = ctx.input(|i| i.time);
        self.receive(ctx);
        self.flush_annotations();
        self.shortcuts(ctx);
        self.dropped_files(ctx);
        self.update_search();
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        // Provisoire : durée de chaque image, pour la machine de test.
        let start = std::time::Instant::now();
        let previous = _frame.info().cpu_usage;
        self.thumbs.begin_frame();
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let bar = Frame::new().fill(p.panel).inner_margin(Margin::symmetric(10, 6));
        Panel::top("entete").frame(bar).show(ui, |ui| self.header(ui));
        Panel::top("ruban").frame(bar).show(ui, |ui| self.ribbon(ui));
        let low = Frame::new().fill(p.panel).inner_margin(Margin::symmetric(12, 4));
        Panel::bottom("etat").frame(low).show(ui, |ui| self.status(ui));
        let pages = if let Some(mut viewer) = self.viewer.take() {
            let pages = viewer.show(ui, self);
            // La visionneuse peut avoir demandé l'ouverture d'un autre document.
            if self.viewer.is_none() {
                self.viewer = Some(viewer);
            }
            pages
        } else {
            self.show_desktop(ui);
            Vec::new()
        };
        self.show_dialog(&ctx);
        self.show_toasts(&ctx);
        self.engine.want(self.thumbs.wanted(), pages);
        if self.settings != self.saved && !ctx.input(|i| i.pointer.any_down()) {
            self.saved = self.settings.clone();
            if let Err(e) = self.settings.save(&self.data) {
                self.toast(format!("Les réglages n'ont pas pu être enregistrés : {e:#}"), true);
            }
        }
        if std::env::var_os("LIASSE_JOURNAL").is_some() {
            let causes: Vec<_> = ctx.repaint_causes().iter().map(|c| format!("{}:{}", c.file.rsplit(['/', '\\']).next().unwrap_or(""), c.line)).collect();
            eprintln!("IMAGE {:.3} interface {:.1} ms, image precedente {:.1} ms, {causes:?}",
                ctx.input(|i| i.time), start.elapsed().as_secs_f64() * 1e3, previous.unwrap_or(0.0) * 1e3);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Attend la fin de l'opération en cours, puis écrit les dernières annotations.
        while self.busy.is_some() {
            match self.inbox.recv_timeout(std::time::Duration::from_secs(60)) {
                Ok(Message::Done(..)) | Err(_) => self.busy = None,
                Ok(Message::Picked(_)) => {}
            }
        }
        let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(viewer) = &mut self.viewer
            && !viewer.edits.is_empty()
        {
            let edits = std::mem::take(&mut viewer.edits);
            self.engine.release(&viewer.path);
            if let Ok(bytes) = annot::apply(&viewer.path, &edits) {
                let _ = history.replace("Annoter", &viewer.path, &bytes);
            }
        }
    }
}

/// Les sauvegardes d'une session interrompue restent une semaine.
fn purge_old_backups(folder: &Path) {
    const WEEK: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > WEEK));
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(windows)]
fn reveal(path: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    // L'Explorateur attend ses guillemets autour du chemin seul, pas de l'argument entier.
    std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn()
        .map(drop)
}

#[cfg(not(windows))]
fn reveal(path: &Path) -> std::io::Result<()> {
    open::that_detached(path.parent().unwrap_or(path))
}
