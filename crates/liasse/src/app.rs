//! État de l'application, exécution des commandes, cadre de la fenêtre.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use crossbeam_channel::{Receiver, Sender, unbounded};
use egui::{Align, ColorImage, Context, Frame, Key, Layout, Margin, Panel, RichText, Ui, ViewportBuilder, ViewportCommand, ViewportId};
use egui_phosphor::regular as ph;
use liasse_core::export::{self, Export};
use liasse_core::{annot, compose, protect};
use liasse_core::protect::Protection;
use liasse_core::engine::{Engine, Event, PageKey, SearchQuery, ThumbKey, Twins};
use liasse_core::naming::Day;
use liasse_core::index::{FIELDS, Hit, Rules};
use liasse_core::library::{self, Change, History, Kind, NewFile, Stamp};
use liasse_core::pages::{self, Info};
use liasse_core::retouch::Op;
use liasse_devices::{Mail, PaperPortFolder, paperport, shell};

use crate::command::{Command, DESKTOP_TABS, Entry, MAIN_MENU, Tab, TabSpec, VIEWER_MENU, VIEWER_QUICK, VIEWER_TABS};
use crate::desktop::Desktop;
use crate::dialog::{Adjusting, Dialog, TextTarget};
use crate::scan::{Listing, Request, Scanner};
use crate::devices::{Capture, News, Scanners};
use crate::reminders::Reminders;
use crate::settings::{PageLayout, Pane, QUICK, Root, Settings, SortBy, ThemeChoice, ViewMode, paperport_folder};
use crate::send::{Icons, Recipient, Target};
use crate::theme;
use crate::viewer::{Tool, Viewer, Zoom};
use crate::widgets::{ThumbStore, app_icon, main_menu_button, menu_choice, menu_item, quick_button, ribbon_button, ribbon_menu};

/// Tailles proposées pour toute l'interface.
pub const SCALES: [f32; 4] = [1.0, 1.15, 1.3, 1.5];

/// Résultat d'une opération sur les fichiers.
#[derive(Default)]
pub struct Done {
    /// Éléments à sélectionner ensuite.
    pub select: Vec<PathBuf>,
    pub message: Option<String>,
    /// Documents ou dossiers qui ont changé de chemin.
    pub moved: Vec<(PathBuf, PathBuf)>,
    /// L'ordre des pages a changé : les rendus gardés ne valent plus rien.
    pub pages_changed: bool,
    /// Fichiers à ouvrir ensuite, avec ce programme ou celui que Windows leur associe.
    pub open: Vec<PathBuf>,
    pub program: Option<PathBuf>,
    /// Mot de passe qui vient d'être posé : le document ouvert le reste.
    pub password: Option<String>,
}

enum Message {
    /// Résultat, puis ce que « Annuler » et « Rétablir » feraient.
    Done(Result<Done, String>, [Option<String>; 2]),
    /// Réponse, et fenêtre qui l'attendait.
    Picked(ViewportId, Picked),
    PaperPort(Vec<PaperPortFolder>),
    CopiedPages(ViewportId, Result<Vec<u8>, String>),
    Device(News),
    Update(crate::update::News),
    Icons(Vec<(Target, ColorImage)>),
    /// La messagerie a refusé ces documents.
    MailFailed(Mail, Vec<PathBuf>),
}

/// Boîte aux lettres des autres fils : chaque message réveille l'interface.
#[derive(Clone)]
pub struct Post {
    outbox: Sender<Message>,
    ctx: Context,
}

impl Post {
    fn send(&self, message: Message) {
        let _ = self.outbox.send(message);
        self.ctx.request_repaint_of(ViewportId::ROOT);
    }

    pub fn icons(&self, found: Vec<(Target, ColorImage)>) {
        self.send(Message::Icons(found));
    }

    pub fn mail_failed(&self, mail: Mail, paths: Vec<PathBuf>) {
        self.send(Message::MailFailed(mail, paths));
    }

    pub fn update(&self, news: crate::update::News) {
        self.send(Message::Update(news));
    }

    pub fn device(&self, news: News) {
        self.send(Message::Device(news));
    }
}

/// Un document ouvert, dans sa propre fenêtre.
pub struct DocWindow {
    pub id: ViewportId,
    /// Prêtés à `App` pendant que la fenêtre se dessine.
    pub viewer: Option<Viewer>,
    tab: Tab,
    dialog: Option<Dialog>,
    /// Ce que la fenêtre attend du moteur.
    pages: Vec<PageKey>,
    thumbs: Vec<ThumbKey>,
    builder: ViewportBuilder,
}

/// Réponse d'une fenêtre de choix de fichiers du système.
pub enum Picked {
    Dues(Vec<(PathBuf, Day)>),
    Twins(Result<Vec<Twins>, String>),
    /// Ce PDF est-il protégé ?
    Locked(Result<bool, String>),
    Import(PathBuf, Vec<PathBuf>),
    Root(PathBuf),
    ScanFolder(PathBuf),
    StampPicture(PathBuf),
    Insert(PathBuf, usize, PathBuf),
    CopyTo(Vec<PathBuf>, PathBuf),
    MoveTo(Vec<PathBuf>, PathBuf),
    SaveAs(Vec<PathBuf>, Export, PathBuf),
    Program(PathBuf),
    /// Propriétés ajoutées au document, pour la fenêtre « Propriétés ».
    Custom(Vec<(String, String)>),
    /// Page réduite, pour l'aperçu des réglages.
    Sample(image::RgbImage),
}

struct Toast {
    text: String,
    error: bool,
    until: f64,
    /// Fenêtre où le montrer.
    window: ViewportId,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    Folder,
    #[default]
    Subfolders,
    Everywhere,
}

/// Ordre des résultats d'une recherche.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HitSort {
    #[default]
    Best,
    Name,
    Folder,
    Newest,
    Largest,
}

#[derive(Default)]
pub struct SearchState {
    pub text: String,
    pub scope: Scope,
    pub rules: Rules,
    pub sort: HitSort,
    /// `None` tant qu'aucune réponse n'est arrivée.
    pub hits: Option<Vec<Hit>>,
    sent: Option<SearchQuery>,
    focus: bool,
}

pub struct App {
    pub ctx: Context,
    pub engine: Arc<Engine>,
    pub settings: Settings,
    saved: Settings,
    data: PathBuf,
    pub scanner: Scanner,
    pub listings: HashMap<PathBuf, Listing>,
    pub thumbs: ThumbStore,
    pub desktop: Desktop,
    pub windows: Vec<DocWindow>,
    opened: u64,
    /// Document donné au démarrage.
    first: Option<PathBuf>,
    /// Document de la fenêtre en train de se dessiner. `None` au bureau.
    pub viewer: Option<Viewer>,
    /// Fenêtre en train de se dessiner, et son identifiant pour Windows.
    pub active: ViewportId,
    pub handle: isize,
    wanted: Vec<ThumbKey>,
    pub search: SearchState,
    pub dialog: Option<Dialog>,
    pub icons: Icons,
    pub tab: Tab,
    history: Arc<Mutex<History>>,
    undo_label: Option<String>,
    redo_label: Option<String>,
    /// Ctrl+V dans cette fenêtre : egui ne l'annonce que pour du texte.
    pub pasted: Option<ViewportId>,
    pub busy: Option<String>,
    /// Fenêtre d'où vient l'opération en cours.
    owner: ViewportId,
    inbox: Receiver<Message>,
    pub post: Post,
    pub scanners: Scanners,
    pub capture: Option<Capture>,
    pub printing: Option<String>,
    /// Ouvert par le bouton du scanner : seulement l'assistant.
    pub quick: bool,
    pub quick_failed: bool,
    pub update: crate::update::State,
    icon: Arc<egui::IconData>,
    toasts: Vec<Toast>,
    /// PDF fait des pages copiées.
    copied_pages: Option<Arc<Vec<u8>>>,
    copied_annotation: Option<annot::Annotation>,
    pub indexing: usize,
    pub reminders: Reminders,
    /// Pages numérisées à lire, et si cet ordinateur sait le faire.
    reading: (usize, bool),
    now: f64,
    /// Ce qui dessine la fenêtre, pour l'indiquer dans « À propos ».
    pub graphics: String,
    /// Durées d'images entières, en millisecondes : « À propos » les demande à la fenêtre.
    pub redraws: Option<(ViewportId, Vec<f64>)>,
}

impl App {
    pub fn new(ctx: &Context, data: PathBuf) -> Result<Self> {
        let repaint = ctx.clone();
        let mut settings = Settings::load(&data);
        liasse_devices::set_ocr_language(&settings.ocr_language);
        let engine = Arc::new(Engine::start(&data, move || repaint.request_repaint_of(ViewportId::ROOT))?);
        let repaint = ctx.clone();
        let scanner = Scanner::start(move || repaint.request_repaint_of(ViewportId::ROOT));
        let mut known = paperport::folders();
        if known.is_empty() {
            known.extend(paperport_folder().map(|path| PaperPortFolder { name: String::new(), path }));
        }
        if settings.roots.is_empty()
            && known.is_empty()
            && let Some(documents) = dirs::document_dir()
        {
            let path = documents.join("Liasse");
            if std::fs::create_dir_all(&path).is_ok() {
                settings.roots.push(Root { path, ..Default::default() });
            }
        }
        let undo = data.join("annulation");
        purge_old_backups(&undo);
        let history = History::new(undo.join(std::process::id().to_string()))?;
        let (outbox, inbox) = unbounded();
        let post = Post { outbox, ctx: ctx.clone() };
        let answer = post.clone();
        // Un dossier sur un réseau absent peut faire attendre plusieurs secondes.
        std::thread::spawn(move || {
            known.retain(|folder| folder.path.is_dir());
            answer.send(Message::PaperPort(known));
        });
        let mut app = Self {
            ctx: ctx.clone(),
            engine,
            saved: settings.clone(),
            desktop: Desktop::default(),
            settings,
            data,
            scanner,
            listings: HashMap::new(),
            thumbs: ThumbStore::default(),
            windows: Vec::new(),
            opened: 0,
            first: None,
            viewer: None,
            active: ViewportId::ROOT,
            handle: 0,
            wanted: Vec::new(),
            search: SearchState::default(),
            icons: Icons::default(),
            dialog: None,
            tab: Tab::Desktop,
            history: Arc::new(Mutex::new(history)),
            undo_label: None,
            redo_label: None,
            pasted: None,
            busy: None,
            owner: ViewportId::ROOT,
            inbox,
            post,
            scanners: Scanners::default(),
            capture: None,
            printing: None,
            quick: false,
            quick_failed: false,
            update: Default::default(),
            icon: Arc::new(app_icon()),
            toasts: Vec::new(),
            copied_pages: None,
            copied_annotation: None,
            indexing: 0,
            reminders: Reminders::default(),
            reading: (0, true),
            now: 0.0,
            graphics: "processeur".into(),
            redraws: None,
        };
        app.apply_theme(ctx);
        ctx.set_zoom_factor(app.settings.interface_scale.clamp(SCALES[0], SCALES[SCALES.len() - 1]));
        let start = app.settings.start_folder.clone().filter(|p| p.is_dir());
        if let Some(folder) = start.or_else(|| Some(app.settings.roots.first()?.path.clone())) {
            app.go_to(folder);
        }
        app.engine.sync(app.settings.root_paths());
        if app.settings.look_for_updates && cfg!(not(debug_assertions)) {
            app.look_for_update();
        }
        Ok(app)
    }

    /// Numérise tout de suite, sans montrer le bureau.
    pub fn scan_only(mut self) -> Self {
        self.quick = true;
        self.scan_now();
        self
    }

    pub fn choose_scan_folder(&mut self) {
        let start = self.desktop.folder.clone().unwrap_or_default();
        self.pick(move || {
            let dialog = rfd::FileDialog::new().set_title("Ranger dans le dossier").set_directory(start);
            dialog.pick_folder().map(Picked::ScanFolder)
        });
    }

    pub fn with_document(mut self, path: Option<OsString>) -> Self {
        self.first = path.map(PathBuf::from).filter(|p| p.is_file());
        self
    }

    /// Ouvre le document donné au démarrage, une fois le bureau affiché.
    pub fn open_first(&mut self) {
        if let Some(path) = self.first.take() {
            self.open(path);
        }
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        let until = self.now + if error { 9.0 } else { 4.0 };
        self.toasts.push(Toast { text: text.into(), error, until, window: self.active });
    }

    pub fn go_to(&mut self, folder: PathBuf) {
        let _ = self.scanner.requests.send(Request::Watch(folder.clone()));
        self.desktop.go_to(folder);
        self.search.text.clear();
    }

    /// Ouvre un document dans une nouvelle fenêtre, ou ramène devant celle qui le montre déjà.
    /// Depuis la fenêtre d'un document, le nouveau prend sa place.
    pub fn open(&mut self, path: PathBuf) -> Option<&mut Viewer> {
        if !Kind::of(&path).viewable() {
            self.open_external(&path);
            return None;
        }
        let shown = |w: &DocWindow| w.viewer.as_ref().is_some_and(|v| v.path == path);
        if let Some(window) = self.windows.iter().position(shown) {
            let window = &mut self.windows[window];
            self.ctx.send_viewport_cmd_to(window.id, ViewportCommand::Focus);
            self.ctx.request_repaint_of(ViewportId::ROOT);
            let viewer = window.viewer.as_mut()?;
            viewer.closing = false;
            return Some(viewer);
        }
        let stamp = match Stamp::of(&path) {
            Ok(stamp) => stamp,
            Err(e) => {
                self.toast(format!("Impossible d'ouvrir ce document : {e}"), true);
                return None;
            }
        };
        self.engine.open(path.clone(), stamp, None);
        let mut viewer = Viewer::new(path, stamp);
        viewer.zoom = self.settings.first_zoom;
        if self.viewer.is_some() {
            return Some(self.viewer.insert(viewer));
        }
        self.opened += 1;
        let place = self.settings.document_window;
        let builder = ViewportBuilder::default()
            .with_app_id("liasse")
            .with_icon(self.icon.clone())
            .with_min_inner_size([640.0, 420.0])
            .with_inner_size(place.size)
            .with_maximized(place.maximized);
        self.windows.push(DocWindow {
            id: ViewportId::from_hash_of(("document", self.opened)),
            viewer: Some(viewer),
            tab: Tab::Page,
            dialog: None,
            pages: Vec::new(),
            thumbs: Vec::new(),
            builder,
        });
        self.ctx.request_repaint_of(ViewportId::ROOT);
        self.windows.last_mut()?.viewer.as_mut()
    }

    fn viewers(&self) -> impl Iterator<Item = &Viewer> {
        self.viewer.iter().chain(self.windows.iter().filter_map(|w| w.viewer.as_ref()))
    }

    fn viewers_mut(&mut self) -> impl Iterator<Item = &mut Viewer> {
        self.viewer.iter_mut().chain(self.windows.iter_mut().filter_map(|w| w.viewer.as_mut()))
    }

    fn toggle_pane(&mut self, pane: Pane) {
        self.settings.pane = if self.settings.pane == pane { Pane::None } else { pane };
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.settings.interface_scale = scale;
        self.ctx.set_zoom_factor(scale);
    }

    /// Adresse web ou de courriel, dans le programme choisi sous Windows.
    pub fn open_link(&mut self, address: &str) {
        if let Err(e) = open::that_detached(address) {
            self.toast(format!("Impossible d'ouvrir ce lien : {e}"), true);
        }
    }

    pub fn open_external(&mut self, path: &Path) {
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
        self.owner = self.active;
        let (engine, history, post) = (self.engine.clone(), self.history.clone(), self.post.clone());
        std::thread::spawn(move || {
            for path in &touched {
                engine.release(path);
            }
            let mut history = history.lock().unwrap_or_else(|e| e.into_inner());
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&mut history)))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("l'opération a échoué")))
                .map_err(|e| format!("{e:#}"));
            let labels = [history.undo_label(), history.redo_label()].map(|l| l.map(str::to_owned));
            post.send(Message::Done(result, labels));
        });
    }

    pub fn pick(&self, choose: impl FnOnce() -> Option<Picked> + Send + 'static) {
        let (post, window) = (self.post.clone(), self.active);
        std::thread::spawn(move || {
            if let Some(picked) = choose() {
                post.send(Message::Picked(window, picked));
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
            Update => self.update.idle(),
            AddRoot | Refresh | ToggleTheme | Enlarge | About | Quit | ManageFolders => true,
            ToggleFolders | ScanSettings | ShowPages | Options => self.viewer.is_none(),
            ScanNow => self.viewer.is_none() && self.desktop.folder.is_some() && self.capture.is_none(),
            Print => {
                settled && !targets.is_empty() && kinds.iter().all(|k| k.viewable()) && self.printing.is_none()
            }
            ViewThumbnails | ViewDetails | View | Arrange | SortName | SortSize | SortKind | SortDate => {
                self.viewer.is_none()
            }
            FolderBack => self.viewer.is_none() && self.desktop.can_go_back(),
            Explorer => self.desktop.folder.is_some(),
            Copy | Cut | CopyTo | MoveTo => self.viewer.is_none() && !targets.is_empty(),
            Paste => self.viewer.is_none() && self.desktop.folder.is_some() && shell::has_files(),
            SelectNone => self.viewer.is_none() && !targets.is_empty(),
            PreviousItem | NextItem => {
                self.viewer.as_ref().is_some_and(|v| self.desktop.neighbour(&v.path, command == NextItem).is_some())
            }
            Undo => self.undo_label.is_some() && self.busy.is_none(),
            Redo => self.redo_label.is_some() && self.busy.is_none(),
            SaveAs => settled && !targets.is_empty() && kinds.iter().all(|k| k.viewable()),
            Email | EmailTo => !targets.is_empty(),
            ToWord | ToExcel => settled && !targets.is_empty(),
            SendBar => true,
            Repair | Searchable | Password => settled && one_pdf,
            WindowsProperties => one || (self.viewer.is_none() && targets.is_empty() && self.desktop.folder.is_some()),
            FolderNotes => self.viewer.is_none() && self.desktop.folder.is_some(),
            SelectAll => self.viewer.is_none(),
            Find | Dues | Duplicates | Simple | Help => true,
            Open => one && self.viewer.is_none(),
            OpenExternal | OpenWith | Reveal | Remind => one,
            Rename => settled && one,
            Properties => settled && one_pdf,
            Duplicate | Delete => settled && !targets.is_empty(),
            Stack => targets.len() > 1 && kinds.iter().all(|k| k.viewable()),
            Unstack => settled && one_pdf,
            ToPdf => !kinds.is_empty() && kinds.iter().all(|&k| k == Kind::Image),
            RotateLeft | RotateRight | Rotate180 => settled && one && kinds[0].viewable() && (viewer.is_some() || self.viewer.is_none()),
            Back | Close => self.viewer.is_some(),
            PreviousPage | NextPage | ZoomIn | ZoomOut | FitWidth | FitHeight | FitPage | ActualSize | GoToPage
            | FirstPage | LastPage | PageNumber => viewer.is_some(),
            MovePageUp | MovePageDown | DeletePages => settled && editable && pages > 1,
            InsertPages | ExtractPages => settled && editable,
            CopyText | ToolText => viewer.is_some(),
            ToolHand => viewer.is_some(),
            ToolHighlight | ToolPencil | ToolLine | ToolArrow | ToolRectangle | ToolTextBox
            | ToolNote | ToolStamp => editable,
            Retouch | Enhance | Straighten | CleanEdges | FillHoles | Despeckle | TrimMargins | Sharpen | Grayscale
            | BlackWhite | InvertColors | Resize => {
                settled && !targets.is_empty() && kinds.iter().all(|k| k.viewable())
            }
            ToolCrop | ToolErase | ToolKeep | Adjust => settled && viewer.is_some(),
            Colors | ChoosePages | ChooseAll | ChooseOdd | ChooseEven => viewer.is_some(),
            NumberPages | CopyPages => settled && editable,
            PastePages => settled && editable && self.copied_pages.is_some(),
            FourUp | ContactSheet | Compose => settled && one && kinds[0].viewable(),
            BlankPdf => self.viewer.is_none() && self.desktop.folder.is_some(),
            DeleteAnnotation | EditAnnotation | CopyAnnotation => {
                settled && viewer.is_some_and(|v| v.selected_annotation.is_some())
            }
            PasteAnnotation => settled && editable && self.copied_annotation.is_some(),
            HideAnnotations => editable,
            Layout | LayoutContinuous | LayoutSingle | LayoutDouble => viewer.is_some(),
            Marks => viewer.is_some_and(Viewer::has_marks),
        }
    }

    fn active(&self, command: Command) -> bool {
        match command {
            Command::ViewThumbnails => self.settings.view == ViewMode::Thumbnails,
            Command::ViewDetails => self.settings.view == ViewMode::Details,
            Command::ToggleFolders => self.settings.pane == Pane::Folders,
            Command::ScanSettings => self.settings.pane == Pane::Scan,
            Command::ShowPages => self.settings.pane == Pane::Pages,
            Command::SortName => self.settings.sort == SortBy::Name,
            Command::SortSize => self.settings.sort == SortBy::Size,
            Command::SortKind => self.settings.sort == SortBy::Kind,
            Command::SortDate => self.settings.sort == SortBy::Date,
            Command::LayoutContinuous => self.settings.page_layout == PageLayout::Continuous,
            Command::LayoutSingle => self.settings.page_layout == PageLayout::Single,
            Command::LayoutDouble => self.settings.page_layout == PageLayout::Double,
            Command::Marks => self.viewer.as_ref().is_some_and(|v| v.show_marks),
            Command::SendBar => self.settings.send_bar,
            Command::HideAnnotations => self.viewer.as_ref().is_some_and(|v| v.hide_notes),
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
            Undo | Redo => {
                let open: Vec<_> = self.viewers().map(|v| v.path.clone()).collect();
                let (name, past) = if command == Undo { ("Annulation", "Annulé") } else { ("Rétablissement", "Rétabli") };
                self.run(name, open, move |history| {
                    let label = if command == Undo { history.undo()? } else { history.redo()? };
                    Ok(Done {
                        message: label.map(|l| format!("{past} : {l}")),
                        pages_changed: true,
                        ..Default::default()
                    })
                });
            }
            Refresh => self.refresh(),
            Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            SortName => self.settings.sort = SortBy::Name,
            SortSize => self.settings.sort = SortBy::Size,
            SortKind => self.settings.sort = SortBy::Kind,
            SortDate => self.settings.sort = SortBy::Date,
            FolderBack => {
                if let Some(folder) = self.desktop.go_back() {
                    self.go_to(folder);
                }
            }
            ManageFolders => self.dialog = Some(Dialog::Folders),
            Explorer => {
                if let Some(folder) = self.desktop.folder.clone() {
                    self.open_external(&folder);
                }
            }
            Copy | Cut => {
                self.copy_files(targets, command == Cut);
            }
            Paste => {
                if let Some(folder) = self.desktop.folder.clone() {
                    self.paste_files(folder);
                }
            }
            SelectNone => self.desktop.select_none(),
            CopyTo | MoveTo => {
                let start = self.desktop.folder.clone().unwrap_or_default();
                self.pick(move || {
                    let copy = command == CopyTo;
                    let title = if copy { "Copier dans un dossier" } else { "Déplacer vers un dossier" };
                    let folder = rfd::FileDialog::new().set_title(title).set_directory(start).pick_folder()?;
                    Some(if copy { Picked::CopyTo(targets, folder) } else { Picked::MoveTo(targets, folder) })
                });
            }
            PageNumber => self.dialog = Some(Dialog::PageNumber { number: String::new() }),
            PreviousItem | NextItem => {
                let path = self.desktop.neighbour(&targets[0], command == NextItem);
                // Des annotations finissent de s'écrire : on reste sur ce document.
                let settled = self.viewer.as_ref().is_some_and(|v| v.edits.is_empty());
                if let Some(path) = path.filter(|_| settled) {
                    self.open(path);
                }
            }
            ViewThumbnails => self.settings.view = ViewMode::Thumbnails,
            ViewDetails => self.settings.view = ViewMode::Details,
            ToggleFolders => self.toggle_pane(Pane::Folders),
            ScanSettings => {
                self.toggle_pane(Pane::Scan);
                if self.settings.pane == Pane::Scan {
                    self.find_scanners(false);
                }
            }
            ShowPages => self.toggle_pane(Pane::Pages),
            ScanNow => self.scan_now(),
            Print => self.print(targets),
            OpenWith => {
                if let Err(e) = open_with(&targets[0]) {
                    self.toast(format!("Windows n'a pas pu proposer de programme : {e}"), true);
                }
            }
            Options => self.dialog = Some(Dialog::Options),
            ToggleTheme => {
                self.settings.theme = match ctx.theme() {
                    egui::Theme::Light => ThemeChoice::Dark,
                    egui::Theme::Dark => ThemeChoice::Light,
                };
                self.apply_theme(ctx);
            }
            Enlarge => {
                let next = SCALES.into_iter().find(|&s| s > self.settings.interface_scale + 0.01);
                self.set_scale(next.unwrap_or(SCALES[0]));
                self.toasts.retain(|t| t.error);
                self.toast(format!("Taille de l'affichage : {:.0} %", self.settings.interface_scale * 100.0), false);
            }
            Dues => self.dialog = Some(Dialog::Dues),
            Remind => self.open_reminder(targets[0].clone()),
            Duplicates => self.look_for_twins(),
            Simple => self.settings.simple = !self.settings.simple,
            Help => self.dialog = Some(Dialog::Help { ask: String::new() }),
            About => {
                self.dialog = Some(Dialog::About);
                self.redraws = Some((self.active, Vec::new()));
            }
            Open => {
                self.open(targets[0].clone());
            }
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
                    self.dialog = Some(Dialog::Properties { path: path.clone(), info: None, custom: None });
                    self.pick(move || Some(Picked::Custom(pages::custom_info(&path).ok()?)));
                }
            }
            SaveAs => {
                let export = Export { format: export::Format::of(&targets[0]), ..Default::default() };
                self.dialog = Some(Dialog::SaveAs { paths: targets, export });
            }
            Repair => self.repair(targets[0].clone()),
            Password => {
                let path = targets[0].clone();
                let (new, again, current) = Default::default();
                self.dialog = Some(Dialog::Password { path: path.clone(), locked: None, new, again, current, limits: false });
                self.pick(move || Some(Picked::Locked(protect::is_protected(&path).map_err(|e| format!("{e:#}")))));
            }
            Email => self.email(targets, String::new()),
            EmailTo => self.dialog = Some(Dialog::Recipients { paths: targets, new: Recipient::default() }),
            ToWord => self.convert(targets, export::Format::Word),
            ToExcel => self.convert(targets, export::Format::Excel),
            SendBar => self.settings.send_bar = !self.settings.send_bar,
            Searchable => self.make_searchable(targets[0].clone()),
            WindowsProperties => {
                let path = targets.first().or(self.desktop.folder.as_ref()).cloned();
                if let Some(path) = path {
                    self.windows_properties(&path);
                }
            }
            FolderNotes => {
                if let Some(folder) = self.desktop.folder.clone() {
                    self.open_notes(folder);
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
            // Son document disparu, la fenêtre se ferme : voir `finish`.
            Delete => self.delete(targets),
            SelectAll => self.desktop.select_all(),
            Stack => self.stack(targets),
            Unstack => {
                let path = targets[0].clone();
                let keep = self.settings.keep_originals;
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
                    let discard = if keep { &[] } else { std::slice::from_ref(&path) };
                    let select = history.change("Séparer", Change { create, discard, ..Default::default() })?;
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
            RotateLeft | RotateRight | Rotate180 => {
                let degrees: i64 = match command {
                    RotateLeft => -90,
                    RotateRight => 90,
                    _ => 180,
                };
                if Kind::of(&targets[0]) == Kind::Image {
                    let turns = (degrees.rem_euclid(360) / 90) as u8;
                    self.retouch(targets, None, "Tourner", vec![Op::Quarter(turns)]);
                    return;
                }
                let chosen = self.viewer.as_ref().map(Viewer::chosen_pages);
                self.edit_pages(targets[0].clone(), "Tourner", move |path| {
                    let pages = match chosen {
                        Some(pages) => pages,
                        None => (0..pages::open(path)?.page_iter().count()).collect(),
                    };
                    pages::rotate(path, &pages, degrees)
                });
            }
            Back => ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus),
            Close => ctx.send_viewport_cmd(ViewportCommand::Close),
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
            EditAnnotation => {
                if let Some((path, page, index)) = self.chosen_annotation() {
                    self.edit_annotation(path, page, index);
                }
            }
            CopyAnnotation => {
                let Some((path, page, index)) = self.chosen_annotation() else { return };
                match annot::read(&path, page, index) {
                    Ok(annotation) => {
                        self.copied_annotation = Some(annotation);
                        self.toast("Annotation copiée. Allez à une page, puis « Coller ».", false);
                    }
                    Err(e) => self.toast(format!("{e:#}"), true),
                }
            }
            PasteAnnotation => {
                let (Some(viewer), Some(copied)) = (&mut self.viewer, &mut self.copied_annotation) else { return };
                // Un peu plus loin à chaque fois, pour la voir.
                copied.map(annot::Map::shift([12.0, -12.0]));
                viewer.add_annotation(viewer.current, copied.clone());
            }
            HideAnnotations => {
                if let Some(viewer) = &mut self.viewer {
                    viewer.hide_notes = !viewer.hide_notes;
                    viewer.selected_annotation = None;
                }
            }
            Enhance | Straighten | CleanEdges | FillHoles | Despeckle | TrimMargins | Sharpen | Grayscale | BlackWhite
            | InvertColors => {
                let op = match command {
                    Enhance => Op::Enhance,
                    Straighten => Op::Straighten,
                    CleanEdges => Op::CleanEdges,
                    FillHoles => Op::FillHoles,
                    Despeckle => Op::Despeckle,
                    TrimMargins => Op::TrimMargins,
                    Sharpen => Op::Sharpen,
                    Grayscale => Op::Gray,
                    BlackWhite => Op::BlackAndWhite,
                    _ => Op::Invert,
                };
                let chosen = self.viewer.as_ref().map(Viewer::chosen_pages);
                self.retouch(targets, chosen, command.spec().label, vec![op]);
            }
            Resize => self.dialog = Some(Dialog::Resize { paths: targets, percent: 50.0 }),
            Adjust => self.open_adjust(),
            Update => self.update_now(),
            NumberPages => {
                let Some(viewer) = &self.viewer else { return };
                // Sans choix, un document se numérote en entier.
                let pages = if viewer.selected.is_empty() { (0..viewer.page_count()).collect() } else { viewer.chosen_pages() };
                self.dialog = Some(Dialog::Number { path: viewer.path.clone(), pages, numbering: Default::default() });
            }
            CopyPages => {
                let Some(viewer) = &self.viewer else { return };
                let (path, chosen, post) = (viewer.path.clone(), viewer.chosen_pages(), self.post.clone());
                let window = self.active;
                // Sans texte dans le presse-papiers, Windows ne signalerait pas Ctrl+V.
                ctx.copy_text(format!("Pages de {}", library::name_of(&path)));
                std::thread::spawn(move || {
                    let bytes = pages::extract(&path, &chosen).map_err(|e| format!("{e:#}"));
                    post.send(Message::CopiedPages(window, bytes));
                });
            }
            PastePages => {
                let (Some(viewer), Some(copied)) = (&self.viewer, self.copied_pages.clone()) else { return };
                let at = viewer.current + 1;
                self.edit_pages(viewer.path.clone(), "Coller des pages", move |path| pages::insert_pages(path, &copied, at));
            }
            ChooseAll | ChooseOdd | ChooseEven => {
                let Some(viewer) = &mut self.viewer else { return };
                viewer.selected = (0..viewer.page_count())
                    .filter(|page| match command {
                        ChooseOdd => page % 2 == 0,
                        ChooseEven => page % 2 == 1,
                        _ => true,
                    })
                    .collect();
            }
            FourUp | ContactSheet => {
                let path = targets[0].clone();
                let sheet = command == ContactSheet;
                self.run("Mise en page", vec![], move |history| {
                    let (grid, name) = if sheet { ([4, 5], "planche") } else { ([2, 2], "quatre par page") };
                    let bytes = compose::impose(&path, grid, sheet)?;
                    let stem = format!("{} - {name}", path.file_stem().unwrap_or_default().to_string_lossy());
                    let create = vec![NewFile { folder: path.parent().unwrap_or(Path::new(".")), stem, bytes }];
                    let select = history.change("Mettre en page", Change { create, ..Default::default() })?;
                    let message = Some(format!("Créé : {}", library::name_of(&select[0])));
                    Ok(Done { select, message, ..Default::default() })
                });
            }
            BlankPdf => {
                let Some(folder) = self.desktop.folder.clone() else { return };
                let name = "Nouveau document".into();
                self.dialog = Some(Dialog::BlankPdf { folder, name, size: 0, turned: false, count: 1 });
            }
            _ => {
                if let Some(viewer) = &mut self.viewer {
                    match command {
                        PreviousPage => viewer.turn(false, self.settings.page_layout),
                        NextPage => viewer.turn(true, self.settings.page_layout),
                        LayoutContinuous | LayoutSingle | LayoutDouble => {
                            self.settings.page_layout = match command {
                                LayoutSingle => PageLayout::Single,
                                LayoutDouble => PageLayout::Double,
                                _ => PageLayout::Continuous,
                            };
                            viewer.start_at(viewer.current);
                        }
                        Marks => viewer.show_marks = !viewer.show_marks,
                        ZoomIn => viewer.zoom_by(1.25),
                        ZoomOut => viewer.zoom_by(0.8),
                        FirstPage => viewer.go_to_page(0),
                        LastPage => viewer.go_to_page(viewer.page_count().saturating_sub(1)),
                        FitWidth => viewer.zoom = Zoom::Width,
                        FitHeight => viewer.zoom = Zoom::Height,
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

    /// Retouche les pages choisies d'un document, ou toutes celles de plusieurs.
    pub fn retouch(&mut self, paths: Vec<PathBuf>, pages: Option<Vec<usize>>, label: &'static str, ops: Vec<Op>) {
        let engine = self.engine.clone();
        self.run(label, paths.clone(), move |history| {
            let mut refused = None;
            let mut done = Vec::new();
            for path in &paths {
                let made = if Kind::of(path) == Kind::Image {
                    pages::retouch_image(path, &ops)
                } else {
                    let stamp = Stamp::of(path)?;
                    pages::retouch(path, pages.as_deref(), &ops, |page, width| engine.render_bare(path, stamp, page, width))
                };
                // Le rendu a rouvert le document : Windows refuserait de le remplacer.
                engine.release(path);
                match made {
                    Ok(bytes) => done.push((path.as_path(), bytes)),
                    Err(e) => refused = Some(e),
                }
            }
            if let Some(e) = refused {
                if done.is_empty() {
                    return Err(e);
                }
                history.replace_all(label, &done)?;
                let message = format!("{} documents retouchés sur {}. Les autres ne sont pas des scans.", done.len(), paths.len());
                return Ok(Done { select: paths, message: Some(message), ..Default::default() });
            }
            history.replace_all(label, &done)?;
            Ok(Done { select: paths, ..Default::default() })
        });
    }

    pub fn number_pages(&mut self, path: PathBuf, pages: Vec<usize>, numbering: compose::Numbering) {
        self.edit_pages(path, "Numéroter", move |path| compose::number(path, &pages, &numbering));
    }

    pub fn blank_pdf(&mut self, folder: PathBuf, name: String, size: [f32; 2], count: usize) {
        self.run("Création", vec![], move |history| {
            library::check_name(name.trim())?;
            let create = vec![NewFile { folder: &folder, stem: name.trim().to_owned(), bytes: compose::blank(size, count)? }];
            let select = history.change("Créer un PDF vide", Change { create, ..Default::default() })?;
            Ok(Done { select, ..Default::default() })
        });
    }

    fn open_adjust(&mut self) {
        let Some(viewer) = &self.viewer else { return };
        let (path, stamp, pages) = (viewer.path.clone(), viewer.stamp, viewer.chosen_pages());
        let (engine, page) = (self.engine.clone(), viewer.current);
        self.dialog = Some(Dialog::Adjust(Box::new(Adjusting::new(path.clone(), pages))));
        self.pick(move || Some(Picked::Sample(engine.render_bare(&path, stamp, page, 460).ok()?)));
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
        let keep = self.settings.keep_originals;
        self.run("Empilage", paths.clone(), move |history| {
            let bytes = pages::stack(&paths)?;
            let first = &paths[0];
            let folder = first.parent().unwrap_or(Path::new("."));
            let stems: Vec<_> =
                paths.iter().map(|p| p.file_stem().unwrap_or_default().to_string_lossy().into_owned()).collect();
            let select = if keep {
                let name = pages::original_name(&stems).map_or_else(|| format!("{} - pile", stems[0]), str::to_owned);
                let create = vec![NewFile { folder, stem: name, bytes }];
                history.change("Empiler", Change { create, ..Default::default() })?
            } else if let Some(name) = pages::original_name(&stems) {
                let create = vec![NewFile { folder, stem: name.to_owned(), bytes }];
                history.change("Empiler", Change { create, discard: &paths, ..Default::default() })?
            } else if Kind::of(first) == Kind::Pdf {
                history.change(
                    "Empiler",
                    Change { replace: Some((first, &bytes)), discard: &paths[1..], ..Default::default() },
                )?;
                vec![first.clone()]
            } else {
                let create = vec![NewFile { folder, stem: stems[0].clone(), bytes }];
                history.change("Empiler", Change { create, discard: &paths, ..Default::default() })?
            };
            Ok(Done { select, ..Default::default() })
        });
    }

    pub fn move_items(&mut self, paths: Vec<PathBuf>, folder: PathBuf) {
        self.run("Déplacement", paths.clone(), move |history| {
            let targets = history.move_to(&paths, &folder)?;
            let message = format!("Déplacé vers « {} ».", library::name_of(&folder));
            let message = (!targets.is_empty()).then_some(message);
            let leaving = paths.into_iter().filter(|p| p.parent() != Some(&folder));
            Ok(Done { message, moved: leaving.zip(targets).collect(), ..Default::default() })
        });
    }

    pub fn import(&mut self, paths: Vec<PathBuf>, folder: PathBuf) {
        let notes = self.settings.notes_for(&folder).cloned();
        let suffix = if self.settings.date_imports { chrono::Local::now().format(" %Y-%m-%d").to_string() } else { String::new() };
        self.run("Importation", vec![], move |history| {
            let select = history.import_with(&paths, &folder, |path| {
                let notes = notes.as_ref().filter(|_| Kind::of(path) == Kind::Pdf)?;
                // Un PDF protégé ou abîmé est copié tel quel.
                pages::complete_info(&std::fs::read(path).ok()?, notes).ok()
            }, |name| format!("{name}{suffix}"))?;
            Ok(Done { select, ..Default::default() })
        });
    }

    /// Copie ou coupe des fichiers et des dossiers, pour ici ou pour l'Explorateur.
    pub fn copy_files(&mut self, paths: Vec<PathBuf>, cut: bool) {
        match shell::copy_files(&paths, cut, self.handle) {
            Ok(()) => {
                let done = if cut { "Coupé" } else { "Copié" };
                self.toast(format!("{done}. Ouvrez un dossier, ici ou dans l'Explorateur, puis « Coller »."), false);
            }
            Err(e) => self.toast(format!("{e:#}"), true),
        }
    }

    pub fn paste_files(&mut self, folder: PathBuf) {
        match shell::files(self.handle) {
            Ok((paths, true)) => {
                self.move_items(paths, folder);
                let _ = shell::clear(self.handle);
            }
            Ok((paths, false)) => self.import(paths, folder),
            Err(e) => self.toast(format!("{e:#}"), true),
        }
    }

    pub fn windows_properties(&mut self, path: &Path) {
        if let Err(e) = shell::properties(path) {
            self.toast(format!("{e:#}"), true);
        }
    }

    pub fn open_notes(&mut self, folder: PathBuf) {
        let info = self.settings.notes_for(&folder).cloned().unwrap_or_default();
        self.dialog = Some(Dialog::FolderNotes { folder, info });
    }

    pub fn delete_folder(&mut self, path: PathBuf) {
        // La surveillance du dossier affiché empêcherait Windows de le retirer.
        if let (Some(shown), Some(parent)) = (&self.desktop.folder, path.parent())
            && shown.starts_with(&path)
        {
            self.go_to(parent.to_path_buf());
        }
        self.settings.notes.retain(|(folder, _)| !folder.starts_with(&path));
        let touched: Vec<_> = self.viewers().map(|v| v.path.clone()).filter(|p| p.starts_with(&path)).collect();
        self.run("Suppression", touched, move |history| {
            history.delete_folder(&path)?;
            Ok(Done { message: Some("Dossier mis à la corbeille.".into()), ..Default::default() })
        });
    }

    fn repair(&mut self, path: PathBuf) {
        let engine = self.engine.clone();
        self.run("Réparation", vec![path.clone()], move |history| {
            let sound = pages::intact(&std::fs::read(&path)?) && pages::open(&path).is_ok() && engine.check(&path).is_ok();
            engine.release(&path);
            if sound {
                return Ok(Done { message: Some("Ce PDF est en bon état : rien à réparer.".into()), ..Default::default() });
            }
            let bytes = engine.repaired(&path);
            engine.release(&path);
            history.replace("Réparer", &path, &bytes?)?;
            Ok(Done { select: vec![path], message: Some("PDF réparé.".into()), pages_changed: true, ..Default::default() })
        });
    }

    /// Écrit dans un PDF numérisé le texte déjà lu pour la recherche.
    fn make_searchable(&mut self, path: PathBuf) {
        let engine = self.engine.clone();
        self.run("Écriture du texte", vec![path.clone()], move |history| {
            let mut words = engine.scanned_words(&path, Stamp::of(&path)?)?;
            words.retain(|(_, words)| !words.is_empty());
            anyhow::ensure!(
                !words.is_empty(),
                "Aucun texte à écrire : ce document en contient déjà, ou sa lecture n'est pas finie. Elle s'affiche en bas de la fenêtre."
            );
            let bytes = compose::write_words(pages::open(&path)?, &words)?;
            history.replace("Écrire le texte lu", &path, &bytes)?;
            let message = "Texte écrit : ce PDF se cherche et se copie maintenant dans tous les programmes.";
            Ok(Done { select: vec![path], message: Some(message.into()), ..Default::default() })
        });
    }

    /// Programme à ajouter à la barre « Envoyer vers ».
    pub fn add_program(&self) {
        self.pick(|| {
            let start = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_default();
            let dialog = rfd::FileDialog::new().set_title("Choisir un programme").set_directory(start);
            dialog.add_filter("Programmes", &["exe"]).pick_file().map(Picked::Program)
        });
    }

    /// Demande où enregistrer, avant `save_as`.
    pub fn choose_place(&mut self, paths: Vec<PathBuf>, export: Export) {
        self.pick(move || {
            let first = &paths[0];
            let extension = export.format.extension();
            let start = first.parent().unwrap_or(Path::new("."));
            let place = if let [only] = paths.as_slice() {
                let stem = only.file_stem().unwrap_or_default().to_string_lossy();
                let place = rfd::FileDialog::new()
                    .set_title("Enregistrer sous")
                    .set_directory(start)
                    .set_file_name(format!("{stem} - copie.{extension}"))
                    .add_filter(extension.to_uppercase(), &[extension])
                    .save_file()?;
                if place.extension().is_some() { place } else { place.with_extension(extension) }
            } else {
                rfd::FileDialog::new().set_title("Enregistrer dans un dossier").set_directory(start).pick_folder()?
            };
            Some(Picked::SaveAs(paths, export, place))
        });
    }

    /// `place` est le fichier à écrire pour un seul document, sinon le dossier où les mettre.
    pub fn save_as(&mut self, paths: Vec<PathBuf>, export: Export, place: PathBuf) {
        let engine = self.engine.clone();
        self.run("Enregistrement", vec![place.clone()], move |history| {
            let extension = export.format.extension();
            let mut files: Vec<(PathBuf, Vec<u8>)> = Vec::new();
            for path in &paths {
                let stamp = Stamp::of(path)?;
                let stem = if paths.len() == 1 { place.file_stem() } else { path.file_stem() };
                let stem = stem.unwrap_or_default().to_string_lossy().into_owned();
                let contents = if export.format == export::Format::Pdf && export.ink == export::Ink::Same {
                    // Rien à redessiner : le texte reste du texte.
                    vec![if Kind::of(path) == Kind::Pdf { std::fs::read(path)? } else { pages::image_to_pdf(path)? }]
                } else if export.format.is_text() {
                    vec![export::export_text(&engine.sheets(path, stamp)?, export.format)?]
                } else {
                    let sizes = engine.sizes(path, stamp)?;
                    export::export(sizes.len(), export, |page| {
                        let width = match Kind::of(path) {
                            Kind::Image => u32::MAX,
                            _ => (sizes[page][0] / 72.0 * export.resolution as f32).round().max(1.0) as u32,
                        };
                        engine.render(path, stamp, page, width)
                    })?
                };
                let several = contents.len() > 1;
                for (i, bytes) in contents.into_iter().enumerate() {
                    let to = if paths.len() == 1 && !several {
                        place.clone()
                    } else {
                        let folder = if paths.len() == 1 { place.parent().unwrap_or(Path::new(".")) } else { &place };
                        let stem = if several { format!("{stem} - page {}", i + 1) } else { stem.clone() };
                        // Deux documents de dossiers différents peuvent avoir le même nom.
                        let taken = |p: &PathBuf| p.exists() || files.iter().any(|(other, _)| other == p);
                        let name = |n: usize| if n == 1 { format!("{stem}.{extension}") } else { format!("{stem} ({n}).{extension}") };
                        (1..).map(|n| folder.join(name(n))).find(|p| !taken(p)).unwrap()
                    };
                    files.push((to, bytes));
                }
            }
            history.write("Enregistrer sous", &files)?;
            let message = match files.as_slice() {
                [(only, _)] => format!("Enregistré : {}", library::name_of(only)),
                _ => format!("{} fichiers enregistrés.", files.len()),
            };
            Ok(Done { select: files.into_iter().map(|(p, _)| p).collect(), message: Some(message), ..Default::default() })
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
            Ok(Done { select: vec![target.clone()], moved: vec![(path, target)], ..Default::default() })
        });
    }

    pub fn set_properties(&mut self, path: PathBuf, info: Info) {
        self.run("Enregistrement", vec![path.clone()], move |history| {
            let bytes = pages::set_info(&path, &info)?;
            history.replace("Modifier les propriétés", &path, &bytes)?;
            Ok(Done { select: vec![path], ..Default::default() })
        });
    }

    pub fn protect(&mut self, path: PathBuf, protection: Protection) {
        let engine = self.engine.clone();
        self.run("Protection", vec![path.clone()], move |history| {
            let bytes = protect::protect(&path, &protection)?;
            history.replace("Protéger", &path, &bytes)?;
            engine.forget(path.clone());
            let password = Some(if protection.open.is_empty() { protection.master } else { protection.open });
            Ok(Done { select: vec![path], message: Some("Document protégé.".into()), password, ..Default::default() })
        });
    }

    pub fn unprotect(&mut self, path: PathBuf, password: String) {
        self.run("Retrait du mot de passe", vec![path.clone()], move |history| {
            let bytes = protect::unprotect(&path, &password)?;
            history.replace("Retirer le mot de passe", &path, &bytes)?;
            Ok(Done { select: vec![path], message: Some("Mot de passe retiré.".into()), ..Default::default() })
        });
    }

    pub fn add_text_annotation(&mut self, target: TextTarget, text: String) {
        let size = self.settings.text_size;
        let color = self.annotation_color();
        if let Some(viewer) = &mut self.viewer {
            viewer.add_text(target, text, size, color, self.settings.annotation_style);
        }
    }

    pub fn annotation_color(&self) -> annot::Color {
        self.settings.annotation_color.map(|c| c as f32 / 255.0)
    }

    fn chosen_annotation(&self) -> Option<(PathBuf, usize, usize)> {
        let viewer = self.viewer.as_ref()?;
        let (page, index) = viewer.selected_annotation?;
        Some((viewer.path.clone(), page, index))
    }

    pub fn edit_annotation(&mut self, path: PathBuf, page: usize, index: usize) {
        match annot::read(&path, page, index) {
            Ok(annotation) => self.dialog = Some(Dialog::EditAnnotation { page, index, annotation }),
            Err(e) => self.toast(format!("{e:#}"), true),
        }
    }

    /// Garde une copie de l'image choisie : l'original peut disparaître.
    fn add_stamp_picture(&mut self, file: &Path) {
        let folder = self.data.join("tampons");
        let copy = || -> Result<PathBuf> {
            let image = liasse_core::images::load(file, 0)?;
            std::fs::create_dir_all(&folder)?;
            let stem = file.file_stem().unwrap_or_default().to_string_lossy();
            let place = library::free_path(&folder, &stem, "png");
            image.save(&place)?;
            Ok(place)
        };
        match copy() {
            Ok(place) => {
                self.settings.stamp_pictures.push(place.clone());
                self.settings.stamp_picture = Some(place);
            }
            Err(e) => self.toast(format!("Cette image ne peut pas servir de tampon : {e:#}"), true),
        }
    }

    fn delete_annotation(&mut self) {
        if let Some(viewer) = &mut self.viewer
            && let Some((page, index)) = viewer.selected_annotation.take()
        {
            viewer.edits.push((page, annot::Edit::Delete(index)));
        }
    }

    /// Écrit les annotations posées depuis la dernière écriture, une fenêtre à la fois.
    fn flush_annotations(&mut self) {
        if self.busy.is_some() {
            return;
        }
        let waiting = |v: &&mut Viewer| !v.edits.is_empty() && v.ready();
        let Some((id, viewer)) =
            self.windows.iter_mut().find_map(|w| Some((w.id, w.viewer.as_mut().filter(waiting)?)))
        else {
            return;
        };
        let edits = std::mem::take(&mut viewer.edits);
        let filled = edits.iter().all(|(_, e)| matches!(e, annot::Edit::Fill { .. }));
        let label = if filled { "Remplir le formulaire" } else { "Annoter" };
        let path = viewer.path.clone();
        self.active = id;
        self.run("Enregistrement", vec![path.clone()], move |history| {
            let bytes = annot::apply(&path, &edits)?;
            history.replace(label, &path, &bytes)?;
            Ok(Done::default())
        });
        self.active = ViewportId::ROOT;
    }

    /// La fenêtre a été fermée. Ses dernières annotations restent à écrire : voir `logic`.
    pub fn close_window(&mut self, id: ViewportId) {
        if let Some(viewer) = self.windows.iter_mut().find(|w| w.id == id).and_then(|w| w.viewer.as_mut()) {
            viewer.end_typing();
            viewer.closing = true;
        }
    }

    fn refresh(&mut self) {
        let _ = self.scanner.requests.send(Request::Refresh);
        self.engine.sync(self.settings.root_paths());
    }

    pub fn apply_theme(&self, ctx: &Context) {
        ctx.set_theme(match self.settings.theme {
            ThemeChoice::System => egui::ThemePreference::System,
            ThemeChoice::Light => egui::ThemePreference::Light,
            ThemeChoice::Dark => egui::ThemePreference::Dark,
        });
    }

    pub fn add_root(&mut self, path: PathBuf) {
        self.settings.dismissed.retain(|p| *p != path);
        if self.settings.roots.iter().any(|r| r.path == path) {
            self.toast("Ce dossier est déjà affiché.", false);
        } else {
            let color = (self.settings.roots.len() % theme::FOLDERS.len()) as u8;
            self.settings.roots.push(Root { path: path.clone(), color, ..Default::default() });
            self.engine.sync(self.settings.root_paths());
        }
        self.go_to(path);
    }

    /// Le dossier reste sur le disque.
    pub fn remove_root(&mut self, index: usize) {
        let root = self.settings.roots.remove(index);
        self.settings.dismissed.push(root.path);
        self.engine.sync(self.settings.root_paths());
    }

    /// Ajoute les dossiers de PaperPort qui ne sont pas encore affichés.
    fn add_paperport_folders(&mut self, folders: Vec<PaperPortFolder>) {
        let known = |s: &Settings, path: &PathBuf| s.dismissed.contains(path) || s.roots.iter().any(|r| r.path == *path);
        let news: Vec<_> = folders.into_iter().filter(|f| !known(&self.settings, &f.path)).collect();
        let Some(first) = news.first().map(|f| f.path.clone()) else { return };
        // Le dossier créé d'office par une version précédente n'a plus d'utilité s'il est vide.
        if let Some(own) = dirs::document_dir().map(|d| d.join("Liasse"))
            && std::fs::read_dir(&own).is_ok_and(|mut content| content.next().is_none())
        {
            self.settings.roots.retain(|r| r.path != own);
        }
        let count = news.len();
        for folder in news {
            let color = (self.settings.roots.len() % theme::FOLDERS.len()) as u8;
            self.settings.roots.push(Root { path: folder.path, color, name: folder.name });
        }
        self.engine.sync(self.settings.root_paths());
        self.go_to(first);
        self.toast(
            if count > 1 { format!("{count} dossiers de PaperPort retrouvés.") } else { "Dossier de PaperPort retrouvé.".into() },
            false,
        );
    }

    fn receive(&mut self, ctx: &Context) {
        let mut news = false;
        while let Some(event) = self.engine.poll() {
            news = true;
            match event {
                Event::Thumb { key, image, pages } => {
                    // Livrée : aucune fenêtre ne doit la redemander.
                    self.wanted.retain(|k| *k != key);
                    for window in &mut self.windows {
                        window.thumbs.retain(|k| *k != key);
                    }
                    self.thumbs.put(ctx, key, image, pages);
                }
                // Ce qui vient d'être lu répond peut-être à la recherche affichée.
                Event::Indexing { left } => {
                    self.indexing = left;
                    self.search_again();
                    if left == 0 {
                        self.look_for_dues();
                    }
                }
                Event::Reading { left, ready } => {
                    self.reading = (left, ready);
                    self.search_again();
                    if left == 0 {
                        self.look_for_dues();
                    }
                }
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
                        self.toast(match self.reading {
                            (_, false) => "Pour lire les pages numérisées, ajoutez la reconnaissance de texte de votre langue dans les paramètres de Windows.",
                            (1.., _) => "Aucun texte ici pour l'instant. Des pages numérisées sont encore en cours de lecture.",
                            _ => "Aucun texte trouvé ici.",
                        }, true);
                    } else {
                        self.toast(format!("Texte copié ({} caractères).", text.chars().count()), false);
                        ctx.copy_text(text);
                    }
                }
                other => {
                    if let Event::Opened { path, result, .. } = &other {
                        let mut refused = false;
                        for dialog in std::iter::once(&mut self.dialog).chain(self.windows.iter_mut().map(|w| &mut w.dialog)) {
                            let Some(Dialog::Properties { path: wanted, info: info @ None, .. }) = dialog else { continue };
                            if path != wanted {
                                continue;
                            }
                            match result {
                                Ok(doc) => *info = Some(doc.info.clone()),
                                Err(_) => (*dialog, refused) = (None, true),
                            }
                        }
                        if refused {
                            self.toast("Les propriétés de ce document ne sont pas modifiables.", true);
                        }
                    }
                    if let Event::Page { key, .. } = &other {
                        for window in &mut self.windows {
                            window.pages.retain(|k| k != key);
                        }
                    }
                    // Un document n'est jamais dans deux fenêtres.
                    if let Some(viewer) = self.viewers_mut().find(|v| Some(v.path.as_path()) == path_of(&other)) {
                        viewer.receive(ctx, other);
                    }
                }
            }
        }
        while let Ok((path, listing)) = self.scanner.listings.try_recv() {
            news = true;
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
            news = true;
            match message {
                Message::Done(result, labels) => {
                    // Les messages vont à la fenêtre qui a demandé l'opération.
                    self.active = self.owner;
                    self.finish(result, labels);
                }
                Message::Picked(window, picked) => {
                    self.active = window;
                    match picked {
                        Picked::Import(folder, files) | Picked::CopyTo(files, folder) => self.import(files, folder),
                        Picked::MoveTo(files, folder) => self.move_items(files, folder),
                        Picked::Sample(image) => {
                            let window = self.windows.iter_mut().find(|w| w.id == window);
                            if let Some(Dialog::Adjust(adjusting)) = window.and_then(|w| w.dialog.as_mut()) {
                                adjusting.sample = Some(image);
                            }
                        }
                        Picked::Program(path) => {
                            if !self.settings.programs.contains(&path) {
                                self.settings.programs.push(path);
                                self.icons.ask_again();
                            }
                        }
                        Picked::SaveAs(paths, export, place) => self.save_as(paths, export, place),
                        Picked::Custom(found) => {
                            let window = self.windows.iter_mut().find(|w| w.id == window);
                            let dialog = window.map_or(&mut self.dialog, |w| &mut w.dialog);
                            if let Some(Dialog::Properties { custom, .. }) = dialog {
                                *custom = Some(found);
                            }
                        }
                        Picked::Locked(found) => {
                            let window = self.windows.iter_mut().find(|w| w.id == window);
                            let dialog = window.map_or(&mut self.dialog, |w| &mut w.dialog);
                            match (found, &mut *dialog) {
                                (Ok(found), Some(Dialog::Password { locked, .. })) => *locked = Some(found),
                                (Err(e), Some(Dialog::Password { .. })) => {
                                    *dialog = None;
                                    self.toast(e, true);
                                }
                                _ => {}
                            }
                        }
                        Picked::Dues(found) => self.receive_dues(found),
                        Picked::Twins(result) => {
                            let window = self.windows.iter_mut().find(|w| w.id == window);
                            let dialog = window.map_or(&mut self.dialog, |w| &mut w.dialog);
                            if let Some(Dialog::Duplicates { found }) = dialog {
                                match result {
                                    Ok(twins) => *found = Some(twins),
                                    Err(e) => {
                                        *dialog = None;
                                        self.toast(e, true);
                                    }
                                }
                            }
                        }
                        Picked::StampPicture(path) => self.add_stamp_picture(&path),
                        Picked::ScanFolder(path) => self.move_capture(path),
                        Picked::Root(path) => self.add_root(path),
                        Picked::Insert(path, at, file) => {
                            self.edit_pages(path, "Insérer des pages", move |path| pages::insert_file(path, &file, at));
                        }
                    }
                }
                Message::PaperPort(folders) => self.add_paperport_folders(folders),
                Message::Device(news) => self.device_news(news),
                Message::CopiedPages(window, copied) => {
                    self.active = window;
                    match copied {
                        Ok(bytes) => {
                            self.copied_pages = Some(Arc::new(bytes));
                            self.copied_annotation = None;
                            self.toast("Pages copiées. Ouvrez un PDF, puis « Coller la page ».", false);
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                Message::Update(news) => self.update_news(news),
                Message::Icons(found) => self.icons.receive(ctx, found),
                Message::MailFailed(mail, paths) => self.email_by_hand(&mail, &paths),
            }
            self.active = ViewportId::ROOT;
        }
        if news {
            for window in &self.windows {
                ctx.request_repaint_of(window.id);
            }
        }
    }

    fn finish(&mut self, result: Result<Done, String>, labels: [Option<String>; 2]) {
        self.busy = None;
        [self.undo_label, self.redo_label] = labels;
        let mut done = match result {
            Ok(done) => done,
            Err(e) => {
                self.toast(&e, true);
                let owner = self.owner;
                if let Some(viewer) = self.windows.iter_mut().find(|w| w.id == owner).and_then(|w| w.viewer.as_mut()) {
                    viewer.pending.clear();
                    viewer.filled.clear();
                }
                self.capture_saved(Err(e));
                Done::default()
            }
        };
        if self.capture.as_ref().is_some_and(|c| c.saving) {
            self.capture_saved(Ok(()));
        }
        if let Some(message) = done.message.take() {
            self.toast(message, false);
        }
        // Les essais n'ouvrent aucun autre programme.
        for path in std::mem::take(&mut done.open).into_iter().filter(|_| !cfg!(test)) {
            match &done.program {
                Some(program) => {
                    if let Err(e) = std::process::Command::new(program).arg(&path).spawn() {
                        self.toast(format!("Impossible d'ouvrir ce programme : {e}"), true);
                    }
                }
                None => self.open_external(&path),
            }
        }
        if !done.select.is_empty() {
            self.desktop.select_later(std::mem::take(&mut done.select));
        }
        for (from, to) in &done.moved {
            for (folder, _) in &mut self.settings.notes {
                *folder = relocated(folder, from, to).unwrap_or_else(|| std::mem::take(folder));
            }
            for reminder in &mut self.settings.reminders {
                if let Some(path) = relocated(&reminder.path, from, to) {
                    reminder.path = path;
                }
            }
            if let Some(start) = self.settings.start_folder.as_ref().and_then(|f| relocated(f, from, to)) {
                self.settings.start_folder = Some(start);
            }
            // Un dossier affiché, ou l'un de ses parents, a pu être renommé.
            if let Some(folder) = self.desktop.folder.as_ref().and_then(|f| relocated(f, from, to)) {
                self.go_to(folder);
            }
            for viewer in self.viewers_mut() {
                if let Some(path) = relocated(&viewer.path, from, to) {
                    viewer.path = path;
                }
            }
        }
        let engine = self.engine.clone();
        self.windows.retain_mut(|window| {
            let Some(viewer) = &mut window.viewer else { return false };
            match Stamp::of(&viewer.path) {
                Ok(stamp) if stamp != viewer.stamp => {
                    viewer.reload(stamp, done.pages_changed);
                    engine.open(viewer.path.clone(), stamp, done.password.clone());
                    true
                }
                Ok(_) => true,
                // Supprimé, ou réuni avec un autre.
                Err(_) => false,
            }
        });
        self.refresh();
    }

    fn search_again(&self) {
        if let Some(query) = &self.search.sent {
            self.engine.search(query.clone());
        }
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
        let query = SearchQuery { text, scope, rules: self.search.rules };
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
            if typing && !matches!(command, Command::Find | Command::Refresh | Command::ToggleFolders | Command::ScanNow | Command::Close) {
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
                Some(_) => {}
                None => self.search.text.clear(),
            }
        }
    }

    /// Ctrl+C, X et V : egui les annonce comme des évènements, pas comme des touches.
    fn clipboard_keys(&mut self, ctx: &Context) {
        let pasted = self.pasted.take_if(|w| *w == self.active).is_some();
        if self.dialog.is_some() || ctx.egui_wants_keyboard_input() {
            return;
        }
        let document = self.viewer.is_some();
        let note = self.viewer.as_ref().is_some_and(|v| v.selected_annotation.is_some());
        let copy = if note { Command::CopyAnnotation } else { Command::CopyPages };
        let paste = if self.copied_annotation.is_some() { Command::PasteAnnotation } else { Command::PastePages };
        let command = ctx.input(|i| {
            i.events.iter().find_map(|event| match event {
                egui::Event::Copy if document => Some(copy),
                egui::Event::Paste(_) if document => Some(paste),
                egui::Event::Cut if document => None,
                egui::Event::Copy => Some(Command::Copy),
                egui::Event::Cut => Some(Command::Cut),
                egui::Event::Paste(_) => Some(Command::Paste),
                _ => None,
            })
        });
        let pasted = pasted.then_some(if document { paste } else { Command::Paste });
        if let Some(command) = command.or(pasted) {
            self.execute(ctx, command);
        }
    }

    fn tabs(&self) -> &'static [TabSpec] {
        if self.viewer.is_some() { VIEWER_TABS } else { DESKTOP_TABS }
    }

    fn header(&mut self, ui: &mut Ui) {
        let mut run = None;
        ui.horizontal(|ui| {
            main_menu_button(ui, |ui| {
                let menu = if self.viewer.is_some() { VIEWER_MENU } else { MAIN_MENU };
                for (i, group) in menu.iter().enumerate() {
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
            let quick: Vec<_> = if self.viewer.is_some() {
                // Celui de PaperPort, puis ce que la personne a ajouté.
                let added = self.settings.quick.iter().filter(|c| !QUICK.contains(c) && !VIEWER_QUICK.contains(c));
                VIEWER_QUICK.iter().chain(added).copied().collect()
            } else {
                self.settings.quick.clone()
            };
            for command in quick {
                let mut response = quick_button(ui, command, self.enabled(command));
                let past = match command {
                    Command::Undo => &self.undo_label,
                    Command::Redo => &self.redo_label,
                    _ => &None,
                };
                if let Some(label) = past {
                    response = response.on_hover_text(label);
                }
                if response.clicked() {
                    run = Some(command);
                }
            }
            ui.separator();
            for spec in self.tabs() {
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

    /// Nouvelle version trouvée au lancement : proposée, jamais imposée.
    fn update_bar(&mut self, ui: &mut Ui) {
        let Some(text) = self.update.message() else { return };
        ui.spacing_mut().interact_size.y = 32.0;
        ui.horizontal(|ui| {
            ui.label(RichText::new(text).size(16.0));
            if self.update.offered() {
                if ui.button(RichText::new("Mettre à jour").size(16.0).strong()).clicked() {
                    self.update_now();
                }
                if ui.button(RichText::new("Plus tard").size(16.0)).clicked() {
                    self.update = Default::default();
                }
            }
        });
    }

    pub fn search_field(&mut self, ui: &mut Ui) {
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
        let choice = egui::ComboBox::from_id_salt("portee")
            .selected_text(scope(self.search.scope))
            .height(640.0)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let choice = choice.show_ui(ui, |ui| {
            for value in [Scope::Folder, Scope::Subfolders, Scope::Everywhere] {
                ui.selectable_value(&mut self.search.scope, value, scope(value));
            }
            ui.separator();
            let rules = &mut self.search.rules;
            ui.checkbox(&mut rules.phrase, "Phrase exacte");
            ui.add_enabled(!rules.phrase, egui::Checkbox::new(&mut rules.whole, "Mots entiers"));
            ui.checkbox(&mut rules.case, "Respecter les majuscules");
            ui.add_enabled(!rules.phrase && !rules.case, egui::Checkbox::new(&mut rules.near, "Accepter les fautes"))
                .on_hover_text("Trouve aussi « facutre » ou un mot mal lu par le scanner. Les nombres restent exacts.");
            ui.separator();
            ui.label("Chercher dans");
            egui::Grid::new("champs").show(ui, |ui| {
                for (i, (_, name)) in FIELDS.iter().enumerate() {
                    let every = (1u8 << FIELDS.len()) - 1;
                    let mut fields = if rules.fields == 0 { every } else { rules.fields };
                    let mut on = fields & (1 << i) != 0;
                    if ui.checkbox(&mut on, *name).changed() {
                        fields ^= 1 << i;
                        // Rien de coché ne trouverait rien : tout revient.
                        rules.fields = if fields == every { 0 } else { fields };
                    }
                    if i % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
        });
        choice.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Où chercher"));
    }

    fn ribbon(&mut self, ui: &mut Ui) {
        let tabs = self.tabs();
        let spec = tabs.iter().find(|t| t.tab == self.tab).unwrap_or(&tabs[0]);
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
                    for entry in *group {
                        let command = match entry {
                            Entry::One(command) => *command,
                            Entry::Menu(command, choices) => {
                                ribbon_menu(ui, *command, self.enabled(*command), |ui| {
                                    for &choice in *choices {
                                        let active = self.active(choice);
                                        if menu_choice(ui, choice, self.enabled(choice), active) {
                                            run = Some(choice);
                                        }
                                    }
                                });
                                continue;
                            }
                        };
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
            });
        });
        if let Some(command) = run {
            self.execute(ui.ctx(), command);
        }
    }

    fn annotation_options(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label("Couleur");
        ui.color_edit_button_srgb(&mut self.settings.annotation_color).on_hover_text("Couleur");
        let tool = self.viewer.as_ref().map(|v| v.tool);
        let mut opacity = self.settings.annotation_style.opacity * 100.0;
        ui.label("Opacité");
        if ui.add(egui::DragValue::new(&mut opacity).range(10.0..=100.0).speed(1.0).suffix(" %").fixed_decimals(0)).changed() {
            self.settings.annotation_style.opacity = opacity / 100.0;
        }
        match tool {
            Some(Tool::Pencil | Tool::Line | Tool::Arrow | Tool::Rectangle) => {
                ui.checkbox(&mut self.settings.annotation_style.dashed, "Pointillés");
                if tool == Some(Tool::Arrow) {
                    ui.checkbox(&mut self.settings.annotation_style.double, "Deux pointes");
                }
                ui.label("Épaisseur");
                ui.add(egui::DragValue::new(&mut self.settings.line_width).range(0.5..=20.0).speed(0.1).suffix(" pt"));
            }
            Some(Tool::TextBox) => {
                ui.label("Taille");
                ui.add(egui::DragValue::new(&mut self.settings.text_size).range(5.0..=72.0).speed(0.25).suffix(" pt"));
                text_style(ui, &mut self.settings.annotation_style);
            }
            Some(Tool::Stamp) => {
                self.stamp_options(ui);
            }
            _ => {}
        }
    }

    fn stamp_options(&mut self, ui: &mut Ui) {
        let settings = &mut self.settings;
        let chosen = settings.stamp_picture.as_deref().map_or_else(|| settings.stamp.clone(), stem);
        let mut add = false;
        ui.label("Tampon");
        let list = egui::ComboBox::from_id_salt("tampon").selected_text(chosen).width(150.0);
        list.show_ui(ui, |ui| {
            for text in ["PAYÉ", "REÇU", "URGENT", "COPIE", "BROUILLON", "APPROUVÉ", "REFUSÉ", "CONFIDENTIEL"] {
                let current = settings.stamp_picture.is_none() && settings.stamp == text;
                if ui.selectable_label(current, text).clicked() {
                    (settings.stamp, settings.stamp_picture) = (text.into(), None);
                }
            }
            ui.separator();
            for picture in &settings.stamp_pictures {
                let current = settings.stamp_picture.as_ref() == Some(picture);
                if ui.selectable_label(current, stem(picture)).clicked() {
                    settings.stamp_picture = Some(picture.clone());
                }
            }
            add = ui.button("Ajouter une image…").on_hover_text("Une signature ou un logo, par exemple.").clicked();
        });
        if settings.stamp_picture.is_none() {
            let edit = ui.add(egui::TextEdit::singleline(&mut settings.stamp).desired_width(130.0));
            edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Texte du tampon"));
            ui.checkbox(&mut settings.stamp_date, "Avec la date");
        } else if ui.button("Retirer cette image").clicked()
            && let Some(picture) = settings.stamp_picture.take()
        {
            settings.stamp_pictures.retain(|p| *p != picture);
            let _ = std::fs::remove_file(picture);
        }
        if add {
            self.pick(|| {
                let dialog = rfd::FileDialog::new().set_title("Image du tampon");
                dialog.add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif", "webp", "tif", "tiff"]).pick_file().map(Picked::StampPicture)
            });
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
                if let Some(printing) = &self.printing {
                    ui.label(RichText::new(printing).strong());
                } else if let Some(busy) = &self.busy {
                    // Pas d'animation : elle redessinerait la fenêtre sans arrêt.
                    ui.label(RichText::new(format!("{busy} en cours…")).strong());
                } else if self.indexing > 0 {
                    ui.label(RichText::new(format!("Indexation : {} à lire", self.indexing)).color(muted));
                } else if let (left @ 1.., true) = self.reading {
                    let text = if left > 1 { format!("Lecture des scans : {left} pages") } else { "Lecture d'un scan".into() };
                    ui.label(RichText::new(text).color(muted));
                }
            });
        });
    }

    fn show_toasts(&mut self, ctx: &Context) {
        let now = self.now;
        self.toasts.retain(|t| t.until > now);
        // Le message d'une fenêtre fermée passe au bureau.
        let (active, windows) = (self.active, &self.windows);
        let here = |t: &Toast| match active {
            ViewportId::ROOT => !windows.iter().any(|w| w.id == t.window),
            _ => t.window == active,
        };
        let Some(next) = self.toasts.iter().filter(|t| here(t)).map(|t| t.until - now).reduce(f64::min) else { return };
        ctx.request_repaint_after_secs(next as f32 + 0.05);
        let p = theme::palette(ctx);
        let mut closed = None;
        egui::Area::new(egui::Id::unique("messages"))
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, if self.settings.send_bar { -104.0 } else { -42.0 }])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                for (i, toast) in self.toasts.iter().enumerate().filter(|(_, t)| here(t)) {
                    let frame = Frame::popup(ui.style()).fill(if toast.error { p.raised } else { p.text });
                    frame.show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let width = 520.0_f32.min(ui.ctx().content_rect().width() - 40.0);
                            let color = if toast.error { p.error } else { p.panel };
                            ui.scope(|ui| {
                                ui.set_max_width(width - 40.0);
                                ui.add(egui::Label::new(RichText::new(&toast.text).color(color)).wrap());
                            });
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
            (Some(viewer), _) if viewer.kind == Kind::Pdf && viewer.ready() && viewer.edits.is_empty() => {
                let at = viewer.current + 1;
                self.edit_pages(viewer.path.clone(), "Insérer des pages", move |path| {
                    pages::insert_pages(path, &pages::stack(&files)?, at)
                });
            }
            (Some(_), _) => self.toast("Seul un PDF peut recevoir d'autres pages.", true),
            _ => self.toast("Choisissez d'abord un dossier.", true),
        }
    }
}

/// Appelé par les fenêtres, voir `window.rs`.
impl App {
    /// Avant chaque image du bureau : réponses des autres fils, écritures en attente.
    pub fn logic(&mut self, ctx: &Context) {
        self.now = ctx.input(|i| i.time);
        self.receive(ctx);
        self.flush_annotations();
        // Une fenêtre fermée attend que ses annotations soient écrites.
        self.windows.retain(|w| w.viewer.as_ref().is_some_and(|v| !v.closing || !v.edits.is_empty()));
    }

    /// Dit quelles fenêtres doivent être ouvertes.
    pub fn declare_windows(&self, ctx: &Context) {
        for window in &self.windows {
            if let Some(viewer) = window.viewer.as_ref().filter(|v| !v.closing) {
                let title = format!("{} — Liasse", library::name_of(&viewer.path));
                ctx.show_viewport_deferred(window.id, window.builder.clone().with_title(title), |_, _| {});
            }
        }
    }

    /// Le bureau.
    pub fn ui(&mut self, ui: &mut Ui) {
        if self.quick {
            let fill = Frame::new().fill(theme::palette(ui.ctx()).panel);
            egui::CentralPanel::default().frame(fill).show(ui, |ui| self.quick_window(ui));
            let ctx = ui.ctx().clone();
            self.show_dialog(&ctx);
            return self.show_toasts(&ctx);
        }
        self.thumbs.begin_frame();
        self.keys(ui.ctx());
        self.update_search();
        self.frame(ui, |app, ui| app.show_desktop(ui));
        self.wanted = self.thumbs.wanted();
        self.share_wants();
    }

    /// La fenêtre d'un document.
    pub fn window_ui(&mut self, ui: &mut Ui, id: ViewportId) {
        let Some(index) = self.windows.iter().position(|w| w.id == id) else { return };
        self.active = id;
        self.lend(index);
        self.thumbs.begin_frame();
        let ctx = ui.ctx().clone();
        self.keys(&ctx);
        let mut pages = Vec::new();
        self.frame(ui, |app, ui| {
            if let Some(mut viewer) = app.viewer.take() {
                pages = viewer.show(ui, app);
                app.viewer.get_or_insert(viewer);
            }
        });
        let (size, maximized) = ctx.input(|i| (i.viewport_rect().size(), i.viewport().maximized == Some(true)));
        self.settings.document_window.maximized = maximized;
        if !maximized {
            self.settings.document_window.size = size.into();
        }
        if self.viewer.as_ref().is_some_and(|v| !v.edits.is_empty()) {
            // Le bureau les écrira.
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        self.lend(index);
        self.active = ViewportId::ROOT;
        self.windows[index].pages = pages;
        self.windows[index].thumbs = self.thumbs.wanted();
        self.share_wants();
    }

    /// Échange le document d'une fenêtre avec l'état courant : une fois pour prêter, une
    /// fois pour rendre.
    fn lend(&mut self, index: usize) {
        let window = &mut self.windows[index];
        std::mem::swap(&mut self.viewer, &mut window.viewer);
        std::mem::swap(&mut self.tab, &mut window.tab);
        std::mem::swap(&mut self.dialog, &mut window.dialog);
    }

    fn keys(&mut self, ctx: &Context) {
        self.now = ctx.input(|i| i.time);
        self.shortcuts(ctx);
        self.clipboard_keys(ctx);
        self.dropped_files(ctx);
    }

    /// Demande au moteur ce que toutes les fenêtres attendent.
    fn share_wants(&self) {
        let pages = self.windows.iter().flat_map(|w| w.pages.iter().cloned()).collect();
        let thumbs = self.windows.iter().flat_map(|w| &w.thumbs).chain(&self.wanted).cloned().collect();
        self.engine.want(thumbs, pages);
    }

    /// Cadre commun : titre, ruban, état, dialogue et messages.
    fn frame(&mut self, ui: &mut Ui, content: impl FnOnce(&mut Self, &mut Ui)) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let bar = Frame::new().fill(p.panel).inner_margin(Margin::symmetric(10, 6));
        let simple = self.settings.simple;
        if simple {
            Panel::top("gros-boutons").frame(bar).show(ui, |ui| self.big_buttons(ui));
        } else {
            Panel::top("entete").frame(bar).show(ui, |ui| self.header(ui));
            Panel::top("ruban").frame(bar).show(ui, |ui| self.ribbon(ui));
        }
        // Sous le ruban : au bout, ces réglages sortiraient d'une petite fenêtre.
        if !simple && self.viewer.is_some() && self.tab == Tab::Annotation {
            Panel::top("reglages").frame(bar).show(ui, |ui| {
                ui.set_min_height(30.0);
                ui.horizontal_wrapped(|ui| self.annotation_options(ui));
            });
        }
        if self.viewer.is_none() && self.update.message().is_some() {
            let offer = Frame::new().fill(p.panel.lerp_to_gamma(p.accent, 0.2)).inner_margin(Margin::symmetric(12, 8));
            Panel::top("version").frame(offer).show(ui, |ui| self.update_bar(ui));
        }
        if self.viewer.is_none() && let Some(text) = self.urgent() {
            let warm = Frame::new().fill(p.panel.lerp_to_gamma(Command::Dues.tint(), 0.35)).inner_margin(Margin::symmetric(12, 8));
            Panel::top("echeances").frame(warm).show(ui, |ui| self.dues_bar(ui, text));
        }
        let low = Frame::new().fill(p.panel).inner_margin(Margin::symmetric(12, 4));
        Panel::bottom("etat").frame(low).show(ui, |ui| self.status(ui));
        if self.settings.send_bar && !simple {
            Panel::bottom("envoi").frame(low).show(ui, |ui| self.send_bar(ui));
        }
        content(self, ui);
        self.show_dialog(&ctx);
        self.show_toasts(&ctx);
        if self.settings != self.saved && !ctx.input(|i| i.pointer.any_down()) {
            self.saved = self.settings.clone();
            if let Err(e) = self.settings.save(&self.data) {
                self.toast(format!("Les réglages n'ont pas pu être enregistrés : {e:#}"), true);
            }
        }
    }

    /// Attend la fin de l'opération en cours, puis écrit les dernières annotations et les
    /// pages numérisées qui n'ont pas encore de fichier.
    pub fn on_exit(&mut self) {
        while self.busy.is_some() {
            match self.inbox.recv_timeout(std::time::Duration::from_secs(60)) {
                Ok(Message::Done(result, _)) => {
                    self.busy = None;
                    self.capture.take_if(|c| c.saving && result.is_ok());
                }
                Err(_) => self.busy = None,
                Ok(_) => {}
            }
        }
        let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        self.windows.iter_mut().filter_map(|w| w.viewer.as_mut()).for_each(Viewer::end_typing);
        for viewer in self.windows.iter_mut().filter_map(|w| w.viewer.as_mut()).filter(|v| !v.edits.is_empty()) {
            let edits = std::mem::take(&mut viewer.edits);
            self.engine.release(&viewer.path);
            if let Ok(bytes) = annot::apply(&viewer.path, &edits) {
                let _ = history.replace("Annoter", &viewer.path, &bytes);
            }
        }
        if let Some(capture) = self.capture.take() {
            let _ = capture.write(&mut history);
        }
    }
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// Police, graisse et alignement d'un texte posé sur une page.
pub fn text_style(ui: &mut Ui, style: &mut annot::Style) {
    let fonts = [(annot::Font::Helvetica, "Simple"), (annot::Font::Times, "Livre"), (annot::Font::Courier, "Machine à écrire")];
    let name = fonts.iter().find(|(font, _)| *font == style.font).map_or("", |(_, name)| name);
    let list = egui::ComboBox::from_id_salt("police").selected_text(name).show_ui(ui, |ui| {
        for (font, name) in fonts {
            ui.selectable_value(&mut style.font, font, name);
        }
    });
    list.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Police"));
    ui.toggle_value(&mut style.bold, ph::TEXT_B).on_hover_text("Gras");
    ui.toggle_value(&mut style.italic, ph::TEXT_ITALIC).on_hover_text("Italique");
    for (align, icon, name) in [
        (annot::Align::Left, ph::TEXT_ALIGN_LEFT, "À gauche"),
        (annot::Align::Center, ph::TEXT_ALIGN_CENTER, "Au centre"),
        (annot::Align::Right, ph::TEXT_ALIGN_RIGHT, "À droite"),
    ] {
        ui.selectable_value(&mut style.align, align, icon).on_hover_text(name);
    }
    ui.checkbox(&mut style.bare, "Sans cadre");
}

/// Document dont parle une réponse du moteur.
fn path_of(event: &Event) -> Option<&Path> {
    match event {
        Event::Opened { path, .. } | Event::Found { path, .. } | Event::FindDone { path, .. } => Some(path),
        Event::Page { key, .. } => Some(&key.path),
        _ => None,
    }
}

/// Nouveau chemin de `path` quand `from`, lui-même ou l'un de ses parents, devient `to`.
fn relocated(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    Some(if rest.as_os_str().is_empty() { to.into() } else { to.join(rest) })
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

/// Montre la fenêtre de Windows « Comment voulez-vous ouvrir ce fichier ? ».
#[cfg(windows)]
fn open_with(path: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("rundll32.exe")
        .raw_arg(format!("shell32.dll,OpenAs_RunDLL {}", path.display()))
        .spawn()
        .map(drop)
}

#[cfg(not(windows))]
fn open_with(path: &Path) -> std::io::Result<()> {
    open::that_detached(path)
}
